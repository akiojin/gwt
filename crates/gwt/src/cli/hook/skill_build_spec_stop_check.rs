//! `gwtd hook skill-build-spec-stop-check` — Stop-block handler for the
//! `gwt-execute` skill (SPEC-1935 Phase 10, FR-014r).
//!
//! Uses the shared state-file gate for `stop_hook_active`, session isolation,
//! and fail-open policy. A stranded Blocked build whose abort is unreachable
//! releases this gate with a durable diagnostic, retaining its active marker.
//! Completed executions retain failed build bookkeeping as a nonblocking warning.

use std::{
    io::{self, Read},
    path::Path,
};

use gwt_agent::GWT_SESSION_ID_ENV;

use super::{HookError, HookOutput};

pub const SKILL_NAME: &str = "build-spec";
pub const SKILL_DISPLAY: &str = "gwt-execute";

pub fn handle() -> Result<HookOutput, HookError> {
    let mut input = String::new();
    io::stdin().read_to_string(&mut input)?;
    let cwd = std::env::current_dir()?;
    let current_session = gwt_core::env::var(GWT_SESSION_ID_ENV).ok();
    Ok(handle_with_input(&cwd, &input, current_session.as_deref()))
}

pub fn handle_with_input(
    worktree: &Path,
    input: &str,
    current_session_id: Option<&str>,
) -> HookOutput {
    let output = super::state_file_stop_check::decide(
        worktree,
        input,
        current_session_id,
        SKILL_NAME,
        SKILL_DISPLAY,
    );
    if matches!(output, HookOutput::StopBlock { .. }) {
        let waiting = gwt_core::skill_state::load(worktree, SKILL_NAME)
            .ok()
            .flatten()
            .is_some_and(|state| {
                state.owner_spec.is_some()
                    && current_session_id == Some(state.session_id.as_str())
                    && super::execution_control_stop_check::active_monitor_wait(
                        worktree,
                        current_session_id,
                        state.owner_spec,
                    )
            });
        if waiting {
            return HookOutput::Silent;
        }
        if let Some(released) = release_terminal_build(worktree, current_session_id) {
            return released;
        }
    }
    output
}

/// Preserve an exact terminal execution's stranded compatibility build marker.
/// Releasing this gate neither rewrites bookkeeping nor terminalizes Work.
fn release_terminal_build(worktree: &Path, current_session_id: Option<&str>) -> Option<HookOutput> {
    use crate::cli::{
        execution_state::{self, ExecutionControlStatus},
        governance::RecoveryProbeState,
    };

    let session = current_session_id.filter(|session| !session.trim().is_empty())?;
    let Ok(Some(state)) = gwt_core::skill_state::load(worktree, SKILL_NAME) else {
        return None;
    };
    let resolved = gwt_core::paths::resolve_current_worktree_root(worktree);
    let Ok(Some(record)) = execution_state::load(&resolved) else {
        return None;
    };
    // The recovery probe describes the Blocked-only abort path. In Active
    // executions it also returns unavailable/retryable:false (blocked_build_abort_recovery_not_applicable),
    // which must never exempt an ordinary unfinished build from Stop.
    if !state.active
        || state.session_id != session
        || record.primary_session_id != session
        || state.owner_spec != Some(record.owner_number)
        || !execution_state::integrity_ok(&record)
    {
        return None;
    }
    if record.status == ExecutionControlStatus::Completed {
        return Some(HookOutput::system_message(
            "Warning: completed execution retains active build bookkeeping. Stop is not blocked by this cleanup failure.",
        ));
    }
    if record.status != ExecutionControlStatus::Blocked {
        return None;
    }
    let diagnosis = execution_state::diagnose(&resolved, Some(session));
    let probe = diagnosis.recovery_probes.iter().find(|probe| {
        probe.operation == "build.abort"
            && probe.state == RecoveryProbeState::Unavailable
            && probe.governance.retryable == Some(false)
    })?;
    super::diagnostics::record_stop_gate_decision(
        &resolved,
        serde_json::json!({
            "message": "Build Stop gate released with lifecycle still active: build.abort is unavailable and non-retryable",
            "gate": "skill-build-spec-stop-check",
            "issue": 4623,
            "session_id": session,
            "owner_number": record.owner_number,
            "owner_kind": record.owner_kind.as_str(),
            "build_active": state.active,
            "build_started_at": state.started_at,
            "phase": state.phase,
            "execution_status": record.status,
            "execution_generation": diagnosis.generation_id,
            "abort_probe": probe,
        }),
    );
    Some(HookOutput::Silent)
}

