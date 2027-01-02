//! `branch.*` JSON operations (Issue #3970).
//!
//! `branch.prune_merged` sweeps the `work/issue-*` remote branches that a
//! merged pull request left behind. It shares
//! [`gwt_git::merged_branch_prune::prune_merged_branches`] — and therefore the
//! candidate rules — with Issues' post-delivery prune, so the bulk
//! sweep can never delete something the delivery hook would have kept.

use gwt_git::merged_branch_prune::{
    list_remote_work_branches, prune_merged_branches, refresh_remote_refs, remote_branch_heads,
    GitPruneEnvironment, PruneEnvironment, PruneFailure, PruneReport, PruneSkipReason, PruneSkipped,
};
use gwt_github::SpecOpsError;

use super::deletion_approval::{self, Approval, Doomed};
use super::CliEnv;

/// Command model for the `branch.*` family.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BranchCommand {
    /// `branch.prune_merged` — delete merged `work/issue-*` remote branches.
    PruneMerged {
        /// Candidates and reasons only; nothing is pushed. Defaults to `true`
        /// so an exploratory call can never delete.
        dry_run: bool,
        /// Base branch the ancestry check runs against.
        base: Option<String>,
        /// Restrict the sweep to these branches; empty means every
        /// `work/issue-*` branch the remote still has.
        branches: Vec<String>,
        /// Why the PM asks for it, for the card the user approves.
        reason: Option<String>,
    },
}

/// Render a [`PruneReport`] as the operation payload.
pub fn report_json(report: &PruneReport, base: &str) -> serde_json::Value {
    serde_json::json!({
        "dry_run": report.dry_run,
        "base": base,
        "skipped_reason": report.skipped_reason,
        "candidates": report
            .plan
            .prune
            .iter()
            .map(|target| serde_json::json!({
                "branch": target.branch,
                "pr_number": target.pr_number,
            }))
            .collect::<Vec<_>>(),
        "kept": report
            .plan
            .skip
            .iter()
            .map(|skipped| serde_json::json!({
                "branch": skipped.branch,
                "reason": skipped.reason.to_string(),
            }))
            .collect::<Vec<_>>(),
        "deleted": report.execution.deleted,
        "absent": report.execution.absent,
        "failed": report
            .execution
            .failed
            .iter()
            .map(|failure| serde_json::json!({
                "branch": failure.branch,
                "reason": failure.reason,
            }))
            .collect::<Vec<_>>(),
        "log_lines": report.log_lines(),
    })
}

pub(super) fn run<E: CliEnv>(
    env: &mut E,
    command: BranchCommand,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    match command {
        BranchCommand::PruneMerged {
            dry_run,
            base,
            branches,
            reason,
        } => {
            let repo_path = env.repo_path().to_path_buf();
            let base = base.unwrap_or_else(|| gwt_git::integration_base_branch(&repo_path));
            let report = prune(
                &repo_path,
                &base,
                branches,
                dry_run,
                reason.as_deref(),
                &mut |branches, dry_run| run_prune(&repo_path, &base, branches, dry_run),
            )?;
            out.push_str(
                &serde_json::to_string_pretty(&report).map_err(super::serde_as_api_error)?,
            );
            out.push('\n');
            Ok(0)
        }
    }
}

/// Report, or delete what the caller may delete: a PM asks the user first,
/// with every branch on one card.
fn prune(
    repo_path: &std::path::Path,
    base: &str,
    mut branches: Vec<String>,
    dry_run: bool,
    reason: Option<&str>,
    sweep: &mut dyn FnMut(&[String], bool) -> PruneReport,
) -> Result<serde_json::Value, SpecOpsError> {
    if dry_run || !deletion_approval::needed() {
        return Ok(report_json(&sweep(&branches, dry_run), base));
    }
    branches.sort();
    branches.dedup();
    let plan = sweep(&branches, true);
    let planned: Vec<String> = plan
        .plan
        .prune
        .iter()
        .map(|one| one.branch.clone())
        .collect();
    // Other commits under the same name are not what the user approved.
    let heads = remote_branch_heads(repo_path, &planned).unwrap_or_default();
    let doomed: Vec<Doomed> = plan
        .plan
        .prune
        .iter()
        .map(|target| Doomed {
            folder: None,
            branch: target.branch.clone(),
            head: heads.get(&target.branch).cloned(),
        })
        .collect();
    if doomed.is_empty() {
        let mut report = report_json(&plan, base);
        report["dry_run"] = false.into();
        return Ok(report);
    }
    let approval = deletion_approval::ask(
        repo_path,
        &deletion_approval::Request {
            operation: "branch.prune_merged",
            params: serde_json::json!({ "base": base, "branches": branches }),
            reason,
            doomed: &doomed,
            effect: format!(
                "gwt deletes {} on GitHub. The pull requests are merged.",
                match doomed.len() {
                    1 => "1 branch".to_string(),
                    count => format!("{count} branches"),
                }
            ),
        },
    )?;
    match approval {
        Approval::Withheld(answer) => {
            let mut report = report_json(&plan, base);
            report["approval"] = answer;
            Ok(report)
        }
        Approval::Granted(attempt) => {
            let named: Vec<String> = doomed.into_iter().map(|one| one.branch).collect();
            let done = sweep(&named, false);
            let gone = done.execution.deleted.len() + done.execution.absent.len();
            let run = Ok((gone == named.len(), report_json(&done, base)));
            deletion_approval::finish(repo_path, &attempt, run)
        }
    }
}

