use std::path::Path;

#[cfg(unix)]
use std::{path::PathBuf, process::Output};

use gwt::{
    refresh_existing_managed_gwt_assets_for_worktree, refresh_managed_gwt_assets_for_agent,
    refresh_managed_gwt_assets_for_agent_with_codex_hook_discovery_mode,
    refresh_managed_gwt_assets_for_worktree,
};
use gwt_agent::AgentId;
use gwt_core::process::hidden_command;
use gwt_skills::settings_local::{hook_bin_override, ScopedHookBin};
use gwt_skills::{CodexHookDiscoveryMode, ManagedAssetTarget};
use serde_json::Value;
use tempfile::tempdir;

/// Read the delivered router and its workflow references, rather than assuming
/// that the operating contract lives entirely in SKILL.md.
fn read_skill_contract(skill_path: &Path) -> String {
    let router = std::fs::read_to_string(skill_path)
        .unwrap_or_else(|error| panic!("read {}: {error}", skill_path.display()));
    let mut contract = router.clone();
    for link in router.split("](references/").skip(1) {
        let relative = link.split(')').next().expect("reference link target");
        let path = skill_path
            .parent()
            .expect("skill directory")
            .join("references")
            .join(relative);
        contract.push('\n');
        contract.push_str(
            &std::fs::read_to_string(&path)
                .unwrap_or_else(|error| panic!("read {}: {error}", path.display())),
        );
    }
    contract
}

