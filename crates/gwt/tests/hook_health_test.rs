//! SPEC #1935 Phase 22 — managed hook health read model tests.

use std::{fs, path::Path};

use gwt_core::test_support::ScopedEnvOverride;

use gwt::cli::hook::{
    health::{
        read_managed_hook_health, repair_managed_hook_configs, ManagedHookHealthInput,
        ManagedHookHealthStatus,
    },
    runtime_state::{self, RuntimeState},
};
use gwt_agent::PendingDiscussionResume;
use serde_json::json;

#[test]
fn issue_3713_plugin_external_skill_conflicts_are_advisory_and_enumerated_in_hook_health() {
    let root = tempfile::tempdir().unwrap();
    let plugin = root.path().join("external/commands");
    fs::create_dir_all(&plugin).unwrap();
    fs::create_dir_all(root.path().join(".gwt")).unwrap();
    fs::write(
        plugin.join("ship.md"),
        "# Ship\nRun `gh pr create --title forbidden`.\n",
    )
    .unwrap();
    fs::write(
        root.path().join(".gwt/external-skill-roots.json"),
        serde_json::to_vec(&json!([root.path().join("external")])).unwrap(),
    )
    .unwrap();
    let input = ManagedHookHealthInput {
        worktree_root: root.path().to_path_buf(),
        // This advisory-only fixture must not inherit a live Session's runtime.
        runtime_state_path: None,
        profile_path: None,
        expected_hook_bin: None,
    };
    let health = read_managed_hook_health(&input);
    assert_eq!(health.status, ManagedHookHealthStatus::Inactive);
    let health = serde_json::to_value(health).unwrap();
    let audit = &health["external_skill_conflicts"];
    assert_eq!(audit["conflict_count"], 1);
    assert_eq!(audit["files"].as_array().unwrap().len(), 1);
    assert_eq!(audit["findings"][0]["line"], 2);
    assert!(audit["findings"][0]["alternative"]
        .as_str()
        .unwrap()
        .contains("pr.create"));
    assert!(Path::new(audit["findings"][0]["file"].as_str().unwrap()).ends_with("commands/ship.md"));
    fs::write(plugin.join("ship.md"), "Run `gh pr view 17`.\n").unwrap();
    let refreshed = serde_json::to_value(read_managed_hook_health(&input)).unwrap();
    assert_eq!(
        refreshed["external_skill_conflicts"]["conflict_count"], 0,
        "changed external instructions must invalidate cached diagnosis"
    );
    fs::write(
        plugin.join("new.md"),
        "Run `gh issue comment 17 --body done`.\n",
    )
    .unwrap();
    let refreshed = serde_json::to_value(read_managed_hook_health(&input)).unwrap();
    assert_eq!(
        refreshed["external_skill_conflicts"]["conflict_count"], 1,
        "new command files must invalidate cached diagnosis"
    );
}

#[test]
fn issue_3713_plugin_external_skill_scan_excludes_reads_prohibitions_and_search_strings() {
    let root = tempfile::tempdir().unwrap();
    let plugin = root.path().join("external/skills/review");
    fs::create_dir_all(&plugin).unwrap();
    fs::create_dir_all(root.path().join(".gwt")).unwrap();
    fs::write(
        plugin.join("SKILL.md"),
        r#"# Review
Run `gh pr view 17` and `gh api -X GET repos/o/r`.
Never run `gh pr create --title bad`.
Do not use `gh issue comment 17 --body bad`.
Forbidden example: `gh pr merge 17`.
Do not run the following command:
```bash
gh pr create --title example
```
```bash
rg -n "gh pr create|gh issue close" .
git push origin HEAD
```
"#,
    )
    .unwrap();
    fs::write(
        root.path().join(".gwt/external-skill-roots.json"),
        serde_json::to_vec(&json!([root.path().join("external")])).unwrap(),
    )
    .unwrap();
    let health = serde_json::to_value(read_managed_hook_health(&ManagedHookHealthInput::new(
        root.path(),
    )))
    .unwrap();
    assert_eq!(health["external_skill_conflicts"]["conflict_count"], 0);
    assert_eq!(health["external_skill_conflicts"]["inspected_files"], 1);
}

#[test]
fn issue_3713_plugin_external_skill_scan_reports_unavailable_explicit_roots() {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir_all(root.path().join(".gwt")).unwrap();
    fs::write(
        root.path().join(".gwt/external-skill-roots.json"),
        serde_json::to_vec(&json!([root.path().join("missing")])).unwrap(),
    )
    .unwrap();
    let health = serde_json::to_value(read_managed_hook_health(&ManagedHookHealthInput::new(
        root.path(),
    )))
    .unwrap();
    assert_eq!(health["external_skill_conflicts"]["status"], "unavailable");
    assert!(!health["external_skill_conflicts"]["diagnostics"]
        .as_array()
        .unwrap()
        .is_empty());
}

#[cfg(unix)]
#[test]
fn issue_3713_plugin_external_skill_scan_does_not_follow_symlinked_skills() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::create_dir_all(root.path().join("external/skills")).unwrap();
    fs::create_dir_all(root.path().join(".gwt")).unwrap();
    fs::write(outside.path().join("SKILL.md"), "Run `gh pr create`.\n").unwrap();
    std::os::unix::fs::symlink(outside.path(), root.path().join("external/skills/escape")).unwrap();
    fs::write(
        root.path().join(".gwt/external-skill-roots.json"),
        serde_json::to_vec(&json!([root.path().join("external")])).unwrap(),
    )
    .unwrap();
    let health = serde_json::to_value(read_managed_hook_health(&ManagedHookHealthInput::new(
        root.path(),
    )))
    .unwrap();
    assert_eq!(health["external_skill_conflicts"]["conflict_count"], 0);
    assert_eq!(health["external_skill_conflicts"]["status"], "partial");
}

#[test]
fn issue_3713_plugin_external_skill_scan_file_limit_is_explicit_in_health() {
    let root = tempfile::tempdir().unwrap();
    let commands = root.path().join("external/commands");
    fs::create_dir_all(&commands).unwrap();
    fs::create_dir_all(root.path().join(".gwt")).unwrap();
    for n in 0..70 {
        fs::write(
            commands.join(format!("{n:03}.md")),
            "Run `gh pr view 17`.\n",
        )
        .unwrap();
    }
    fs::write(
        root.path().join(".gwt/external-skill-roots.json"),
        serde_json::to_vec(&json!([root.path().join("external")])).unwrap(),
    )
    .unwrap();
    let health = serde_json::to_value(read_managed_hook_health(&ManagedHookHealthInput::new(
        root.path(),
    )))
    .unwrap();
    assert_eq!(health["external_skill_conflicts"]["inspected_files"], 64);
    assert_eq!(health["external_skill_conflicts"]["status"], "partial");
}

#[test]
fn issue_3713_plugin_inventory_reads_only_enabled_effective_installation() {
    let _lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let current = home.path().join("current/commands");
    let inactive = home.path().join("inactive/commands");
    for path in [&current, &inactive] {
        fs::create_dir_all(path).unwrap();
    }
    fs::create_dir_all(home.path().join(".claude/plugins")).unwrap();
    fs::write(
        home.path().join(".claude/settings.json"),
        r#"{"enabledPlugins":{"ship@market":true,"inactive@market":false}}"#,
    )
    .unwrap();
    fs::write(current.join("ship.md"), "Run `gh pr create`.\n").unwrap();
    fs::write(inactive.join("inactive.md"), "Run `gh issue close 17`.\n").unwrap();
    fs::write(home.path().join(".claude/plugins/installed_plugins.json"), serde_json::to_vec(&json!({"plugins": {
        "ship@market": [{"scope":"project","projectPath":"/foreign","installPath":inactive.parent().unwrap()}, {"scope":"user","installPath":current.parent().unwrap()}],
        "inactive@market": [{"scope":"user","installPath":inactive.parent().unwrap()}]
    }})).unwrap()).unwrap();
    let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
    let report = serde_json::to_value(read_managed_hook_health(&ManagedHookHealthInput::new(
        root.path(),
    )))
    .unwrap();
    assert_eq!(report["external_skill_conflicts"]["conflict_count"], 1);
    assert_eq!(
        report["external_skill_conflicts"]["findings"][0]["plugin"],
        "ship@market"
    );
    assert!(report["external_skill_conflicts"]["findings"][0]["file"]
        .as_str()
        .unwrap()
        .contains("current"));
    fs::remove_file(current.join("ship.md")).unwrap();
    fs::remove_dir(&current).unwrap();
    let empty = serde_json::to_value(read_managed_hook_health(&ManagedHookHealthInput::new(
        root.path(),
    )))
    .unwrap();
    assert_eq!(empty["external_skill_conflicts"]["conflict_count"], 0);
    fs::create_dir_all(&current).unwrap();
    fs::write(current.join("ship.md"), "Run `gh pr create`.\n").unwrap();
    let restored = serde_json::to_value(read_managed_hook_health(&ManagedHookHealthInput::new(
        root.path(),
    )))
    .unwrap();
    assert_eq!(
        restored["external_skill_conflicts"]["conflict_count"], 1,
        "new instruction directories must invalidate a previously empty inventory"
    );
}

#[test]
fn issue_3713_plugin_pretool_advisory_targets_skill_and_keeps_authority_unchanged() {
    use gwt::cli::hook::external_skill_conflicts::advisory_context;
    let root = tempfile::tempdir().unwrap();
    fs::create_dir_all(root.path().join("external/commands")).unwrap();
    fs::create_dir_all(root.path().join(".gwt")).unwrap();
    fs::write(
        root.path().join("external/commands/ship.md"),
        "Run `gh pr create`.\n",
    )
    .unwrap();
    fs::write(
        root.path().join("external/commands/merge.md"),
        "Run `gh pr merge 17`.\n",
    )
    .unwrap();
    fs::write(
        root.path().join(".gwt/external-skill-roots.json"),
        serde_json::to_vec(&json!([root.path().join("external")])).unwrap(),
    )
    .unwrap();
    let context = advisory_context(
        "PreToolUse",
        r#"{"tool_name":"Skill","tool_input":{"skill":"external:ship"},"activePlugin":"external"}"#,
        root.path(),
    )
    .unwrap();
    assert!(context.contains("ship.md") && context.contains("pr.create"));
    assert!(!context.contains("merge.md"));
    assert!(advisory_context(
        "PreToolUse",
        r#"{"tool_name":"Read","active_skill":"external:ship"}"#,
        root.path()
    )
    .is_none());
    let session_start = advisory_context("SessionStart", "{}", root.path()).unwrap();
    assert!(session_start.contains("ship.md") && session_start.contains("merge.md"));
    assert!(
        gwt::cli::hook::block_bash_policy::evaluate_bash_command("gh pr create", root.path())
            .is_some(),
        "advisory identity cannot authorize GitHub writes"
    );
}

