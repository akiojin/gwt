//! T-101 (SPEC #1942) — exit code contract tests.
//!
//! Pins the mapping from hook dispatch paths to process exit codes so
//! that a future refactor of `run_hook` cannot silently flip, for
//! example, an `InvalidEvent` failure from 1 to 2 and accidentally
//! surface it as a "block" to Claude Code.
//!
//! The exit code contract (from `specs/data-model.md`):
//!
//! - Unknown hook name                 → 2
//! - `runtime-state` missing <event>   → 2
//! - `runtime-state` invalid <event>   → 1
//! - `runtime-state` env unset (no-op) → 0
//! - Block hook returning `None`       → 0 (allow)
//! - Block hook returning `Some(..)`   → 2 (block + stdout JSON)

use gwt::cli::hook::{event_dispatcher, runtime_state::RuntimeState, HookOutput};
use gwt::cli::{dispatch, TestEnv};
use gwt_agent::{AgentId, Session, GWT_SESSION_ID_ENV, GWT_SESSION_RUNTIME_PATH_ENV};
use gwt_core::skill_state::{self, SkillState};

fn argv(strs: &[&str]) -> Vec<String> {
    strs.iter().map(std::string::ToString::to_string).collect()
}

fn env_test_lock() -> &'static gwt_core::test_support::EnvLock {
    gwt_core::test_support::env_lock()
}

use gwt_core::test_support::{ScopedEnvOverride, ScopedGwtHome};

#[test]
fn unknown_hook_name_exits_two() {
    let tmp = tempfile::tempdir().unwrap();
    let mut env = TestEnv::new(tmp.path().to_path_buf());
    let code = dispatch(&mut env, &argv(&["gwt", "hook", "no-such-thing"]));
    assert_eq!(code, 2);
    let err = String::from_utf8(env.stderr).unwrap();
    assert!(
        err.contains("unknown hook 'no-such-thing'"),
        "stderr: {err}"
    );
}

#[test]
fn runtime_state_missing_event_argument_exits_two() {
    let tmp = tempfile::tempdir().unwrap();
    let mut env = TestEnv::new(tmp.path().to_path_buf());
    let code = dispatch(&mut env, &argv(&["gwt", "hook", "runtime-state"]));
    assert_eq!(code, 2);
    let err = String::from_utf8(env.stderr).unwrap();
    assert!(err.contains("missing <event>"), "stderr: {err}");
}

#[test]
fn runtime_state_invalid_event_exits_one() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // Set GWT_SESSION_RUNTIME_PATH so `handle` gets past the silent
    // no-op branch and actually calls `write_for_event`, which in turn
    // surfaces `InvalidEvent`.
    let tmp = tempfile::tempdir().unwrap();
    let runtime_path = tmp.path().join("runtime-state.json");
    let _runtime_path = ScopedEnvOverride::set(GWT_SESSION_RUNTIME_PATH_ENV, &runtime_path);

    let mut env = TestEnv::new(tmp.path().to_path_buf());
    let code = dispatch(
        &mut env,
        &argv(&["gwt", "hook", "runtime-state", "BogusEventName"]),
    );

    assert_eq!(code, 1, "InvalidEvent must map to exit code 1");
    let err = String::from_utf8(env.stderr).unwrap();
    assert!(
        err.contains("invalid hook event") || err.contains("BogusEventName"),
        "stderr should explain the invalid event, got: {err}"
    );
    assert!(
        !runtime_path.exists(),
        "InvalidEvent must not leave a partial runtime-state file"
    );
}

// The "env-unset → silent no-op → exit 0" path is covered by
// `cli_test::dispatch_hook_runtime_state_without_env_is_silent_ok`.
// We intentionally do not duplicate it here because tests in the same
// binary share the process environment and would race against
// `runtime_state_invalid_event_exits_one` (which sets
// `GWT_SESSION_RUNTIME_PATH`).

