//! `branch.*` JSON operations (Issue #3970).
//!
//! `branch.prune_merged` sweeps the `work/issue-*` remote branches that a
//! merged pull request left behind. It shares
//! [`gwt_git::merged_branch_prune::prune_merged_branches`] — and therefore the
//! candidate rules — with Issues' post-delivery prune, so the bulk
//! sweep can never delete something the delivery hook would have kept.

use gwt_git::merged_branch_prune::{
    list_remote_work_branches, prune_merged_branches, refresh_remote_refs, GitPruneEnvironment,
    PruneEnvironment, PruneReport, PruneSkipReason, PruneSkipped,
};
use gwt_github::SpecOpsError;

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
        } => {
            let repo_path = env.repo_path().to_path_buf();
            let base = base.unwrap_or_else(|| gwt_git::integration_base_branch(&repo_path));
            let report = run_prune(&repo_path, &base, &branches, dry_run);
            out.push_str(
                &serde_json::to_string_pretty(&report_json(&report, &base))
                    .map_err(super::serde_as_api_error)?,
            );
            out.push('\n');
            Ok(0)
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
    let branches = if branches.is_empty() {
        match list_remote_work_branches(repo_path) {
            Ok(found) => found,
            Err(error) => {
                report.skipped_reason = Some(format!("git ls-remote failed: {error}"));
                return report;
            }
        }
    } else {
        branches.to_vec()
    };
    let mut environment = GitPruneEnvironment::new(repo_path, base);
    prune_unprotected(&mut environment, branches, dry_run)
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
            self.deleted.extend(branches.iter().cloned());
            Ok(())
        }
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