#[cfg(test)]
mod tests {
    use super::*;

    use gwt_core::skill_state::{save, SkillState};

    fn active_state(session: &str, phase: &str) -> SkillState {
        SkillState {
            conversation_id: None,
            start_evidence: None,
            active: true,
            owner_spec: Some(1935),
            started_at: "2026-04-21T09:00:00Z".parse().unwrap(),
            phase: Some(phase.to_string()),
            session_id: session.to_string(),
        }
    }

    fn assert_block_with(output: HookOutput, contains: &[&str]) {
        match output {
            HookOutput::StopBlock { reason } => {
                for needle in contains {
                    assert!(
                        reason.contains(needle),
                        "reason {reason:?} missing {needle:?}"
                    );
                }
            }
            other => panic!("expected StopBlock, got {other:?}"),
        }
    }

    #[test]
    fn blocks_when_build_state_active_and_includes_phase_in_reason() {
        let dir = tempfile::tempdir().unwrap();
        save(
            dir.path(),
            SKILL_NAME,
            &active_state("sess-1", "red-green-refactor"),
        )
        .unwrap();
        let output = handle_with_input(dir.path(), "{}", Some("sess-1"));
        assert_block_with(
            output,
            &[
                "gwt-execute for SPEC-1935",
                "phase: red-green-refactor",
                "build.complete",
            ],
        );
    }

    #[test]
    fn active_wait_releases_stop_only_until_expired_or_invalidated() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let dir = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(dir.path());
        crate::cli::execution_state::materialize_at_launch(
            dir.path(),
            crate::cli::execution_state::ExecutionOwnerKind::Issue,
            1935,
            "sess-1",
            "$gwt-execute",
            false,
        )
        .unwrap();
        save(dir.path(), SKILL_NAME, &active_state("sess-1", "verify")).unwrap();
        let mut monitor = crate::IssueMonitorState::new(crate::IssueMonitorConfig::default());
        monitor.complete_active_launch(1935, "tab::sess-1");
        let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
        monitor.declare_autonomous_wait(1935, "verification deferred", "capacity returns", &now);
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(dir.path());
        let mut prefs = monitor.prefs();
        crate::save_issue_monitor_prefs(&prefs_path, &prefs).unwrap();
        assert_eq!(
            handle_with_input(dir.path(), "{}", Some("sess-1")),
            HookOutput::Silent
        );

        // An ambiguous live authority must not fall back to the valid prefs.
        let scope = gwt_core::daemon::RuntimeScope::from_project_root(
            dir.path(),
            gwt_core::daemon::RuntimeTarget::Host,
        )
        .unwrap();
        let endpoint_path = scope.endpoint_path(&gwt_core::paths::gwt_home());
        std::fs::create_dir_all(endpoint_path.parent().unwrap()).unwrap();
        std::fs::write(&endpoint_path, b"{\"pid\":").unwrap();
        assert_block_with(
            handle_with_input(dir.path(), "{}", Some("sess-1")),
            &["still active"],
        );
        if endpoint_path.exists() {
            std::fs::remove_file(endpoint_path).unwrap();
        }

        // A declaration from a different owner cannot release this build.
        let state = active_state("sess-1", "verify");
        save(
            dir.path(),
            SKILL_NAME,
            &gwt_core::skill_state::SkillState {
                owner_spec: Some(42),
                ..state
            },
        )
        .unwrap();
        assert_block_with(
            handle_with_input(dir.path(), "{}", Some("sess-1")),
            &["still active"],
        );
        save(dir.path(), SKILL_NAME, &active_state("sess-1", "verify")).unwrap();

        let wait = prefs
            .autonomous_records
            .iter_mut()
            .find(|record| record.issue_number == 1935)
            .unwrap()
            .wait
            .as_mut()
            .unwrap();
        wait.since =
            (gwt_core::timestamp::UtcTimestamp::now() - time::Duration::hours(3)).to_rfc3339();
        crate::save_issue_monitor_prefs(&prefs_path, &prefs).unwrap();
        assert_block_with(
            handle_with_input(dir.path(), "{}", Some("sess-1")),
            &["still active"],
        );

