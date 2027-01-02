//! `pr.review_target.record`: the owner of an Issue says which pull request
//! delivers it when that is not the one of its work branch
//! (issue-monitor-autonomous-mode FR-181). It writes one local record and
//! never changes the pull request.

use gwt_agent::SessionExecutionBinding;
use gwt_git::{pr_status::PrState, PrStatus};
use gwt_github::SpecOpsError;

use crate::{
    cli::{io_as_api_error, CliEnv},
    scheduler_review_target::{self as target, ReviewTargetRecord, RECORD_OPERATION},
};

/// What the operation found out before it writes.
enum Found {
    /// The pull request of the work branch, which needs no record.
    OwnBranch,
    Record {
        record: Box<ReviewTargetRecord>,
        /// The Issue whose record of this pull request no longer counts.
        ended: Option<u64>,
    },
}

pub(super) fn record<E: CliEnv>(
    env: &mut E,
    number: u64,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let worktree = gwt_core::paths::resolve_current_worktree_root(env.repo_path());
    let session_id = gwt_core::env::var(gwt_agent::GWT_SESSION_ID_ENV).ok();
    let binding = match crate::cli::execution_state::snapshot_pr_mutation_execution_binding(
        &worktree,
        session_id.as_deref(),
    ) {
        Ok(Some(binding)) => binding,
        Ok(None) | Err(_) => {
            return Ok(refuse(
                out,
                "this Session is not the current owner of an Issue here. Run it from the worktree of the agent that owns the Issue",
            ))
        }
    };
    let found = match inspect(env, &worktree, number, &binding).map_err(io_as_api_error)? {
        Ok(found) => found,
        Err(reason) => return Ok(refuse(out, &reason)),
    };
    let issue = binding.owner_number;
    // The owner is asked again at the write: it may have been replaced while
    // GitHub was read.
    let said = super::dispatch_pr_mutation_with_binding(Some(&binding), || match found {
        Found::OwnBranch => target::remove(&worktree, issue).map(|removed| {
            let ended = removed.map_or_else(String::new, |pr| {
                format!(" The record of PR #{pr} is removed.")
            });
            format!("PR #{number} comes from the work branch of Issue #{issue} and needs no record.{ended}\n")
        }),
        Found::Record { record, ended } => {
            let said = format!(
                "recorded PR #{number} ({} -> {}) at {} as the one that delivers Issue #{issue}; its independent review starts for this commit only. Record it again after each push.\n",
                record.head_ref, record.base_ref, record.head_sha
            );
            target::save(&worktree, *record, ended).map(|dropped| {
                dropped.iter().fold(said, |said, issue| {
                    format!("{said}The oldest record, of Issue #{issue}, was dropped to make room.\n")
                })
            })
        }
    });
    match said {
        Ok(said) => out.push_str(&said),
        Err(error) => return Ok(refuse(out, &error.to_string())),
    }
    // A scan keeps the list of open pull requests for minutes.
    gwt_git::pr_status::forget_open_pr_list(&worktree);
    Ok(0)
}

fn refuse(out: &mut String, reason: &str) -> i32 {
    out.push_str(&format!("{RECORD_OPERATION} refused: {reason}. Nothing was recorded.\n"));
    2
}