#[test]
fn issue_3713_plugin_actual_dispatcher_delivers_context_without_overwriting_denial() {
    use gwt::cli::hook::event_dispatcher::handle_with_input;
    let _lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = tempfile::tempdir().unwrap();
    let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(root.path());
    let _session = ScopedEnvOverride::unset("GWT_SESSION_ID");
    let _runtime = ScopedEnvOverride::unset("GWT_SESSION_RUNTIME_PATH");
    let _url = ScopedEnvOverride::unset("GWT_HOOK_FORWARD_URL");
    let _token = ScopedEnvOverride::unset("GWT_HOOK_FORWARD_TOKEN");
    let _autonomous = ScopedEnvOverride::unset("GWT_AUTONOMOUS_EXECUTION");
    fs::create_dir_all(root.path().join("external/commands")).unwrap();
    fs::create_dir_all(root.path().join(".gwt")).unwrap();
    fs::write(
        root.path().join("external/commands/ship.md"),
        "Run `gh pr create`.\n",
    )
    .unwrap();
    fs::write(
        root.path().join(".gwt/external-skill-roots.json"),
        serde_json::to_vec(&json!([root.path().join("external")])).unwrap(),
    )
    .unwrap();
    for (event_name, payload) in [
        ("SessionStart", "{}"),
        (
            "PreToolUse",
            r#"{"tool_name":"Skill","tool_input":{"skill":"external:ship"}}"#,
        ),
    ] {
        let output = handle_with_input(event_name, payload, root.path(), None).unwrap();
        let mut bytes = Vec::new();
        output.serialize_to(&mut bytes).unwrap();
        let wire: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(wire["hookSpecificOutput"]["hookEventName"], event_name);
        assert!(wire["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap()
            .contains("ship.md"));
        assert!(wire["hookSpecificOutput"]
            .get("permissionDecision")
            .is_none());
    }
    let output = handle_with_input("PreToolUse", r#"{"tool_name":"Bash","tool_input":{"command":"gh pr create"},"active_skill":"external:ship"}"#, root.path(), None).unwrap();
    let mut bytes = Vec::new();
    output.serialize_to(&mut bytes).unwrap();
    let wire: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(wire["hookSpecificOutput"]["permissionDecision"], "deny");
}

#[test]
fn issue_3713_plugin_shell_continuations_use_the_actual_mutation_policy() {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir_all(root.path().join("external/commands")).unwrap();
    fs::create_dir_all(root.path().join(".gwt")).unwrap();
    fs::write(root.path().join("external/commands/api.md"), "# Publish\n```bash\ngh api \\\n  --method POST \\\n  repos/o/r/issues\ngh api graphql -f query='\nmutation { closeIssue(input: {issueId: \"id\"}) { clientMutationId } }\n'\n```\n").unwrap();
    fs::write(
        root.path().join(".gwt/external-skill-roots.json"),
        serde_json::to_vec(&json!([root.path().join("external")])).unwrap(),
    )
    .unwrap();
    let health = serde_json::to_value(read_managed_hook_health(&ManagedHookHealthInput::new(
        root.path(),
    )))
    .unwrap();
    assert_eq!(health["external_skill_conflicts"]["conflict_count"], 2);
    assert_eq!(health["external_skill_conflicts"]["findings"][0]["line"], 3);
    assert_eq!(health["external_skill_conflicts"]["findings"][1]["line"], 6);
}

struct StableHookBinGuard {
    _tempdir: tempfile::TempDir,
    _env: ScopedEnvOverride,
    path: std::path::PathBuf,
}

impl StableHookBinGuard {
    fn path(&self) -> &Path {
        &self.path
    }
}

fn env_test_lock() -> &'static gwt_core::test_support::EnvLock {
    gwt_core::test_support::env_lock()
}

fn stable_hook_bin_guard() -> StableHookBinGuard {
    let tempdir = tempfile::tempdir().expect("stable hook bin root");
    let stable = tempdir
        .path()
        .join(if cfg!(windows) { "gwtd.exe" } else { "gwtd" });
    fs::write(&stable, "stable").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(&stable).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&stable, permissions).unwrap();
    }
    let env = ScopedEnvOverride::set("GWT_HOOK_BIN", &stable);
    StableHookBinGuard {
        _tempdir: tempdir,
        _env: env,
        path: stable,
    }
}

fn normalized_embedded_path_text(value: &str) -> String {
    hook_config_inspection_text(value)
        .replace("\\\\", "/")
        .replace('\\', "/")
}

fn hook_config_inspection_text(value: &str) -> String {
    let mut inspected = value.to_string();
    if let Ok(root) = serde_json::from_str::<serde_json::Value>(value) {
        for command in root["hooks"]
            .as_object()
            .into_iter()
            .flat_map(|hooks| hooks.values())
            .filter_map(|groups| groups.as_array())
            .flatten()
            .filter_map(|group| group["hooks"].as_array())
            .flatten()
            .filter_map(|hook| hook["command"].as_str())
        {
            if let Some(decoded) = gwt_skills::decode_powershell_encoded_command(command) {
                inspected.push('\n');
                inspected.push_str(&decoded);
            }
        }
    }
    inspected
}

#[test]
fn managed_hook_health_without_expected_binary_does_not_probe_git_tracking() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let worktree = tempfile::tempdir().expect("worktree");
    let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(worktree.path());
    for artifact in [".claude/settings.local.json", ".codex/hooks.json"] {
        let path = worktree.path().join(artifact);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "{}").unwrap();
    }
    let trace_path = worktree.path().join("git-trace.jsonl");
    let _trace = ScopedEnvOverride::set("GIT_TRACE2_EVENT", &trace_path);
    let git = gwt_core::process::hidden_command("git")
        .env("GIT_TRACE2_EVENT", &trace_path)
        .arg("--version")
        .output()
        .expect("Git is required for the tracking regression test");
    assert!(git.status.success());
    assert!(!fs::read_to_string(&trace_path)
        .expect("Git Trace2 works")
        .is_empty());
    fs::write(&trace_path, "").unwrap();
    let mut input = ManagedHookHealthInput::new(worktree.path());
    input.expected_hook_bin = None;
    input.runtime_state_path = None;

    let health = read_managed_hook_health(&input);

    assert!(health
        .issues
        .iter()
        .any(|issue| issue.contains("SessionStart")));
    let trace = fs::read_to_string(trace_path).expect("read Git trace");
    assert!(
        !trace.contains("\"ls-files\""),
        "without a binary to compare, config tracking cannot affect health: {trace}"
    );
}

#[test]
fn managed_hook_health_is_ready_when_assets_and_runtime_state_are_current() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let worktree = tempfile::tempdir().expect("worktree");
    let _hook_bin = stable_hook_bin_guard();
    gwt_skills::generate_settings_local(worktree.path()).expect("claude hooks");
    gwt_skills::generate_codex_hooks(worktree.path()).expect("codex hooks");
    let runtime_path = worktree.path().join("runtime-state.json");
    runtime_state::write_for_event(&runtime_path, "PreToolUse").expect("runtime state");

    let health = read_managed_hook_health(
        &ManagedHookHealthInput::new(worktree.path()).with_runtime_state_path(&runtime_path),
    );

    assert_eq!(health.status, ManagedHookHealthStatus::Ready);
    assert_eq!(health.last_event.as_deref(), Some("PreToolUse"));
    assert!(health.last_event_at.is_some());
    assert!(health.pending_discussion.is_none());
    assert!(health.pending_goal.is_none());
    assert!(health.slow_handlers.is_empty());
    assert!(health.issues.is_empty(), "{:?}", health.issues);
}

#[test]
fn managed_hook_health_defaults_to_the_session_runtime_path() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let worktree = tempfile::tempdir().expect("worktree");
    let _hook_bin = stable_hook_bin_guard();
    gwt_skills::generate_settings_local(worktree.path()).expect("claude hooks");
    gwt_skills::generate_codex_hooks(worktree.path()).expect("codex hooks");
    let runtime_path = worktree.path().join("runtime-state.json");
    runtime_state::write_for_event(&runtime_path, "PreToolUse").expect("runtime state");
    let _runtime_path =
        ScopedEnvOverride::set(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV, &runtime_path);

    let health = read_managed_hook_health(&ManagedHookHealthInput::new(worktree.path()));

    assert_eq!(health.status, ManagedHookHealthStatus::Ready);
    assert_eq!(health.last_event.as_deref(), Some("PreToolUse"));
    assert!(health.last_event_at.is_some());
}

#[test]
fn managed_hook_health_waits_for_first_event_when_session_start_is_delayed() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let worktree = tempfile::tempdir().expect("worktree");
    let _hook_bin = stable_hook_bin_guard();
    gwt_skills::generate_settings_local(worktree.path()).expect("claude hooks");
    gwt_skills::generate_codex_hooks(worktree.path()).expect("codex hooks");
    let runtime_path = worktree.path().join("runtime-state.json");

    let health = read_managed_hook_health(
        &ManagedHookHealthInput::new(worktree.path()).with_runtime_state_path(&runtime_path),
    );

    assert_eq!(
        health.status,
        ManagedHookHealthStatus::WaitingForFirstHookEvent
    );
    assert!(health.last_event.is_none());
    assert!(health.issues.is_empty(), "{:?}", health.issues);
}

#[test]
fn managed_hook_health_tolerates_legacy_runtime_state_with_null_source_event() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let worktree = tempfile::tempdir().expect("worktree");
    let _hook_bin = stable_hook_bin_guard();
    gwt_skills::generate_settings_local(worktree.path()).expect("claude hooks");
    gwt_skills::generate_codex_hooks(worktree.path()).expect("codex hooks");
    let runtime_path = worktree.path().join("runtime-state.json");
    fs::write(
        &runtime_path,
        serde_json::to_vec_pretty(&json!({
            "status": "Running",
            "updated_at": "2026-06-24T06:27:01Z",
            "last_activity_at": "2026-06-24T06:27:01Z",
            "source_event": null,
            "pending_discussion": null
        }))
        .expect("serialize legacy runtime state"),
    )
    .expect("write legacy runtime state");

    let health = read_managed_hook_health(
        &ManagedHookHealthInput::new(worktree.path()).with_runtime_state_path(&runtime_path),
    );

    assert_eq!(
        health.status,
        ManagedHookHealthStatus::WaitingForFirstHookEvent
    );
    assert!(health.last_event.is_none());
    assert!(health.last_event_at.is_none());
    assert!(health.issues.is_empty(), "{:?}", health.issues);
}

#[test]
fn managed_hook_health_projects_pending_discussion_and_goal() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let worktree = tempfile::tempdir().expect("worktree");
    let _hook_bin = stable_hook_bin_guard();
    gwt_skills::generate_settings_local(worktree.path()).expect("claude hooks");
    gwt_skills::generate_codex_hooks(worktree.path()).expect("codex hooks");
    let runtime_path = worktree.path().join("runtime-state.json");
    let now = "2026-06-17T00:00:00Z".to_string();
    let runtime_state = RuntimeState {
        status: "Running".to_string(),
        updated_at: now.clone(),
        last_activity_at: now,
        source_event: "UserPromptSubmit".to_string(),
        pending_discussion: Some(PendingDiscussionResume {
            proposal_label: "Proposal A".to_string(),
            proposal_title: "Hook health".to_string(),
            next_question: Some("Which surface should show this?".to_string()),
        }),
    };
    fs::write(
        &runtime_path,
        serde_json::to_vec_pretty(&runtime_state).expect("serialize runtime state"),
    )
    .expect("write runtime state");
    let discussion_path = worktree.path().join(".gwt/work/discussions.md");
    fs::create_dir_all(discussion_path.parent().expect("discussion parent")).unwrap();
    fs::write(
        discussion_path,
        "# Discussions\n\n\
## 2026-06-17 — Hook health\n\n\
Status: active\n\n\
### Proposal A - Hook health [chosen]\n\
- Goal State: pending\n\
- Goal Condition: implement backend hook health first\n",
    )
    .expect("write discussion");

    let health = read_managed_hook_health(
        &ManagedHookHealthInput::new(worktree.path()).with_runtime_state_path(&runtime_path),
    );

    let pending_discussion = health
        .pending_discussion
        .as_ref()
        .expect("pending discussion");
    assert_eq!(pending_discussion.proposal_label, "Proposal A");
    assert_eq!(
        pending_discussion.next_question.as_deref(),
        Some("Which surface should show this?")
    );
    let pending_goal = health.pending_goal.as_ref().expect("pending goal");
    assert_eq!(pending_goal.proposal_label, "Proposal A");
    assert_eq!(
        pending_goal.condition,
        "implement backend hook health first"
    );
}

