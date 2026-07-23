//! `build.*` JSON lifecycle operations.
//!
//! Exit CLI for the `gwt-build-spec` skill (SPEC-1935 FR-014r). Writes
//! `.gwt/skill-state/build-spec.json` via [`gwt_core::skill_state`].

use gwt_github::SpecOpsError;

use super::skill_state_runtime;
use crate::cli::{CliEnv, SkillStateAction};

pub const SKILL_NAME: &str = "build-spec";
pub const SKILL_DISPLAY: &str = "gwt-build-spec";
pub const VERB: &str = "build";

pub(super) fn run<E: CliEnv>(
    env: &mut E,
    action: SkillStateAction,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    // SPEC-3248 P8a: a successful build completion also settles the launch's
    // Execution Control Record (best-effort — the build-spec skill flow must
    // not require a second explicit `execution.complete`). Guarded strictly:
    // the settlement fires only when this `build.complete` actually finalized
    // an ACTIVE build state for the same spec — a vacuous "nothing to
    // finalize" exit 0 must not settle the execution — and only when the
    // record names the same owner. Aborting a build never settles.
    let completed_spec = match &action {
        SkillStateAction::Complete { spec } => {
            let worktree = gwt_core::paths::resolve_current_worktree_root(env.repo_path());
            let had_active_matching_state = gwt_core::skill_state::load(&worktree, SKILL_NAME)
                .ok()
                .flatten()
                .is_some_and(|state| {
                    state.active && (state.owner_spec.is_none() || state.owner_spec == Some(*spec))
                });
            had_active_matching_state.then_some(*spec)
        }
        _ => None,
    };
    if completed_spec.is_some() {
        let session_id = std::env::var(gwt_agent::GWT_SESSION_ID_ENV)
            .unwrap_or_default()
            .trim()
            .to_string();
        let worktree = gwt_core::paths::resolve_current_worktree_root(env.repo_path());
        if let Err(error) = crate::cli::verification_record::require_work_event_settlement(
            &worktree,
            &session_id,
            "build.complete",
        ) {
            out.push_str(&format!("{VERB}: completion refused — {error}\n"));
            return Ok(2);
        }
    }
    if let Err(error) = record_current_work_terminal_before_finalize(env, &action) {
        out.push_str(&format!("{VERB}: Work lifecycle update failed: {error}\n"));
        return Ok(1);
    }
    let code = skill_state_runtime::run(env, action, SKILL_NAME, SKILL_DISPLAY, VERB, out)?;
    if code == 0 {
        if let Some(spec) = completed_spec {
            if let Some(session_id) = std::env::var(gwt_agent::GWT_SESSION_ID_ENV)
                .ok()
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
            {
                let worktree = gwt_core::paths::resolve_current_worktree_root(env.repo_path());
                // SPEC-3248 P8b (T-111): the execution settlement piggybacked
                // on build.complete also requires fresh verification
                // evidence; a build completion without it finalizes the
                // skill state but leaves the execution active so the Stop
                // gate keeps the session working toward real evidence.
                let has_matching_active_record = crate::cli::execution_state::load(&worktree)
                    .ok()
                    .flatten()
                    .is_some_and(|record| {
                        record.status == crate::cli::execution_state::ExecutionControlStatus::Active
                            && record.primary_session_id == session_id
                            && record.owner_number == spec
                    });
                if has_matching_active_record {
                    let status = crate::cli::verification_record::evaluate_evidence(
                        &worktree,
                        &session_id,
                        Some(spec),
                    );
                    if status == crate::cli::verification_record::EvidenceStatus::Fresh {
                        crate::cli::execution_state::settle_completed_best_effort(
                            &worktree,
                            &session_id,
                            spec,
                        );
                    } else {
                        out.push_str(&format!(
                            "{VERB}: execution control not settled — {}\n",
                            status.describe()
                        ));
                    }
                }
            }
        }
    }
    Ok(code)
}