/// SPEC #3245 FR-004 / AC-1: the coordination guidance no longer branches by
/// session kind. Every materialization gets the single guidance including the
/// `workspace.update` Work-state instruction; the curation framing that told
/// intake sessions they "produce no Work" is gone (#3379 contradiction).
#[test]
fn coordination_guidance_is_identical_for_all_session_kinds() {
    fn materialize_and_read(is_ephemeral: bool) -> String {
        let dir = tempdir().expect("tempdir");
        run_git(dir.path(), &["init", "-q"]);
        let cli_bin = dir.path().join("bin/gwtd");
        std::fs::create_dir_all(cli_bin.parent().expect("bin parent")).expect("create bin dir");
        std::fs::write(&cli_bin, "#!/bin/sh\n").expect("write cli bin");
        let _cli_bin_guard = ScopedHookBin::set(&cli_bin);

        refresh_managed_gwt_assets_for_agent_with_codex_hook_discovery_mode(
            dir.path(),
            &AgentId::ClaudeCode,
            CodexHookDiscoveryMode::WorkspaceHome,
            is_ephemeral,
        )
        .expect("materialize managed assets");

        read_skill_contract(&dir.path().join(".claude/skills/gwt-coordination/SKILL.md"))
    }

    let intake = materialize_and_read(true);
    let execution = materialize_and_read(false);
    assert!(
        execution.contains("The parent owns final Work delivery")
            && execution.contains("Do not call `workspace.*`, `execution.*`, `build.*`, or `pr.*`"),
        "managed launch materialization must preserve the delegated helper authority boundary"
    );
    assert_eq!(
        intake, execution,
        "guidance must be identical for every session kind (single guidance, FR-004)"
    );
    assert!(
        intake.contains(r#""operation":"workspace.update""#),
        "the single guidance must keep the workspace.update Work-state instruction"
    );
    assert!(
        !intake.contains("intake sessions produce no Work"),
        "the curation framing must be gone from the single guidance"
    );
}

/// SPEC #3245 FR-003 / AC-1: every session kind receives the full skill set.
/// The reduced (curation) skill set is removed — implementation skills stay
/// available in intake-kind materializations too.
#[test]
fn intake_materialize_keeps_full_skill_set() {
    fn materialize(is_ephemeral: bool) -> tempfile::TempDir {
        let dir = tempdir().expect("tempdir");
        run_git(dir.path(), &["init", "-q"]);
        let cli_bin = dir.path().join("bin/gwtd");
        std::fs::create_dir_all(cli_bin.parent().expect("bin parent")).expect("create bin dir");
        std::fs::write(&cli_bin, "#!/bin/sh\n").expect("write cli bin");
        let _cli_bin_guard = ScopedHookBin::set(&cli_bin);
        refresh_managed_gwt_assets_for_agent_with_codex_hook_discovery_mode(
            dir.path(),
            &AgentId::ClaudeCode,
            CodexHookDiscoveryMode::WorkspaceHome,
            is_ephemeral,
        )
        .expect("materialize managed assets");
        dir
    }

    let intake = materialize(true);
    assert!(
        intake
            .path()
            .join(".claude/skills/gwt-execute/SKILL.md")
            .exists(),
        "intake must keep the implementation skill gwt-execute (full set)"
    );
    assert!(
        intake
            .path()
            .join(".claude/skills/gwt-register-issue/SKILL.md")
            .exists(),
        "intake must keep registration skills"
    );

    let execution = materialize(false);
    assert!(
        execution
            .path()
            .join(".claude/skills/gwt-execute/SKILL.md")
            .exists(),
        "execution must keep the full skill set"
    );
}

/// SPEC #3245 FR-003: an intake lane file no longer changes the distributed
/// skill set — envless re-materialization (e.g. the GUI front door) writes
/// the full set exactly like every other worktree.
#[test]
fn envless_rematerialize_keeps_full_skill_set_for_intake_lane_file() {
    let dir = tempdir().expect("tempdir");
    run_git(dir.path(), &["init", "-q"]);
    let cli_bin = dir.path().join("bin/gwtd");
    std::fs::create_dir_all(cli_bin.parent().expect("bin parent")).expect("create bin dir");
    std::fs::write(&cli_bin, "#!/bin/sh\n").expect("write cli bin");
    let _cli_bin_guard = ScopedHookBin::set(&cli_bin);

    refresh_managed_gwt_assets_for_agent(dir.path(), &AgentId::ClaudeCode)
        .expect("materialize managed assets");

    assert!(
        dir.path()
            .join(".claude/skills/gwt-execute/SKILL.md")
            .exists(),
        "an intake lane file must not reduce the distributed skill set"
    );
    assert!(
        dir.path()
            .join(".claude/skills/gwt-register-issue/SKILL.md")
            .exists(),
        "registration skills stay distributed everywhere"
    );
}

/// #3374: an ephemeral intake worktree must surface the embedded (binary)
/// skill bundle even where the project tracks gwt skills — the gwt repo
/// itself tracks `.claude/skills/**`, so a stale-base worktree would
/// otherwise pin months-old guidance that managed-asset distribution
/// refuses to heal. Execution worktrees keep the tracked copies (SPEC #1942).
#[test]
fn intake_materialize_overrides_stale_tracked_gwt_skills() {
    fn materialize_with_stale_tracked(is_ephemeral: bool) -> tempfile::TempDir {
        let dir = tempdir().expect("tempdir");
        run_git(dir.path(), &["init", "-q"]);
        // A stale tracked copy of a curation skill (survives the reduced set).
        let skill = dir
            .path()
            .join(".claude/skills/gwt-register-issue/SKILL.md");
        std::fs::create_dir_all(skill.parent().expect("skill dir")).expect("create skill dir");
        std::fs::write(&skill, "stale tracked skill").expect("write stale skill");
        run_git(
            dir.path(),
            &["add", ".claude/skills/gwt-register-issue/SKILL.md"],
        );

        let cli_bin = dir.path().join("bin/gwtd");
        std::fs::create_dir_all(cli_bin.parent().expect("bin parent")).expect("create bin dir");
        std::fs::write(&cli_bin, "#!/bin/sh\n").expect("write cli bin");
        let _cli_bin_guard = ScopedHookBin::set(&cli_bin);
        refresh_managed_gwt_assets_for_agent_with_codex_hook_discovery_mode(
            dir.path(),
            &AgentId::ClaudeCode,
            CodexHookDiscoveryMode::WorkspaceHome,
            is_ephemeral,
        )
        .expect("materialize managed assets");
        dir
    }

    let intake = materialize_with_stale_tracked(true);
    let refreshed = std::fs::read_to_string(
        intake
            .path()
            .join(".claude/skills/gwt-register-issue/SKILL.md"),
    )
    .expect("read refreshed skill");
    assert_ne!(
        refreshed, "stale tracked skill",
        "intake must refresh a stale tracked gwt skill from the embedded bundle"
    );

    let execution = materialize_with_stale_tracked(false);
    let preserved = std::fs::read_to_string(
        execution
            .path()
            .join(".claude/skills/gwt-register-issue/SKILL.md"),
    )
    .expect("read preserved skill");
    assert_eq!(
        preserved, "stale tracked skill",
        "execution must keep the tracked copy (SPEC #1942 preserve-tracked)"
    );
}

#[test]
fn refresh_managed_gwt_assets_materializes_skills_commands_hooks_and_excludes() {
    let dir = tempdir().expect("tempdir");
    run_git(dir.path(), &["init", "-q"]);
    let cli_bin = dir.path().join("bin/gwtd");
    std::fs::create_dir_all(cli_bin.parent().expect("bin parent")).expect("create bin dir");
    std::fs::write(&cli_bin, "#!/bin/sh\n").expect("write cli bin");
    let _cli_bin_guard = ScopedHookBin::set(&cli_bin);

    refresh_managed_gwt_assets_for_worktree(dir.path()).expect("refresh managed assets");

    assert!(dir
        .path()
        .join(".claude/skills/gwt-execute/SKILL.md")
        .exists());
    assert!(dir.path().join(".claude/commands/gwt-execute.md").exists());
    assert!(dir
        .path()
        .join(".codex/skills/gwt-execute/SKILL.md")
        .exists());
    assert!(dir.path().join(".claude/settings.local.json").exists());
    assert!(dir.path().join(".codex/hooks.json").exists());
    // SPEC-1935 US-* (Coordination Guidance Generator): the generated
    // coordination skill must appear under both Claude and Codex skill
    // roots after a full materialize.
    let claude_coordination = dir.path().join(".claude/skills/gwt-coordination/SKILL.md");
    let codex_coordination = dir.path().join(".codex/skills/gwt-coordination/SKILL.md");
    assert!(
        claude_coordination.exists(),
        "Claude gwt-coordination SKILL.md not generated at {claude_coordination:?}"
    );
    assert!(
        codex_coordination.exists(),
        "Codex gwt-coordination SKILL.md not generated at {codex_coordination:?}"
    );
    assert_eq!(
        std::fs::read_to_string(&claude_coordination).expect("read coordination skill"),
        gwt_skills::coordination_guidance::render_skill_md(ManagedAssetTarget::ClaudeCode)
    );
    assert_eq!(
        std::fs::read_to_string(&codex_coordination).expect("read Codex coordination skill"),
        gwt_skills::coordination_guidance::render_skill_md(ManagedAssetTarget::Codex)
    );
    let coordination_body = read_skill_contract(&claude_coordination);
    assert_eq!(
        coordination_body,
        read_skill_contract(&codex_coordination),
        "Claude and Codex must receive byte-identical coordination contracts"
    );
    assert!(
        coordination_body.contains(r#""operation":"pane.name","params":{}"#),
        "materialized guidance must read gwt's assigned name without an AI-generated candidate"
    );
    assert!(
        coordination_body.contains("\"operation\":\"workspace.update\""),
        "coordination skill must contain canonical workspace.update JSON operation"
    );
    assert!(
        coordination_body.contains("regardless of project AGENTS.md / CLAUDE.md content"),
        "coordination skill description must declare project-AGENTS.md-independence"
    );
    assert!(
        coordination_body.contains(".gwt/work/events/<digest-prefix>/*.jsonl")
            && coordination_body.contains("immutable event shard"),
        "materialized coordination guidance must deliver new Work events as bucketed immutable shards"
    );
    assert!(
        coordination_body.contains("frozen read-only compatibility history"),
        "materialized coordination guidance must make legacy events.jsonl read-only"
    );
    assert!(
        coordination_body.contains(".gwt/work/events/<digest-prefix>/.*.jsonl.create-*"),
        "materialized guidance must exclude writer temp residue from delivery"
    );
    let claude_settings = std::fs::read_to_string(dir.path().join(".claude/settings.local.json"))
        .expect("read claude");
    let codex_hooks =
        std::fs::read_to_string(dir.path().join(".codex/hooks.json")).expect("read codex");
    let cli_bin_text = cli_bin.display().to_string();
    // Diagnostic-rich asserts: if the test ever flakes on CI again,
    // the failure message includes the resolved cli_bin path, the
    // thread-local hook bin override in effect (#4057: no process env is
    // involved any more), and a redacted view of the generated commands so
    // we can see WHICH command shape mismatched instead of just
    // `assertion failed`.
    let observed_override = hook_bin_override().unwrap_or_else(|| "<unset>".to_string());
    let claude_commands = json_commands(&claude_settings);
    assert!(
        claude_commands
            .iter()
            .any(|command| command.contains(&cli_bin_text)),
        "claude settings missing cli_bin path\n  cli_bin_text: {cli_bin_text}\n  hook bin override: {observed_override}\n  generated commands ({} entries):\n{}",
        claude_commands.len(),
        claude_commands
            .iter()
            .map(|c| format!("    - {c}"))
            .collect::<Vec<_>>()
            .join("\n"),
    );
    let codex_commands = json_commands(&codex_hooks);
    assert!(
        !codex_commands.is_empty()
            && codex_commands
                .iter()
                .all(|command| command.contains("gwtd") && !command.contains(&cli_bin_text)),
        "shared-root codex hooks must use portable gwtd\n  cli_bin_text: {cli_bin_text}\n  hook bin override: {observed_override}\n  generated commands ({} entries):\n{}",
        codex_commands.len(),
        codex_commands
            .iter()
            .map(|c| format!("    - {c}"))
            .collect::<Vec<_>>()
            .join("\n"),
    );

    let exclude_path = dir.path().join(".git/info/exclude");
    let exclude = std::fs::read_to_string(&exclude_path).expect("read exclude");
    assert!(
        exclude.contains("\n.gwt/*\n"),
        ".gwt/drop-files/ must stay covered by the broad project-local .gwt/* exclude"
    );
    assert!(
        exclude.contains("\n!.gwt/work/\n"),
        "the tracked .gwt/work/ directory must be carved out of the broad exclude"
    );
    assert!(exclude.contains(".claude/skills/gwt-*"));
    assert!(exclude.contains(".claude/commands/gwt-*"));
    assert!(exclude.contains(".codex/skills/gwt-*"));
}

/// Issue #4339 AC-1 / AC-3: a worktree inherits `core.hooksPath` through git
/// config while the directory it names arrives empty, so worktree
/// materialization has to make the required hooks real — without adding a
/// tracked diff.
#[test]
fn refresh_managed_gwt_assets_materializes_the_configured_git_hook_directory() {
    let dir = tempdir().expect("tempdir");
    let root = dir.path();
    run_git(root, &["init", "-q"]);
    run_git(root, &["config", "user.email", "test@example.com"]);
    run_git(root, &["config", "user.name", "Test User"]);
    run_git(root, &["config", "core.hooksPath", ".husky/_"]);
    std::fs::create_dir_all(root.join(".husky")).expect("create .husky");
    std::fs::write(
        root.join(".husky/commit-msg"),
        "#!/usr/bin/env sh\nexit 0\n",
    )
    .expect("write commit-msg source");
    run_git(root, &["add", "."]);
    run_git(root, &["commit", "-q", "-m", "feat: seed"]);
    let cli_bin = root.join("bin/gwtd");
    std::fs::create_dir_all(cli_bin.parent().expect("bin parent")).expect("create bin dir");
    std::fs::write(&cli_bin, "#!/bin/sh\n").expect("write cli bin");
    let _cli_bin_guard = ScopedHookBin::set(&cli_bin);
    assert!(
        !root.join(".husky/_/commit-msg").exists(),
        "the configured hook directory must start out empty"
    );

    refresh_managed_gwt_assets_for_worktree(root).expect("refresh managed assets");

    assert!(
        root.join(".husky/_/commit-msg").is_file(),
        "materialization must create the hook core.hooksPath points at"
    );
    let status = hidden_command("git")
        .arg("-C")
        .arg(root)
        .args(["status", "--porcelain"])
        .output()
        .expect("git status");
    assert!(
        String::from_utf8_lossy(&status.stdout)
            .lines()
            .all(|line| !line.contains(".husky")),
        "materialized hooks must stay out of the tracked diff: {}",
        String::from_utf8_lossy(&status.stdout)
    );
}

#[cfg(unix)]
#[test]
fn browser_check_hook_audit_accepts_all_provider_surfaces_and_preserves_user_hooks() {
    use std::os::unix::fs::PermissionsExt;

    let _env_guard = env_lock();
    let dir = tempdir().expect("tempdir");
    run_git(dir.path(), &["init", "-q"]);
    let hermes_home = tempdir().expect("hermes home tempdir");
    let _hermes_home_guard = ScopedEnvOverride::set("HERMES_HOME", hermes_home.path());

    let stable_hook_bin = dir.path().join("installed/gwtd'${stable}");
    std::fs::create_dir_all(stable_hook_bin.parent().expect("stable bin parent"))
        .expect("create stable bin parent");
    std::fs::write(&stable_hook_bin, "#!/bin/sh\nexit 0\n").expect("write stable hook bin");
    std::fs::set_permissions(&stable_hook_bin, std::fs::Permissions::from_mode(0o755))
        .expect("make stable hook bin executable");
    let _hook_bin_guard = ScopedHookBin::set(&stable_hook_bin);

    let claude_settings = dir.path().join(".claude/settings.local.json");
    std::fs::create_dir_all(claude_settings.parent().expect("Claude settings parent"))
        .expect("create Claude settings parent");
    std::fs::write(
        &claude_settings,
        serde_json::to_vec_pretty(&serde_json::json!({
            "customSetting": true,
            "hooks": {
                "Stop": [{
                    "matcher": "*",
                    "hooks": [{
                        "type": "command",
                        "command": "echo keep-user-hook"
                    }]
                }, {
                    "matcher": "*",
                    "hooks": [{
                        "type": "command",
                        "command": "/old/worktree/target/debug/gwtd hook event Stop"
                    }]
                }]
            }
        }))
        .expect("serialize Claude settings"),
    )
    .expect("seed Claude settings");

    refresh_managed_gwt_assets_for_worktree(dir.path()).expect("refresh managed assets");

    let hook_artifacts = [
        ".claude/settings.local.json",
        ".codex/hooks.json",
        ".gwt/opencode/plugins/gwt-hooks.js",
        ".gwt/openclaw/plugins/gwt-hook-bridge/plugin.ts",
        ".gwt/hermes/agent-hooks/gwt-hook.sh",
    ];
    for artifact in hook_artifacts {
        assert!(
            dir.path().join(artifact).is_file(),
            "missing managed hook surface: {artifact}"
        );
    }

    let before = hook_artifacts
        .iter()
        .map(|artifact| std::fs::read(dir.path().join(artifact)).expect("read hook artifact"))
        .collect::<Vec<_>>();
    // Shared-root Codex hooks use portable gwtd; other providers retain the pin.
    let portable_hook_bin = stable_hook_bin.parent().unwrap().join("gwtd");
    std::os::unix::fs::symlink(&stable_hook_bin, &portable_hook_bin)
        .expect("expose stable hook bin as portable gwtd");
    let current_path = std::env::var_os("PATH").unwrap_or_default();
    let audit_path = std::env::join_paths(
        std::iter::once(portable_hook_bin.parent().unwrap().to_path_buf())
            .chain(std::env::split_paths(&current_path)),
    )
    .expect("compose audit PATH");
    let output = run_browser_check_hook_audit(
        dir.path(),
        hermes_home.path(),
        &stable_hook_bin,
        Some(&audit_path),
    );
    assert!(
        output.status.success(),
        "browser-check audit failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let after = hook_artifacts
        .iter()
        .map(|artifact| std::fs::read(dir.path().join(artifact)).expect("read hook artifact"))
        .collect::<Vec<_>>();
    assert_eq!(before, after, "hook.health audit must be read-only");

    let rendered_claude =
        std::fs::read_to_string(&claude_settings).expect("read refreshed Claude settings");
    assert!(rendered_claude.contains("echo keep-user-hook"));
    assert!(!rendered_claude.contains("/old/worktree/target/debug/gwtd"));
}

#[cfg(unix)]
#[test]
fn browser_check_hook_audit_blocks_exact_fallback_mismatch() {
    use std::os::unix::fs::PermissionsExt;

    let _env_guard = env_lock();
    let dir = tempdir().expect("tempdir");
    run_git(dir.path(), &["init", "-q"]);
    let hermes_home = tempdir().expect("hermes home tempdir");
    let _hermes_home_guard = ScopedEnvOverride::set("HERMES_HOME", hermes_home.path());
    let _hook_bin_guard = ScopedHookBin::set("gwtd");

    refresh_managed_gwt_assets_for_worktree(dir.path()).expect("refresh managed assets");

    let opencode_hook = dir.path().join(".gwt/opencode/plugins/gwt-hooks.js");
    let rendered = std::fs::read_to_string(&opencode_hook).expect("read OpenCode hook");
    let mismatched = rendered.replacen(
        "process.env.GWT_BIN_PATH || \"gwtd\"",
        "process.env.GWT_BIN_PATH || \"/wrong/stable/gwtd\"",
        1,
    );
    assert_ne!(
        rendered, mismatched,
        "OpenCode fallback fixture must change"
    );
    std::fs::write(&opencode_hook, mismatched).expect("write mismatched OpenCode hook");

    let path_dir = tempdir().expect("PATH tempdir");
    let path_gwtd = path_dir.path().join("gwtd");
    std::fs::write(&path_gwtd, "#!/bin/sh\nexit 0\n").expect("write PATH gwtd");
    std::fs::set_permissions(&path_gwtd, std::fs::Permissions::from_mode(0o755))
        .expect("make PATH gwtd executable");
    let current_path = std::env::var_os("PATH").unwrap_or_default();
    let audit_path = std::env::join_paths(
        std::iter::once(path_dir.path().to_path_buf()).chain(std::env::split_paths(&current_path)),
    )
    .expect("compose audit PATH");

    let output = run_browser_check_hook_audit(
        dir.path(),
        hermes_home.path(),
        Path::new("gwtd"),
        Some(&audit_path),
    );
    assert!(
        !output.status.success(),
        "browser-check audit unexpectedly accepted mismatched fallback"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("managed hook surfaces did not converge"),
        "{stderr}"
    );
    assert!(
        stderr.contains("managed hook binary skew")
            && stderr.contains("/wrong/stable/gwtd")
            && stderr.contains("expected gwtd"),
        "audit must report the exact fallback mismatch even though the file contains other gwtd tokens:\n{stderr}"
    );
}

#[cfg(unix)]
#[test]
fn browser_check_hook_audit_allows_missing_logical_fallback() {
    let _env_guard = env_lock();
    let dir = tempdir().expect("tempdir");
    run_git(dir.path(), &["init", "-q"]);
    let hermes_home = tempdir().expect("hermes home tempdir");
    let _hermes_home_guard = ScopedEnvOverride::set("HERMES_HOME", hermes_home.path());
    let _hook_bin_guard = ScopedHookBin::set("gwtd");

    refresh_managed_gwt_assets_for_worktree(dir.path()).expect("refresh managed assets");

    let tools = tempdir().expect("isolated tool PATH");
    for name in ["bash", "env", "jq", "grep"] {
        let source = which::which(name).unwrap_or_else(|error| panic!("resolve {name}: {error}"));
        std::os::unix::fs::symlink(&source, tools.path().join(name))
            .unwrap_or_else(|error| panic!("link {name} from {}: {error}", source.display()));
    }
    assert!(
        which::which_in("gwtd", Some(tools.path().as_os_str()), dir.path()).is_err(),
        "isolated audit PATH must not contain gwtd"
    );

    let output = run_browser_check_hook_audit(
        dir.path(),
        hermes_home.path(),
        Path::new("gwtd"),
        Some(tools.path().as_os_str()),
    );
    assert!(
        output.status.success(),
        "a missing logical fallback is fail-open\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn refresh_managed_assets_for_codex_only_materializes_codex_assets() {
    let dir = tempdir().expect("tempdir");
    run_git(dir.path(), &["init", "-q"]);
    let cli_bin = dir.path().join("bin/gwtd");
    std::fs::create_dir_all(cli_bin.parent().expect("bin parent")).expect("create bin dir");
    std::fs::write(&cli_bin, "#!/bin/sh\n").expect("write cli bin");
    let _cli_bin_guard = ScopedHookBin::set(&cli_bin);

    refresh_managed_gwt_assets_for_agent(dir.path(), &AgentId::Codex)
        .expect("refresh Codex assets");

    assert!(dir
        .path()
        .join(".codex/skills/gwt-execute/SKILL.md")
        .exists());
    assert!(dir.path().join(".codex/hooks.json").exists());
    assert!(!dir
        .path()
        .join(".claude/skills/gwt-execute/SKILL.md")
        .exists());
    assert!(!dir.path().join(".claude/settings.local.json").exists());
    assert!(!dir.path().join(".gwt/hermes/config.yaml").exists());
    // SPEC-1935 US-*: when only Codex is the target, the coordination
    // skill must be written under .codex/skills only and NOT under
    // .claude/skills.
    assert!(
        dir.path()
            .join(".codex/skills/gwt-coordination/SKILL.md")
            .exists(),
        "Codex coordination skill must materialize for Codex-only target"
    );
    assert!(
        !dir.path()
            .join(".claude/skills/gwt-coordination/SKILL.md")
            .exists(),
        "Claude coordination skill must NOT appear when only Codex is targeted"
    );

    let exclude =
        std::fs::read_to_string(dir.path().join(".git/info/exclude")).expect("read exclude");
    assert!(exclude.contains(".codex/skills/gwt-*"));
    assert!(!exclude.contains(".claude/skills/gwt-*"));
    assert!(!exclude.contains(".gwt/hermes/"));
}

#[test]
fn refresh_managed_assets_for_agent_self_heals_existing_mirror_targets() {
    let dir = tempdir().expect("tempdir");
    run_git(dir.path(), &["init", "-q"]);
    let _env_guard = env_lock();
    let cli_bin = dir.path().join("bin/gwtd");
    std::fs::create_dir_all(cli_bin.parent().expect("bin parent")).expect("create bin dir");
    std::fs::write(&cli_bin, "#!/bin/sh\n").expect("write cli bin");
    let _cli_bin_guard = ScopedHookBin::set(&cli_bin);

    let stale_codex_skill = dir.path().join(".codex/skills/gwt-manage-pr/SKILL.md");
    std::fs::create_dir_all(stale_codex_skill.parent().expect("skill parent"))
        .expect("create stale codex skill dir");
    std::fs::write(&stale_codex_skill, "stale").expect("seed stale codex skill");

    refresh_managed_gwt_assets_for_agent(dir.path(), &AgentId::ClaudeCode)
        .expect("refresh Claude assets");

    assert!(dir
        .path()
        .join(".claude/skills/gwt-manage-pr/references/deliver-flow.md")
        .exists());
    assert!(
        dir.path()
            .join(".codex/skills/gwt-manage-pr/references/deliver-flow.md")
            .exists(),
        "existing Codex managed surface must be self-healed during Claude launch refresh"
    );
    assert!(dir.path().join(".codex/hooks.json").exists());
    assert!(!dir.path().join(".gwt/hermes/config.yaml").exists());
}

#[test]
fn refresh_managed_assets_for_an_agent_without_a_surface_still_heals_existing_targets() {
    let dir = tempdir().expect("tempdir");
    run_git(dir.path(), &["init", "-q"]);
    let _env_guard = env_lock();
    let cli_bin = dir.path().join("bin/gwtd");
    std::fs::create_dir_all(cli_bin.parent().expect("bin parent")).expect("create bin dir");
    std::fs::write(&cli_bin, "#!/bin/sh\n").expect("write cli bin");
    let _cli_bin_guard = ScopedHookBin::set(&cli_bin);

    let stale_claude_skill = dir.path().join(".claude/skills/gwt-manage-pr/SKILL.md");
    std::fs::create_dir_all(stale_claude_skill.parent().expect("skill parent"))
        .expect("create stale claude skill dir");
    std::fs::write(&stale_claude_skill, "stale").expect("seed stale claude skill");

    refresh_managed_gwt_assets_for_agent(dir.path(), &AgentId::Copilot)
        .expect("refresh assets for an agent without a managed surface");

    assert!(
        dir.path()
            .join(".claude/skills/gwt-manage-pr/references/deliver-flow.md")
            .exists(),
        "an agent without its own managed surface must still refresh the existing ones"
    );
    assert!(!dir.path().join(".codex").exists());
}

#[test]
fn refresh_managed_assets_for_hermes_materializes_hermes_home_skills_only() {
    let dir = tempdir().expect("tempdir");
    run_git(dir.path(), &["init", "-q"]);
    let _env_guard = env_lock();
    let cli_bin = dir.path().join("bin/gwtd");
    std::fs::create_dir_all(cli_bin.parent().expect("bin parent")).expect("create bin dir");
    std::fs::write(&cli_bin, "#!/bin/sh\n").expect("write cli bin");
    let _cli_bin_guard = ScopedHookBin::set(&cli_bin);
    // Pin HERMES_HOME to an isolated empty dir so the credential bridge never
    // reads the developer's real ~/.hermes during this test.
    let hermes_home = tempdir().expect("hermes home tempdir");
    let _hermes_home_guard = ScopedEnvOverride::set("HERMES_HOME", hermes_home.path());

    refresh_managed_gwt_assets_for_agent(dir.path(), &AgentId::Hermes)
        .expect("refresh Hermes assets");

    assert!(dir.path().join(".gwt/hermes/config.yaml").exists());
    assert!(dir
        .path()
        .join(".gwt/hermes/skills/gwt-execute/SKILL.md")
        .exists());
    assert!(!dir
        .path()
        .join(".claude/skills/gwt-execute/SKILL.md")
        .exists());
    assert!(!dir
        .path()
        .join(".codex/skills/gwt-execute/SKILL.md")
        .exists());
    assert!(!dir.path().join(".codex/hooks.json").exists());

    let exclude =
        std::fs::read_to_string(dir.path().join(".git/info/exclude")).expect("read exclude");
    // .gwt/hermes/ is subsumed by the broad project-local .gwt/* exclude
    // emitted for any managed target, while .gwt/work/ stays carved out.
    assert!(exclude.contains("\n.gwt/*\n"));
    assert!(exclude.contains("\n!.gwt/work/\n"));
    assert!(!exclude.contains(".gwt/hermes/"));
    assert!(!exclude.contains(".claude/skills/gwt-*"));
    assert!(!exclude.contains(".codex/skills/gwt-*"));
}

#[test]
fn refresh_existing_managed_assets_refreshes_only_present_provider_surfaces() {
    let dir = tempdir().expect("tempdir");
    run_git(dir.path(), &["init", "-q"]);
    let cli_bin = dir.path().join("bin/gwtd");
    std::fs::create_dir_all(cli_bin.parent().expect("bin parent")).expect("create bin dir");
    std::fs::write(&cli_bin, "#!/bin/sh\n").expect("write cli bin");
    let _cli_bin_guard = ScopedHookBin::set(&cli_bin);
    std::fs::create_dir_all(dir.path().join(".codex/skills")).expect("create codex marker");

    refresh_existing_managed_gwt_assets_for_worktree(dir.path())
        .expect("refresh existing managed assets");

    assert!(dir
        .path()
        .join(".codex/skills/gwt-execute/SKILL.md")
        .exists());
    assert!(dir.path().join(".codex/hooks.json").exists());
    assert!(!dir
        .path()
        .join(".claude/skills/gwt-execute/SKILL.md")
        .exists());
    assert!(!dir.path().join(".gwt/hermes/config.yaml").exists());

    let exclude =
        std::fs::read_to_string(dir.path().join(".git/info/exclude")).expect("read exclude");
    assert!(exclude.contains(".codex/skills/gwt-*"));
    assert!(!exclude.contains(".claude/skills/gwt-*"));
    assert!(!exclude.contains(".gwt/hermes/"));
}

#[test]
fn refresh_managed_gwt_assets_reports_the_failed_step() {
    let dir = tempdir().expect("tempdir");
    let file_path = dir.path().join("not-a-worktree");
    std::fs::write(&file_path, "plain file").expect("write file");

    let error = refresh_managed_gwt_assets_for_worktree(&file_path)
        .expect_err("refresh should fail for a file path");

    // A non-directory worktree (here a file, in practice a worktree whose
    // branch/worktree creation failed) is now caught up front with a clear,
    // attributed error instead of a misleading downstream skill/distribute error.
    assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    assert!(error
        .to_string()
        .contains("worktree is not a ready directory"));
}

#[test]
fn refresh_managed_gwt_assets_keeps_command_assets_on_gwtd_cli_surface() {
    let dir = tempdir().expect("tempdir");
    run_git(dir.path(), &["init", "-q"]);

    refresh_managed_gwt_assets_for_worktree(dir.path()).expect("refresh managed assets");

    let manage_pr = std::fs::read_to_string(dir.path().join(".claude/commands/gwt-manage-pr.md"))
        .expect("read gwt-manage-pr");
    assert!(
        manage_pr.contains("GWT_BIN_PATH"),
        "PR command asset should tell managed sessions to use GWT_BIN_PATH, got: {manage_pr}"
    );
    assert!(
        manage_pr.contains("resolve_gwt_bin()"),
        "PR command asset should define the gwtd resolver, got: {manage_pr}"
    );
    assert!(
        manage_pr.contains("command -v gwtd"),
        "PR command asset should fall back to PATH gwtd, got: {manage_pr}"
    );
    assert!(
        manage_pr.contains("target/debug/gwtd"),
        "PR command asset should fall back to repo-local gwtd, got: {manage_pr}"
    );
    assert!(
        manage_pr.contains("gwtd not found"),
        "PR command asset should fail with an actionable gwtd error, got: {manage_pr}"
    );
    assert!(
        !manage_pr.contains("GWT_BIN=\"${GWT_BIN_PATH:-gwtd}\""),
        "PR command asset must not fall back directly to a bare gwtd lookup, got: {manage_pr}"
    );
    assert!(
        !manage_pr.contains("GWT_BIN=\"${GWT_BIN_PATH:-gwt}\""),
        "PR command asset must not default to the GUI front door, got: {manage_pr}"
    );

    assert!(
        !dir.path().join(".claude/commands/release.md").exists(),
        "gwt's own release command must not reach other projects"
    );
}

/// Materialize managed assets into a canonical PM worktree under an isolated
/// gwt home, returning the worktree so the caller can inspect the result of a
/// full distribution — the state a PM agent actually starts in.
fn materialize_into_pm_worktree(
    home: &Path,
    agent_id: &AgentId,
    seed: impl FnOnce(&Path),
) -> std::path::PathBuf {
    let _home_guard = gwt_core::test_support::ScopedGwtHome::set(home);
    let repo = home.join("repo");
    std::fs::create_dir_all(&repo).expect("create repo dir");
    run_git(&repo, &["init", "-q"]);

    let worktree = gwt::pm_registry::pm_worktree_path_for_repo_path(&repo);
    std::fs::create_dir_all(&worktree).expect("create pm worktree");
    run_git(&worktree, &["init", "-q"]);

    seed(&worktree);

    let cli_bin = home.join("bin/gwtd");
    std::fs::create_dir_all(cli_bin.parent().expect("bin parent")).expect("create bin dir");
    std::fs::write(&cli_bin, "#!/bin/sh\n").expect("write cli bin");
    let _cli_bin_guard = ScopedHookBin::set(&cli_bin);

    refresh_managed_gwt_assets_for_agent_with_codex_hook_discovery_mode(
        &worktree,
        agent_id,
        CodexHookDiscoveryMode::WorkspaceHome,
        false,
    )
    .expect("materialize managed assets");
    worktree
}

fn gwt_skill_names(root: &Path) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(root)
        .expect("read skill root")
        .map(|entry| entry.expect("skill entry"))
        .filter(|entry| entry.path().join("SKILL.md").is_file())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("gwt-"))
        .collect();
    names.sort();
    names
}

/// SPEC #3431 P1/P2: inspect the files the PM actually receives, including
/// refresh of a runtime that previously carried implementation entrypoints.
#[test]
fn pm_runtime_receives_only_role_skills_and_their_command_aliases() {
    let expected = [
        "gwt-agent",
        "gwt-coordination",
        "gwt-discussion",
        "gwt-feedback",
        "gwt-plan-spec",
        "gwt-pm",
        "gwt-register-issue",
        "gwt-search",
    ];
    for (agent, provider) in [
        (AgentId::ClaudeCode, ".claude"),
        (AgentId::Codex, ".codex"),
        (AgentId::GrokBuild, ".claude"),
    ] {
        let home = tempdir().expect("tempdir");
        let worktree = materialize_into_pm_worktree(home.path(), &agent, |worktree| {
            let runtime = worktree.parent().unwrap().join("runtime");
            for relative in [
                format!("{provider}/skills/gwt-execute/SKILL.md"),
                format!("{provider}/skills/user-skill/SKILL.md"),
                ".claude/commands/gwt-execute.md".to_string(),
            ] {
                let path = runtime.join(relative);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, "preserved user content or stale entrypoint").unwrap();
            }
        });
        let runtime = worktree.parent().unwrap().join("runtime");
        let skills = runtime.join(provider).join("skills");
        assert_eq!(gwt_skill_names(&skills), expected, "{agent:?}");
        assert_eq!(
            std::fs::read_to_string(skills.join("user-skill/SKILL.md")).unwrap(),
            "preserved user content or stale entrypoint"
        );
        for name in expected {
            read_skill_contract(&skills.join(name).join("SKILL.md"));
        }
        let planning =
            std::fs::read_to_string(skills.join("gwt-plan-spec/references/task-decomposition.md"))
                .unwrap();
        assert!(!planning.contains("`gwt-verify`'s `references/test-matrix.md`"));
        if provider == ".claude" {
            let commands = runtime.join(".claude/commands");
            assert!(!commands.join("gwt-execute.md").exists());
            assert!(commands.join("gwt-plan-spec.md").is_file());
            for entry in std::fs::read_dir(commands).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                let name = path.file_stem().unwrap().to_str().unwrap();
                assert!(!name.starts_with("gwt-") || expected.contains(&name));
            }
        }
    }
}