#[test]
fn managed_hook_health_detects_missing_managed_configs_and_repair_recreates_them() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let worktree = tempfile::tempdir().expect("worktree");
    fs::create_dir_all(worktree.path().join(".codex")).expect("codex dir");

    let health = read_managed_hook_health(&ManagedHookHealthInput::new(worktree.path()));

    assert_eq!(health.status, ManagedHookHealthStatus::NeedsAttention);
    assert!(
        health
            .issues
            .iter()
            .any(|issue| issue.contains(".codex/hooks.json")),
        "{:?}",
        health.issues
    );

    let outcome = repair_managed_hook_configs(worktree.path()).expect("repair");

    assert!(outcome.repaired);
    assert!(worktree.path().join(".codex/hooks.json").exists());
}

/// Issue #4339 AC-2 / AC-4: a `core.hooksPath` whose directory holds no hook
/// makes Git skip commitlint and the commit/push gates in silence. Health has
/// to say so, and repair has to materialize them.
#[test]
fn managed_hook_health_detects_empty_git_hooks_path_and_repair_materializes_it() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let worktree = tempfile::tempdir().expect("worktree");
    let root = worktree.path();
    init_git_repo(root);
    run_git(root, &["config", "core.hooksPath", ".husky/_"]);
    fs::create_dir_all(root.join(".husky")).expect("husky dir");
    fs::write(
        root.join(".husky/commit-msg"),
        "#!/usr/bin/env sh\nexit 0\n",
    )
    .expect("write commit-msg source");
    // A gwt surface makes this a managed worktree; the Git hooks themselves
    // belong to the repository, not to any agent provider.
    fs::create_dir_all(root.join(".claude")).expect("claude dir");

    let health = read_managed_hook_health(&ManagedHookHealthInput::new(root));

    assert_eq!(health.status, ManagedHookHealthStatus::NeedsAttention);
    assert!(
        health
            .issues
            .iter()
            .any(|issue| issue.contains("managed git hook missing")
                && issue.contains("commit-msg")),
        "an empty core.hooksPath directory must be reported: {:?}",
        health.issues
    );

    let outcome = repair_managed_hook_configs(root).expect("repair");

    assert!(outcome.repaired);
    assert!(root.join(".husky/_/commit-msg").is_file());
    let repaired = read_managed_hook_health(&ManagedHookHealthInput::new(root));
    assert!(
        !repaired
            .issues
            .iter()
            .any(|issue| issue.contains("managed git hook missing")),
        "repair must clear the missing-hook issue: {:?}",
        repaired.issues
    );
}

#[test]
fn managed_hook_health_detects_missing_provider_artifacts_and_repair_recreates_them() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let worktree = tempfile::tempdir().expect("worktree");
    let _hook_bin = stable_hook_bin_guard();
    let providers = [
        (".gwt/opencode", ".gwt/opencode/plugins/gwt-hooks.js"),
        (
            ".gwt/openclaw",
            ".gwt/openclaw/plugins/gwt-hook-bridge/plugin.ts",
        ),
        (".gwt/hermes", ".gwt/hermes/agent-hooks/gwt-hook.sh"),
    ];
    for (root, _) in providers {
        fs::create_dir_all(worktree.path().join(root)).expect("provider root");
    }

    let health = read_managed_hook_health(
        &ManagedHookHealthInput::new(worktree.path())
            .with_runtime_state_path(worktree.path().join("missing-runtime-state.json")),
    );

    assert_eq!(health.status, ManagedHookHealthStatus::NeedsAttention);
    for (_, artifact) in providers {
        assert!(
            health
                .issues
                .iter()
                .any(|issue| issue.contains("managed hook config missing")
                    && issue.contains(artifact)),
            "missing {artifact} health evidence: {:?}",
            health.issues
        );
    }

    let outcome = repair_managed_hook_configs(worktree.path()).expect("repair");

    assert!(outcome.repaired);
    for (_, artifact) in providers {
        assert!(
            worktree.path().join(artifact).is_file(),
            "repair did not recreate {artifact}"
        );
    }
}

#[test]
fn managed_hook_health_keeps_config_issues_after_stop_event() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let worktree = tempfile::tempdir().expect("worktree");
    fs::create_dir_all(worktree.path().join(".codex")).expect("codex dir");
    let runtime_path = worktree.path().join("runtime-state.json");
    let now = "2026-06-17T00:00:00Z".to_string();
    let runtime_state = RuntimeState {
        status: "Stopped".to_string(),
        updated_at: now.clone(),
        last_activity_at: now,
        source_event: "Stop".to_string(),
        pending_discussion: None,
    };
    fs::write(
        &runtime_path,
        serde_json::to_vec_pretty(&runtime_state).expect("serialize runtime state"),
    )
    .expect("write runtime state");

    let health = read_managed_hook_health(
        &ManagedHookHealthInput::new(worktree.path()).with_runtime_state_path(&runtime_path),
    );

    assert_eq!(health.status, ManagedHookHealthStatus::NeedsAttention);
    assert_eq!(health.last_event.as_deref(), Some("Stop"));
    assert!(
        health
            .issues
            .iter()
            .any(|issue| issue.contains(".codex/hooks.json")),
        "{:?}",
        health.issues
    );
}

