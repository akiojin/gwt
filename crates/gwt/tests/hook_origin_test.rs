//! A CLI started inside a session inherits the session's environment. Its
//! events must not count as the session's own.
#![cfg(unix)]

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    time::{Duration, Instant},
};

use gwt::user_hooks::{self, UserHookChange, UserHookTiming};
use gwt_agent::{AgentId, AgentStatus, Session, SessionRuntimeState};
use gwt_core::{process::hidden_command, skill_state};

/// What an event left behind.
struct Aftermath {
    stdout: String,
    runtime_status: String,
    session_changed: bool,
    unattributed: usize,
    script_ran: bool,
}

fn hook_below(chain: &[&str], conversation: &str, event: &str, tool: Option<&str>) -> String {
    aftermath(chain, conversation, event, tool, false).stdout
}

/// Run `gwtd hook event <event>` below the given chain of programs, with the
/// first program as the recorded child of the session. With `ready_to_end`
/// nothing holds the session's own Stop.
fn aftermath(
    chain: &[&str],
    conversation: &str,
    event: &str,
    tool: Option<&str>,
    ready_to_end: bool,
) -> Aftermath {
    let dir = tempfile::tempdir().unwrap();
    let home = dunce::canonicalize(dir.path()).unwrap();
    let repo = home.join("repo");
    let bin = home.join("bin");
    let sessions = home.join(".gwt/sessions");
    for dir in [&repo, &bin, &sessions] {
        fs::create_dir_all(dir).unwrap();
    }
    assert!(hidden_command("git")
        .args(["init", "-q"])
        .arg(&repo)
        .status()
        .unwrap()
        .success());

    let mut session = Session::new(&repo, "work", AgentId::ClaudeCode);
    session.agent_session_id = Some("talk-1".to_string());
    session.save(&sessions).unwrap();
    skill_state::save(
        &repo,
        "plan-spec",
        &skill_state::SkillState {
            conversation_id: None,
            start_evidence: None,
            active: !ready_to_end,
            owner_spec: Some(1),
            started_at: "2026-12-01T00:00:00Z".parse().unwrap(),
            phase: None,
            session_id: session.id.clone(),
        },
    )
    .unwrap();
    let runtime = sessions
        .join("runtime")
        .join(std::process::id().to_string())
        .join(format!("{}.json", session.id));
    fs::create_dir_all(runtime.parent().unwrap()).unwrap();

    let script = |path: &Path, body: &str| {
        fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    };
    // The recorded child is known only once it runs, so its CLI waits for that.
    let recorded = home.join("recorded");
    script(
        &bin.join("start"),
        "while [ ! -e \"$HOME/recorded\" ]; do sleep 0.02; done",
    );
    let mut programs = Vec::new();
    for (index, name) in chain.iter().enumerate() {
        let dir = bin.join(index.to_string());
        fs::create_dir_all(&dir).unwrap();
        let first = if index == 0 { "start\n" } else { "" };
        script(&dir.join(name), &format!("{first}\"$@\"\nexit $?"));
        programs.push(dir.join(name));
    }

    let user_script = home.join("notify.sh");
    script(&user_script, ": > \"$HOME/script-ran\"");
    {
        let _home = gwt_core::test_support::ScopedGwtHome::set(&home);
        user_hooks::apply(
            &repo,
            UserHookChange::Register {
                timing: UserHookTiming::Stop,
                script: user_script.to_string_lossy().into_owned(),
            },
        )
        .unwrap();
    }
    let session_path = sessions.join(format!("{}.toml", session.id));
    let session_before = fs::read_to_string(&session_path).unwrap();

    let mut input = serde_json::json!({ "session_id": conversation, "cwd": repo });
    if let Some(command) = tool {
        input["tool_name"] = "Bash".into();
        input["tool_input"] = serde_json::json!({ "command": command });
    }
    let input_path = home.join("input.json");
    fs::write(&input_path, input.to_string()).unwrap();
    let child = hidden_command(&programs[0])
        .args(&programs[1..])
        .arg(env!("CARGO_BIN_EXE_gwtd"))
        .args(["hook", "event", event])
        .current_dir(&repo)
        .stdin(fs::File::open(&input_path).unwrap())
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("CODEX_HOME", home.join(".codex"))
        .env("GWT_SESSION_ID", &session.id)
        .env("GWT_SESSION_RUNTIME_PATH", &runtime)
        .env_remove("GWT_PROJECT_ROOT")
        .env_remove("GWT_HOOK_FORWARD_URL")
        .env_remove("GWT_HOOK_FORWARD_TOKEN")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut running = SessionRuntimeState::new(AgentStatus::Running);
    running.runtime_incarnation = Some(1);
    running.host_started_at = gwt::process::host_process_start_time(std::process::id());
    running.child_pid = Some(child.id());
    running.child_started_at = gwt::process::host_process_start_time(child.id());
    running.save(&runtime).unwrap();
    fs::write(recorded, "").unwrap();
    let output = child.wait_with_output().unwrap();
    // A refusal ends with 2.
    assert!(matches!(output.status.code(), Some(0 | 2)), "{output:?}");

    let ran = home.join("script-ran");
    // The event does not wait for the user's script.
    // test-hygiene: allow-wall-clock-deadline it only bounds a script that never runs; the file it writes decides.
    let deadline = Instant::now() + Duration::from_secs(10);
    let stdout = String::from_utf8(output.stdout).unwrap();
    let expects_script = event == "Stop" && !stdout.contains("block");
    // test-hygiene: allow-wall-clock-deadline reads the bound declared above.
    while expects_script && !ran.exists() && Instant::now() < deadline {
        // test-hygiene: allow-short-duration polling interval; the bound is the deadline, not this sleep.
        std::thread::sleep(Duration::from_millis(20));
    }
    Aftermath {
        stdout,
        runtime_status: format!("{:?}", SessionRuntimeState::load(&runtime).unwrap().status),
        session_changed: fs::read_to_string(&session_path).unwrap() != session_before,
        unattributed: {
            let _home = gwt_core::test_support::ScopedGwtHome::set(&home);
            let logs = gwt_core::paths::gwt_project_logs_dir_for_project_path(&repo);
            fs::read_to_string(gwt_core::logging::current_log_file(&logs))
                .unwrap_or_default()
                .matches("gwt::hook::unattributed")
                .count()
        },
        script_ran: ran.exists(),
    }
}