fn record_current_work_terminal_before_finalize<E: CliEnv>(
    env: &E,
    action: &SkillStateAction,
) -> Result<(), String> {
    let (spec, close_kind) = match action {
        SkillStateAction::Complete { spec } => (*spec, WorkTerminalKind::Done),
        SkillStateAction::Abort { spec, .. } => (*spec, WorkTerminalKind::Discarded),
        SkillStateAction::Start { .. } | SkillStateAction::Phase { .. } => return Ok(()),
    };
    let repo = env.repo_path();
    let state = gwt_core::skill_state::load(repo, SKILL_NAME).map_err(|error| error.to_string())?;
    let Some(state) = state else {
        return Ok(());
    };
    if state.owner_spec.is_some() && state.owner_spec != Some(spec) {
        return Ok(());
    }

    let session_id = std::env::var(gwt_agent::GWT_SESSION_ID_ENV)
        .unwrap_or_default()
        .trim()
        .to_string();
    if session_id.is_empty() {
        return Ok(());
    }
    if !state.active || state.session_id.trim() != session_id {
        return Ok(());
    }
    let (project_state_root, work_event_root) =
        crate::agent_project_state::agent_session_roots_or_fallback(repo, &session_id)
            .map_err(|error| error.to_string())?;
    let legacy_work_id = format!("work-session-{session_id}");

    let now = chrono::Utc::now();
    let outcome = match close_kind {
        WorkTerminalKind::Done => {
            gwt_core::workspace_projection::emit_workspace_done_event_for_session_outcome(
                &project_state_root,
                &work_event_root,
                &session_id,
                &legacy_work_id,
                now,
            )
        }
        WorkTerminalKind::Discarded => {
            gwt_core::workspace_projection::emit_workspace_discard_event_for_session_outcome(
                &project_state_root,
                &work_event_root,
                &session_id,
                &legacy_work_id,
                now,
            )
        }
    }
    .map_err(|error| error.to_string())?;
    match outcome {
        gwt_core::workspace_projection::WorkspaceTerminalEventOutcome::Emitted
        | gwt_core::workspace_projection::WorkspaceTerminalEventOutcome::AlreadyMatching
        | gwt_core::workspace_projection::WorkspaceTerminalEventOutcome::NoTarget => Ok(()),
        gwt_core::workspace_projection::WorkspaceTerminalEventOutcome::AssignedWorkMissing(
            work_id,
        ) => Err(format!(
            "assigned Work {work_id} is not materialized; retry workspace.ensure before finalizing the build"
        )),
        gwt_core::workspace_projection::WorkspaceTerminalEventOutcome::WrongTerminal => Err(
            format!(
                "assigned Work has the wrong terminal state for {}",
                close_kind.as_str()
            ),
        ),
        gwt_core::workspace_projection::WorkspaceTerminalEventOutcome::AmbiguousTerminal => Err(
            "assigned Work has ambiguous Done and Discarded terminal state".to_string(),
        ),
    }
}

#[derive(Debug, Clone, Copy)]
enum WorkTerminalKind {
    Done,
    Discarded,
}

impl WorkTerminalKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Done => "Done",
            Self::Discarded => "Discarded",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_core::test_support::ScopedEnvVar;

    fn save_covering_evidence(worktree: &std::path::Path, session_id: &str, owner: u64) {
        crate::cli::verification_record::save_plan(
            worktree,
            &crate::cli::verification_record::VerificationPlanRecord {
                session_id: session_id.to_string(),
                owner_number: Some(owner),
                commands: vec!["git --version".to_string()],
                derived: false,
                worktree_fingerprint: String::new(),
                created_at: chrono::Utc::now(),
                content_hash: String::new(),
            },
        )
        .unwrap();
        crate::cli::verification_record::run_verification(
            worktree,
            session_id,
            &["git --version".to_string()],
        )
        .unwrap();
    }

    #[test]
    fn build_complete_refuses_unsettled_work_events_before_any_terminal_mutation() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedEnvVar::set("HOME", home.path());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", home.path());
        let _session = ScopedEnvVar::set(gwt_agent::GWT_SESSION_ID_ENV, "sess-build-settlement");
        let fixture = crate::cli::test_support::WorkEventSettlementGitFixture::new();
        let mut env = crate::cli::TestEnv::new(fixture.repo.clone());
        crate::cli::execution_state::materialize_at_launch(
            &fixture.repo,
            crate::cli::execution_state::ExecutionOwnerKind::Spec,
            2359,
            "sess-build-settlement",
            "gwt-execute",
            false,
        )
        .unwrap();
        let mut out = String::new();
        assert_eq!(
            run(&mut env, SkillStateAction::Start { spec: 2359 }, &mut out).unwrap(),
            0,
            "{out}"
        );
        save_covering_evidence(&fixture.repo, "sess-build-settlement", 2359);
        fixture.append_event("terminal-update");
        crate::cli::verification_record::open_work_event_settlement_obligation(
            &fixture.repo,
            "sess-build-settlement",
        )
        .unwrap();
        let skill_path = gwt_core::skill_state::state_path(&fixture.repo, SKILL_NAME);
        let skill_before = std::fs::read(&skill_path).unwrap();
        let execution_before =
            crate::cli::trusted_store::read(&fixture.repo, "execution-control.json").unwrap();

        let mut out = String::new();
        let code = run(
            &mut env,
            SkillStateAction::Complete { spec: 2359 },
            &mut out,
        )
        .unwrap();

        assert_eq!(code, 2, "{out}");
        assert!(out.contains("Work Event Settlement"), "{out}");
        assert_eq!(std::fs::read(&skill_path).unwrap(), skill_before);
        assert!(
            gwt_core::skill_state::load(&fixture.repo, SKILL_NAME)
                .unwrap()
                .unwrap()
                .active
        );
        assert_eq!(
            crate::cli::trusted_store::read(&fixture.repo, "execution-control.json").unwrap(),
            execution_before
        );

        fixture.commit_events();
        fixture.push();
        save_covering_evidence(&fixture.repo, "sess-build-settlement", 2359);
        let mut out = String::new();
        assert_eq!(
            run(
                &mut env,
                SkillStateAction::Complete { spec: 2359 },
                &mut out
            )
            .unwrap(),
            0,
            "{out}"
        );
        assert!(
            !gwt_core::skill_state::load(&fixture.repo, SKILL_NAME)
                .unwrap()
                .unwrap()
                .active
        );
        assert_eq!(
            crate::cli::execution_state::load(&fixture.repo)
                .unwrap()
                .unwrap()
                .status,
            crate::cli::execution_state::ExecutionControlStatus::Completed
        );
    }
}