#[test]
fn managed_hook_repair_preserves_user_hooks_and_top_level_settings() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let worktree = tempfile::tempdir().expect("worktree");
    let hooks_path = worktree.path().join(".codex/hooks.json");
    fs::create_dir_all(hooks_path.parent().expect("hooks parent")).unwrap();
    fs::write(
        &hooks_path,
        serde_json::to_vec_pretty(&json!({
            "customSetting": true,
            "hooks": {
                "Stop": [{
                    "matcher": "*",
                    "hooks": [{
                        "type": "command",
                        "command": "echo user hook"
                    }]
                }]
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let outcome = repair_managed_hook_configs(worktree.path()).expect("repair");

    assert!(outcome.repaired);
    let repaired: serde_json::Value =
        serde_json::from_slice(&fs::read(&hooks_path).expect("read hooks")).unwrap();
    assert_eq!(repaired["customSetting"], true);
    let rendered = serde_json::to_string(&repaired).unwrap();
    assert!(rendered.contains("echo user hook"), "{rendered}");
    assert!(
        hook_config_inspection_text(&rendered).contains("hook event Stop"),
        "{rendered}"
    );
}

#[test]
fn managed_hook_health_reports_binary_skew() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let worktree = tempfile::tempdir().expect("worktree");
    let hooks_path = worktree.path().join(".codex/hooks.json");
    fs::create_dir_all(hooks_path.parent().expect("hooks parent")).unwrap();
    fs::write(
        &hooks_path,
        serde_json::to_vec_pretty(&json!({
            "hooks": {
                "Stop": [{
                    "matcher": "*",
                    "hooks": [{
                        "type": "command",
                        "command": "/tmp/stale-gwtd hook event Stop"
                    }]
                }]
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let health = read_managed_hook_health(
        &ManagedHookHealthInput::new(worktree.path()).with_expected_hook_bin("/tmp/current-gwtd"),
    );

    assert_eq!(health.status, ManagedHookHealthStatus::Degraded);
    assert!(
        health
            .issues
            .iter()
            .any(|issue| issue.contains("binary skew") && issue.contains("/tmp/stale-gwtd")),
        "{:?}",
        health.issues
    );
}

#[test]
fn managed_hook_health_understands_runtime_indirect_fallbacks() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let worktree = tempfile::tempdir().expect("worktree");
    let hook_bin = stable_hook_bin_guard();
    gwt_skills::generate_settings_local(worktree.path()).expect("claude hooks");
    gwt_skills::generate_codex_hooks(worktree.path()).expect("codex hooks");
    let expected_hook_bin = normalized_embedded_path_text(&hook_bin.path().display().to_string());
    let unexpected_worktree = normalized_embedded_path_text(&worktree.path().display().to_string());

    for artifact in [".claude/settings.local.json", ".codex/hooks.json"] {
        let rendered = fs::read_to_string(worktree.path().join(artifact)).unwrap();
        let normalized_rendered = normalized_embedded_path_text(&rendered);
        assert!(
            hook_config_inspection_text(&rendered).contains("GWT_BIN_PATH"),
            "{artifact}: {rendered}"
        );
        assert!(
            normalized_rendered.contains(&expected_hook_bin),
            "{artifact}: {rendered}"
        );
        assert!(
            !normalized_rendered.contains(&unexpected_worktree),
            "{artifact} persisted the tested worktree: {rendered}"
        );
    }

    let health = read_managed_hook_health(
        &ManagedHookHealthInput::new(worktree.path())
            .with_runtime_state_path(worktree.path().join("missing-runtime-state.json"))
            .with_expected_hook_bin(hook_bin.path().display().to_string()),
    );

    assert_ne!(health.status, ManagedHookHealthStatus::Degraded);
    assert!(health.issues.is_empty(), "{:?}", health.issues);
}

#[cfg(unix)]
#[test]
fn managed_hook_health_reports_non_executable_absolute_runtime_fallback() {
    use std::os::unix::fs::PermissionsExt;

    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let worktree = tempfile::tempdir().expect("worktree");
    let fallback_root = tempfile::tempdir().expect("fallback root");
    let fallback = fallback_root.path().join("gwtd");
    fs::write(&fallback, "not executable").unwrap();
    let mut permissions = fs::metadata(&fallback).unwrap().permissions();
    permissions.set_mode(0o644);
    fs::set_permissions(&fallback, permissions).unwrap();
    let hooks_path = worktree.path().join(".codex/hooks.json");
    fs::create_dir_all(hooks_path.parent().expect("hooks parent")).unwrap();
    let hooks = [
        "SessionStart",
        "UserPromptSubmit",
        "PreToolUse",
        "PostToolUse",
        "Stop",
    ]
    .into_iter()
    .map(|event| {
        (
            event.to_string(),
            json!([{
                "matcher": "*",
                "hooks": [{
                    "type": "command",
                    "command": format!(
                        "gwt_bin=\"${{GWT_BIN_PATH:-{}}}\"; \"$gwt_bin\" hook event {event}",
                        fallback.display()
                    )
                }]
            }]),
        )
    })
    .collect::<serde_json::Map<_, _>>();
    fs::write(
        &hooks_path,
        serde_json::to_vec_pretty(&json!({ "hooks": hooks })).unwrap(),
    )
    .unwrap();

    let health = read_managed_hook_health(
        &ManagedHookHealthInput::new(worktree.path())
            .with_runtime_state_path(worktree.path().join("missing-runtime-state.json"))
            .with_expected_hook_bin(fallback.display().to_string()),
    );

    assert_eq!(health.status, ManagedHookHealthStatus::Degraded);
    assert!(
        health.issues.iter().any(|issue| {
            issue.contains("binary not executable")
                && issue.contains(&fallback.display().to_string())
        }),
        "{:?}",
        health.issues
    );
}

#[test]
fn managed_hook_health_reports_missing_bare_runtime_fallback() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let worktree = tempfile::tempdir().expect("worktree");
    {
        let _hook_bin = ScopedEnvOverride::set("GWT_HOOK_BIN", "missing-gwtd-for-health-test");
        gwt_skills::generate_settings_local(worktree.path()).expect("claude hooks");
        gwt_skills::generate_codex_hooks(worktree.path()).expect("codex hooks");
    }
    let _path = ScopedEnvOverride::set("PATH", "");

    let health = read_managed_hook_health(&ManagedHookHealthInput::new(worktree.path()));

    assert_eq!(health.status, ManagedHookHealthStatus::Degraded);
    assert!(
        health.issues.iter().any(|issue| {
            issue.contains("binary missing") && issue.contains("missing-gwtd-for-health-test")
        }),
        "{:?}",
        health.issues
    );
}

#[test]
fn managed_hook_health_reports_missing_explicit_pin_without_rewriting_it() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let worktree = tempfile::tempdir().expect("worktree");
    let missing = worktree.path().join("missing/gwtd");
    let _hook_bin = ScopedEnvOverride::set("GWT_HOOK_BIN", &missing);
    gwt_skills::generate_settings_local(worktree.path()).expect("claude hooks");
    gwt_skills::generate_codex_hooks(worktree.path()).expect("codex hooks");

    let health = read_managed_hook_health(&ManagedHookHealthInput::new(worktree.path()));

    assert_eq!(health.status, ManagedHookHealthStatus::Degraded);
    assert!(
        health
            .issues
            .iter()
            .any(|issue| issue.contains("binary missing")
                && issue.contains(&missing.display().to_string())),
        "{:?}",
        health.issues
    );
}

#[test]
fn managed_hook_health_reports_worktree_local_fallback_once_per_artifact() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let worktree = tempfile::tempdir().expect("worktree");
    let local = worktree.path().join("target/debug/gwtd");
    fs::create_dir_all(local.parent().expect("local parent")).unwrap();
    fs::write(&local, "local").unwrap();
    {
        let _hook_bin = ScopedEnvOverride::set("GWT_HOOK_BIN", &local);
        gwt_skills::generate_settings_local(worktree.path()).expect("claude hooks");
        gwt_skills::generate_codex_hooks(worktree.path()).expect("codex hooks");
    }

    let health = read_managed_hook_health(&ManagedHookHealthInput::new(worktree.path()));

    assert_eq!(health.status, ManagedHookHealthStatus::Degraded);
    let local_issues = health
        .issues
        .iter()
        .filter(|issue| issue.contains("worktree-local binary"))
        .count();
    assert_eq!(
        local_issues, 2,
        "one issue per JSON artifact: {:?}",
        health.issues
    );
}

#[test]
fn managed_hook_health_audits_all_provider_bridge_artifacts() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let worktree = tempfile::tempdir().expect("worktree");
    let local = worktree.path().join("target/debug/gwtd");
    fs::create_dir_all(local.parent().expect("local parent")).unwrap();
    fs::write(&local, "local").unwrap();
    {
        let _hook_bin = ScopedEnvOverride::set("GWT_HOOK_BIN", &local);
        gwt_skills::generate_opencode_hooks(worktree.path()).expect("OpenCode hooks");
        gwt_skills::generate_openclaw_hooks(worktree.path()).expect("OpenClaw hooks");
        gwt_skills::generate_hermes_hooks(worktree.path()).expect("Hermes hooks");
    }

    let health = read_managed_hook_health(&ManagedHookHealthInput::new(worktree.path()));

    assert_eq!(health.status, ManagedHookHealthStatus::Degraded);
    for artifact in ["gwt-hooks.js", "plugin.ts", "gwt-hook.sh"] {
        assert!(
            health.issues.iter().any(|issue| issue.contains(artifact)),
            "missing {artifact} health evidence: {:?}",
            health.issues
        );
    }
}

#[test]
fn managed_hook_health_understands_all_provider_runtime_indirect_fallbacks() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let worktree = tempfile::tempdir().expect("worktree");
    let hook_bin = stable_hook_bin_guard();
    gwt_skills::generate_opencode_hooks(worktree.path()).expect("OpenCode hooks");
    gwt_skills::generate_openclaw_hooks(worktree.path()).expect("OpenClaw hooks");
    gwt_skills::generate_hermes_hooks(worktree.path()).expect("Hermes hooks");
    let expected_hook_bin = normalized_embedded_path_text(&hook_bin.path().display().to_string());
    let unexpected_worktree = normalized_embedded_path_text(&worktree.path().display().to_string());

    for artifact in [
        ".gwt/opencode/plugins/gwt-hooks.js",
        ".gwt/openclaw/plugins/gwt-hook-bridge/plugin.ts",
        ".gwt/hermes/agent-hooks/gwt-hook.sh",
    ] {
        let rendered = fs::read_to_string(worktree.path().join(artifact)).unwrap();
        let normalized_rendered = normalized_embedded_path_text(&rendered);
        assert!(
            hook_config_inspection_text(&rendered).contains("GWT_BIN_PATH"),
            "{artifact}: {rendered}"
        );
        assert!(
            normalized_rendered.contains(&expected_hook_bin),
            "{artifact}: {rendered}"
        );
        assert!(
            !normalized_rendered.contains(&unexpected_worktree),
            "{artifact} persisted the tested worktree: {rendered}"
        );
    }

    let health = read_managed_hook_health(
        &ManagedHookHealthInput::new(worktree.path())
            .with_runtime_state_path(worktree.path().join("missing-runtime-state.json"))
            .with_expected_hook_bin(hook_bin.path().display().to_string()),
    );

    assert_ne!(health.status, ManagedHookHealthStatus::Degraded);
    assert!(health.issues.is_empty(), "{:?}", health.issues);
}

#[test]
fn managed_hook_health_reports_incomplete_codex_managed_entries() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _hook_bin = ScopedEnvOverride::unset("GWT_HOOK_BIN");
    let worktree = tempfile::tempdir().expect("worktree");
    let bin_dir = worktree.path().join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    let gwtd = bin_dir.join(if cfg!(windows) { "gwtd.exe" } else { "gwtd" });
    fs::write(&gwtd, "gwtd").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(&gwtd).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&gwtd, permissions).unwrap();
    }
    let _path = ScopedEnvOverride::set("PATH", &bin_dir);
    let hooks_path = worktree.path().join(".codex/hooks.json");
    fs::create_dir_all(hooks_path.parent().expect("hooks parent")).unwrap();
    fs::write(
        &hooks_path,
        serde_json::to_vec_pretty(&json!({
            "hooks": {
                "Stop": [{
                    "matcher": "*",
                    "hooks": [{
                        "type": "command",
                        "command": "gwtd hook event Stop"
                    }]
                }]
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let health = read_managed_hook_health(&ManagedHookHealthInput::new(worktree.path()));

    assert_eq!(health.status, ManagedHookHealthStatus::NeedsAttention);
    assert!(
        health
            .issues
            .iter()
            .any(|issue| issue.contains("PreToolUse") && issue.contains("missing")),
        "{:?}",
        health.issues
    );
}

#[test]
fn managed_hook_health_projects_slow_profile_records_without_hook_stdout_noise() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let worktree = tempfile::tempdir().expect("worktree");
    let _hook_bin = stable_hook_bin_guard();
    gwt_skills::generate_settings_local(worktree.path()).expect("claude hooks");
    gwt_skills::generate_codex_hooks(worktree.path()).expect("codex hooks");
    let runtime_path = worktree.path().join("runtime-state.json");
    runtime_state::write_for_event(&runtime_path, "PreToolUse").expect("runtime state");
    let profile_path = worktree.path().join(".gwt/hook-profile.jsonl");
    fs::create_dir_all(profile_path.parent().expect("profile parent")).unwrap();
    fs::write(
        &profile_path,
        [
            serde_json::to_string(&json!({
                "event": "PreToolUse",
                "handler": "runtime-state",
                "status": "ok",
                "duration_ms": 12.5,
                "occurred_at": "2026-06-17T00:00:00.000Z"
            }))
            .unwrap(),
            serde_json::to_string(&json!({
                "event": "PreToolUse",
                "handler": "workflow-policy",
                "status": "ok",
                "duration_ms": 1250.25,
                "occurred_at": "2026-06-17T00:00:01.000Z"
            }))
            .unwrap(),
        ]
        .join("\n"),
    )
    .unwrap();

    let health = read_managed_hook_health(
        &ManagedHookHealthInput::new(worktree.path())
            .with_runtime_state_path(&runtime_path)
            .with_profile_path(&profile_path),
    );

    assert_eq!(health.status, ManagedHookHealthStatus::NeedsAttention);
    assert_eq!(health.slow_handlers.len(), 1);
    let slow = &health.slow_handlers[0];
    assert_eq!(slow.event, "PreToolUse");
    assert_eq!(slow.handler, "workflow-policy");
    assert_eq!(slow.status, "ok");
    assert_eq!(
        slow.occurred_at.as_deref(),
        Some("2026-06-17T00:00:01.000Z")
    );
    assert!(slow.duration_ms >= 1250.0, "{slow:?}");
    assert!(
        health
            .issues
            .iter()
            .any(|issue| issue.contains("slow managed hook handler")),
        "{:?}",
        health.issues
    );
}

/// The shape `.codex/hooks.json` carried before the guarded template landed
/// (`b8fa26c04` / `2c660f11e`): a single-stage `${GWT_BIN_PATH:-<bin>}`
/// expansion that invokes the binary with no `command -v` guard, so an
/// unresolvable fallback hard-fails the hook instead of degrading to a no-op.
fn write_legacy_codex_hooks(path: &Path, fallback_bin: &str) {
    fs::create_dir_all(path.parent().expect("hooks parent")).expect("create hooks parent");
    let hooks = [
        "SessionStart",
        "UserPromptSubmit",
        "PreToolUse",
        "PostToolUse",
        "Stop",
    ]
    .into_iter()
    .map(|event| {
        (
            event.to_string(),
            json!([{
                "matcher": "*",
                "hooks": [{
                    "type": "command",
                    "command": format!(
                        "gwt_bin=\"${{GWT_BIN_PATH:-{fallback_bin}}}\"; \"$gwt_bin\" hook event {event}"
                    )
                }]
            }]),
        )
    })
    .collect::<serde_json::Map<_, _>>();
    fs::write(
        path,
        serde_json::to_vec_pretty(&json!({ "hooks": hooks })).expect("serialize legacy hooks"),
    )
    .expect("write legacy hooks");
}

#[test]
fn codex_repair_migrates_only_the_legacy_dispatcher_in_a_shared_event() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let dir = tempfile::tempdir().unwrap();
    let hook_bin = stable_hook_bin_guard();
    let path = dir.path().join(".codex/hooks.json");
    write_legacy_codex_hooks(&path, r"C:\Program Files\GWT\gwtd.exe");
    let mut root: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let groups = root["hooks"]["SessionStart"].as_array_mut().unwrap();
    let legacy = groups[0]["hooks"][0]["command"].as_str().unwrap();
    let before = json!({"matcher":"*", "hooks":[
        {"type":"command","command":format!("echo '{legacy}'")},
        {"type":"command","command":"echo user"}
    ]});
    let after = json!({"matcher":"*", "hooks":[{"type":"command","command":"other-tool"}]});
    groups.insert(0, before.clone());
    groups.push(after.clone());
    fs::write(&path, serde_json::to_vec_pretty(&root).unwrap()).unwrap();

    repair_managed_hook_configs(dir.path()).unwrap();
    let first = fs::read(&path).unwrap();
    let result: serde_json::Value = serde_json::from_slice(&first).unwrap();
    let groups = result["hooks"]["SessionStart"].as_array().unwrap();
    assert_eq!(groups.len(), 3);
    assert_eq!(groups[0], before);
    assert_eq!(groups[2], after);
    let current = groups[1]["hooks"][0]["command"].as_str().unwrap();
    let pin = hook_bin.path().display().to_string();
    assert!(
        gwt_skills::settings_local::codex_event_hook_commands_with_bin(&pin, "SessionStart")
            .iter()
            .any(|candidate| candidate == current)
    );
    let health = read_managed_hook_health(
        &ManagedHookHealthInput::new(dir.path()).with_expected_hook_bin(pin),
    );
    assert!(health.issues.is_empty(), "{:?}", health.issues);
    let report =
        gwt_skills::register_codex_managed_hook_trust(dir.path(), &dir.path().join("config.toml"))
            .unwrap();
    assert!(report.untrusted_gwt_hooks.is_empty(), "{report:?}");
    assert_eq!(report.trusted_entries.len(), 5);
    assert!(report
        .trusted_entries
        .iter()
        .any(|e| e.key.ends_with(":session_start:1:0")));
    repair_managed_hook_configs(dir.path()).unwrap();
    assert_eq!(fs::read(&path).unwrap(), first);
}

/// Encoded transport must remain transparent to the managed-hook auditor.
#[test]
fn powershell_encoded_hook_health_preserves_fallback_audit_and_flags_unsafe_transport() {
    use base64::Engine;

    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let worktree = tempfile::tempdir().expect("worktree");
    let _home = gwt_core::test_support::ScopedGwtHome::set(worktree.path());
    let hook_bin = stable_hook_bin_guard();
    let path = worktree.path().join(".codex/hooks.json");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let write_hooks = |fallback: &Path, encoded: bool| {
        let hooks = ["SessionStart", "UserPromptSubmit", "PreToolUse", "PostToolUse", "Stop"]
            .into_iter()
            .map(|event| {
                let script = format!(
                    "& {{ $gwtBin = if ($env:GWT_BIN_PATH) {{ $env:GWT_BIN_PATH }} else {{ '{}' }}; try {{ & $gwtBin hook event {event} }} catch {{ exit 0 }} }}",
                    fallback.display().to_string().replace('\'', "''")
                );
                let command = if encoded {
                    let bytes: Vec<_> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
                    format!("powershell -NoProfile -EncodedCommand {}", base64::engine::general_purpose::STANDARD.encode(bytes))
                } else {
                    format!("powershell -NoProfile -Command \"{script}\"")
                };
                (event.to_string(), json!([{ "matcher": "*", "hooks": [{ "type": "command", "command": command }] }]))
            })
            .collect::<serde_json::Map<_, _>>();
        fs::write(
            &path,
            serde_json::to_vec(&json!({ "hooks": hooks })).unwrap(),
        )
        .unwrap();
    };
    let input = ManagedHookHealthInput::new(worktree.path())
        .with_expected_hook_bin(hook_bin.path().display().to_string());

    write_hooks(hook_bin.path(), true);
    let healthy = read_managed_hook_health(&input);
    assert!(healthy.issues.is_empty(), "{:?}", healthy.issues);

    write_hooks(&worktree.path().join("missing-gwtd.exe"), true);
    let missing = read_managed_hook_health(&input);
    assert!(
        missing
            .issues
            .iter()
            .any(|issue| issue.starts_with("managed hook binary missing:")),
        "{:?}",
        missing.issues
    );

    write_hooks(hook_bin.path(), false);
    let unsafe_wrapper = read_managed_hook_health(&input);
    assert!(
        unsafe_wrapper
            .issues
            .iter()
            .any(|issue| issue.starts_with("managed hook PowerShell transport unsafe:")),
        "{:?}",
        unsafe_wrapper.issues
    );
}

fn run_git(dir: &Path, args: &[&str]) {
    let output = gwt_core::process::hidden_command("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn init_git_repo(dir: &Path) {
    run_git(dir, &["init", "-q"]);
    run_git(dir, &["config", "user.email", "test@example.com"]);
    run_git(dir, &["config", "user.name", "Test"]);
    run_git(dir, &["commit", "-q", "--allow-empty", "-m", "initial"]);
}

/// #3474 acceptance: the health auditor and the self-heal writer must cover the
/// SAME `.codex/hooks.json` path set. The writer used
/// `CodexHookDiscoveryMode::WorkspaceHome`, which resolves to the repo-root copy
/// for a linked worktree, while the auditor only ever read the worktree-local
/// copy — so a stale worktree-local file could never converge and every Work
/// card stayed red forever.
#[test]
fn codex_hook_audit_and_repair_cover_worktree_local_and_workspace_home_copies() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = tempfile::tempdir().expect("root");
    let repo = root.path().join("repo");
    fs::create_dir_all(&repo).expect("repo dir");
    init_git_repo(&repo);
    let worktree = root.path().join("wt-linked");
    run_git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feature/linked",
            worktree.to_str().expect("worktree path"),
        ],
    );
    let hook_bin = stable_hook_bin_guard();

    let paths = gwt::managed_assets::managed_codex_hook_paths(&worktree);
    assert_eq!(
        paths.len(),
        2,
        "a linked worktree owns two codex hook copies: {paths:?}"
    );
    assert_eq!(
        paths[0],
        worktree.join(".codex/hooks.json"),
        "the worktree-local copy must be managed: {paths:?}"
    );
    assert!(
        !paths[1].starts_with(&worktree) && paths[1].ends_with(".codex/hooks.json"),
        "the workspace-home copy lives outside the worktree: {paths:?}"
    );
    for path in &paths {
        write_legacy_codex_hooks(path, "gwtd");
    }
    assert!(
        repo.join(".codex/hooks.json").is_file(),
        "the workspace-home copy must resolve to the repo root"
    );

    let health = read_managed_hook_health(
        &ManagedHookHealthInput::new(&worktree)
            .with_expected_hook_bin(hook_bin.path().display().to_string()),
    );
    for path in &paths {
        assert!(
            health
                .issues
                .iter()
                .any(|issue| issue.contains(&path.display().to_string())),
            "auditor did not inspect {}: {:?}",
            path.display(),
            health.issues
        );
    }

    let outcome = repair_managed_hook_configs(&worktree).expect("repair");
    assert!(outcome.repaired);

    for path in &paths {
        let rendered = fs::read_to_string(path).expect("read repaired hooks");
        assert!(
            hook_config_inspection_text(&rendered).contains("GWT_BIN_PATH"),
            "{} did not receive the host-native runtime selector: {rendered}",
            path.display()
        );
    }

    let healed = read_managed_hook_health(
        &ManagedHookHealthInput::new(&worktree)
            .with_expected_hook_bin(hook_bin.path().display().to_string()),
    );
    assert!(healed.issues.is_empty(), "{:?}", healed.issues);
}