/// Refresh, enumerate, then prune. Any remote failure short-circuits into a
/// reported skip rather than an error: an unreadable remote must not look like
/// "nothing to delete" (Issue #3970 AC-5).
fn run_prune(
    repo_path: &std::path::Path,
    base: &str,
    branches: &[String],
    dry_run: bool,
) -> PruneReport {
    let mut report = PruneReport {
        dry_run,
        ..PruneReport::default()
    };
    if let Err(error) = refresh_remote_refs(repo_path) {
        report.skipped_reason = Some(format!("git fetch origin --prune failed: {error}"));
        return report;
    }
    let found = if branches.is_empty() {
        match list_remote_work_branches(repo_path) {
            Ok(found) => Some(found),
            Err(error) => {
                report.skipped_reason = Some(format!("git ls-remote failed: {error}"));
                return report;
            }
        }
    } else {
        None
    };
    let mut environment = GitPruneEnvironment::new(repo_path, base);
    prune_released(repo_path, &mut environment, found, branches, dry_run)
}

/// Prune `named`, or all that was `found` when nobody named any. What the user
/// said to keep goes only by name, and is then no longer kept
/// (pm-self-completion-operations FR-019).
fn prune_released<E: PruneEnvironment>(
    repo_path: &std::path::Path,
    environment: &mut E,
    found: Option<Vec<String>>,
    named: &[String],
    dry_run: bool,
) -> PruneReport {
    let mut held = match gwt_core::retained_branch::hold(repo_path) {
        Ok(held) => held,
        Err(error) => {
            return PruneReport {
                dry_run,
                skipped_reason: Some(error.to_string()),
                ..PruneReport::default()
            }
        }
    };
    let (kept, branches): (Vec<_>, Vec<_>) = match found {
        Some(found) => found
            .into_iter()
            .partition(|branch| held.retained().contains_key(branch)),
        None => (Vec::new(), named.to_vec()),
    };
    let mut report = prune_unprotected(environment, branches, dry_run);
    report
        .plan
        .skip
        .extend(kept.into_iter().map(|branch| PruneSkipped {
            branch,
            reason: PruneSkipReason::Retained,
        }));
    let gone = [&report.execution.deleted[..], &report.execution.absent[..]].concat();
    if let Err(error) = held.forget(&gone) {
        let gone = gone
            .iter()
            .filter(|branch| held.retained().contains_key(*branch));
        report
            .execution
            .failed
            .extend(gone.map(|branch| PruneFailure {
                branch: branch.clone(),
                reason: format!("it is deleted, and still on record as kept: {error}"),
            }));
    }
    report
}