#[test]
fn block_hooks_with_empty_stdin_exit_zero() {
    // With no stdin payload, the consolidated block hook treats the call as
    // "no event to evaluate" → allow → exit 0. This pins that none
    // of them accidentally panic or return 2 on a missing payload.
    let tmp = tempfile::tempdir().unwrap();
    let mut env = TestEnv::new(tmp.path().to_path_buf());
    let code = dispatch(&mut env, &argv(&["gwt", "hook", "block-bash-policy"]));
    assert_eq!(
        code, 0,
        "block hook with empty stdin must exit 0, got {code}"
    );
}

#[test]
fn forward_hook_exits_zero() {
    let tmp = tempfile::tempdir().unwrap();
    let mut env = TestEnv::new(tmp.path().to_path_buf());
    let code = dispatch(&mut env, &argv(&["gwt", "hook", "forward"]));
    assert_eq!(code, 0, "forward stub must always allow (exit 0)");
    assert!(
        env.internal_command_call_log.is_empty(),
        "public hook dispatch must stay in-process on the hot path"
    );
}

#[test]
fn public_block_hook_preserves_block_json_contract_without_respawning() {
    let tmp = tempfile::tempdir().unwrap();
    let mut env = TestEnv::new(tmp.path().to_path_buf());
    env.stdin = serde_json::json!({
        "tool_name": "Bash",
        "tool_input": {
            "command": "gh issue edit 123 --title updated"
        }
    })
    .to_string();

    let code = dispatch(&mut env, &argv(&["gwt", "hook", "block-bash-policy"]));

    assert_eq!(code, 2, "blocked hook must still exit 2");
    assert!(
        env.internal_command_call_log.is_empty(),
        "public hook dispatch must not spawn hidden daemon-hook for every hook"
    );

    let stdout = String::from_utf8(env.stdout).unwrap();
    assert!(
        stdout.contains("\"hookSpecificOutput\""),
        "stdout must emit hookSpecificOutput wrapper, got: {stdout}"
    );
    assert!(
        stdout.contains("\"hookEventName\":\"PreToolUse\""),
        "stdout must declare PreToolUse event, got: {stdout}"
    );
    assert!(
        stdout.contains("\"permissionDecision\":\"deny\""),
        "stdout must deny the tool, got: {stdout}"
    );
    assert!(
        stdout.contains("Direct GitHub workflow mutations are not allowed"),
        "short summary must remain in the visible reason: {stdout}"
    );
    assert!(
        stdout.contains("issue.edit"),
        "canonical gwt JSON operation alternative must be present in the visible reason: {stdout}"
    );
    assert!(
        !stdout.contains("\"decision\":\"block\""),
        "legacy decision:block output must not be emitted, got: {stdout}"
    );
    assert!(
        !stdout.contains("\"stopReason\""),
        "legacy stopReason output must not be emitted, got: {stdout}"
    );
}

#[test]
fn event_dispatcher_preserves_pre_tool_use_block_json_contract() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _runtime_path = ScopedEnvOverride::unset("GWT_SESSION_RUNTIME_PATH");
    let _session_id = ScopedEnvOverride::unset(GWT_SESSION_ID_ENV);
    let tmp = tempfile::tempdir().unwrap();
    let mut env = TestEnv::new(tmp.path().to_path_buf());
    env.stdin = serde_json::json!({
        "tool_name": "Bash",
        "tool_input": {
            "command": "gh issue edit 123 --title updated"
        }
    })
    .to_string();

    let code = dispatch(
        &mut env,
        &argv(&["gwt", "__internal", "daemon-hook", "event", "PreToolUse"]),
    );

    assert_eq!(code, 2, "blocked PreToolUse event must exit 2");
    let stdout = String::from_utf8(env.stdout).unwrap();
    assert!(
        stdout.contains("\"hookSpecificOutput\""),
        "stdout must emit hookSpecificOutput wrapper, got: {stdout}"
    );
    assert!(
        stdout.contains("\"hookEventName\":\"PreToolUse\""),
        "stdout must declare PreToolUse event, got: {stdout}"
    );
    assert!(
        stdout.contains("\"permissionDecision\":\"deny\""),
        "stdout must deny the tool, got: {stdout}"
    );
    assert!(
        stdout.lines().count() == 1,
        "event dispatcher must emit exactly one JSON line, got: {stdout}"
    );
    let stderr = String::from_utf8(env.stderr).unwrap();
    assert!(!stderr.contains("parked in NeedsHuman"), "{stderr}");
    assert!(
        !stderr.contains("Stop working on this Issue now"),
        "{stderr}"
    );
    // AC-3: a denial the agent can clear itself must say so, otherwise the
    // agent reads the bare gate reason as a park and stops (Issue #4488).
    let visible = stderr
        .lines()
        .next()
        .expect("gate reason")
        .chars()
        .take(256)
        .collect::<String>();
    assert!(visible.contains("does not park the Issue"), "{visible}");
}