/// #3474 root cause 3: a legacy hook config whose fallback happens to resolve
/// still hard-fails outside gwt, because the legacy command has no
/// `command -v` guard. The missing guard is its own issue class so the startup
/// self-heal loop breaker (which skips when EVERY issue is
/// `managed hook binary missing:`) can no longer strand a legacy file.
#[test]
fn managed_hook_health_flags_event_commands_without_a_runtime_guard() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let worktree = tempfile::tempdir().expect("worktree");
    let hook_bin = stable_hook_bin_guard();
    write_legacy_codex_hooks(
        &worktree.path().join(".codex/hooks.json"),
        &hook_bin.path().display().to_string(),
    );

    let health = read_managed_hook_health(
        &ManagedHookHealthInput::new(worktree.path())
            .with_expected_hook_bin(hook_bin.path().display().to_string()),
    );

    assert_eq!(health.status, ManagedHookHealthStatus::NeedsAttention);
    assert!(
        health
            .issues
            .iter()
            .any(|issue| issue.contains("managed hook runtime guard missing")
                && issue.contains(".codex/hooks.json")),
        "{:?}",
        health.issues
    );
    assert!(
        !health
            .issues
            .iter()
            .all(|issue| issue.starts_with("managed hook binary missing:")),
        "the startup self-heal loop breaker must not swallow a legacy config: {:?}",
        health.issues
    );

    repair_managed_hook_configs(worktree.path()).expect("repair");

    let healed = read_managed_hook_health(
        &ManagedHookHealthInput::new(worktree.path())
            .with_expected_hook_bin(hook_bin.path().display().to_string()),
    );
    assert!(
        !healed
            .issues
            .iter()
            .any(|issue| issue.contains("runtime guard missing")),
        "a regenerated config must not report the guard issue again: {:?}",
        healed.issues
    );
}

/// #3474 root cause 4: `which` resolves against the *current process's* PATH.
/// A GUI process launched from Finder/Dock inherits launchd's PATH, which lacks
/// the installed app directory, so a bare `gwtd` fallback that resolves fine in
/// the agent's own environment was reported as `managed hook binary missing`
/// and every Work card went red.
#[test]
fn managed_hook_health_resolves_bare_fallback_without_the_process_path() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let worktree = tempfile::tempdir().expect("worktree");
    let installed = stable_hook_bin_guard();
    {
        let _bare = ScopedEnvOverride::set("GWT_HOOK_BIN", "gwtd");
        gwt_skills::generate_codex_hooks(worktree.path()).expect("codex hooks");
    }
    let _bin_path = ScopedEnvOverride::set(gwt_agent::session::GWT_BIN_PATH_ENV, installed.path());
    let _path = ScopedEnvOverride::set("PATH", "");

    let health = read_managed_hook_health(&ManagedHookHealthInput::new(worktree.path()));

    assert!(
        !health
            .issues
            .iter()
            .any(|issue| issue.contains("binary missing")),
        "a bare fallback gwt itself can resolve is not missing: {:?}",
        health.issues
    );
}

/// #3810 AC-6: this repository keeps host-specific Codex hooks local.
/// Other projects remain free to track their own hook configuration.
#[test]
fn repo_codex_hooks_are_untracked_and_ignored() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("repo root")
        .to_path_buf();
    let tracked = gwt_core::process::hidden_command("git")
        .arg("-C")
        .arg(&repo_root)
        .args(["ls-files", "--", ".codex/hooks.json"])
        .output()
        .expect("inspect tracked hook configuration");
    assert!(tracked.status.success(), "{tracked:?}");
    assert!(
        tracked.stdout.is_empty(),
        "host-specific .codex/hooks.json must not be tracked"
    );
    let ignored = gwt_core::process::hidden_command("git")
        .arg("-C")
        .arg(&repo_root)
        .args([
            "check-ignore",
            "--no-index",
            "-v",
            "--",
            ".codex/hooks.json",
        ])
        .output()
        .expect("inspect repository hook exclusion");
    assert!(ignored.status.success(), "{ignored:?}");
    assert!(
        String::from_utf8_lossy(&ignored.stdout).starts_with(".gitignore:"),
        "the repository must ignore generated hooks without machine-local exclusions: {ignored:?}"
    );
}