/// SPEC-3431 FR-001 / T-052 regression: the `$gwt-pm` bootstrap prompt only
/// resolves if the gwt-pm skill survives the launch's own asset refresh.
///
/// The original implementation wrote the skill just before spawning, and the
/// launch thread's `prune_managed_asset_roots_for_targets` then deleted it
/// (it removes every `gwt-*` skill dir absent from the embedded bundle, and
/// gwt-pm is generated rather than bundled). The PM booted as a plain agent
/// with a dangling prompt. Asserting the post-distribution state is the whole
/// point — the old synchronous-existence assertion passed while this was live.
#[test]
fn pm_worktree_keeps_gwt_pm_guidance_after_asset_distribution() {
    let home = tempdir().expect("tempdir");
    let worktree = materialize_into_pm_worktree(home.path(), &AgentId::ClaudeCode, |worktree| {
        gwt_skills::pm_guidance::generate_pm_guidance(worktree).expect("pre-write guidance");
    });

    let skill = std::fs::read_to_string(
        worktree
            .parent()
            .unwrap()
            .join("runtime")
            .join(".claude/skills/gwt-pm/SKILL.md"),
    )
    .expect("gwt-pm skill must survive distribution");
    assert_eq!(
        skill,
        gwt_skills::pm_guidance::render_skill_md(ManagedAssetTarget::ClaudeCode)
    );
}