/// Issue #3716: Grok treats exit 2 as a gate denial but reads the visible
/// reason from stderr rather than Claude's hookSpecificOutput envelope.
#[test]
fn grok_question_denial_exposes_the_handoff_reason_on_stderr() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().expect("home");
    let worktree = home.path().join("repo");
    std::fs::create_dir_all(&worktree).expect("create worktree");
    let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
    let _runtime_path = ScopedEnvOverride::unset(GWT_SESSION_RUNTIME_PATH_ENV);
    let _forward_url = ScopedEnvOverride::unset(gwt_agent::GWT_HOOK_FORWARD_URL_ENV);
    let _forward_token = ScopedEnvOverride::unset(gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV);
    let _autonomous =
        ScopedEnvOverride::set(gwt::autonomous_handoff::GWT_AUTONOMOUS_EXECUTION_ENV, "1");
    let _issue = ScopedEnvOverride::set(gwt::autonomous_handoff::GWT_AUTONOMOUS_ISSUE_ENV, "3716");
    let mut session = Session::new(&worktree, "work/issue-3716", AgentId::GrokBuild);
    session.id = "grok-question-session".to_string();
    session.linked_issue_number = Some(3716);
    session
        .save(&gwt_core::paths::gwt_sessions_dir())
        .expect("save Grok Session");
    let _session_id = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, &session.id);

    let prefs_path = gwt::scheduler::scheduler_prefs_path_for_repo_path(&worktree);
    let mut prefs = gwt::SchedulerPrefs::default();
    let mut other = gwt::scheduler::AutonomousIssueRecord::new(4474);
    other.phase = gwt::scheduler::AutonomousPhase::NeedsHuman;
    prefs.autonomous_records.push(other);
    gwt::scheduler::save_scheduler_prefs(&prefs_path, &prefs).unwrap();

    let mut env = TestEnv::new(worktree);
    env.stdin = serde_json::json!({
        "hookEventName": "pre_tool_use",
        "sessionId": "native-grok-session",
        "toolName": "ask_user_question",
        "toolInput": {
            "questions": [{
                "question": "Proceed with the release?",
                "options": []
            }]
        }
    })
    .to_string();

    let question_input = env.stdin.clone();
    let code = dispatch(&mut env, &argv(&["gwt", "hook", "event", "PreToolUse"]));

    assert_eq!(code, 2, "Grok question must be denied before its UI opens");
    let stderr = String::from_utf8(env.stderr.clone()).expect("stderr UTF-8");
    let reason = stderr.lines().next().expect("Grok gate reason");
    let visible_reason = reason.chars().take(256).collect::<String>();
    assert!(
        visible_reason
            .starts_with(gwt::cli::hook::autonomous_question_guard::QUESTION_HANDOFF_SUMMARY),
        "Grok reads the first stderr line as its visible gate reason: {stderr:?}",
    );
    assert!(
        !visible_reason.contains("parked in NeedsHuman"),
        "another Issue's park and this pending handoff are not this owner's park: {visible_reason:?}",
    );
    let stdout = String::from_utf8(env.stdout.clone()).unwrap();
    assert!(!stdout.contains("It is parked for a human"), "{stdout}");
    assert!(!stdout.contains("slot has been released"), "{stdout}");

    let mut prefs = gwt::scheduler::load_scheduler_prefs(&prefs_path).unwrap();
    let mut owner = gwt::scheduler::AutonomousIssueRecord::new(3716);
    owner.phase = gwt::scheduler::AutonomousPhase::NeedsHuman;
    owner.needs_human_kind = Some(gwt::scheduler::NeedsHumanKind::StrandedExecutionGeneration);
    prefs.autonomous_records.push(owner);
    gwt::scheduler::save_scheduler_prefs(&prefs_path, &prefs).unwrap();
    env.stdout.clear();
    env.stderr.clear();
    env.stdin = question_input;
    assert_eq!(
        dispatch(&mut env, &argv(&["gwt", "hook", "event", "PreToolUse"])),
        2
    );
    let stderr = String::from_utf8(env.stderr).unwrap();
    let visible = stderr
        .lines()
        .next()
        .unwrap()
        .chars()
        .take(256)
        .collect::<String>();
    assert!(
        visible.contains("Issue #3716 is parked in NeedsHuman"),
        "{visible}"
    );
    // AC-3: the park branch names the human decision instead of leaving the
    // agent to infer it from the gate reason.
    assert!(visible.contains("a human must decide"), "{visible}");
    assert!(!visible.contains("does not park the Issue"), "{visible}");
    assert!(!visible.contains("human judgment is required"), "{visible}");
}