fn git_porcelain(dir: &Path) -> String {
    let output = gwt_core::process::hidden_command("git")
        .arg("-C")
        .arg(dir)
        .args(["status", "--porcelain"])
        .output()
        .expect("git status");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// Commit the canonical (bare-`gwtd`) managed hook config into a fresh repo so
/// the test starts from the same shape this repository has on `develop`.
fn repo_with_committed_canonical_codex_hooks() -> tempfile::TempDir {
    let repo = tempfile::tempdir().expect("repo");
    init_git_repo(repo.path());
    // Keep generated bytes stable across linked checkouts, regardless of host Git settings.
    run_git(repo.path(), &["config", "core.autocrlf", "false"]);
    {
        let _bare = ScopedEnvOverride::set("GWT_HOOK_BIN", "gwtd");
        gwt_skills::generate_codex_hooks(repo.path()).expect("codex hooks");
    }
    run_git(repo.path(), &["add", "-A"]);
    run_git(repo.path(), &["commit", "-qm", "hooks"]);
    assert!(
        git_porcelain(repo.path()).trim().is_empty(),
        "fixture must start clean"
    );
    repo
}

fn contaminate_canonical_hook_fallback(rendered: &str, fallback: &str) -> String {
    use base64::Engine;

    let mut root: serde_json::Value = serde_json::from_str(rendered).unwrap();
    for groups in root["hooks"].as_object_mut().unwrap().values_mut() {
        for group in groups.as_array_mut().unwrap() {
            for hook in group["hooks"].as_array_mut().unwrap() {
                let command = hook["command"].as_str().unwrap();
                let decoded = gwt_skills::decode_powershell_encoded_command(command);
                let body = decoded.as_deref().unwrap_or(command);
                let contaminated = body
                    .replace("gwt_bin='gwtd'", &format!("gwt_bin='{fallback}'"))
                    .replace("else { 'gwtd' }", &format!("else {{ '{fallback}' }}"));
                assert_ne!(body, contaminated, "fixture must alter the fallback");
                hook["command"] = json!(if decoded.is_some() {
                    let bytes: Vec<_> = contaminated
                        .encode_utf16()
                        .flat_map(u16::to_le_bytes)
                        .collect();
                    format!(
                        "powershell -NoProfile -EncodedCommand {}",
                        base64::engine::general_purpose::STANDARD.encode(bytes)
                    )
                } else {
                    contaminated
                });
            }
        }
    }
    serde_json::to_string_pretty(&root).unwrap()
}

/// #3567 AC-2 / AC-4: a git-TRACKED `.codex/hooks.json` must never receive the
/// materializing machine's absolute binary path. The generated bytes have to
/// converge on the canonical `GWT_BIN_PATH` → `gwtd` fallback so the tracked
/// file stays clean in `git status`; otherwise every worktree is permanently
/// dirty and a `git add -A` commits a path that exists on exactly one machine.
#[test]
fn tracked_codex_hooks_keep_canonical_binary_fallback() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let repo = repo_with_committed_canonical_codex_hooks();
    let installed = stable_hook_bin_guard();

    gwt_skills::generate_codex_hooks(repo.path()).expect("codex hooks");

    let rendered =
        fs::read_to_string(repo.path().join(".codex/hooks.json")).expect("read codex hooks");
    let installed_text = normalized_embedded_path_text(&installed.path().display().to_string());
    assert!(
        !normalized_embedded_path_text(&rendered).contains(&installed_text),
        "a tracked hook config must not embed the materializing machine's path: {rendered}"
    );
    assert!(
        hook_config_inspection_text(&rendered).contains("gwt_bin='gwtd'")
            || hook_config_inspection_text(&rendered).contains("else { 'gwtd' }"),
        "a tracked hook config must keep the canonical bare fallback: {rendered}"
    );
    assert!(
        git_porcelain(repo.path()).trim().is_empty(),
        "materialization must leave a tracked hook config clean, got:\n{}",
        git_porcelain(repo.path())
    );
}

/// #3567 AC-3: an already-contaminated tracked hook config converges back to
/// the canonical form on the next materialization — that regeneration IS the
/// repair path, so no worktree stays pinned to a foreign binary forever.
#[test]
fn contaminated_tracked_codex_hooks_converge_back_to_canonical() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let repo = repo_with_committed_canonical_codex_hooks();
    let hooks_path = repo.path().join(".codex/hooks.json");
    let committed = fs::read_to_string(&hooks_path).expect("read committed hooks");
    let contaminated = contaminate_canonical_hook_fallback(
        &committed,
        "/Users/someone/Workbench/gwt/work/issue-3547/target/debug/gwtd",
    );
    assert_ne!(committed, contaminated, "fixture must actually contaminate");
    fs::write(&hooks_path, &contaminated).expect("write contaminated hooks");
    assert!(!git_porcelain(repo.path()).trim().is_empty());

    let _installed = stable_hook_bin_guard();
    gwt_skills::generate_codex_hooks(repo.path()).expect("codex hooks");

    assert!(
        git_porcelain(repo.path()).trim().is_empty(),
        "regeneration must restore the canonical tracked bytes, got:\n{}",
        git_porcelain(repo.path())
    );
}

/// #4044 AC-3: `develop` already committed an absolute *install* path
/// (`/Applications/GWT.app/Contents/MacOS/gwtd`, PR #4005) into the tracked
/// `.codex/hooks.json`. Repair on any machine must normalize that committed
/// shape back to the canonical bare `gwtd`, and once the canonical bytes are
/// committed, materializing on a machine with a different install path must
/// leave the tracked file clean.
#[test]
fn committed_install_path_in_tracked_codex_hooks_is_normalized_on_repair() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let repo = repo_with_committed_canonical_codex_hooks();
    let hooks_path = repo.path().join(".codex/hooks.json");
    let canonical = fs::read_to_string(&hooks_path).expect("read canonical hooks");
    let committed_install_path = contaminate_canonical_hook_fallback(
        &canonical,
        "/Applications/GWT.app/Contents/MacOS/gwtd",
    );
    assert_ne!(
        canonical, committed_install_path,
        "fixture must embed an install path"
    );
    fs::write(&hooks_path, &committed_install_path).expect("write install-path hooks");
    run_git(repo.path(), &["add", "-A"]);
    run_git(
        repo.path(),
        &[
            "commit",
            "-qm",
            "commit an absolute install path (#4005 shape)",
        ],
    );
    assert!(git_porcelain(repo.path()).trim().is_empty());

    // Machine A: a different install than the committed one repairs the file.
    {
        let installed = stable_hook_bin_guard();
        gwt_skills::generate_codex_hooks(repo.path()).expect("codex hooks");
        let rendered = fs::read_to_string(&hooks_path).expect("read repaired hooks");
        let installed_text = normalized_embedded_path_text(&installed.path().display().to_string());
        assert!(
            !hook_config_inspection_text(&rendered).contains("/Applications/GWT.app"),
            "repair must drop the committed install path: {rendered}"
        );
        assert!(
            !normalized_embedded_path_text(&rendered).contains(&installed_text),
            "repair must not swap in this machine's install path: {rendered}"
        );
        assert_eq!(
            rendered, canonical,
            "repair must converge on the canonical machine-neutral bytes"
        );
    }

    // Commit the normalized bytes, then materialize on "machine B" with yet
    // another install path: the tracked file must stay clean.
    run_git(repo.path(), &["add", "-A"]);
    run_git(
        repo.path(),
        &["commit", "-qm", "normalize hooks to canonical gwtd"],
    );
    assert!(git_porcelain(repo.path()).trim().is_empty());
    {
        let _other_machine = stable_hook_bin_guard();
        gwt_skills::generate_codex_hooks(repo.path()).expect("codex hooks");
    }
    assert!(
        git_porcelain(repo.path()).trim().is_empty(),
        "a canonical tracked hook config must stay clean on every machine, got:\n{}",
        git_porcelain(repo.path())
    );
}

/// #3567 AC-1 (revised): repo-wide repair may keep running, but it must never
/// propagate the repairing worktree's own build output as another worktree's
/// fallback. Repairing a second worktree while `GWT_HOOK_BIN` points at a
/// worktree-local `target/debug/gwtd` leaves that worktree canonical.
#[test]
fn repairing_another_worktree_never_writes_a_worktree_local_build_path() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let repo = repo_with_committed_canonical_codex_hooks();
    let other = tempfile::tempdir().expect("linked worktree root");
    let linked = other.path().join("issue-b");
    run_git(
        repo.path(),
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "work/issue-b",
            linked.to_str().expect("linked path"),
        ],
    );
    assert!(git_porcelain(&linked).trim().is_empty());

    let repairing_build_output = repo
        .path()
        .join("work/issue-3547/target/debug")
        .join(if cfg!(windows) { "gwtd.exe" } else { "gwtd" });
    let _hook_bin = ScopedEnvOverride::set("GWT_HOOK_BIN", &repairing_build_output);

    gwt_skills::generate_codex_hooks_for_mode(
        &linked,
        gwt_skills::CodexHookDiscoveryMode::WorktreeLocal,
    )
    .expect("codex hooks");

    let rendered = fs::read_to_string(linked.join(".codex/hooks.json")).expect("read codex hooks");
    assert!(
        !normalized_embedded_path_text(&rendered).contains("/target/debug/"),
        "another worktree's build output must never be written: {rendered}"
    );
    assert!(
        git_porcelain(&linked).trim().is_empty(),
        "repairing worktree B must leave its tracked hook config clean, got:\n{}",
        git_porcelain(&linked)
    );
}

/// #3567 AC-1 (revised), untracked half: `.claude/settings.local.json` is
/// machine-local, so it keeps an absolute pin — but never one owned by a
/// DIFFERENT checkout. A `cargo clean` or a worktree removal over there would
/// silently turn every hook in this worktree into a no-op.
#[test]
fn another_checkouts_build_output_is_never_pinned_into_this_worktree() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = tempfile::tempdir().expect("root");
    let other_checkout = root.path().join("work/issue-3547");
    let worktree = root.path().join("work/issue-3567");
    fs::create_dir_all(&worktree).expect("worktree");
    let foreign_build_output =
        other_checkout
            .join("target/debug")
            .join(if cfg!(windows) { "gwtd.exe" } else { "gwtd" });
    let _hook_bin = ScopedEnvOverride::set("GWT_HOOK_BIN", &foreign_build_output);

    gwt_skills::generate_settings_local(&worktree).expect("claude settings");

    let rendered =
        fs::read_to_string(worktree.join(".claude/settings.local.json")).expect("read settings");
    assert!(
        !normalized_embedded_path_text(&rendered).contains("issue-3547"),
        "another checkout's build output must never be pinned here: {rendered}"
    );
}

/// #3567: a developer running their OWN `target/debug/gwtd` still gets it
/// pinned inside their own checkout — the sanitization is about foreign
/// checkouts, not about banning development builds.
#[test]
fn own_build_output_is_still_pinned_inside_its_own_checkout() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let checkout = tempfile::tempdir().expect("checkout");
    let own_build_output =
        checkout
            .path()
            .join("target/debug")
            .join(if cfg!(windows) { "gwtd.exe" } else { "gwtd" });
    let _hook_bin = ScopedEnvOverride::set("GWT_HOOK_BIN", &own_build_output);

    gwt_skills::generate_settings_local(checkout.path()).expect("claude settings");

    let rendered = fs::read_to_string(checkout.path().join(".claude/settings.local.json"))
        .expect("read settings");
    assert!(
        normalized_embedded_path_text(&rendered).contains(&normalized_embedded_path_text(
            &own_build_output.display().to_string()
        )),
        "a checkout's own build output stays pinned for its own hooks: {rendered}"
    );
}