/// The resume path never pre-writes the skill, and a binary upgrade must not
/// leave a PM running an obsolete contract. Both cases are the same
/// requirement: distribution owns the file's content, unconditionally.
#[test]
fn pm_worktree_gwt_pm_guidance_is_regenerated_when_absent_or_tampered() {
    let home = tempdir().expect("tempdir");
    let worktree = materialize_into_pm_worktree(home.path(), &AgentId::ClaudeCode, |_| {});
    let path = worktree
        .parent()
        .unwrap()
        .join("runtime")
        .join(".claude/skills/gwt-pm/SKILL.md");
    assert_eq!(
        std::fs::read_to_string(&path).expect("guidance generated without a pre-write"),
        gwt_skills::pm_guidance::render_skill_md(ManagedAssetTarget::ClaudeCode)
    );
    let original_contract = read_skill_contract(&path);
    assert!(
        original_contract.contains("## Request task reconciliation"),
        "refresh must restore the request tracking contract as well as its router"
    );
    assert!(
        original_contract.contains("`expected_inventory_sha256`")
            && original_contract.contains("`candidate_chunk`")
            && original_contract.contains("`pm.request_tasks.capture`")
            && original_contract.contains("`native_turns`")
            && original_contract.contains("An unprocessed input is not an authenticated source"),
        "materialized guidance must preserve input discovery, recovery and authority boundaries"
    );

    for leaf in gwt_skills::pm_guidance::managed_paths(
        &worktree.parent().unwrap().join("runtime/.claude/skills"),
    )
    .into_iter()
    .filter(|leaf| leaf.is_file())
    {
        std::fs::write(&leaf, "stale contract").expect("tamper generated contract leaf");
    }
    let _home_guard = gwt_core::test_support::ScopedGwtHome::set(home.path());
    let _cli_bin_guard = ScopedHookBin::set(home.path().join("bin/gwtd"));
    refresh_managed_gwt_assets_for_agent_with_codex_hook_discovery_mode(
        &worktree,
        &AgentId::ClaudeCode,
        CodexHookDiscoveryMode::WorkspaceHome,
        false,
    )
    .expect("re-materialize");
    assert_eq!(
        std::fs::read_to_string(&path).expect("guidance restored"),
        gwt_skills::pm_guidance::render_skill_md(ManagedAssetTarget::ClaudeCode),
        "a tampered or stale contract must be rewritten from the canonical source"
    );
    assert_eq!(
        read_skill_contract(&path),
        original_contract,
        "re-materialization must restore every workflow reference too"
    );
}