#[test]
fn event_dispatcher_non_blocking_events_are_silent_without_live_runtime() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _runtime_path = ScopedEnvOverride::unset(GWT_SESSION_RUNTIME_PATH_ENV);
    let _session_id = ScopedEnvOverride::unset(GWT_SESSION_ID_ENV);
    let tmp = tempfile::tempdir().unwrap();

    for event in [
        "SessionStart",
        "UserPromptSubmit",
        "PreToolUse",
        "PostToolUse",
        "Stop",
    ] {
        let output =
            event_dispatcher::handle_with_input(event, "", tmp.path(), Some("sess-1")).unwrap();
        assert_eq!(output, HookOutput::Silent);
    }
}

#[test]
fn event_dispatcher_keeps_blocked_stop_runtime_state_running() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = tempfile::tempdir().unwrap();
    let sessions_dir = tmp.path().join(".gwt").join("sessions");
    let mut session = Session::new(tmp.path(), "feature/demo", AgentId::Codex);
    session.agent_session_id = Some("agent-123".to_string());
    let session_id = session.id.clone();
    session.save(&sessions_dir).unwrap();
    let runtime_path = gwt_agent::runtime_state_path(&sessions_dir, &session_id);
    let _session_id = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, &session_id);
    let _runtime_path = ScopedEnvOverride::set(GWT_SESSION_RUNTIME_PATH_ENV, &runtime_path);
    let _codex_thread_id = ScopedEnvOverride::unset("CODEX_THREAD_ID");

    skill_state::save(
        tmp.path(),
        "build-spec",
        &SkillState {
            conversation_id: None,
            start_evidence: None,
            active: true,
            owner_spec: Some(2077),
            started_at: gwt_core::timestamp::UtcTimestamp::now(),
            phase: Some("red".to_string()),
            session_id: session_id.clone(),
        },
    )
    .unwrap();

    let output = event_dispatcher::handle_with_input(
        "Stop",
        r#"{"session_id":"agent-123"}"#,
        tmp.path(),
        Some(&session_id),
    )
    .expect("blocked Stop should still dispatch");

    assert!(matches!(output, HookOutput::StopBlock { .. }));
    let runtime_raw = std::fs::read_to_string(&runtime_path).unwrap();
    let runtime_state: RuntimeState = serde_json::from_str(&runtime_raw).unwrap();
    assert_eq!(runtime_state.status, "Running");
    assert_eq!(runtime_state.source_event, "Stop");

    let loaded = Session::load(&sessions_dir.join(format!("{session_id}.toml"))).unwrap();
    assert_eq!(
        serde_json::to_string(&loaded.status).unwrap(),
        "\"Running\""
    );
}