        monitor.invalidate_autonomous_wait(1935, "pm", "capacity returned", &now);
        crate::save_issue_monitor_prefs(&prefs_path, &monitor.prefs()).unwrap();
        assert_block_with(
            handle_with_input(dir.path(), "{}", Some("sess-1")),
            &["still active"],
        );
        assert!(
            gwt_core::skill_state::load(dir.path(), SKILL_NAME)
                .unwrap()
                .unwrap()
                .active
        );
        assert_eq!(
            crate::cli::execution_state::load(dir.path())
                .unwrap()
                .unwrap()
                .status,
            crate::cli::execution_state::ExecutionControlStatus::Active
        );
    }

    #[test]
    fn silent_when_state_file_absent_even_with_active_session() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            handle_with_input(dir.path(), "{}", Some("sess-1")),
            HookOutput::Silent,
        );
    }

    #[test]
    fn silent_when_session_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        save(
            dir.path(),
            SKILL_NAME,
            &active_state("sess-other", "verify"),
        )
        .unwrap();
        assert_eq!(
            handle_with_input(dir.path(), "{}", Some("sess-1")),
            HookOutput::Silent,
        );
    }

    #[test]
    fn silent_when_stop_hook_active_is_true() {
        let dir = tempfile::tempdir().unwrap();
        save(dir.path(), SKILL_NAME, &active_state("sess-1", "red")).unwrap();
        assert_eq!(
            handle_with_input(dir.path(), r#"{"stop_hook_active":true}"#, Some("sess-1")),
            HookOutput::Silent,
        );
    }

    #[test]
    fn active_build_state_gates_uniformly_after_lane_removal() {
        // SPEC #3245 FR-007: the former intake-lane exemption is gone — an
        // active build-spec state blocks Stop in every worktree the same way.
        let dir = tempfile::tempdir().unwrap();
        save(dir.path(), SKILL_NAME, &active_state("sess-1", "red")).unwrap();

        assert!(
            matches!(
                handle_with_input(dir.path(), "{}", Some("sess-1")),
                HookOutput::StopBlock { .. }
            ),
            "the build-spec gate fires uniformly after the lane removal"
        );
    }

    #[test]
    fn completed_execution_only_releases_its_own_build_bookkeeping() {
        use crate::cli::execution_state::{self, ExecutionControlStatus};

        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let dir = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(dir.path());
        let mut record: execution_state::ExecutionControlRecord =
            serde_json::from_value(serde_json::json!({
                "owner_kind": "spec", "owner_number": 1935, "primary_session_id": "sess-1",
                "entrypoint": "$gwt-execute", "status": "active", "launched_at": gwt_core::timestamp::UtcTimestamp::now(),
            }))
            .unwrap();
        execution_state::save(dir.path(), &record).unwrap();
        save(dir.path(), SKILL_NAME, &active_state("sess-1", "pr")).unwrap();
        assert_block_with(
            handle_with_input(dir.path(), "{}", Some("sess-1")),
            &["still active"],
        );

        record.status = ExecutionControlStatus::Completed;
        execution_state::save(dir.path(), &record).unwrap();
        let before =
            std::fs::read(gwt_core::skill_state::state_path(dir.path(), SKILL_NAME)).unwrap();
        let output = handle_with_input(dir.path(), "{}", Some("sess-1"));
        assert!(
            matches!(output, HookOutput::SystemMessage(ref message) if message.contains("completed execution")),
            "{output:?}"
        );
        assert_eq!(
            std::fs::read(gwt_core::skill_state::state_path(dir.path(), SKILL_NAME)).unwrap(),
            before
        );

        record.primary_session_id = "foreign".to_string();
        execution_state::save(dir.path(), &record).unwrap();
        assert_block_with(
            handle_with_input(dir.path(), "{}", Some("sess-1")),
            &["still active"],
        );
        record.primary_session_id = "sess-1".to_string();
        record.owner_number = 42;
        execution_state::save(dir.path(), &record).unwrap();
        assert_block_with(
            handle_with_input(dir.path(), "{}", Some("sess-1")),
            &["still active"],
        );
        record.owner_number = 1935;
        execution_state::save(dir.path(), &record).unwrap();
        let mut tampered = execution_state::load(dir.path()).unwrap().unwrap();
        tampered.content_hash = "tampered".to_string();
        let path = crate::cli::trusted_store::trusted_dir_for_worktree(dir.path())
            .unwrap()
            .join("execution-control.json");
        std::fs::write(path, serde_json::to_vec(&tampered).unwrap()).unwrap();
        assert_block_with(
            handle_with_input(dir.path(), "{}", Some("sess-1")),
            &["still active"],
        );
    }
}