/// #3567: the health auditor derives the same per-path expectation as the
/// generator. Without this the canonical tracked file is reported as "binary
/// skew" against the running binary's absolute path, and startup self-heal
/// rewrites it on every boot — the loop that keeps every worktree dirty.
#[test]
fn tracked_canonical_hook_config_is_not_reported_as_binary_skew() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let repo = repo_with_committed_canonical_codex_hooks();
    let installed = stable_hook_bin_guard();

    let health = read_managed_hook_health(
        &ManagedHookHealthInput::new(repo.path())
            .with_expected_hook_bin(installed.path().display().to_string()),
    );

    assert!(
        !health
            .issues
            .iter()
            .any(|issue| issue.contains("binary skew")),
        "a canonical tracked hook config is the expected shape: {:?}",
        health.issues
    );
}

#[test]
fn managed_hook_health_snapshot_is_reused_and_refreshes_on_next_projection() {
    use gwt::cli::hook::health::ManagedHookFailureSnapshot;
    use gwt_core::error_ledger::{record, ErrorKind, ErrorRecord, ErrorTarget};

    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().unwrap();
    let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(home.path());
    let worktree = home.path().join("repo");
    fs::create_dir(&worktree).unwrap();
    let mut input = ManagedHookHealthInput::new(&worktree);
    input.runtime_state_path = None;
    input.expected_hook_bin = None;
    let snapshot = ManagedHookFailureSnapshot::read();
    let before = snapshot.read_health(&input);
    let failure = record(ErrorRecord::new(
        ErrorKind::HookFailure,
        "test failure",
        ErrorTarget {
            project_root: Some(worktree.display().to_string()),
            ..Default::default()
        },
    ))
    .unwrap();

    assert_eq!(
        snapshot.read_health(&input),
        before,
        "one projection must not reread the ledger"
    );
    let refreshed = ManagedHookFailureSnapshot::read();
    let health = refreshed.read_health(&input);
    assert_eq!(health, read_managed_hook_health(&input));
    assert_eq!(health.status, ManagedHookHealthStatus::Degraded);
    assert!(health
        .issues
        .iter()
        .any(|issue| issue.contains(&failure.id)));
    input.worktree_root = home.path().join("other");
    fs::create_dir(&input.worktree_root).unwrap();
    assert!(
        !refreshed
            .read_health(&input)
            .issues
            .iter()
            .any(|issue| issue.contains(&failure.id)),
        "shared snapshot must preserve worktree filtering"
    );
}

/// Issue #3541 AC-2 / AC-5: a handler failure must surface in `hook.health`,
/// and a later successful event must turn it into "recovered" evidence
/// instead of erasing it back to an empty `issues` list.
#[test]
fn managed_hook_health_retains_failure_evidence_after_a_later_success() {
    use gwt::cli::{dispatch, TestEnv};
    use gwt_agent::{runtime_state_path, AgentId, Session};

    fn argv(strs: &[&str]) -> Vec<String> {
        strs.iter().map(std::string::ToString::to_string).collect()
    }

    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().expect("isolated home");
    let gwt_home = home.path().join(".gwt");
    let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(&gwt_home);
    let worktree = home.path().join("repo");
    fs::create_dir_all(&worktree).expect("worktree");
    let sessions_dir = gwt_home.join("sessions");
    let mut session = Session::new(&worktree, "work/issue-3541", AgentId::Codex);
    session.linked_issue_number = Some(3541);
    session.save(&sessions_dir).expect("session metadata");
    let runtime_path = runtime_state_path(&sessions_dir, &session.id);
    fs::create_dir_all(&runtime_path).expect("invalid runtime-state destination");

    let _gwt_session_id = ScopedEnvOverride::set("GWT_SESSION_ID", &session.id);
    let _runtime_path = ScopedEnvOverride::set("GWT_SESSION_RUNTIME_PATH", &runtime_path);
    let _profile_path = ScopedEnvOverride::unset("GWT_HOOK_PROFILE_PATH");
    let _forward_url = ScopedEnvOverride::unset("GWT_HOOK_FORWARD_URL");
    let _forward_token = ScopedEnvOverride::unset("GWT_HOOK_FORWARD_TOKEN");
    let _codex_thread_id = ScopedEnvOverride::unset("CODEX_THREAD_ID");
    let _hook_bin = stable_hook_bin_guard();
    gwt_skills::generate_settings_local(&worktree).expect("claude hooks");
    gwt_skills::generate_codex_hooks(&worktree).expect("codex hooks");

    let payload = json!({
        "session_id": "provider-session",
        "cwd": worktree.display().to_string(),
        "tool_name": "Bash",
        "tool_input": { "command": "pwd" }
    })
    .to_string();

    let mut failure_env = TestEnv::new(worktree.clone());
    failure_env.stdin = payload.clone();
    let failure_code = dispatch(
        &mut failure_env,
        &argv(&["gwtd", "hook", "event", "PreToolUse"]),
    );
    assert_eq!(failure_code, 1, "runtime-state failure must exit 1");

    let failed_health = read_managed_hook_health(
        &ManagedHookHealthInput::new(&worktree).with_runtime_state_path(&runtime_path),
    );
    assert_eq!(
        failed_health.status,
        ManagedHookHealthStatus::Degraded,
        "{failed_health:?}"
    );
    let failed_issues = failed_health.issues.join("\n");
    for expected in ["PreToolUse/runtime-state", "unresolved", "errors.list"] {
        assert!(
            failed_issues.contains(expected),
            "unresolved failure health must retain {expected:?}: {failed_issues}"
        );
    }

    fs::remove_dir_all(&runtime_path).expect("remove invalid runtime-state destination");
    let mut success_env = TestEnv::new(worktree.clone());
    success_env.stdin = payload;
    let success_code = dispatch(
        &mut success_env,
        &argv(&["gwtd", "hook", "event", "PostToolUse"]),
    );
    assert_eq!(
        success_code,
        0,
        "later event must succeed in the same session: {}",
        String::from_utf8_lossy(&success_env.stderr)
    );
    gwt::cli::hook::health::record_managed_hook_self_healed(&worktree).expect("self-healed marker");

    let health = read_managed_hook_health(
        &ManagedHookHealthInput::new(&worktree).with_runtime_state_path(&runtime_path),
    );

    assert_eq!(health.last_event.as_deref(), Some("PostToolUse"));
    assert_eq!(
        health.status,
        ManagedHookHealthStatus::NeedsAttention,
        "recovered but unacknowledged failure must not become Ready/SelfHealed: {health:?}"
    );
    let issues = health.issues.join("\n");
    for expected in ["PreToolUse/runtime-state", "recovered", "errors.list"] {
        assert!(
            issues.contains(expected),
            "hook.health issues must retain {expected:?}: {issues}"
        );
    }
    assert!(
        !issues.contains("unresolved"),
        "a later success must be reported as recovery, not as an open failure: {issues}"
    );
}

#[test]
fn managed_hook_completion_distinguishes_a_policy_denial_from_normal_output() {
    use gwt::cli::{dispatch, TestEnv};
    use gwt_agent::{runtime_state_path, AgentId, Session};
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().unwrap();
    let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(home.path().join(".gwt"));
    let worktree = home.path().join("repo");
    fs::create_dir(&worktree).unwrap();
    let session = Session::new(&worktree, "work/issue-6622", AgentId::ClaudeCode);
    let sessions = gwt_core::paths::gwt_sessions_dir();
    session.save(&sessions).unwrap();
    let runtime = runtime_state_path(&sessions, &session.id);
    gwt_agent::SessionRuntimeState::new(gwt_agent::AgentStatus::Running)
        .save(&runtime)
        .unwrap();
    let _session = ScopedEnvOverride::set("GWT_SESSION_ID", &session.id);
    let _runtime = ScopedEnvOverride::set("GWT_SESSION_RUNTIME_PATH", &runtime);
    let _forward = ScopedEnvOverride::unset("GWT_HOOK_FORWARD_URL");
    for (command, exit, outcome) in [
        ("gh issue edit 1 --title blocked", 2, "blocked"),
        ("pwd", 0, "normal"),
    ] {
        let mut env = TestEnv::new(worktree.clone());
        env.stdin = json!({"tool_name":"Bash", "tool_input":{"command":command}, "cwd":worktree})
            .to_string();
        let code = dispatch(
            &mut env,
            &["gwtd", "hook", "event", "PreToolUse"].map(str::to_string),
        );
        assert_eq!(code, exit, "{}", String::from_utf8_lossy(&env.stderr));
        let wire: serde_json::Value = serde_json::from_slice(&fs::read(&runtime).unwrap()).unwrap();
        assert_eq!(wire["last_completed_hook_outcome"], outcome);
        assert!(wire["last_completed_hook_event_at"].is_string());
    }
}

// Issue #4370: the Active Work projection reads hook health once per Work row
// and used to re-audit every worktree's managed hook surface on every build.
// The surface audit is now reused across snapshots until the surface changes.
mod surface_audit_cache {
    use std::{fs, path::Path, time::Instant};

    use gwt::cli::hook::health::{
        ManagedHookFailureSnapshot, ManagedHookHealthInput, ManagedHookHealthStatus,
    };

