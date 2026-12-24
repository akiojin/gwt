//! Generic Stop-block decision for skills backed by a
//! `.gwt/skill-state/<skill>.json` file (SPEC-3248 hooks v2 P2).
//!
//! `gwt-plan-spec`, `gwt-execute`, and `gwt-register-issue` all share the
//! same Stop-block semantics: while the skill state is `active: true` for the
//! current agent session, block Stop so the skill keeps running; honour
//! `stop_hook_active: true` to cap forced continuation at one per cycle
//! (FR-014o); warn and fail open on any I/O or JSON error (FR-014u); and stay silent
//! when the recorded `session_id` differs from the current session (FR-014t),
//! unless both belong to the same CLI conversation.
//!
//! Before P2 this body lived inside `skill_plan_spec_stop_check` and the other
//! two handlers reached into it, so they stayed in lock-step by accident rather
//! than design. This module makes the shared decision a first-class, per-skill
//! parameterized function; each `skill_*_stop_check` handler is now a thin
//! wrapper that supplies only its skill name / display / action prefix.

use std::path::Path;

use gwt_core::skill_state;

use super::{envelope::stop_hook_active_from, HookOutput};

/// Shared Stop-block decision for a skill-state-backed skill.
pub(crate) fn decide(
    worktree: &Path,
    input: &str,
    current_session_id: Option<&str>,
    skill_name: &str,
    skill_display: &str,
) -> HookOutput {
    if stop_hook_active_from(input) {
        return HookOutput::Silent;
    }
    let state = match skill_state::load(worktree, skill_name) {
        Ok(Some(state)) => state,
        Ok(None) => return HookOutput::Silent,
        Err(error) => {
            tracing::warn!(%error, skill_name, "skill state is unreadable");
            return HookOutput::system_message(format!(
                "Warning: {skill_display} skill state is unreadable ({error}). Stop is not blocked by this infrastructure failure."
            ));
        }
    };
    if !state.active {
        return HookOutput::Silent;
    }
    if current_session_id != Some(state.session_id.as_str()) {
        let same = same_conversation(input, &state.session_id);
        if same == Some(false) || (same.is_none() && current_session_id.is_some()) {
            return HookOutput::Silent;
        }
    }

    let phase_clause = state
        .phase
        .as_deref()
        .map(|p| format!(" (phase: {p})"))
        .unwrap_or_default();
    let spec_clause = state
        .owner_spec
        .map(|n| format!("SPEC-{n}"))
        .unwrap_or_else(|| "the current owner".to_string());
    let action_prefix = action_prefix_for(skill_name);

    HookOutput::stop_block(format!(
        "{skill_display} for {spec_clause} is still active{phase_clause}.\n\
         Continue the {skill_display} workflow, or run JSON operation `{action_prefix}.complete` with `params.spec:<n>` when the artifacts are ready, \
         or JSON operation `{action_prefix}.abort` with `params.spec:<n>` and `params.reason` to abandon.",
    ))
}

/// Whether the CLI conversation that stops is the one that started the skill.
/// The conversation ID alone decides, also where no process proof exists.
/// `None` when either side doesn't name its conversation.
fn same_conversation(input: &str, skill_session_id: &str) -> Option<bool> {
    let sent = super::identity::RawHookEvent::read_from_str(input)
        .ok()??
        .session_id()
        .filter(|id| !id.is_codex_placeholder())?;
    gwt_agent::validate_session_id_path_component(skill_session_id).ok()?;
    let session = gwt_agent::Session::load(
        &gwt_core::paths::gwt_sessions_dir().join(format!("{skill_session_id}.toml")),
    )
    .ok()?;
    Some(session.exact_resume_session_id()? == sent.as_str())
}

/// Map a skill name to its `gwtd` JSON operation prefix (`<prefix>.complete` /
/// `<prefix>.abort`).
fn action_prefix_for(skill_name: &str) -> &'static str {
    match skill_name {
        "plan-spec" => "plan",
        "build-spec" => "build",
        "register-spec" => "register",
        _ => "<skill>",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_core::skill_state::{save, SkillState};

    fn active_state(session: &str, phase: &str) -> SkillState {
        SkillState {
            start_evidence: None,
            active: true,
            owner_spec: Some(3248),
            started_at: "2026-07-05T09:00:00Z".parse().unwrap(),
            phase: Some(phase.to_string()),
            session_id: session.to_string(),
        }
    }

    #[test]
    fn decide_is_generic_across_skills_with_correct_action_prefix() {
        for (skill, display, prefix) in [
            ("plan-spec", "gwt-plan-spec", "plan.complete"),
            ("build-spec", "gwt-execute", "build.complete"),
            ("register-spec", "gwt-register-issue", "register.complete"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            save(dir.path(), skill, &active_state("sess-1", "phase-x")).unwrap();
            let HookOutput::StopBlock { reason } =
                decide(dir.path(), "{}", Some("sess-1"), skill, display)
            else {
                panic!("expected StopBlock for {skill}");
            };
            assert!(reason.contains(display), "{reason}");
            assert!(
                reason.contains(prefix),
                "{skill} must use {prefix}: {reason}"
            );
        }
    }

    #[test]
    fn decide_honours_stop_hook_active_session_isolation_and_fail_open() {
        let dir = tempfile::tempdir().unwrap();
        // Fail-open: no state file → Silent.
        assert_eq!(
            decide(
                dir.path(),
                "{}",
                Some("sess-1"),
                "plan-spec",
                "gwt-plan-spec"
            ),
            HookOutput::Silent
        );
        save(dir.path(), "plan-spec", &active_state("sess-1", "p")).unwrap();
        // stop_hook_active → Silent.
        assert_eq!(
            decide(
                dir.path(),
                r#"{"stop_hook_active":true}"#,
                Some("sess-1"),
                "plan-spec",
                "gwt-plan-spec"
            ),
            HookOutput::Silent
        );
        // Session mismatch → Silent.
        assert_eq!(
            decide(
                dir.path(),
                "{}",
                Some("other"),
                "plan-spec",
                "gwt-plan-spec"
            ),
            HookOutput::Silent
        );
    }

    // Ruling 37: the conversation ID alone decides, with or without a gwt
    // session around the CLI that stops.
    #[test]
    fn decide_follows_the_conversation_that_started_the_skill() {
        let home = tempfile::tempdir().unwrap();
        let _home_guard = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let sessions = gwt_core::paths::gwt_sessions_dir();
        std::fs::create_dir_all(&sessions).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut session =
            gwt_agent::Session::new(dir.path(), "work", gwt_agent::AgentId::ClaudeCode);
        session.agent_session_id = Some("talk-1".to_string());
        session.save(&sessions).unwrap();
        save(dir.path(), "plan-spec", &active_state(&session.id, "p")).unwrap();
        let stop = |conversation: &str, current: Option<&str>| {
            decide(
                dir.path(),
                &serde_json::json!({ "session_id": conversation }).to_string(),
                current,
                "plan-spec",
                "gwt-plan-spec",
            )
        };
        for current in [None, Some("other"), Some(session.id.as_str())] {
            assert!(
                matches!(stop("talk-1", current), HookOutput::StopBlock { .. }),
                "{current:?}"
            );
        }
        assert_eq!(stop("talk-2", None), HookOutput::Silent);
        assert_eq!(stop("talk-2", Some("other")), HookOutput::Silent);
        assert!(matches!(
            stop("talk-2", Some(session.id.as_str())),
            HookOutput::StopBlock { .. }
        ));
    }
}