/// Regression for the user-visible symptom: Codex's managed PreToolUse /
/// PostToolUse hooks ran `gwtd hook event <event>` and exited with code 1 on
/// every tool call because the runtime-state step failed closed when the
/// payload carried no session_id (the shape Codex sends on tool-use events)
/// and `CODEX_THREAD_ID` was unset. The dispatcher must now fail open and
/// return `HookOutput::Silent` (exit code 0) while preserving the persisted
/// agent_session_id.
#[test]
fn event_dispatcher_codex_tool_use_fails_open_without_hook_session_id() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = tempfile::tempdir().unwrap();
    let sessions_dir = tmp.path().join(".gwt").join("sessions");
    let mut session = Session::new(tmp.path(), "feature/demo", AgentId::Codex);
    session.agent_session_id = Some("agent-existing".to_string());
    let session_id = session.id.clone();
    session.save(&sessions_dir).unwrap();
    let runtime_path = gwt_agent::runtime_state_path(&sessions_dir, &session_id);
    let _session_id = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, &session_id);
    let _runtime_path = ScopedEnvOverride::set(GWT_SESSION_RUNTIME_PATH_ENV, &runtime_path);
    let _codex_thread_id = ScopedEnvOverride::unset("CODEX_THREAD_ID");

    for event in ["PreToolUse", "PostToolUse"] {
        let output = event_dispatcher::handle_with_input(
            event,
            r#"{"tool_name":"Bash","tool_input":{"command":"ls"}}"#,
            tmp.path(),
            Some(&session_id),
        )
        .unwrap_or_else(|err| panic!("{event} must fail open, got {err:?}"));
        assert_eq!(output, HookOutput::Silent, "{event}");
    }

    // The id captured at SessionStart is preserved (placeholder never written).
    let loaded = Session::load(&sessions_dir.join(format!("{session_id}.toml"))).unwrap();
    assert_eq!(loaded.agent_session_id.as_deref(), Some("agent-existing"));

    // Runtime state is still written so the Branches tab keeps tracking status.
    let runtime_raw = std::fs::read_to_string(&runtime_path).unwrap();
    let runtime_state: RuntimeState = serde_json::from_str(&runtime_raw).unwrap();
    assert_eq!(runtime_state.status, "Running");
}

#[test]
fn event_dispatcher_session_start_fails_closed_when_session_toml_is_corrupt() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = tempfile::tempdir().unwrap();
    let _home = ScopedGwtHome::set(tmp.path());
    let sessions_dir = tmp.path().join(".gwt").join("sessions");
    std::fs::create_dir_all(&sessions_dir).unwrap();
    std::fs::write(
        sessions_dir.join("session-corrupt.toml"),
        "started_at = \"2026-06-16T04:30:00.\n320310Z\"",
    )
    .unwrap();
    let runtime_path = gwt_agent::runtime_state_path(&sessions_dir, "session-corrupt");
    let _session_id = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, "session-corrupt");
    let _runtime_path = ScopedEnvOverride::set(GWT_SESSION_RUNTIME_PATH_ENV, &runtime_path);

    let error = event_dispatcher::handle_with_input(
        "SessionStart",
        r#"{"session_id":"agent-123"}"#,
        tmp.path(),
        Some("session-corrupt"),
    )
    .expect_err("SessionStart must reject provider identity that cannot be persisted");
    assert!(error.to_string().contains("runtime-state"), "{error}");
    assert!(
        !runtime_path.exists(),
        "failed identity must not publish Idle"
    );
}