/// Compare the pull request with what the owner has here. The inner error is
/// the refusal, with what to do about it.
fn inspect<E: CliEnv>(
    env: &mut E,
    worktree: &std::path::Path,
    number: u64,
    binding: &SessionExecutionBinding,
) -> std::io::Result<Result<Found, String>> {
    let issue = binding.owner_number;
    let Some(branch) = super::current_branch_name(worktree) else {
        return Ok(Err("this worktree is on no branch. Return to the work branch".into()));
    };
    let pr = env.fetch_pr(number)?;
    let read = env.fetch_pr_head(number)?;
    let (owner, name) = env.github_repository()?;
    let repository = format!("{owner}/{name}").to_ascii_lowercase();
    let head_ref = pr.head_ref_name.clone();
    let from_here = read
        .open_head_repository
        .as_ref()
        .is_some_and(|head| head.eq_ignore_ascii_case(&repository));
    let (PrState::Open, true, false) = (&pr.state, from_here, head_ref.is_empty()) else {
        return Ok(Err(format!(
            "PR #{number} is not an open pull request from a branch of {repository}. Deliver through one that is"
        )));
    };
    if head_ref == branch {
        return Ok(Ok(Found::OwnBranch));
    }
    if let Some(other) = target::work_issue_number(&head_ref).filter(|other| *other != issue) {
        return Ok(Err(format!(
            "PR #{number} comes from {head_ref}, the work branch of Issue #{other}. Its own owner delivers it"
        )));
    }
    let own = env
        .fetch_current_pr()?
        .filter(|own| own.state == PrState::Open && own.number != number);
    if let Some(own) = own {
        return Ok(Err(format!(
            "PR #{} from {branch} is open too, so two pull requests would deliver Issue #{issue}. Close the one that does not",
            own.number
        )));
    }
    let base_ref = read.base_ref_name.unwrap_or_default();
    let base = gwt_git::known_integration_base_branch(worktree);
    if base_ref.is_empty() || base.as_ref().is_some_and(|base| *base != base_ref) {
        return Ok(Err(format!(
            "PR #{number} goes to {base_ref}, but the work of this project goes to {}. Change its base branch",
            base.as_deref().unwrap_or("another branch")
        )));
    }
    let here = super::head_check::git_text(worktree, &["rev-parse", "HEAD"])?;
    let Some(head_sha) = read.head_sha.filter(|head| *head == here) else {
        return Ok(Err(format!(
            "the head of PR #{number} is not the commit of this worktree ({here}). Push that commit to {head_ref}, or fast-forward to the head of the PR"
        )));
    };
    let known = target::records(worktree)?
        .into_iter()
        .find(|known| known.pr_number == number && known.issue_number != issue);
    let ended = match known {
        Some(known) if target::owner_is_current(&known.recorded_by)? => {
            return Ok(Err(format!(
                "PR #{number} is recorded for Issue #{}, whose owner still works. One pull request delivers one Issue",
                known.issue_number
            )))
        }
        known => known.map(|known| known.issue_number),
    };
    Ok(Ok(Found::Record {
        record: Box::new(ReviewTargetRecord {
            repository,
            issue_number: issue,
            pr_number: number,
            head_ref,
            base_ref,
            head_sha,
            recorded_by: binding.clone(),
            recorded_at: gwt_core::timestamp::UtcTimestamp::now().timestamp(),
        }),
        ended,
    }))
}