/// Issue #9171: what a PM receives fits the repository it works for. The rules
/// for developing gwt go to gwt's own PM only, and every other project's PM is
/// told the branch its pull requests land on.
#[test]
fn pm_guidance_follows_the_repository_of_the_project() {
    let received = |origin: &str, default_branch: &str| {
        let home = tempdir().expect("tempdir");
        let worktree = materialize_into_pm_worktree(home.path(), &AgentId::ClaudeCode, |pm| {
            run_git(pm, &["remote", "add", "origin", origin]);
            run_git(
                pm,
                &[
                    "-c",
                    "user.name=gwt",
                    "-c",
                    "user.email=gwt@example.invalid",
                    "commit",
                    "-q",
                    "--allow-empty",
                    "-m",
                    "base",
                ],
            );
            let tracked = format!("refs/remotes/origin/{default_branch}");
            run_git(pm, &["update-ref", &tracked, "HEAD"]);
            run_git(pm, &["symbolic-ref", "refs/remotes/origin/HEAD", &tracked]);
        });
        read_skill_contract(
            &worktree
                .parent()
                .unwrap()
                .join("runtime/.claude/skills/gwt-pm/SKILL.md"),
        )
    };

    let other = received("https://github.com/example/shop.git", "trunk");
    assert!(other.contains("`origin/trunk`"));
    for gwt_only in ["origin/develop", "akiojin/gwt", "post-merge-ci.yml"] {
        assert!(!other.contains(gwt_only), "leaked {gwt_only}");
    }

    let own = received("git@github.com:akiojin/gwt.git", "develop");
    for rule in ["origin/develop", "akiojin/gwt", "post-merge-ci.yml"] {
        assert!(own.contains(rule), "lost {rule}");
    }
}