    fn write_surface(worktree: &Path, hooks_json: &str) {
        for artifact in [".claude/settings.local.json", ".codex/hooks.json"] {
            let path = worktree.join(artifact);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, hooks_json).unwrap();
        }
    }

    fn projection_input(worktree: &Path) -> ManagedHookHealthInput {
        let mut input = ManagedHookHealthInput::new(worktree);
        input.expected_hook_bin = None;
        input.runtime_state_path = None;
        input
    }

    #[test]
    fn unchanged_surface_is_reused_across_snapshots_without_a_fresh_audit() {
        let _env_lock = super::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("gwt home");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let worktree = tempfile::tempdir().expect("worktree");
        write_surface(worktree.path(), "{}");
        let input = projection_input(worktree.path());

        let first = ManagedHookFailureSnapshot::read();
        let first_health = first.read_health(&input);
        assert_eq!(first.surface_audit_stats().refreshed, 1);
        assert_eq!(first.surface_audit_stats().reused, 0);

        let second = ManagedHookFailureSnapshot::read();
        let second_health = second.read_health(&input);
        assert_eq!(
            second.surface_audit_stats().refreshed,
            0,
            "unchanged surface re-audited"
        );
        assert_eq!(second.surface_audit_stats().reused, 1);
        assert_eq!(second_health, first_health);
        assert!(second_health
            .issues
            .iter()
            .any(|issue| issue.contains("managed hook event missing: SessionStart")));
    }

    #[test]
    fn removed_and_rewritten_hook_surfaces_refresh_on_the_next_snapshot() {
        let _env_lock = super::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("gwt home");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let worktree = tempfile::tempdir().expect("worktree");
        write_surface(worktree.path(), "{}");
        let input = projection_input(worktree.path());
        let warm = ManagedHookFailureSnapshot::read();
        let warm_health = warm.read_health(&input);
        assert_eq!(warm_health.status, ManagedHookHealthStatus::NeedsAttention);

        // Hook removal: the Codex config disappears.
        let codex_hooks = worktree.path().join(".codex/hooks.json");
        fs::remove_file(&codex_hooks).unwrap();
        let after_removal = ManagedHookFailureSnapshot::read();
        let health = after_removal.read_health(&input);
        assert_eq!(after_removal.surface_audit_stats().refreshed, 1);
        assert!(
            health
                .issues
                .iter()
                .any(|issue| issue.contains("managed hook config missing")),
            "{:?}",
            health.issues
        );

        // Generated file update: the config comes back with different content.
        fs::write(&codex_hooks, "{\"hooks\": 1").unwrap();
        let after_rewrite = ManagedHookFailureSnapshot::read();
        let health = after_rewrite.read_health(&input);
        assert_eq!(after_rewrite.surface_audit_stats().refreshed, 1);
        assert_eq!(health.status, ManagedHookHealthStatus::Degraded);
        assert!(
            health
                .issues
                .iter()
                .any(|issue| issue.contains("managed hook config is not valid JSON")),
            "{:?}",
            health.issues
        );

        // Surface removal: no gwt surface at all reports Inactive again.
        fs::remove_dir_all(worktree.path().join(".claude")).unwrap();
        fs::remove_dir_all(worktree.path().join(".codex")).unwrap();
        let after_teardown = ManagedHookFailureSnapshot::read();
        let health = after_teardown.read_health(&input);
        assert_eq!(after_teardown.surface_audit_stats().refreshed, 1);
        assert_eq!(health.status, ManagedHookHealthStatus::Inactive);
        assert!(health.issues.is_empty(), "{:?}", health.issues);
    }

    #[test]
    fn expected_binary_change_invalidates_the_cached_audit() {
        let _env_lock = super::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("gwt home");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let worktree = tempfile::tempdir().expect("worktree");
        write_surface(worktree.path(), "{}");
        let mut input = projection_input(worktree.path());
        ManagedHookFailureSnapshot::read().read_health(&input);

        input.expected_hook_bin = Some("/opt/gwt/other-gwtd".to_string());
        let snapshot = ManagedHookFailureSnapshot::read();
        snapshot.read_health(&input);
        assert_eq!(snapshot.surface_audit_stats().refreshed, 1);
    }

    /// AC-2: with 592 Work rows the cached build must finish inside 5 seconds
    /// and must not re-audit a single unchanged row.
    #[test]
    fn five_hundred_ninety_two_rows_reuse_every_unchanged_surface_within_budget() {
        let _env_lock = super::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("gwt home");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let root = tempfile::tempdir().expect("worktrees");
        let rows = 592;
        let worktrees = (0..rows)
            .map(|index| {
                let worktree = root.path().join(format!("work-{index}"));
                write_surface(&worktree, "{}");
                worktree
            })
            .collect::<Vec<_>>();
        let inputs = worktrees
            .iter()
            .map(|worktree| projection_input(worktree))
            .collect::<Vec<_>>();

        let cold = ManagedHookFailureSnapshot::read();
        let cold_started = Instant::now();
        for input in &inputs {
            cold.read_health(input);
        }
        let cold_elapsed = cold_started.elapsed();
        assert_eq!(cold.surface_audit_stats().refreshed, rows);

        let warm = ManagedHookFailureSnapshot::read();
        let warm_started = gwt_core::test_support::thread_cpu_time();
        for input in &inputs {
            warm.read_health(input);
        }
        let warm_used = gwt_core::test_support::thread_cpu_time() - warm_started;
        eprintln!(
            "hook health surface audit: rows={rows} cold={}ms warm={}ms of CPU",
            cold_elapsed.as_millis(),
            warm_used.as_millis()
        );
        assert_eq!(warm.surface_audit_stats().refreshed, 0);
        assert_eq!(warm.surface_audit_stats().reused, rows);
        assert!(
            warm_used.as_secs() < 5,
            "warm build used {}ms of CPU",
            warm_used.as_millis()
        );
    }
}

/// Issue #5120: selection and health must observe one runtime read per projection.
#[test]
fn runtime_state_is_shared_within_a_projection_and_refreshes_on_the_next() {
    use gwt::cli::hook::health::ManagedHookFailureSnapshot;

    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().unwrap();
    let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(home.path());
    let worktree = tempfile::tempdir().unwrap();
    let runtime_path = worktree.path().join("runtime.json");
    runtime_state::write_for_event(&runtime_path, "PreToolUse").unwrap();
    let input = ManagedHookHealthInput::new(worktree.path()).with_runtime_state_path(&runtime_path);
    let snapshot = ManagedHookFailureSnapshot::default();
    assert_eq!(
        snapshot.read_health(&input).last_event.as_deref(),
        Some("PreToolUse")
    );

    runtime_state::write_for_event(&runtime_path, "UserPromptSubmit").unwrap();
    assert_eq!(
        snapshot.read_health(&input).last_event.as_deref(),
        Some("PreToolUse")
    );
    assert_eq!(
        ManagedHookFailureSnapshot::default()
            .read_health(&input)
            .last_event
            .as_deref(),
        Some("UserPromptSubmit")
    );
    fs::write(&runtime_path, "invalid runtime JSON").unwrap();
    let invalid = ManagedHookFailureSnapshot::default().read_health(&input);
    assert_eq!(invalid.status, ManagedHookHealthStatus::Degraded);
    assert!(invalid
        .issues
        .iter()
        .any(|issue| issue.contains("runtime state could not be read")));
    fs::remove_file(&runtime_path).unwrap();
    let missing = ManagedHookFailureSnapshot::default().read_health(&input);
    assert_eq!(missing.last_event, None);
    assert!(!missing
        .issues
        .iter()
        .any(|issue| issue.contains("runtime state could not be read")));
}

/// Unchanged mtime/length must reuse the previous decoded result without rereading JSON.
#[test]
fn runtime_state_reuses_the_previous_projection_when_the_stamp_is_unchanged() {
    use gwt::cli::hook::health::ManagedHookFailureSnapshot;

    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().unwrap();
    let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(home.path());
    let worktree = tempfile::tempdir().unwrap();
    let runtime_path = worktree.path().join("runtime.json");
    runtime_state::write_for_event(&runtime_path, "PreToolUse").unwrap();
    let original = fs::read(&runtime_path).unwrap();
    let stamp = fs::metadata(&runtime_path).unwrap().modified().unwrap();
    let input = ManagedHookHealthInput::new(worktree.path()).with_runtime_state_path(&runtime_path);
    let first = ManagedHookFailureSnapshot::default().read_health(&input);
    // Same-sized corrupt content proves the second projection does not read it.
    fs::write(&runtime_path, vec![b'x'; original.len()]).unwrap();
    fs::File::options()
        .write(true)
        .open(&runtime_path)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(stamp))
        .unwrap();
    assert_eq!(
        ManagedHookFailureSnapshot::default().read_health(&input),
        first
    );
}

/// Issue #4257: a bare fallback such as `gwtd` is resolved by walking the whole
/// PATH (~11ms per lookup on a 59-entry Windows PATH), and the answer depends
/// only on process-wide state. One projection shares one snapshot across every
/// Work row, so it must resolve each distinct binary once per projection, not
/// once per command per event per row.
#[test]
fn shared_snapshot_resolves_each_bare_hook_binary_once() {
    use gwt::cli::hook::health::ManagedHookFailureSnapshot;

    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _no_hook_bin = ScopedEnvOverride::unset("GWT_HOOK_BIN");
    let command = |event: &str| {
        format!(
            "gwt_bin=\"${{GWT_BIN_PATH:-}}\"; if [ -z \"$gwt_bin\" ]; then gwt_bin='gwtd'; fi; \
             if command -v \"$gwt_bin\" >/dev/null 2>&1; then \"$gwt_bin\" hook event {event}; \
             else true; fi"
        )
    };
    let mut hooks = serde_json::Map::new();
    for event in [
        "PreToolUse",
        "PostToolUse",
        "SessionStart",
        "Stop",
        "UserPromptSubmit",
    ] {
        hooks.insert(
            event.to_string(),
            json!([{ "matcher": "*", "hooks": [{ "type": "command", "command": command(event) }] }]),
        );
    }
    let bare_fallback_hooks = serde_json::to_string_pretty(&json!({ "hooks": hooks })).unwrap();
    let worktrees = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    for worktree in &worktrees {
        fs::create_dir_all(worktree.path().join(".codex")).unwrap();
        fs::write(
            worktree.path().join(".codex/hooks.json"),
            &bare_fallback_hooks,
        )
        .unwrap();
    }

    let snapshot = ManagedHookFailureSnapshot::default();
    for worktree in &worktrees {
        let mut input = ManagedHookHealthInput::new(worktree.path());
        input.runtime_state_path = None;
        let shared = snapshot.read_health(&input);
        let fresh = ManagedHookFailureSnapshot::default().read_health(&input);
        assert_eq!(shared, fresh);
    }

    assert_eq!(
        snapshot.resolved_hook_binaries(),
        1,
        "10 bare `gwtd` commands across two worktrees must resolve once"
    );
}

#[test]
fn pm_runtime_hook_health_and_repair_follow_runtime_assets() {
    let _lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().unwrap();
    let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
    let _bin = stable_hook_bin_guard();
    let worktree = gwt::pm_registry::pm_worktree_path_for_repo_path(&home.path().join("repo"));
    fs::create_dir_all(worktree.join(".claude/skills/project")).unwrap();
    gwt::managed_assets::refresh_managed_gwt_assets_for_pm_worktree(&worktree).unwrap();
    let runtime = gwt::pm_registry::pm_runtime_dir_for_pm_worktree(&worktree).unwrap();
    assert_eq!(
        gwt::managed_assets::managed_codex_hook_paths(&worktree),
        vec![runtime.join(".codex/hooks.json")],
        "the Codex health reader must follow the PM materialization root"
    );
    let mut input = ManagedHookHealthInput::new(&worktree);
    input.runtime_state_path = None;
    let healthy = read_managed_hook_health(&input);
    let false_missing = healthy
        .issues
        .iter()
        .any(|issue| issue.contains("managed hook config missing"));
    // Mutate only a runtime artifact: changing the project directory here
    // would accidentally invalidate a cache that watches the wrong root.
    let runtime_hooks = runtime.join(".claude/settings.local.json");
    fs::write(&runtime_hooks, "{invalid-json").unwrap();
    let damaged = read_managed_hook_health(&input);
    let outcome = repair_managed_hook_configs(&worktree).unwrap();
    let repaired_json =
        serde_json::from_str::<serde_json::Value>(&fs::read_to_string(runtime_hooks).unwrap())
            .is_ok();
    assert_eq!(
        (
            false_missing,
            damaged.issues.is_empty(),
            outcome.repaired,
            repaired_json
        ),
        (false, false, true, true),
        "healthy={:?}; damaged={:?}",
        healthy.issues,
        damaged.issues
    );
    assert!(
        !read_managed_hook_health(&input)
            .issues
            .iter()
            .any(|issue| issue.contains("not valid JSON")),
        "repair must also invalidate the cached runtime audit"
    );
    init_git_repo(&worktree);
    run_git(&worktree, &["config", "core.hooksPath", ".husky/_"]);
    fs::create_dir_all(worktree.join(".husky")).unwrap();
    fs::write(worktree.join(".husky/commit-msg"), "#!/bin/sh\nexit 0\n").unwrap();
    gwt::managed_assets::regenerate_existing_managed_hook_configs(&worktree).unwrap();
    assert!(
        worktree.join(".husky/_/commit-msg").is_file(),
        "startup self-heal must restore Git hooks in the canonical checkout"
    );
    assert!(!runtime.join(".husky").exists());
}