/// After the owner changed a pull request of another branch: no review starts
/// for it without a record.
pub(super) fn hint(
    worktree: &std::path::Path,
    pr: &PrStatus,
    binding: Option<&SessionExecutionBinding>,
    out: &mut String,
) {
    let Some(binding) = binding else { return };
    if pr.head_ref_name.is_empty()
        || pr.state != PrState::Open
        || target::work_issue_number(&pr.head_ref_name).is_some()
        || super::current_branch_name(worktree).as_deref() == Some(pr.head_ref_name.as_str())
    {
        return;
    }
    out.push_str(&format!(
        "PR #{} comes from {}, not from the work branch of Issue #{}. Its independent review starts only after {RECORD_OPERATION} with {{\"number\": {}}}, run here at the commit it delivers.\n",
        pr.number, pr.head_ref_name, binding.owner_number, pr.number
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{pr::tests as fixtures, PrCommand, TestEnv};
    use gwt_core::test_support::{ScopedEnvOverride, ScopedGwtHome};

    const SESSION: &str = "review-target-owner";

    fn git(repo: &std::path::Path, args: &[&str]) -> String {
        super::super::head_check::git_text(repo, args).unwrap()
    }

    /// The owner of Issue #42 on its work branch, and PR #9 from another
    /// branch of the same repository at the same commit.
    fn owner(repo: &std::path::Path) -> TestEnv {
        crate::cli::trusted_store::init_git_repo_with_origin(repo);
        git(repo, &["branch", "-M", "work/issue-42"]);
        git(repo, &["update-ref", "refs/remotes/origin/develop", "HEAD"]);
        let identity = fixtures::initialize_pr_generation_authority(repo, SESSION);
        fixtures::persist_pr_generation_session(repo, SESSION, identity);
        let mut env = TestEnv::new(repo.to_path_buf());
        fixtures::seed_alias_pr(&mut env, 9, "claude/fix", &git(repo, &["rev-parse", "HEAD"]));
        env
    }

    fn run(env: &mut TestEnv, number: u64) -> (i32, String) {
        fixtures::record_review_target(env, SESSION, number)
    }

    /// AC-194: everything that the review compares later is in the record.
    #[test]
    fn the_owner_records_the_pull_request_it_delivers_through() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let repo = tempfile::tempdir().unwrap();
        let mut env = owner(repo.path());
        for _ in 0..2 {
            let (code, out) = run(&mut env, 9);
            assert_eq!(code, 0, "{out}");
        }
        let records = target::records(repo.path()).unwrap();
        let [record] = &records[..] else {
            panic!("one record: {records:?}")
        };
        assert_eq!(
            (record.issue_number, record.pr_number, &record.repository[..]),
            (42, 9, "owner/repo")
        );
        assert_eq!(
            (&record.head_ref[..], &record.base_ref[..], record.head_sha.clone()),
            ("claude/fix", "develop", git(repo.path(), &["rev-parse", "HEAD"]))
        );
        assert!(target::owner_is_current(&record.recorded_by).unwrap());
        assert!(env.pr_edit_call_log.is_empty() && env.pr_ready_call_log.is_empty());

        // The work branch needs none, and its PR ends the record.
        let branch_pr = git(repo.path(), &["rev-parse", "HEAD"]);
        fixtures::seed_alias_pr(&mut env, 7, "work/issue-42", &branch_pr);
        let (code, out) = run(&mut env, 7);
        assert_eq!(code, 0, "{out}");
        assert!(out.contains("PR #9 is removed"), "{out}");
        assert!(target::records(repo.path()).unwrap().is_empty());
    }

    /// AC-197: each refusal says why, and nothing is written for it.
    #[test]
    fn nothing_is_recorded_that_the_owner_cannot_prove() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let repo = tempfile::tempdir().unwrap();
        let mut env = owner(repo.path());
        let here = git(repo.path(), &["rev-parse", "HEAD"]);
        type Change = fn(&mut TestEnv);
        let changes: [(&str, Change); 7] = [
            ("not an open pull request", |env| {
                env.prs.get_mut(&9).unwrap().state = PrState::Closed;
            }),
            ("not an open pull request", |env| {
                env.open_head_repositories.insert(9, "fork/repo".into());
            }),
            ("not an open pull request", |env| {
                env.open_head_repositories.remove(&9);
            }),
            ("the work branch of Issue #43", |env| {
                env.prs.get_mut(&9).unwrap().head_ref_name = "work/issue-43".into();
            }),
            ("goes to main", |env| {
                let snapshot = env.completion_prs.get_mut(&9).unwrap();
                snapshot.inventory.base_ref_name = "main".into();
            }),
            ("is not the commit of this worktree", |env| {
                env.completion_prs.get_mut(&9).unwrap().head_sha = "0".repeat(40);
            }),
            ("PR #7 from work/issue-42 is open too", |env| {
                let mut own = env.prs[&9].clone();
                own.number = 7;
                env.current_pr = Some(own);
            }),
        ];
        for (said, change) in changes {
            fixtures::seed_alias_pr(&mut env, 9, "claude/fix", &here);
            env.current_pr = None;
            change(&mut env);
            let (code, out) = run(&mut env, 9);
            assert_eq!(code, 2, "{out}");
            assert!(out.contains(said) && out.contains("Nothing was recorded"), "{out}");
            assert!(target::records(repo.path()).unwrap().is_empty());
        }

        fixtures::seed_alias_pr(&mut env, 9, "claude/fix", &here);
        env.current_pr = None;
        let (code, out) = fixtures::record_review_target(&mut env, "someone-else", 9);
        assert_eq!(code, 2, "{out}");
        assert!(out.contains("not the current owner"), "{out}");
        assert!(target::records(repo.path()).unwrap().is_empty());

        // Another Issue whose owner still works has the same pull request.
        let (code, out) = run(&mut env, 9);
        assert_eq!(code, 0, "{out}");
        let mut other = target::records(repo.path()).unwrap().remove(0);
        other.issue_number = 43;
        target::save(repo.path(), other.clone(), Some(42)).unwrap();
        let (code, out) = run(&mut env, 9);
        assert_eq!(code, 2, "{out}");
        assert!(out.contains("recorded for Issue #43"), "{out}");
        assert_eq!(target::records(repo.path()).unwrap(), [other]);
        assert!(env.pr_edit_call_log.is_empty() && env.pr_ready_call_log.is_empty());
    }

    /// The owner that edits such a pull request hears what the review needs.
    #[test]
    fn an_edit_of_another_branch_names_the_missing_step() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, SESSION);
        let repo = tempfile::tempdir().unwrap();
        let mut env = owner(repo.path());
        let mut edit = |number| {
            let command = PrCommand::EditBody {
                number,
                base: None,
                title: Some("fix: readable".into()),
                body: None,
                add_labels: Vec::new(),
            };
            let mut out = String::new();
            let code = super::super::run(&mut env, command, &mut out).unwrap();
            assert_eq!(code, 0, "{out}");
            out
        };
        assert!(edit(9).contains(RECORD_OPERATION));
    }
}