/// Issue #3825 AC-5: both generated mirrors must be the canonical
/// `pm_guidance` source verbatim, and both must carry the nonblocking resident
/// loop. `.codex` was only ever asserted to exist, so a Codex PM could have
/// been handed a mirror that disagreed with the Claude one about how long a
/// cycle may block.
#[test]
fn pm_guidance_mirrors_match_the_canonical_nonblocking_loop() {
    let mut first_contract = None;

    for (agent, target, mirror) in [
        (
            AgentId::ClaudeCode,
            ManagedAssetTarget::ClaudeCode,
            ".claude/skills/gwt-pm/SKILL.md",
        ),
        (
            AgentId::Codex,
            ManagedAssetTarget::Codex,
            ".codex/skills/gwt-pm/SKILL.md",
        ),
    ] {
        let canonical = gwt_skills::pm_guidance::render_skill_md(target);
        let home = tempdir().expect("tempdir");
        let worktree = materialize_into_pm_worktree(home.path(), &agent, |_| {});
        let skill_path = worktree.parent().unwrap().join("runtime").join(mirror);
        let rendered = std::fs::read_to_string(&skill_path)
            .unwrap_or_else(|error| panic!("{mirror} must be generated: {error}"));
        assert_eq!(
            rendered, canonical,
            "{mirror} must be the canonical pm_guidance source verbatim"
        );
        let contract = read_skill_contract(&skill_path);
        if let Some(first) = &first_contract {
            assert_eq!(
                &contract, first,
                "Claude and Codex must receive byte-identical PM workflow references"
            );
        } else {
            first_contract = Some(contract.clone());
        }
        let normalized = contract.split_whitespace().collect::<Vec<_>>().join(" ");
        for phrase in [
            "`params.timeout_seconds:5`",
            "as a background task",
            "Do not await or synchronously poll it",
            "outer wall-clock deadline of 5 seconds",
            "Never run `pane.send`",
            "Provider approval prompts may be forwarded or answered only with explicit applicable instruction or approval scoped to the actual target and action",
            "Without applicable authority, do not call `pm.message.send` or any other input operation to select an option; only the human may resolve that prompt in the pane",
            "For an authorized response, use `pm.operation.execute` with `operation:\"pm.message.send\"` and the exact target `id` and response `text` in `params`. `pane.send` remains forbidden",
            "On PM startup, on a new human turn, and in every resident cycle",
            "`absent` does not prove zero requests or completion",
            "Do not apply mutations while enumerating pages",
            "Never use `Capture` or claim an Intake actor",
        ] {
            assert!(
                normalized.contains(phrase),
                "{mirror} must carry the resident loop and PM safety boundaries: {phrase}"
            );
        }
        assert!(
            !contract.contains("`params.timeout_seconds:60`"),
            "{mirror} must not restore the 60-second blocking subscribe"
        );
    }
}

/// Per-target isolation holds for gwt-pm exactly as it does for
/// gwt-coordination: a Codex PM gets the Codex mirror only.
#[test]
fn pm_worktree_codex_only_target_writes_only_the_codex_mirror() {
    let home = tempdir().expect("tempdir");
    let worktree = materialize_into_pm_worktree(home.path(), &AgentId::Codex, |_| {});
    let runtime = worktree.parent().unwrap().join("runtime");
    read_skill_contract(&runtime.join(".codex/skills/gwt-pm/SKILL.md"));
    for path in gwt_skills::pm_guidance::managed_paths(&runtime.join(".claude/skills")) {
        assert!(
            !path.exists(),
            "a Codex-only target must not write the Claude mirror: {}",
            path.display()
        );
    }
}