#[test]
fn only_the_sessions_own_cli_is_held_by_its_stop_gates() {
    let own = hook_below(&["claude"], "talk-1", "Stop", None);
    assert!(own.contains("gwt-plan-spec"), "{own}");
    let nested = hook_below(&["claude", "tool", "codex"], "talk-2", "Stop", None);
    assert!(!nested.contains("block"), "{nested}");
}

#[test]
fn the_refusals_apply_to_every_cli_in_the_session() {
    for (chain, conversation) in [
        (&["claude"][..], "talk-1"),
        (&["claude", "tool", "codex"][..], "talk-2"),
    ] {
        let output = hook_below(
            chain,
            conversation,
            "PreToolUse",
            Some("git worktree remove x"),
        );
        assert!(output.contains("deny"), "{chain:?}: {output}");
    }
}

/// hook-registration-ownership AC-011 / AC-016 / AC-019: a CLI started inside
/// the session ends with the session's environment. The session goes on, the
/// event is kept as nobody's own, and the user's script still runs.
#[test]
fn the_end_of_an_inner_cli_does_not_end_the_session() {
    let own = aftermath(&["claude"], "talk-1", "Stop", None, true);
    assert!(!own.stdout.contains("block"), "{}", own.stdout);
    assert_ne!(
        own.runtime_status, "Running",
        "the session's own CLI stopped"
    );
    assert_eq!(own.unattributed, 0);
    assert!(own.script_ran);

    for chain in [
        &["claude", "tool", "codex"][..],
        // The same tool, one inside the other.
        &["claude", "tool", "claude"][..],
    ] {
        let inner = aftermath(chain, "talk-2", "Stop", None, true);
        assert_eq!(inner.runtime_status, "Running", "{chain:?}");
        assert!(!inner.session_changed, "{chain:?}");
        assert_eq!(inner.unattributed, 1, "{chain:?}");
        assert!(inner.script_ran, "{chain:?}");
    }
}