/// Prune `branches` except the ones the gwt settings protect
/// (settings-and-profiles FR-045), which are reported as kept.
fn prune_unprotected<E: PruneEnvironment>(
    environment: &mut E,
    branches: Vec<String>,
    dry_run: bool,
) -> PruneReport {
    let protected = match crate::worktree::protected_by_settings() {
        Ok(protected) => protected,
        Err(error) => {
            return PruneReport {
                dry_run,
                skipped_reason: Some(error),
                ..PruneReport::default()
            }
        }
    };
    let (kept, branches): (Vec<_>, Vec<_>) = branches
        .into_iter()
        .partition(|branch| protected.contains(branch));
    let mut report = prune_merged_branches(environment, &branches, dry_run);
    report
        .plan
        .skip
        .extend(kept.into_iter().map(|branch| PruneSkipped {
            branch,
            reason: PruneSkipReason::Protected,
        }));
    report
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};

    use super::*;

    /// A remote where every branch is merged.
    #[derive(Default)]
    struct FakeRemote {
        deleted: Vec<String>,
        /// Held by whoever reads or changes what the user keeps.
        record_lock: Option<std::path::PathBuf>,
    }

    impl PruneEnvironment for FakeRemote {
        fn merged_prs(&mut self) -> Result<BTreeMap<String, u64>, String> {
            Ok(BTreeMap::from([
                ("work/issue-1".to_string(), 11),
                ("work/issue-2".to_string(), 12),
            ]))
        }

        fn open_prs(&mut self) -> Result<HashMap<String, u64>, String> {
            Ok(HashMap::new())
        }

        fn unmerged_commits(&mut self, _branch: &str) -> Option<u64> {
            Some(0)
        }

        fn delete_batch(&mut self, branches: &[String]) -> Result<(), String> {
            if let Some(path) = &self.record_lock {
                let lock = std::fs::File::create(path).expect("lock");
                let free = fs2::FileExt::try_lock_exclusive(&lock).is_ok();
                assert!(!free, "a branch could be put on record during the deletion");
            }
            self.deleted.extend(branches.iter().cloned());
            Ok(())
        }
    }

    /// gui-gwtd-operation-parity FR-025: a PM deletes branches on GitHub only
    /// after the user approved the list; a person's own call runs at once.
    #[test]
    fn a_pm_asks_before_it_deletes_branches_on_github() {
        use crate::pm_registry::{self, PmPrefs, PmRegistration};
        use gwt_core::decision_queue::{self as queue, AnsweredBy};
        use gwt_core::test_support::ScopedEnvOverride;

        let temp = tempfile::tempdir().expect("tempdir");
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        let git = |args: &[&str]| {
            let output = gwt_core::process::hidden_command("git")
                .args(["-c", "user.name=T", "-c", "user.email=t@example.com"])
                .args(args)
                .current_dir(&repo)
                .output()
                .expect("git");
            assert!(output.status.success(), "{output:?}");
        };
        git(&["init", "-q"]);
        let fetched = |message: &str| {
            git(&["commit", "-q", "--allow-empty", "-m", message]);
            git(&["update-ref", "refs/remotes/origin/work/issue-1", "HEAD"]);
        };
        fetched("first");
        pm_registry::save_pm_prefs(
            &pm_registry::pm_prefs_path_for_repo_path(&repo),
            &PmPrefs {
                registration: Some(PmRegistration {
                    session_id: "pm-1".into(),
                    agent_id: "codex".into(),
                    worktree_path: repo.display().to_string(),
                    created_at: None,
                    consecutive_crashes: 0,
                    next_not_before: None,
                }),
                ..PmPrefs::default()
            },
        )
        .expect("PM");
        let mut remote = FakeRemote::default();
        let branches = vec!["work/issue-2".to_string(), "work/issue-1".to_string()];
        let call = |remote: &mut FakeRemote| {
            prune(
                &repo,
                "develop",
                branches.clone(),
                false,
                Some("Merged"),
                &mut |branches, dry_run| prune_unprotected(remote, branches.to_vec(), dry_run),
            )
            .expect("prune")
        };

        let session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "pm-1");
        let report = call(&mut remote);
        assert_eq!(report["approval"]["status"], "confirmation_required");
        assert!(remote.deleted.is_empty());
        let card = queue::list(&repo, None, true).expect("queue").remove(0);
        for branch in ["work/issue-1", "work/issue-2"] {
            assert!(card.materials.contains(branch), "{}", card.materials);
        }
        queue::answer(&repo, &card.id, queue::APPROVE_OPERATION, AnsweredBy::User).expect("answer");
        let report = call(&mut remote);
        assert!(report.get("approval").is_none(), "{report}");
        assert_eq!(remote.deleted, ["work/issue-1", "work/issue-2"]);
        call(&mut remote);
        assert_eq!(remote.deleted.len(), 2, "an approval is spent once");

        // The list changes after the second approval.
        let card = queue::list(&repo, None, true).expect("queue");
        let card = card
            .iter()
            .find(|card| card.answer.is_none())
            .expect("card");
        queue::answer(&repo, &card.id, queue::APPROVE_OPERATION, AnsweredBy::User).expect("answer");
        let settings = gwt_core::paths::gwt_config_path();
        std::fs::create_dir_all(settings.parent().expect("config folder")).expect("config folder");
        std::fs::write(&settings, "protected_branches = [\"work/issue-2\"]\n").expect("settings");
        let report = call(&mut remote);
        assert_eq!(report["approval"]["status"], "confirmation_required");
        assert_ne!(report["approval"]["decision_id"], card.id.as_str());
        assert_eq!(remote.deleted.len(), 2);
        std::fs::remove_file(&settings).expect("settings");

        // A branch has other commits than when the user approved.
        call(&mut remote);
        let asked = || {
            let cards = queue::list(&repo, None, true).expect("queue");
            let mut open = cards.iter().filter(|card| card.answer.is_none());
            open.next().expect("card").id.clone()
        };
        let approved = asked();
        queue::answer(&repo, &approved, queue::APPROVE_OPERATION, AnsweredBy::User)
            .expect("answer");
        fetched("second");
        let report = call(&mut remote);
        assert_eq!(report["approval"]["status"], "confirmation_required");
        assert_ne!(asked(), approved);
        assert_eq!(remote.deleted.len(), 2);

        drop(session);
        let _person = ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_ID_ENV);
        call(&mut remote);
        assert_eq!(remote.deleted.len(), 4);
    }

    /// pm-self-completion-operations AC-032: what the user keeps goes only by
    /// name, and nothing goes while the record cannot be read.
    #[test]
    fn a_sweep_without_names_leaves_what_the_user_keeps() {
        use gwt_core::user_instruction::{
            record_from_prompt, UserInstructionInput, UserInstructionKind,
        };
        let temp = tempfile::tempdir().expect("tempdir");
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        let said = record_from_prompt(
            &repo,
            UserInstructionInput {
                original: "Keep work/issue-1".into(),
                summary: "Keep it".into(),
                answer: "Noted".into(),
                actions: Vec::new(),
                issue_numbers: Vec::new(),
                kind: UserInstructionKind::OneOff,
                supersedes: Vec::new(),
                authorizations: Vec::new(),
            },
            "pm",
            "1",
        )
        .expect("instruction");
        gwt_core::retained_branch::keep(&repo, "work/issue-1", &said.id).expect("keep");
        let found = || Some(vec!["work/issue-1".to_string(), "work/issue-2".to_string()]);
        let named = ["work/issue-1".to_string()];
        let record =
            gwt_core::pm_peer::project_dir(&repo).join("project-state/retained-branches.json");
        let saved = std::fs::read(&record).expect("record");
        let mut remote = FakeRemote {
            record_lock: Some(record.with_extension("lock")),
            ..FakeRemote::default()
        };

        std::fs::write(&record, "{").expect("record");
        for (found, named) in [(found(), &[][..]), (None, &named[..])] {
            let report = prune_released(&repo, &mut remote, found, named, false);
            let reason = report.skipped_reason.expect("reason");
            assert!(reason.contains("could not be read"), "{reason}");
        }
        assert!(remote.deleted.is_empty());
        std::fs::write(&record, saved).expect("record");

        let report = prune_released(&repo, &mut remote, found(), &[], false);
        assert_eq!(remote.deleted, ["work/issue-2"]);
        assert_eq!(report.plan.skip[0].branch, "work/issue-1");
        assert_eq!(report.plan.skip[0].reason, PruneSkipReason::Retained);

        let report = prune_released(&repo, &mut remote, None, &named, true);
        assert_eq!(report.plan.prune[0].branch, "work/issue-1");
        assert_eq!(gwt_core::retained_branch::load(&repo).expect("kept").len(), 1);
        prune_released(&repo, &mut remote, None, &named, false);
        assert_eq!(remote.deleted, ["work/issue-2", "work/issue-1"]);
        assert!(gwt_core::retained_branch::load(&repo).expect("kept").is_empty());
    }

    /// settings-and-profiles FR-045: the sweep keeps what the settings
    /// protect, and everything while they cannot be read.
    #[test]
    fn the_sweep_keeps_what_the_settings_protect() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let settings = gwt_core::paths::gwt_config_path();
        std::fs::create_dir_all(settings.parent().expect("config folder")).expect("config folder");
        let branches = vec!["work/issue-1".to_string(), "work/issue-2".to_string()];
        let mut remote = FakeRemote::default();

        std::fs::write(&settings, "protected_branches = [\n").expect("settings");
        let report = prune_unprotected(&mut remote, branches.clone(), false);
        let reason = report.skipped_reason.expect("reason");
        assert!(reason.contains("settings could not be read"), "{reason}");
        assert!(remote.deleted.is_empty());

        std::fs::write(&settings, "protected_branches = [\"work/issue-1\"]\n").expect("settings");
        for dry_run in [true, false] {
            let report = prune_unprotected(&mut remote, branches.clone(), dry_run);
            assert_eq!(report.plan.prune.len(), 1);
            assert_eq!(report.plan.prune[0].branch, "work/issue-2");
            assert_eq!(report.plan.skip.len(), 1);
            assert_eq!(report.plan.skip[0].branch, "work/issue-1");
            assert_eq!(report.plan.skip[0].reason, PruneSkipReason::Protected);
        }
        assert_eq!(remote.deleted, ["work/issue-2"]);
    }
}