#[test]
fn event_dispatcher_user_prompt_fails_open_when_session_toml_is_corrupt() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _autonomous_execution =
        ScopedEnvOverride::unset(gwt::autonomous_handoff::GWT_AUTONOMOUS_EXECUTION_ENV);
    let _autonomous_issue =
        ScopedEnvOverride::unset(gwt::autonomous_handoff::GWT_AUTONOMOUS_ISSUE_ENV);
    let tmp = tempfile::tempdir().unwrap();
    let _home = ScopedGwtHome::set(tmp.path());
    let sessions_dir = tmp.path().join(".gwt").join("sessions");
    std::fs::create_dir_all(&sessions_dir).unwrap();
    std::fs::write(sessions_dir.join("session-corrupt.toml"), "odex\"").unwrap();
    let runtime_path = gwt_agent::runtime_state_path(&sessions_dir, "session-corrupt");
    let _session_id = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, "session-corrupt");
    let _runtime_path = ScopedEnvOverride::set(GWT_SESSION_RUNTIME_PATH_ENV, &runtime_path);

    let session_path = sessions_dir.join("session-corrupt.toml");
    let session_before = std::fs::read(&session_path).unwrap();
    let output = event_dispatcher::handle_with_input(
        "UserPromptSubmit",
        r#"{"session_id":"agent-123"}"#,
        tmp.path(),
        Some("session-corrupt"),
    )
    .expect("corrupt session TOML must not make UserPromptSubmit exit 1");

    assert_eq!(output, HookOutput::Silent);
    assert_eq!(std::fs::read(&session_path).unwrap(), session_before);
    assert!(
        !runtime_path.exists(),
        "unknown source must not create a sidecar"
    );
}

#[test]
fn event_dispatcher_stop_fails_open_when_completed_stop_metadata_is_corrupt() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = tempfile::tempdir().unwrap();
    let _home = ScopedGwtHome::set(tmp.path());
    let sessions_dir = tmp.path().join(".gwt").join("sessions");
    std::fs::create_dir_all(&sessions_dir).unwrap();
    std::fs::write(sessions_dir.join("session-corrupt.toml"), "411253Z\"").unwrap();
    let runtime_path = gwt_agent::runtime_state_path(&sessions_dir, "session-corrupt");
    let _session_id = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, "session-corrupt");
    let _runtime_path = ScopedEnvOverride::set(GWT_SESSION_RUNTIME_PATH_ENV, &runtime_path);

    let session_path = sessions_dir.join("session-corrupt.toml");
    let session_before = std::fs::read(&session_path).unwrap();
    let output =
        event_dispatcher::handle_with_input("Stop", r#"{}"#, tmp.path(), Some("session-corrupt"))
            .expect("corrupt session TOML must not make Stop completed-stop exit 1");

    assert_eq!(output, HookOutput::Silent);
    assert_eq!(std::fs::read(&session_path).unwrap(), session_before);
    assert!(
        !runtime_path.exists(),
        "unknown source must not create a sidecar"
    );
}

// SPEC #3245 AC-1/AC-4 (T-107): the lane mechanism is gone — a leftover
// `.gwt/session-kind.json` from a pre-removal worktree is inert. PreToolUse
// lets a production edit through and Stop does not block, with or without
// the stale file.
#[test]
fn stale_lane_file_does_not_alter_hook_dispatch_behavior() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _runtime_path = ScopedEnvOverride::unset("GWT_SESSION_RUNTIME_PATH");
    let _session_id = ScopedEnvOverride::unset("GWT_SESSION_ID");

    fn run(stale_lane_file: bool, event: &str, stdin: String) -> (i32, String) {
        let tmp = tempfile::tempdir().unwrap();
        if stale_lane_file {
            // SPEC #3245 FR-007: a leftover pre-removal lane file is inert.
            let lane = tmp.path().join(".gwt/session-kind.json");
            std::fs::create_dir_all(lane.parent().unwrap()).unwrap();
            std::fs::write(&lane, r#"{"version":1,"id":"intake"}"#).unwrap();
        }
        let mut env = TestEnv::new(tmp.path().join("cache"));
        env.repo_path = tmp.path().to_path_buf();
        env.stdin = stdin;
        let code = dispatch(
            &mut env,
            &argv(&["gwt", "__internal", "daemon-hook", "event", event]),
        );
        (code, String::from_utf8(env.stdout).unwrap())
    }

    let edit_stdin = serde_json::json!({
        "tool_name": "Edit",
        "tool_input": {
            "file_path": "crates/gwt/src/lib.rs",
            "old_string": "a",
            "new_string": "b"
        }
    })
    .to_string();
    let stop_stdin = serde_json::json!({
        "session_id": "agent-x",
        "stop_hook_active": false
    })
    .to_string();

    for stale_lane_file in [true, false] {
        let (code, stdout) = run(stale_lane_file, "PreToolUse", edit_stdin.clone());
        assert_eq!(
            code, 0,
            "a production edit must pass (stale_lane_file={stale_lane_file}): {stdout}"
        );
        assert!(
            !stdout.contains("\"permissionDecision\":\"deny\""),
            "no code-edit guard may fire (stale_lane_file={stale_lane_file}): {stdout}"
        );

        let (code, stdout) = run(stale_lane_file, "Stop", stop_stdin.clone());
        assert_ne!(
            code, 2,
            "Stop must not block (stale_lane_file={stale_lane_file}): {stdout}"
        );
        assert!(
            !stdout.contains("\"decision\":\"block\""),
            "no Stop gate may fire (stale_lane_file={stale_lane_file}): {stdout}"
        );
    }
}

