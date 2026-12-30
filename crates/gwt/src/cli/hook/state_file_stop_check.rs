//! Generic Stop-block decision for skills backed by a
//! `.gwt/skill-state/<skill>.json` file (SPEC-3248 hooks v2 P2).
//!
//! `gwt-plan-spec`, `gwt-execute`, and `gwt-register-issue` all share the
//! same Stop-block semantics: while the skill state is `active: true` for the
//! current agent session, block Stop so the skill keeps running; honour
//! `stop_hook_active: true` to cap forced continuation at one per cycle
//! (FR-014o); warn and fail open on any I/O or JSON error (FR-014u); and stay silent
//! when the recorded `session_id` differs from the current session (FR-014t),
//! unless both belong to the same CLI conversation. A record that names no
//! caller holds nobody.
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
    if !StopCaller::new(input, current_session_id)
        .started(Some(&state.session_id), state.conversation_id.as_deref())
    {
        return HookOutput::Silent;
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

/// Who stops: the gwt session around the CLI, and the CLI's own conversation.
pub(crate) struct StopCaller<'a> {
    session: Option<&'a str>,
    conversation: Option<String>,
}

impl<'a> StopCaller<'a> {
    pub(crate) fn new(input: &str, session: Option<&'a str>) -> Self {
        Self {
            session: session.map(str::trim).filter(|id| !id.is_empty()),
            conversation: super::identity::RawHookEvent::read_from_str(input)
                .ok()
                .flatten()
                .and_then(|event| {
                    event
                        .session_id()
                        .filter(|id| !id.is_codex_placeholder())
                        .map(|id| id.as_str().to_owned())
                }),
        }
    }

    /// Whether what was recorded under these IDs was started by the caller
    /// (hook-registration-ownership FR-052). The conversation ID alone decides,
    /// also where no gwt session or process proof exists; a record that names
    /// neither belongs to nobody and holds nobody.
    pub(crate) fn started(&self, session: Option<&str>, conversation: Option<&str>) -> bool {
        let session = session.map(str::trim).filter(|id| !id.is_empty());
        if session.is_some() && session == self.session {
            return true;
        }
        let Some(mine) = self.conversation.as_deref() else {
            return false;
        };
        conversation.is_some_and(|id| id.trim() == mine)
            || session.is_some_and(|id| conversation_of(id).as_deref() == Some(mine))
    }
}

/// The CLI conversation gwt recorded for one of its sessions.
fn conversation_of(session_id: &str) -> Option<String> {
    gwt_agent::validate_session_id_path_component(session_id).ok()?;
    gwt_agent::Session::load(
        &gwt_core::paths::gwt_sessions_dir().join(format!("{session_id}.toml")),
    )
    .ok()?
    .exact_resume_session_id()
    .map(str::to_owned)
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
            conversation_id: None,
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

    // hook-registration-ownership AC-034/AC-035: a conversation started by hand
    // has no gwt session, and its own ID is all there is.
    #[test]
    fn a_conversation_started_by_hand_is_held_by_what_it_started_only() {
        let dir = tempfile::tempdir().unwrap();
        let stop = |input: &str| decide(dir.path(), input, None, "plan-spec", "gwt-plan-spec");
        let mut state = active_state("", "p");
        state.conversation_id = Some("talk-1".to_string());
        save(dir.path(), "plan-spec", &state).unwrap();
        assert!(matches!(
            stop(r#"{"session_id":"talk-1"}"#),
            HookOutput::StopBlock { .. }
        ));
        assert_eq!(stop(r#"{"session_id":"talk-2"}"#), HookOutput::Silent);
        assert_eq!(stop("{}"), HookOutput::Silent);

        state.conversation_id = None;
        save(dir.path(), "plan-spec", &state).unwrap();
        assert_eq!(
            stop(r#"{"session_id":"talk-1"}"#),
            HookOutput::Silent,
            "a record without an ID is nobody's"
        );
    }
}
