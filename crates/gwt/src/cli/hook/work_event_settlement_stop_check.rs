//! Stop gate for an open Work Event Settlement obligation (SPEC-2359 W-22).

use std::path::Path;

use super::{envelope::stop_hook_active_from, HookOutput};
use crate::cli::verification_record::{load_work_event_settlement, require_work_event_settlement};

/// Block Stop while the current Session's explicit terminal Work update has
/// not reached its configured upstream. The gate never commits or pushes on
/// the agent's behalf; it only re-probes and clears the trusted obligation
/// after live remote readback succeeds.
pub fn handle_with_input(
    worktree: &Path,
    input: &str,
    current_session: Option<&str>,
) -> HookOutput {
    if stop_hook_active_from(input) {
        return HookOutput::Silent;
    }
    let Some(current_session) = current_session.map(str::trim).filter(|id| !id.is_empty()) else {
        // A non-gwt-launched agent has no satisfiable Session binding.
        return HookOutput::Silent;
    };
    let worktree = gwt_core::paths::resolve_current_worktree_root(worktree);
    let record = match load_work_event_settlement(&worktree) {
        Ok(Some(record)) => record,
        Ok(None) => return HookOutput::Silent,
        Err(error) => {
            return HookOutput::stop_block(format!(
                "Work Event Settlement state is unreadable and cannot safely release Stop: {error}. Use the canonical terminal Work update to recreate the trusted obligation; do not edit the trusted state file directly."
            ));
        }
    };
    if record.session_id != current_session || !record.obligation_open {
        return HookOutput::Silent;
    }

    match require_work_event_settlement(&worktree, current_session, "Stop") {
        Ok(_) => HookOutput::Silent,
        Err(error) => HookOutput::stop_block(format!(
            "Work Event Settlement is still open for `.gwt/work/events.jsonl`: {error}\n\
             The final Work update is already recorded; do not run `workspace.update` again because of a stale reminder.\n\
             Commit the event log with the normal task changes. Only when it is the sole remaining bookkeeping change, use a Conventional Commit such as `chore(work): record final Work state`.\n\
             Push the configured upstream and confirm its live ref contains the exact commit, then run fresh verification before PR mutation or execution/build completion.\n\
             Do not commit or push automatically; these delivery actions require the user's authorized workflow."
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::hook::HookOutput;
    use crate::cli::test_support::{ScopedEnvVar, WorkEventSettlementGitFixture};
    use crate::cli::verification_record::{
        load_work_event_settlement, open_work_event_settlement_obligation,
        WorkEventSettlementStatus,
    };

    #[test]
    fn stop_blocks_dirty_and_commit_only_work_events_until_live_push_readback() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = WorkEventSettlementGitFixture::new();
        let _home = ScopedEnvVar::set("HOME", fixture.root());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", fixture.root());
        fixture.append_event("terminal-update");
        open_work_event_settlement_obligation(&fixture.repo, "session-a")
            .expect("open settlement obligation");

        let dirty = handle_with_input(&fixture.repo, "{}", Some("session-a"));
        let HookOutput::StopBlock { reason } = dirty else {
            panic!("dirty Work event must block Stop, got {dirty:?}");
        };
        assert!(reason.contains(".gwt/work/events.jsonl"), "{reason}");
        assert!(
            reason.contains("Do not commit or push automatically"),
            "{reason}"
        );
        assert!(reason.contains("chore(work):"), "{reason}");

        fixture.commit_events();
        let commit_only = handle_with_input(&fixture.repo, "{}", Some("session-a"));
        let HookOutput::StopBlock { reason } = commit_only else {
            panic!("commit-only Work event must block Stop, got {commit_only:?}");
        };
        assert!(reason.contains("configured upstream"), "{reason}");
        assert!(reason.contains("push"), "{reason}");

        fixture.push();
        assert_eq!(
            handle_with_input(&fixture.repo, "{}", Some("session-a")),
            HookOutput::Silent
        );
        let settled = load_work_event_settlement(&fixture.repo)
            .expect("load settlement")
            .expect("settlement record");
        assert_eq!(settled.status, WorkEventSettlementStatus::Settled);
        assert!(!settled.obligation_open);
    }

    #[test]
    fn stop_ignores_other_sessions_and_forced_continuation_cycle() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = WorkEventSettlementGitFixture::new();
        let _home = ScopedEnvVar::set("HOME", fixture.root());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", fixture.root());
        fixture.append_event("terminal-update");
        open_work_event_settlement_obligation(&fixture.repo, "session-a")
            .expect("open settlement obligation");

        assert_eq!(
            handle_with_input(&fixture.repo, "{}", Some("session-b")),
            HookOutput::Silent
        );
        assert_eq!(
            handle_with_input(
                &fixture.repo,
                r#"{"stop_hook_active":true}"#,
                Some("session-a")
            ),
            HookOutput::Silent
        );
        assert_eq!(
            handle_with_input(&fixture.repo, "{}", None),
            HookOutput::Silent
        );
    }

    #[test]
    fn stop_does_not_arm_an_obligation_that_no_terminal_update_opened() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = WorkEventSettlementGitFixture::new();
        let _home = ScopedEnvVar::set("HOME", fixture.root());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", fixture.root());

        assert_eq!(
            handle_with_input(&fixture.repo, "{}", Some("session-a")),
            HookOutput::Silent
        );
        assert!(
            load_work_event_settlement(&fixture.repo)
                .expect("load settlement")
                .is_none(),
            "Stop must not create settlement state without a terminal Work update"
        );
    }
}