/// SPEC-3431 FR-122 / T-484: Grok consumes the existing Claude-compatible
/// managed target. It gets the canonical PM and coordination guidance plus
/// Claude hook settings, while tracked project assets remain untouched and no
/// parallel `.grok` managed tree is invented.
#[test]
fn pm_worktree_grok_uses_claude_compatible_managed_assets_without_a_grok_mirror() {
    let home = tempdir().expect("tempdir");
    let worktree = materialize_into_pm_worktree(home.path(), &AgentId::GrokBuild, |worktree| {
        let tracked = worktree.join(".claude/skills/gwt-register-issue/SKILL.md");
        std::fs::create_dir_all(tracked.parent().expect("tracked skill parent"))
            .expect("create tracked skill parent");
        std::fs::write(&tracked, "tracked project skill").expect("seed tracked skill");
        run_git(
            worktree,
            &["add", ".claude/skills/gwt-register-issue/SKILL.md"],
        );
    });

    assert!(
        worktree
            .parent()
            .unwrap()
            .join("runtime")
            .join(".claude/skills/gwt-pm/SKILL.md")
            .is_file(),
        "Grok PM must receive the canonical Claude-compatible gwt-pm skill"
    );
    assert!(
        worktree
            .parent()
            .unwrap()
            .join("runtime")
            .join(".claude/skills/gwt-coordination/SKILL.md")
            .is_file(),
        "Grok PM must receive Claude-compatible coordination guidance"
    );
    assert!(
        worktree
            .parent()
            .unwrap()
            .join("runtime")
            .join(".claude/settings.local.json")
            .is_file(),
        "Grok PM must receive Claude-compatible managed hook settings"
    );
    assert_eq!(
        std::fs::read_to_string(worktree.join(".claude/skills/gwt-register-issue/SKILL.md"))
            .expect("read preserved tracked skill"),
        "tracked project skill",
        "persistent PM materialization must preserve tracked project assets"
    );
    assert!(
        !worktree
            .parent()
            .unwrap()
            .join("runtime")
            .join(".grok")
            .exists(),
        "Claude compatibility must not create a duplicate .grok managed tree"
    );
}

/// The PM contract must never reach an implementation agent. Its description
/// shares gwt-coordination's "use proactively at the start of every
/// conversation" stem, so an agent that picked it up would adopt "you never
/// implement production code yourself" and silently refuse to implement.
#[test]
fn non_pm_worktree_never_receives_gwt_pm_guidance() {
    let dir = tempdir().expect("tempdir");
    run_git(dir.path(), &["init", "-q"]);
    let cli_bin = dir.path().join("bin/gwtd");
    std::fs::create_dir_all(cli_bin.parent().expect("bin parent")).expect("create bin dir");
    std::fs::write(&cli_bin, "#!/bin/sh\n").expect("write cli bin");
    let _cli_bin_guard = ScopedHookBin::set(&cli_bin);

    refresh_managed_gwt_assets_for_worktree(dir.path()).expect("materialize managed assets");

    assert!(!dir.path().join(".claude/skills/gwt-pm").exists());
    assert!(!dir.path().join(".codex/skills/gwt-pm").exists());
    for provider in [".claude", ".codex"] {
        assert_eq!(
            gwt_skill_names(&dir.path().join(provider).join("skills")),
            [
                "gwt-agent",
                "gwt-arch-review",
                "gwt-coordination",
                "gwt-discussion",
                "gwt-execute",
                "gwt-feedback",
                "gwt-manage-pr",
                "gwt-plan-spec",
                "gwt-register-issue",
                "gwt-search",
                "gwt-verify",
            ]
        );
    }
}

/// #4057 regression: two materializations running at the same time on
/// different threads, each pinning its own hook binary through the thread-local
/// seam, must never see each other's binary in the generated hook commands.
/// The CI flake this guards against embedded another test's (already deleted)
/// tempdir because the pin was a process-global `GWT_HOOK_BIN`.
#[test]
fn concurrent_materializations_keep_their_own_hook_bin() {
    const WRITERS: usize = 4;
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(WRITERS));
    let workers = (0..WRITERS)
        .map(|_| {
            let barrier = std::sync::Arc::clone(&barrier);
            std::thread::spawn(move || {
                let dir = tempdir().expect("tempdir");
                run_git(dir.path(), &["init", "-q"]);
                let cli_bin = dir.path().join("bin/gwtd");
                std::fs::create_dir_all(cli_bin.parent().expect("bin parent"))
                    .expect("create bin dir");
                std::fs::write(&cli_bin, "#!/bin/sh\n").expect("write cli bin");
                let _cli_bin_guard = ScopedHookBin::set(&cli_bin);
                barrier.wait();
                refresh_managed_gwt_assets_for_agent(dir.path(), &AgentId::ClaudeCode)
                    .expect("materialize managed assets");
                let settings =
                    std::fs::read_to_string(dir.path().join(".claude/settings.local.json"))
                        .expect("read claude settings");
                (cli_bin.display().to_string(), json_commands(&settings))
            })
        })
        .collect::<Vec<_>>();
    let results = workers
        .into_iter()
        .map(|worker| worker.join().expect("join materialization thread"))
        .collect::<Vec<_>>();
    for (own_bin, commands) in &results {
        assert!(
            commands.iter().any(|command| command.contains(own_bin)),
            "generated commands must embed this thread's hook bin {own_bin}:\n{commands:#?}"
        );
        for (other_bin, _) in &results {
            if other_bin != own_bin {
                assert!(
                    !commands.iter().any(|command| command.contains(other_bin)),
                    "another thread's hook bin {other_bin} leaked into commands generated for {own_bin}:\n{commands:#?}"
                );
            }
        }
    }
}