/// A check that fails lets work go on, but not what gwt refuses anyway.
#[test]
fn a_failed_check_keeps_the_refusals_that_need_no_state() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = tempfile::tempdir().unwrap();
    let _home = ScopedGwtHome::set(tmp.path());
    let sessions_dir = tmp.path().join(".gwt").join("sessions");
    std::fs::create_dir_all(&sessions_dir).unwrap();
    // A folder stands where the runtime state belongs.
    std::fs::create_dir_all(tmp.path().join("blocked/runtime.json/x")).unwrap();
    let _session_id = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, "session-broken");
    let _runtime_path = ScopedEnvOverride::set(
        GWT_SESSION_RUNTIME_PATH_ENV,
        tmp.path().join("blocked/runtime.json"),
    );
    std::fs::write(sessions_dir.join("session-broken.toml"), "odex\"").unwrap();

    let run = |args: &[&str], tool: &str, command: &str| {
        let mut env = TestEnv::new(tmp.path().to_path_buf());
        env.stdin = serde_json::json!({
            "session_id": "agent-123",
            "tool_name": tool,
            "tool_input": {"command": command},
        })
        .to_string();
        let code = dispatch(&mut env, &argv(args));
        (code, String::from_utf8(env.stdout).unwrap())
    };
    // Antigravity reads its answer only from JSON with exit code 0.
    let antigravity = |command: &str| {
        let mut env = TestEnv::new(tmp.path().to_path_buf());
        env.stdin = serde_json::json!({
            "conversationId": "agent-123",
            "toolCall": {"id": "1", "name": "run_command", "args": {"CommandLine": command}},
        })
        .to_string();
        let args = ["gwt", "hook", "provider-event", "antigravity", "PreToolUse"];
        let code = dispatch(&mut env, &argv(&args));
        (code, String::from_utf8(env.stdout).unwrap())
    };
    let (code, out) = antigravity("gh pr merge 1");
    let answer: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!((code, &answer["decision"]), (0, &"deny".into()), "{out}");
    assert_eq!(antigravity("ls"), (1, String::new()));

    for (args, tool) in [
        (&["gwt", "hook", "event", "PreToolUse"][..], "Bash"),
        (
            &[
                "gwt",
                "hook",
                "provider-event",
                "opencode",
                "tool.execute.before",
            ][..],
            "bash",
        ),
    ] {
        let (code, out) = run(args, tool, "gh pr merge 1");
        assert!(out.contains("deny"), "{args:?}: {code} {out}");
        for command in ["ls", "git push origin work/issue-1"] {
            let (code, out) = run(args, tool, command);
            assert_eq!((code, out.as_str()), (1, ""), "{args:?}: {command}");
        }
    }
}
