//! A CLI started inside a session inherits the session's environment. Its
//! events must not count as the session's own.
#![cfg(unix)]

use std::{fs, os::unix::fs::PermissionsExt, path::Path};

use gwt_agent::{AgentId, Session};
use gwt_core::{process::hidden_command, skill_state};

/// Run `gwtd hook event <event>` below the given chain of programs, with the
/// first program as the recorded child of the session.
fn hook_below(chain: &[&str], conversation: &str, event: &str, tool: Option<&str>) -> String {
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
            active: true,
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
    script(
        &bin.join("start"),
        r#"printf '{"status":"Running","updated_at":"2026-12-01T00:00:00Z","last_activity_at":"2026-12-01T00:00:00Z","child_pid":%s}' "$PPID" > "$GWT_SESSION_RUNTIME_PATH""#,
    );
    let mut programs = Vec::new();
    for (index, name) in chain.iter().enumerate() {
        let dir = bin.join(index.to_string());
        fs::create_dir_all(&dir).unwrap();
        let first = if index == 0 { "start\n" } else { "" };
        script(&dir.join(name), &format!("{first}\"$@\"\nexit $?"));
        programs.push(dir.join(name));
    }

    let mut input = serde_json::json!({ "session_id": conversation, "cwd": repo });
    if let Some(command) = tool {
        input["tool_name"] = "Bash".into();
        input["tool_input"] = serde_json::json!({ "command": command });
    }
    let input_path = home.join("input.json");
    fs::write(&input_path, input.to_string()).unwrap();
    let output = hidden_command(&programs[0])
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
        .output()
        .unwrap();
    // A refusal ends with 2.
    assert!(matches!(output.status.code(), Some(0 | 2)), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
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