fn run_git(repo: &Path, args: &[&str]) {
    let output = hidden_command("git")
        .args(args)
        .current_dir(repo)
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(unix)]
fn browser_check_shell_block(name: &str) -> String {
    let workspace_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let skill_path = workspace_root.join(".claude/skills/browser-check/SKILL.md");
    let skill = read_skill_contract(&skill_path);
    let begin = format!("# browser-check-{name}-begin");
    let end = format!("# browser-check-{name}-end");
    let body = skill
        .split_once(&begin)
        .unwrap_or_else(|| panic!("missing executable browser-check marker {begin}"))
        .1
        .split_once(&end)
        .unwrap_or_else(|| panic!("missing executable browser-check marker {end}"))
        .0;
    body.lines()
        .map(|line| line.strip_prefix("     ").unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(unix)]
fn run_browser_check_hook_audit(
    worktree: &Path,
    hermes_home: &Path,
    expected_hook_bin: &Path,
    path: Option<&std::ffi::OsStr>,
) -> Output {
    // The target surface cases now run with a genuine, private source context.
    // Native constructors and a real hook event supply the proof; no live
    // authority or synthetic completion is copied into the fixture.
    use gwt::cli::execution_state::{
        self, ExecutionOwnerKey, ExecutionOwnerKind, LegacyActiveDisposition,
    };
    use gwt_agent::{
        AgentStatus, Session, SessionExecutionBinding, SessionExecutionIdentity,
        SessionRuntimeState,
    };
    let canonical_worktree = dunce::canonicalize(worktree).unwrap();
    let worktree = canonical_worktree.as_path();
    // This override is the user-home root, matching the child HOME below.
    let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(worktree);
    run_git(
        worktree,
        &[
            "remote",
            "add",
            "origin",
            "https://example.com/browser-check-6622.git",
        ],
    );
    let sessions = gwt_core::paths::gwt_sessions_dir();
    let mut session = Session::new(worktree, "fixture", AgentId::ClaudeCode);
    session.project_state_root = Some(worktree.to_path_buf());
    session.linked_issue_number = Some(6622);
    let owner = ExecutionOwnerKey {
        kind: ExecutionOwnerKind::Spec,
        number: 6622,
    };
    execution_state::materialize_at_launch(
        worktree,
        owner.kind,
        owner.number,
        &session.id,
        "gwt-execute",
        false,
    )
    .unwrap();
    execution_state::ensure_generation_ledger(worktree, owner, LegacyActiveDisposition::Live)
        .unwrap();
    let binding = execution_state::current_execution_binding(worktree, owner)
        .unwrap()
        .unwrap();
    session
        .set_execution_binding(Some(SessionExecutionBinding {
            schema_version: 1,
            session_id: session.id.clone(),
            repo_hash: session.repo_hash.clone().unwrap(),
            owner_kind: "spec".into(),
            owner_number: 6622,
            identity: binding,
            capability_generation: 1,
        }))
        .unwrap();
    session.save(&sessions).unwrap();
    let identity = SessionExecutionIdentity::from_session(&session)
        .unwrap()
        .unwrap();
    let pid = std::process::id();
    let started = gwt::process::host_process_start_time(pid).unwrap();
    let runtime_path = gwt_agent::runtime_state_path(&sessions, &session.id);
    SessionRuntimeState::for_execution_process(
        AgentStatus::Running,
        &identity,
        17,
        started,
        pid,
        started,
    )
    .save(&runtime_path)
    .unwrap();
    gwt_skills::register_codex_managed_hook_trust_for_mode_with_expected_bin(
        worktree,
        &worktree.join(".codex/config.toml"),
        CodexHookDiscoveryMode::Both,
        expected_hook_bin.to_str(),
    )
    .unwrap();
    let mut source = hidden_command(env!("CARGO_BIN_EXE_gwtd"));
    source
        .args(["hook", "event", "PostToolUse"])
        .current_dir(worktree)
        .env("HOME", worktree)
        .env("USERPROFILE", worktree)
        .env("HERMES_HOME", hermes_home)
        .env("CODEX_HOME", worktree.join(".codex"))
        .env("GWT_SESSION_ID", &session.id)
        .env("GWT_SESSION_RUNTIME_PATH", &runtime_path)
        .env("GWT_HOOK_BIN", expected_hook_bin)
        .env_remove("GWT_PROJECT_ROOT")
        .env_remove("GWT_BIN_PATH")
        .env_remove("GWT_HOOK_FORWARD_URL")
        .env_remove("GWT_HOOK_FORWARD_TOKEN");
    let source = source.output().unwrap();
    assert!(
        source.status.success(),
        "{}",
        String::from_utf8_lossy(&source.stderr)
    );
    assert_eq!(
        SessionRuntimeState::load(&runtime_path)
            .unwrap()
            .last_completed_hook_outcome,
        Some(gwt_agent::session::HookCompletionOutcome::Normal)
    );
    let script = format!(
        "test \"$HOME\" = \"$CHECK_HOME\" && test \"$USERPROFILE\" = \"$CHECK_HOME\" || exit 90\n{}\n{}",
        browser_check_shell_block("hook-authority"),
        browser_check_shell_block("hook-audit")
    );
    let mut command = hidden_command("bash");
    command
        .args(["-c", &script])
        .current_dir(worktree)
        .env("REPO_ROOT", worktree)
        .env("CHECK_HOME", worktree)
        .env("HOME", worktree)
        .env("USERPROFILE", worktree)
        .env("HERMES_HOME", hermes_home)
        .env("CODEX_HOME", worktree.join(".codex"))
        .env("CHECKOUT_GWTD", env!("CARGO_BIN_EXE_gwtd"))
        .env("GWT_HOOK_BIN", expected_hook_bin)
        .env("GWT_BIN_PATH", "/ambient/stale/target/debug/gwtd")
        .env("GWT_SESSION_RUNTIME_PATH", &runtime_path)
        .env_remove("GWT_HOOK_FORWARD_TOKEN")
        .env_remove("GWT_HOOK_FORWARD_URL")
        .env_remove("GWT_PROJECT_ROOT")
        .env("GWT_SESSION_ID", &session.id);
    if let Some(path) = path {
        command.env("PATH", path);
    }
    command.output().expect("run browser-check hook audit")
}

fn env_lock() -> gwt_core::test_support::EnvLockGuard {
    gwt_core::test_support::env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

use gwt_core::test_support::ScopedEnvOverride;

fn json_commands(raw: &str) -> Vec<String> {
    fn collect(value: &Value, out: &mut Vec<String>) {
        match value {
            Value::Object(map) => {
                if let Some(command) = map.get("command").and_then(Value::as_str) {
                    out.push(
                        gwt_skills::decode_powershell_encoded_command(command)
                            .unwrap_or_else(|| command.to_string()),
                    );
                }
                for value in map.values() {
                    collect(value, out);
                }
            }
            Value::Array(values) => {
                for value in values {
                    collect(value, out);
                }
            }
            _ => {}
        }
    }

    let value: Value = serde_json::from_str(raw).expect("valid json");
    let mut out = Vec::new();
    collect(&value, &mut out);
    out
}

/// Issue #4283 AC-6: pane creation must not queue behind the managed-asset
/// materialization of an unrelated worktree.
///
/// The lock used to be keyed on the repository's main worktree root, so one
/// exclusive file lock covered every worktree of the repository. Every pane
/// launch, every fresh-worktree SessionStart self-heal and every startup
/// hook-config self-heal took it around the full ~350 ms materialization, and
/// the fleet serialized: `phase:pane.create.managed_assets` measured a p50 of
/// 34,001 ms against a 330–660 ms uncontended cost.
///
/// The bound is expressed as a deadline rather than as a wall-clock assertion:
/// with a sibling worktree's lock held for the whole test, materialization here
/// must still finish inside the operation deadline. Under the old key it waited
/// for the holder and failed the deadline instead.
#[test]
fn materializing_one_worktree_does_not_wait_on_a_sibling_worktrees_asset_lock() {
    use std::time::{Duration, Instant};

    let _env_guard = env_lock();
    let home = tempdir().expect("tempdir");
    let _home_guard = gwt_core::test_support::ScopedGwtHome::set(home.path());

    let repo = home.path().join("repo");
    std::fs::create_dir_all(&repo).expect("create repo dir");
    run_git(&repo, &["init", "-q", "-b", "main"]);
    run_git(&repo, &["config", "user.email", "test@example.com"]);
    run_git(&repo, &["config", "user.name", "test"]);
    std::fs::write(repo.join("README.md"), "seed\n").expect("seed file");
    run_git(&repo, &["add", "README.md"]);
    run_git(&repo, &["commit", "-qm", "seed"]);

    let sibling = home.path().join("sibling");
    run_git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "sibling",
            sibling.to_str().expect("sibling path"),
        ],
    );
    for worktree in [&repo, &sibling] {
        std::fs::create_dir_all(worktree.join(".claude/skills")).expect("claude surface");
        std::fs::create_dir_all(worktree.join(".codex/skills")).expect("codex surface");
    }

    let cli_bin = home.path().join("bin/gwtd");
    std::fs::create_dir_all(cli_bin.parent().expect("bin parent")).expect("create bin dir");
    std::fs::write(&cli_bin, "#!/bin/sh\n").expect("write cli bin");
    let _cli_bin_guard = ScopedHookBin::set(&cli_bin);

    let held_path = gwt::managed_asset_lock_path(&repo);
    std::fs::create_dir_all(held_path.parent().expect("lock dir")).expect("create lock dir");
    let held = std::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&held_path)
        .expect("open sibling lock");
    fs2::FileExt::lock_exclusive(&held).expect("hold sibling lock");

    let deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
        Instant::now() + Duration::from_secs(20),
    );
    let outcome = refresh_managed_gwt_assets_for_agent(&sibling, &AgentId::ClaudeCode);
    drop(deadline);
    fs2::FileExt::unlock(&held).expect("release sibling lock");

    outcome.expect(
        "a sibling worktree's held managed-asset lock must not block this worktree's \
         materialization",
    );
}
