//! T-112 (SPEC #1935) — workflow-policy gating tests.

use std::path::{Path, PathBuf};

use gwt::cli::{
    governance::GovernanceEffect,
    hook::{
        effect_classifier::{self, ObservationConfidence, RepositoryTarget},
        event_dispatcher, workflow_policy, HookEvent, HookOutput,
    },
};
use gwt_agent::{session::GWT_SESSION_ID_ENV, AgentId, Session, GWT_SESSION_RUNTIME_PATH_ENV};
use gwt_core::process::hidden_command;
use gwt_core::{
    paths::gwt_sessions_dir,
    test_support::{ScopedEnvOverride, ScopedGwtHome},
    workspace_projection::{
        save_workspace_projection, WorkspaceAgentAffiliationStatus, WorkspaceAgentSummary,
        WorkspaceProjection, WorkspaceStatusCategory,
    },
};
use serde_json::json;
use tempfile::TempDir;

fn env_lock() -> &'static gwt_core::test_support::EnvLock {
    gwt_core::test_support::env_lock()
}

fn root() -> PathBuf {
    std::env::temp_dir().join("gwt-test-worktree")
}

fn outside_root() -> PathBuf {
    std::env::temp_dir().join("gwt-test-outside")
}

fn event(tool_name: &str, tool_input: serde_json::Value) -> HookEvent {
    serde_json::from_value(json!({
        "tool_name": tool_name,
        "tool_input": tool_input,
    }))
    .expect("valid hook event")
}

fn json_envelope_command(operation: &str, params: serde_json::Value) -> String {
    let body = json!({
        "schema_version": 1,
        "operation": operation,
        "params": params,
    });
    format!("gwtd <<'JSON'\n{}\nJSON", body)
}

fn evaluate(event: &HookEvent, context: workflow_policy::WorkflowContext) -> Option<HookOutput> {
    match workflow_policy::evaluate_with_context(event, Path::new(&root()), &context)
        .expect("evaluation should succeed")
    {
        HookOutput::Silent => None,
        other => Some(other),
    }
}

#[test]
fn semantic_classifier_distinguishes_json_operation_effects() {
    let cases = [
        ("issue.view", json!({}), GovernanceEffect::Observe),
        ("pm.plan.status", json!({}), GovernanceEffect::Observe),
        ("pm.plan.receipts", json!({}), GovernanceEffect::Observe),
        ("pm.plan.apply", json!({}), GovernanceEffect::Protected),
        (
            "pr.create",
            json!({ "draft": true }),
            GovernanceEffect::Protected,
        ),
        ("pr.create", json!({}), GovernanceEffect::Protected),
        (
            "pr.create",
            json!({ "draft": false }),
            GovernanceEffect::Protected,
        ),
        (
            "pr.create",
            json!({ "draft": "true" }),
            GovernanceEffect::Protected,
        ),
        ("pr.edit", json!({}), GovernanceEffect::Reversible),
        ("pr.draft", json!({}), GovernanceEffect::Protected),
        (
            "pr.close",
            json!({"number": 42}),
            GovernanceEffect::Reversible,
        ),
        ("workspace.update", json!({}), GovernanceEffect::Reversible),
        (
            "issue.label",
            json!({"action":"add","labels":["bug"]}),
            GovernanceEffect::Reversible,
        ),
        (
            "issue.label",
            json!({"action":"remove","labels":["bug"]}),
            GovernanceEffect::Reversible,
        ),
        (
            "issue.label",
            json!({"action":"remove","labels":["hold"]}),
            GovernanceEffect::Protected,
        ),
        (
            "issue.label",
            json!({"action":"add","labels":["auto-merge"]}),
            GovernanceEffect::Reversible,
        ),
        ("issue.label", json!({}), GovernanceEffect::Protected),
        ("execution.continue", json!({}), GovernanceEffect::Protected),
        ("execution.adopt", json!({}), GovernanceEffect::Protected),
        ("execution.repair", json!({}), GovernanceEffect::Protected),
        ("execution.reopen", json!({}), GovernanceEffect::Protected),
        ("workspace.ensure", json!({}), GovernanceEffect::Protected),
        ("pr.ready", json!({}), GovernanceEffect::Protected),
        ("build.complete", json!({}), GovernanceEffect::Protected),
        ("release.publish", json!({}), GovernanceEffect::Protected),
        ("pr.comment", json!({}), GovernanceEffect::Protected),
        (
            "pr.unknown_remote_mutation",
            json!({}),
            GovernanceEffect::Protected,
        ),
        (
            "pr.review_threads.reply_and_resolve",
            json!({}),
            GovernanceEffect::Protected,
        ),
        (
            "future.local.operation",
            json!({}),
            GovernanceEffect::Protected,
        ),
    ];

    for (operation, params, expected_effect) in cases {
        let event = event(
            "Bash",
            json!({ "command": json_envelope_command(operation, params) }),
        );
        let observation = effect_classifier::classify_event(&event, Path::new(&root()))
            .unwrap_or_else(|| panic!("expected classification for {operation}"));

        assert_eq!(observation.target, RepositoryTarget::ManagedCurrent);
        assert_eq!(observation.operation, operation);
        assert_eq!(observation.effect, expected_effect, "{operation}");
        assert_eq!(
            evaluate(&event, workflow_policy::WorkflowContext::unknown()),
            None,
            "classifier observation must preserve the exact existing HookOutput for {operation}"
        );
    }
}

#[test]
fn protected_observation_does_not_change_workflow_hook_output() {
    // P6-A observes these protected effects but deliberately leaves exact
    // authorization to their operation/transport sinks.
    for operation in ["execution.continue", "pr.ready", "build.complete"] {
        let event = event(
            "Bash",
            json!({ "command": json_envelope_command(operation, json!({})) }),
        );
        let observation = effect_classifier::classify_event(&event, Path::new(&root()))
            .expect("protected operation must be observed");

        assert_eq!(
            observation.effect,
            GovernanceEffect::Protected,
            "{operation}"
        );
        assert_eq!(
            evaluate(&event, workflow_policy::WorkflowContext::unknown()),
            None,
            "classifier observation must not add a protected deny for {operation}"
        );
    }

    let scratch = root()
        .parent()
        .unwrap_or_else(|| Path::new("/tmp"))
        .join("semantic-classifier-scratch");
    let event = event(
        "Bash",
        json!({ "command": format!("git -C {} status --short", scratch.display()) }),
    );
    let observation = effect_classifier::classify_event(&event, Path::new(&root()))
        .expect("scratch read must be observed");

    assert_eq!(observation.target, RepositoryTarget::ExternalPath);
    assert_eq!(observation.effect, GovernanceEffect::Observe);
    assert_eq!(
        evaluate(&event, workflow_policy::WorkflowContext::unknown()),
        None,
        "scratch read-only work must keep the existing allow decision"
    );
}

#[test]
fn file_tool_authority_surfaces_are_protected_observations_only() {
    let _guard = env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let cases = vec![
        (
            event(
                "Edit",
                json!({ "file_path": "src/lib.rs", "old_string": "old", "new_string": "new" }),
            ),
            GovernanceEffect::Reversible,
        ),
        (
            event(
                "Write",
                json!({ "file_path": ".git/config", "content": "[core]" }),
            ),
            GovernanceEffect::Protected,
        ),
        (
            event(
                "Edit",
                json!({ "file_path": ".gwt/config.json", "old_string": "old", "new_string": "new" }),
            ),
            GovernanceEffect::Protected,
        ),
        (
            event(
                "apply_patch",
                json!({
                    "patch": "*** Begin Patch\n*** Update File: .gwt/work/events.jsonl\n@@\n-old\n+new\n*** End Patch\n"
                }),
            ),
            GovernanceEffect::Protected,
        ),
        (
            event(
                "apply_patch",
                json!({
                    "patch": "*** Begin Patch\n*** Update File: src/lib.rs\n@@\n-old\n+new\n*** End Patch\n"
                }),
            ),
            GovernanceEffect::Reversible,
        ),
    ];

    for (event, expected_effect) in cases {
        let observation = effect_classifier::classify_event(&event, Path::new(&root()))
            .expect("file mutation must be observed");

        assert_eq!(observation.effect, expected_effect, "{event:?}");
        assert_eq!(
            evaluate(&event, workflow_policy::WorkflowContext::unknown()),
            None,
            "observe-only classification must preserve the exact existing HookOutput for {event:?}"
        );
    }
}

#[test]
fn multi_edit_and_notebook_payloads_use_security_strongest_path_observations_only() {
    let _guard = env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let external = outside_root().join("external.rs");
    let cases = vec![
        (
            "multi-edit source paths",
            event(
                "MultiEdit",
                json!({
                    "edits": [
                        { "file_path": "src/lib.rs", "old_string": "old", "new_string": "new" },
                        { "file_path": "src/main.rs", "old_string": "old", "new_string": "new" }
                    ]
                }),
            ),
            RepositoryTarget::ManagedCurrent,
            GovernanceEffect::Reversible,
            "lexical_managed_path_unverified",
        ),
        (
            "multi-edit authority path",
            event(
                "MultiEdit",
                json!({
                    "edits": [
                        { "file_path": "src/lib.rs", "old_string": "old", "new_string": "new" },
                        { "file_path": ".git/config", "old_string": "old", "new_string": "new" }
                    ]
                }),
            ),
            RepositoryTarget::ManagedCurrent,
            GovernanceEffect::Protected,
            "lexical_managed_path_unverified",
        ),
        (
            "multi-edit external path",
            event(
                "MultiEdit",
                json!({
                    "edits": [
                        { "file_path": "src/lib.rs", "old_string": "old", "new_string": "new" },
                        { "file_path": external, "old_string": "old", "new_string": "new" }
                    ]
                }),
            ),
            RepositoryTarget::ExternalPath,
            GovernanceEffect::Reversible,
            "lexical_external_repository_unverified",
        ),
        (
            "notebook source path",
            event(
                "NotebookEdit",
                json!({ "notebook_path": "notebooks/report.ipynb", "new_source": "1 + 1" }),
            ),
            RepositoryTarget::ManagedCurrent,
            GovernanceEffect::Reversible,
            "lexical_managed_path_unverified",
        ),
        (
            "notebook authority path",
            event(
                "NotebookEdit",
                json!({ "notebook_path": ".gwt/notebooks/report.ipynb", "new_source": "1 + 1" }),
            ),
            RepositoryTarget::ManagedCurrent,
            GovernanceEffect::Protected,
            "lexical_managed_path_unverified",
        ),
    ];

    for (label, event, expected_target, expected_effect, expected_reason) in cases {
        let observation = effect_classifier::classify_event(&event, Path::new(&root()))
            .unwrap_or_else(|| panic!("{label} must be observed"));

        assert_eq!(observation.target, expected_target, "{label}");
        assert_eq!(observation.effect, expected_effect, "{label}");
        assert_eq!(
            observation.confidence,
            ObservationConfidence::Heuristic,
            "{label}"
        );
        assert_eq!(observation.reason, expected_reason, "{label}");
        assert_eq!(
            evaluate(&event, workflow_policy::WorkflowContext::unknown()),
            None,
            "observation must preserve the exact existing HookOutput for {label}"
        );
    }
}

fn with_temp_home<T>(f: impl FnOnce(&TempDir) -> T) -> T {
    let _guard = env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().expect("temp home");
    let _home = ScopedGwtHome::set(home.path());
    let _session_id = ScopedEnvOverride::unset(GWT_SESSION_ID_ENV);

    f(&home)
}

#[test]
fn structured_prompt_obligation_still_blocks_stop() {
    with_temp_home(|_| {
        let worktree = tempfile::tempdir().expect("worktree");
        let sessions_dir = gwt_sessions_dir();
        let mut session = Session::new(worktree.path(), "feature/demo", AgentId::Codex);
        session.agent_session_id = Some("agent-structured-obligation".to_string());
        let session_id = session.id.clone();
        session.save(&sessions_dir).expect("save session");
        let runtime_path = gwt_agent::runtime_state_path(&sessions_dir, &session_id);
        let _session_id = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, &session_id);
        let _runtime_path = ScopedEnvOverride::set(GWT_SESSION_RUNTIME_PATH_ENV, &runtime_path);
        let _forward_url = ScopedEnvOverride::unset(gwt_agent::GWT_HOOK_FORWARD_URL_ENV);
        let _forward_token = ScopedEnvOverride::unset(gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV);
        let _codex_thread_id = ScopedEnvOverride::unset("CODEX_THREAD_ID");

        let prompt = json!({
            "prompt": "バグを修正して、検証してください",
            "session_id": "agent-structured-obligation",
        })
        .to_string();
        event_dispatcher::handle_with_input(
            "UserPromptSubmit",
            &prompt,
            worktree.path(),
            Some(&session_id),
        )
        .expect("prompt hook");

        let stop = json!({
            "session_id": "agent-structured-obligation",
            "stop_hook_active": false,
        })
        .to_string();
        let output =
            event_dispatcher::handle_with_input("Stop", &stop, worktree.path(), Some(&session_id))
                .expect("stop hook");

        let HookOutput::StopBlock { reason } = output else {
            panic!("structured prompt obligation must still block Stop: {output:?}");
        };
        assert!(reason.contains("Producing obligations"), "{reason}");
        assert!(reason.contains("implementation"), "{reason}");
        assert!(reason.contains("verification"), "{reason}");
    });
}

#[test]
fn completion_and_history_prose_do_not_block_stop() {
    with_temp_home(|_| {
        let worktree = tempfile::tempdir().expect("worktree");
        let sessions_dir = gwt_sessions_dir();
        let mut session = Session::new(worktree.path(), "feature/demo", AgentId::Codex);
        session.agent_session_id = Some("agent-completion-prose".to_string());
        let session_id = session.id.clone();
        session.save(&sessions_dir).expect("save session");
        let runtime_path = gwt_agent::runtime_state_path(&sessions_dir, &session_id);
        let _session_id = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, &session_id);
        let _runtime_path = ScopedEnvOverride::set(GWT_SESSION_RUNTIME_PATH_ENV, &runtime_path);
        let _forward_url = ScopedEnvOverride::unset(gwt_agent::GWT_HOOK_FORWARD_URL_ENV);
        let _forward_token = ScopedEnvOverride::unset(gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV);
        let _codex_thread_id = ScopedEnvOverride::unset("CODEX_THREAD_ID");
        let transcript = worktree.path().join("transcript.jsonl");
        std::fs::write(
            &transcript,
            concat!(
                "{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"過去の担当者は実装しましたと報告しました。\"}]}}\n",
                "{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"実装しました。検証しました。Issue #3393 は push 済みです。\"}]}}\n",
            ),
        )
        .expect("write transcript");
        let stop = json!({
            "session_id": "agent-completion-prose",
            "transcript_path": transcript,
            "stop_hook_active": false,
        })
        .to_string();

        let output =
            event_dispatcher::handle_with_input("Stop", &stop, worktree.path(), Some(&session_id))
                .expect("stop hook");

        assert!(
            !matches!(output, HookOutput::StopBlock { .. }),
            "assistant completion/history prose must not be interpreted as gate state: {output:?}"
        );
    });
}

fn init_repo(home: &TempDir) -> PathBuf {
    let repo_path = home.path().join("repo");
    std::fs::create_dir_all(&repo_path).expect("create repo dir");
    assert!(hidden_command("git")
        .arg("init")
        .arg(&repo_path)
        .status()
        .expect("git init")
        .success());
    assert!(hidden_command("git")
        .arg("-C")
        .arg(&repo_path)
        .args([
            "remote",
            "add",
            "origin",
            "https://github.com/example/gwt-test.git"
        ])
        .status()
        .expect("git remote add")
        .success());
    repo_path
}

fn save_session(repo_path: &Path, branch: &str, linked_issue_number: Option<u64>) -> String {
    let mut session = Session::new(repo_path, branch, AgentId::Codex);
    session.id = "session-workflow-policy".to_string();
    session.linked_issue_number = linked_issue_number;
    session.save(&gwt_sessions_dir()).expect("save session");
    session.id
}

fn workspace_agent(
    session_id: &str,
    current_focus: &str,
    title_summary: &str,
) -> WorkspaceAgentSummary {
    WorkspaceAgentSummary {
        session_id: session_id.to_string(),
        window_id: None,
        agent_id: "codex".to_string(),
        display_name: "Codex".to_string(),
        status_category: WorkspaceStatusCategory::Active,
        current_focus: Some(current_focus.to_string()),
        title_summary: Some(title_summary.to_string()),
        worktree_path: None,
        branch: Some("feature/workflow".to_string()),
        last_board_entry_id: None,
        last_board_entry_kind: None,
        coordination_scope: None,
        affiliation_status: WorkspaceAgentAffiliationStatus::Assigned,
        workspace_id: Some("workspace-existing".to_string()),
        updated_at: gwt_core::timestamp::UtcTimestamp::now(),
    }
}

fn unassigned_workspace_agent(session_id: &str) -> WorkspaceAgentSummary {
    WorkspaceAgentSummary {
        session_id: session_id.to_string(),
        window_id: None,
        agent_id: "codex".to_string(),
        display_name: "Codex".to_string(),
        status_category: WorkspaceStatusCategory::Active,
        current_focus: None,
        title_summary: None,
        worktree_path: None,
        branch: Some("work/unassigned".to_string()),
        last_board_entry_id: None,
        last_board_entry_kind: None,
        coordination_scope: None,
        affiliation_status: WorkspaceAgentAffiliationStatus::Unassigned,
        workspace_id: None,
        updated_at: gwt_core::timestamp::UtcTimestamp::now(),
    }
}

#[test]
fn allows_read_only_tools_without_owner() {
    let event = event("Read", json!({ "file_path": "src/lib.rs" }));
    let decision = evaluate(&event, workflow_policy::WorkflowContext::unknown());
    assert!(decision.is_none(), "read-only tools must stay allowed");
}

#[test]
fn allows_docs_edits_without_owner_as_chore_exemption() {
    let event = event(
        "Edit",
        json!({ "file_path": "README.md", "old_string": "old", "new_string": "new" }),
    );
    let decision = evaluate(&event, workflow_policy::WorkflowContext::unknown());
    assert!(decision.is_none(), "docs-only changes should stay allowed");
}

#[test]
fn allows_docs_only_apply_patch_without_owner_as_chore_exemption() {
    let event = event(
        "apply_patch",
        json!({
            "patch": "*** Begin Patch\n*** Update File: README.md\n@@\n-old\n+new\n*** End Patch\n"
        }),
    );
    let decision = evaluate(&event, workflow_policy::WorkflowContext::unknown());
    assert!(
        decision.is_none(),
        "docs-only apply_patch changes should stay allowed"
    );
}

#[test]
fn allows_verification_bash_even_without_owner() {
    let event = event("Bash", json!({ "command": "cargo test -p gwt" }));
    let decision = evaluate(&event, workflow_policy::WorkflowContext::unknown());
    assert!(
        decision.is_none(),
        "verification commands should not be blocked by the workflow gate"
    );
}

#[test]
fn allows_worktree_touch_bash_without_owner() {
    let event = event(
        "Bash",
        json!({ "command": format!("touch {}/src/lib.rs", root().display()) }),
    );
    let decision = evaluate(&event, workflow_policy::WorkflowContext::unknown());
    assert!(
        decision.is_none(),
        "worktree-local file ops should bypass the owner gate"
    );
}

#[test]
fn allows_worktree_rm_bash_without_owner() {
    let event = event(
        "Bash",
        json!({ "command": format!("rm -f {}/.gwt/memory/constitution.md", root().display()) }),
    );
    let decision = evaluate(&event, workflow_policy::WorkflowContext::unknown());
    assert!(
        decision.is_none(),
        "worktree-local file ops should bypass the owner gate"
    );
}

#[test]
fn allows_cargo_fmt_without_owner() {
    let event = event("Bash", json!({ "command": "cargo fmt" }));
    let decision = evaluate(&event, workflow_policy::WorkflowContext::unknown());
    assert!(
        decision.is_none(),
        "cargo fmt is worktree-internal and must be allowed"
    );
}

#[test]
fn allows_git_push_without_owner() {
    let event = event("Bash", json!({ "command": "git push origin work/issue-1" }));
    let decision = evaluate(&event, workflow_policy::WorkflowContext::unknown());
    assert!(
        decision.is_none(),
        "git push is a transport operation and must not be gated by owner"
    );
}

#[test]
fn allows_harmless_echo_without_owner() {
    let event = event("Bash", json!({ "command": "echo test" }));
    let decision = evaluate(&event, workflow_policy::WorkflowContext::unknown());
    assert!(
        decision.is_none(),
        "harmless shell output should not be treated as implementation work"
    );
}

#[test]
fn allows_json_envelope_discovery_and_linking_without_owner() {
    for (operation, params) in [
        ("issue.view", json!({ "number": 3253 })),
        ("issue.comments", json!({ "number": 3253 })),
        ("issue.linked_prs", json!({ "number": 3253 })),
        ("issue.spec.read", json!({ "number": 1935 })),
        (
            "issue.spec.section",
            json!({ "number": 1935, "section": "spec" }),
        ),
        ("issue.spec.list", json!({ "state": "open" })),
        // Issue #4146 AC-4: auditing which SPECs were misjudged as complete
        // is a read, so it must not be gated by an owner either.
        ("issue.spec.audit", json!({ "state": "closed" })),
        (
            "issue.create",
            json!({ "title": "bug", "body": "body", "labels": ["bug"] }),
        ),
        (
            "issue.spec.create",
            json!({ "title": "SPEC: test", "body": "body" }),
        ),
        (
            "issue.spec.edit",
            json!({ "number": 1935, "section": "plan", "body": "plan" }),
        ),
        // Issue #3865 AC-4: the PM corrects a plain Issue body from its own
        // surface, so the edit must not be gated by an owner either.
        (
            "issue.edit",
            json!({ "number": 3858, "body": "- [ ] AC-1: corrected" }),
        ),
        ("pr.current", json!({})),
        ("pr.list", json!({})),
        // Issue #3891 AC-3: budget observation is a read, ownerless-safe.
        ("github.budget", json!({})),
        ("pr.view", json!({ "number": 1 })),
        ("pr.checks", json!({ "number": 1 })),
        ("search", json!({ "query": "workflow policy owner" })),
        (
            "workspace.update",
            json!({ "current_focus": "checking owner" }),
        ),
        (
            "board.post",
            json!({ "kind": "status", "body": "checking owner" }),
        ),
        ("pane.list", json!({})),
        ("pane.read", json!({ "id": "pane-1" })),
        // SPEC-3431: PM diagnostics must stay diagnosable before an owner is
        // linked (ownerless-safe, read-only).
        ("pm.status", json!({})),
        ("pm.plan.status", json!({})),
    ] {
        let event = event(
            "Bash",
            json!({ "command": json_envelope_command(operation, params) }),
        );
        let decision = evaluate(&event, workflow_policy::WorkflowContext::unknown());
        assert!(
            decision.is_none(),
            "{operation} JSON envelope should not be gated by owner"
        );
    }
}

#[test]
fn allows_git_push_in_chained_command() {
    let event = event(
        "Bash",
        json!({ "command": "cargo fmt && git push origin work/issue-1" }),
    );
    let decision = evaluate(&event, workflow_policy::WorkflowContext::unknown());
    assert!(
        decision.is_none(),
        "chained command with git push must not be gated by owner"
    );
}

#[test]
fn unassigned_agent_without_title_summary_is_not_title_blocked() {
    with_temp_home(|home| {
        let repo_path = init_repo(home);
        let session_id = save_session(&repo_path, "work/unassigned", Some(1942));
        let _session_id = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, &session_id);
        let mut projection = WorkspaceProjection::default_for_project(&repo_path);
        projection
            .agents
            .push(unassigned_workspace_agent(&session_id));
        save_workspace_projection(&repo_path, &projection).expect("save workspace projection");

        let event = event(
            "Edit",
            json!({
                "file_path": "crates/gwt/src/lib.rs",
                "old_string": "old",
                "new_string": "new"
            }),
        );

        let decision =
            workflow_policy::evaluate(&event, &repo_path).expect("workflow evaluation succeeds");

        assert!(
            matches!(decision, HookOutput::Silent),
            "Unassigned Agents must not be blocked as missing title-summary"
        );
    });
}

#[test]
fn actionable_unassigned_agent_can_mutate_without_forced_workspace_affiliation() {
    with_temp_home(|home| {
        let repo_path = init_repo(home);
        let session_id = save_session(&repo_path, "work/unassigned", Some(1942));
        let _session_id = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, &session_id);
        let mut projection = WorkspaceProjection::default_for_project(&repo_path);
        let mut agent = unassigned_workspace_agent(&session_id);
        agent.title_summary = Some("Workspace materialization".to_string());
        agent.current_focus = Some("Ensure actionable intent enters a Workspace".to_string());
        projection.agents.push(agent);
        save_workspace_projection(&repo_path, &projection).expect("save workspace projection");

        let event = event(
            "Edit",
            json!({
                "file_path": "crates/gwt/src/cli/workspace.rs",
                "old_string": "old",
                "new_string": "new"
            }),
        );

        let decision =
            workflow_policy::evaluate(&event, &repo_path).expect("workflow evaluation succeeds");

        assert!(
            matches!(decision, HookOutput::Silent),
            "Unassigned is a valid coordination state; affiliation is explicit and optional"
        );
    });
}

#[test]
fn actionable_unassigned_agent_can_run_workspace_ensure_command() {
    with_temp_home(|home| {
        let repo_path = init_repo(home);
        let session_id = save_session(&repo_path, "work/unassigned", Some(1942));
        let _session_id = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, &session_id);
        let mut projection = WorkspaceProjection::default_for_project(&repo_path);
        let mut agent = unassigned_workspace_agent(&session_id);
        agent.title_summary = Some("Workspace materialization".to_string());
        agent.current_focus = Some("Ensure actionable intent enters a Workspace".to_string());
        projection.agents.push(agent);
        save_workspace_projection(&repo_path, &projection).expect("save workspace projection");

        let event = event(
            "Bash",
            json!({
                "command": "gwtd <<'JSON'\n{\"schema_version\":1,\"operation\":\"workspace.ensure\",\"params\":{\"agent_session\":\"$GWT_SESSION_ID\",\"purpose\":\"Workspace materialization\",\"current_focus\":\"Ensure actionable intent enters a Workspace\",\"spec\":2359}}\nJSON"
            }),
        );

        let decision =
            workflow_policy::evaluate(&event, &repo_path).expect("workflow evaluation succeeds");

        assert!(
            matches!(decision, HookOutput::Silent),
            "Workspace ensure must remain allowed so the Agent can repair affiliation"
        );
    });
}

#[test]
fn assigned_agent_without_ensured_container_is_not_bricked_by_title_guard() {
    // Before SPEC #3245 this scenario looked title-blocked, but the block
    // actually came from the owner guard: the title requirement itself opts
    // out whenever `resolve_session_work_mutation_target` fails (here the
    // canonical assignment container is not ensured), because in that state
    // `workspace.update` cannot succeed either — blocking would brick the
    // session with no recovery operation. The title-block contract itself is
    // pinned by the `title_summary_guard_*` tests with an explicit context.
    with_temp_home(|home| {
        let repo_path = init_repo(home);
        let branch_output = hidden_command("git")
            .args(["symbolic-ref", "--short", "HEAD"])
            .current_dir(&repo_path)
            .output()
            .expect("git symbolic-ref");
        let branch = String::from_utf8_lossy(&branch_output.stdout)
            .trim()
            .to_string();
        let session_id = save_session(&repo_path, &branch, None);
        let _session_id = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, &session_id);
        let mut projection = WorkspaceProjection::default_for_project(&repo_path);
        let mut agent = workspace_agent(&session_id, "Implement assigned work", "");
        agent.title_summary = None;
        projection.agents.push(agent);
        save_workspace_projection(&repo_path, &projection).expect("save workspace projection");

        let event = event(
            "Edit",
            json!({
                "file_path": "crates/gwt/src/lib.rs",
                "old_string": "old",
                "new_string": "new"
            }),
        );

        let decision =
            workflow_policy::evaluate(&event, &repo_path).expect("workflow evaluation succeeds");

        assert!(
            matches!(decision, HookOutput::Silent),
            "a session that cannot run workspace.update must not be blocked on the missing title"
        );
    });
}

#[test]
fn allows_gh_release_view_without_owner() {
    let event = event(
        "Bash",
        json!({ "command": "gh release view v9.65.0 --repo akiojin/gwt --json isDraft,assets" }),
    );
    let decision = evaluate(&event, workflow_policy::WorkflowContext::unknown());
    assert!(decision.is_none(), "gh release view is read-only");
}

#[test]
fn allows_gh_release_list_without_owner() {
    let event = event(
        "Bash",
        json!({ "command": "gh release list --repo akiojin/gwt --limit 1" }),
    );
    let decision = evaluate(&event, workflow_policy::WorkflowContext::unknown());
    assert!(decision.is_none(), "gh release list is read-only");
}

#[test]
fn allows_gh_run_list_without_owner() {
    let event = event(
        "Bash",
        json!({ "command": "gh run list --workflow release.yml --branch main --limit 5 --repo akiojin/gwt" }),
    );
    let decision = evaluate(&event, workflow_policy::WorkflowContext::unknown());
    assert!(decision.is_none(), "gh run list is read-only");
}

#[test]
fn allows_stderr_dev_null_redirect_in_read_only_command() {
    for command in [
        "ls /tmp/does-not-exist 2>/dev/null",
        "grep -rn pattern src 2> /dev/null",
        "git log --oneline -3 2>/dev/null",
    ] {
        let event = event("Bash", json!({ "command": command }));
        let decision = evaluate(&event, workflow_policy::WorkflowContext::unknown());
        assert!(
            decision.is_none(),
            "stderr-to-devnull must stay read-only: {command}"
        );
    }
}

#[test]
fn allows_stderr_merge_redirect_in_read_only_command() {
    let event = event(
        "Bash",
        json!({ "command": "git log --oneline -3 2>&1 | head -3" }),
    );
    let decision = evaluate(&event, workflow_policy::WorkflowContext::unknown());
    assert!(decision.is_none(), "2>&1 does not write the worktree");
}

#[test]
fn allows_git_ls_remote_without_owner() {
    let event = event(
        "Bash",
        json!({ "command": "git ls-remote --tags origin v9.65.0" }),
    );
    let decision = evaluate(&event, workflow_policy::WorkflowContext::unknown());
    assert!(decision.is_none(), "git ls-remote is read-only transport");
}

#[test]
fn allows_git_rev_list_without_owner() {
    let event = event(
        "Bash",
        json!({ "command": "git rev-list v9.64.2..HEAD --count" }),
    );
    let decision = evaluate(&event, workflow_policy::WorkflowContext::unknown());
    assert!(decision.is_none(), "git rev-list is read-only");
}

#[test]
fn allows_git_tag_queries_without_owner() {
    for command in [
        "git tag",
        "git tag --list 'v[0-9]*' --sort=-version:refname",
        "git tag -l 'v9.*'",
        "git tag --contains 7723d167d",
        "git tag --points-at HEAD",
    ] {
        let event = event("Bash", json!({ "command": command }));
        let decision = evaluate(&event, workflow_policy::WorkflowContext::unknown());
        assert!(
            decision.is_none(),
            "git tag query must stay read-only: {command}"
        );
    }
}

#[test]
fn allows_gwt_bin_variable_json_envelope() {
    for (variable, operation) in [
        ("\"$GWT_BIN\"", "issue.view"),
        ("$GWT_BIN", "pr.view"),
        ("\"${GWT_BIN}\"", "issue.comment"),
    ] {
        let body = json!({
            "schema_version": 1,
            "operation": operation,
            "params": { "number": 3267 },
        });
        let command = format!("{variable} <<'JSON'\n{body}\nJSON");
        let event = event("Bash", json!({ "command": command }));
        let decision = evaluate(&event, workflow_policy::WorkflowContext::unknown());
        assert!(
            decision.is_none(),
            "GWT_BIN-style standalone envelope must match literal gwtd: {command}"
        );
    }
}

#[test]
fn allows_sort_and_text_utils_without_owner() {
    let event = event(
        "Bash",
        json!({ "command": "grep -o 'x' file.txt | sort -u | uniq -c | cut -d: -f1 | tr -d ' '" }),
    );
    let decision = evaluate(&event, workflow_policy::WorkflowContext::unknown());
    assert!(decision.is_none(), "text utils are read-only");
}

#[test]
fn allows_plan_file_write_under_home_claude_plans_without_owner() {
    let _guard = env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().expect("temp home");
    let _home_env = gwt_core::test_support::ScopedGwtHome::set(home.path());
    let plan_path = home.path().join(".claude/plans/3267-release.md");
    let event = event(
        "Write",
        json!({ "file_path": plan_path.to_string_lossy(), "content": "# Plan" }),
    );
    let decision = evaluate(&event, workflow_policy::WorkflowContext::unknown());
    assert!(
        decision.is_none(),
        "plan-mode plan files under ~/.claude/plans are documentation"
    );
}

#[test]
fn allows_read_only_semicolon_compound_without_owner() {
    let event = event(
        "Bash",
        json!({ "command": "command -v gwtd; ls -la .gwt; echo ready" }),
    );
    let decision = evaluate(&event, workflow_policy::WorkflowContext::unknown());
    assert!(
        decision.is_none(),
        "semicolon-joined read-only commands must stay allowed"
    );
}

#[test]
fn allows_read_only_newline_compound_without_owner() {
    let event = event(
        "Bash",
        json!({ "command": "command -v gwtd\nls -la .gwt\necho ready" }),
    );
    let decision = evaluate(&event, workflow_policy::WorkflowContext::unknown());
    assert!(
        decision.is_none(),
        "newline-joined read-only commands must stay allowed"
    );
}

#[test]
fn allows_jq_to_gwtd_pipeline_without_owner() {
    // gwt-register-issue builds the envelope with jq and pipes it into gwtd;
    // the pipe is transport, equivalent to the sanctioned heredoc envelope.
    let event = event(
        "Bash",
        json!({ "command": r#"jq -n --rawfile body .gwt/work/register-spec/body.md '{"schema_version":1,"operation":"issue.spec.create","params":{"title":"SPEC: x","body":$body}}' | gwtd"# }),
    );
    let decision = evaluate(&event, workflow_policy::WorkflowContext::unknown());
    assert!(
        decision.is_none(),
        "jq -> gwtd envelope pipeline is transport and must not be owner-gated"
    );
}

#[test]
fn allows_read_only_pipe_into_gwt_bin_variable_without_owner() {
    let event = event(
        "Bash",
        json!({ "command": "cat .gwt/work/register-spec/envelope.json | \"$GWT_BIN\"" }),
    );
    let decision = evaluate(&event, workflow_policy::WorkflowContext::unknown());
    assert!(
        decision.is_none(),
        "piping a prepared envelope into the resolved gwtd binary is transport"
    );
}

#[test]
fn allows_redirect_into_worktree_dot_gwt_without_owner() {
    for command in [
        r#"jq -n '{"title":"x"}' > .gwt/work/register-spec/envelope.json"#,
        "echo checkpoint >> .gwt/work/register-spec/progress.log",
    ] {
        let event = event("Bash", json!({ "command": command }));
        let decision = evaluate(&event, workflow_policy::WorkflowContext::unknown());
        assert!(
            decision.is_none(),
            "redirects into worktree-local .gwt/ are bookkeeping: {command}"
        );
    }
}

#[test]
fn allows_redirect_into_absolute_dot_gwt_under_worktree_without_owner() {
    let command = format!(
        "jq -n '{{}}' > {}/.gwt/work/register-spec/envelope.json",
        root().display()
    );
    let event = event("Bash", json!({ "command": command }));
    let decision = evaluate(&event, workflow_policy::WorkflowContext::unknown());
    assert!(
        decision.is_none(),
        "absolute .gwt/ paths under the worktree are bookkeeping"
    );
}

#[test]
fn allows_heredoc_envelope_with_shell_symbols_in_body_without_owner() {
    // Reproduces the #3265 issue.create block: the JSON payload quotes shell
    // snippets (pipes, semicolons, redirects, heredoc markers). Those are
    // data, not command structure, and must not trip the lexical scan.
    let command = json_envelope_command(
        "issue.create",
        json!({
            "title": "bug: repro snippets",
            "body": "Repro: `jq -n '{}' | gwtd`; then `cat out > .gwt/x.json` and `gwtd <<'JSON' ... JSON`",
            "labels": ["bug"],
        }),
    );
    let event = event("Bash", json!({ "command": command }));
    let decision = evaluate(&event, workflow_policy::WorkflowContext::unknown());
    assert!(
        decision.is_none(),
        "shell symbols inside the heredoc JSON payload are data, not commands"
    );
}

#[test]
fn allows_quoted_redirect_text_in_read_only_command_without_owner() {
    let event = event("Bash", json!({ "command": "grep -n \"a>b\" README.md" }));
    let decision = evaluate(&event, workflow_policy::WorkflowContext::unknown());
    assert!(
        decision.is_none(),
        "a quoted `>` is search text, not an output redirection"
    );
}

#[test]
fn allows_leading_comment_line_before_read_only_pipeline_without_owner() {
    let event = event(
        "Bash",
        json!({ "command": "# stage the envelope\njq -n '{}' | gwtd" }),
    );
    let decision = evaluate(&event, workflow_policy::WorkflowContext::unknown());
    assert!(
        decision.is_none(),
        "a leading shell comment must not poison classification"
    );
}

#[test]
fn allows_importing_temporary_verification_logs_into_worktree() {
    let worktree = Path::new(env!("CARGO_MANIFEST_DIR"));
    let temp = TempDir::new().unwrap();
    let baseline = temp.path().join("baseline.log");
    let policy = temp.path().join("policy-red.log");
    std::fs::write(&baseline, "baseline result\n").unwrap();
    std::fs::write(&policy, "policy result\n").unwrap();
    let destination = worktree.join("target/verification-evidence");
    let command = format!(
        "mkdir -p '{}'\ncp '{}' '{}' '{}'",
        destination.display(),
        baseline.display(),
        policy.display(),
        destination.display(),
    );
    let event = event("Bash", json!({ "command": command }));

    let decision = workflow_policy::evaluate_with_context(
        &event,
        worktree,
        &workflow_policy::WorkflowContext::default(),
    )
    .unwrap();
    assert_eq!(decision, HookOutput::Silent);
}

#[test]
fn safety_policy_still_blocks_github_workflow_mutations_in_the_chain() {
    // The consolidated Bash safety policy stays first in the chain even after
    // the owner guard removal (SPEC #3245 FR-009).
    let event = event(
        "Bash",
        json!({ "command": "gh issue edit 1935 --title updated" }),
    );
    let decision = evaluate(&event, workflow_policy::WorkflowContext::unknown())
        .expect("github workflow mutations must still be blocked by the safety policy");
    assert!(decision
        .permission_decision_reason()
        .contains("GitHub workflow mutations"));
}

// SPEC #3245 FR-009 / AC-7 — the owner guard is removed entirely. The six
// false positives recorded on 2026-07-31 stay pinned here so no future guard
// reintroduces a default-deny classification over ownerless sessions.

fn assert_ownerless_silent(
    event: &HookEvent,
    context: workflow_policy::WorkflowContext,
    why: &str,
) {
    let _guard = env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let decision = evaluate(event, context);
    assert!(
        decision.is_none(),
        "workflow-policy must stay silent for ownerless sessions ({why}); got: {decision:?}"
    );
}

#[test]
fn ownerless_gh_issue_search_stays_silent() {
    let event = event(
        "Bash",
        json!({ "command": r#"gh issue list --search "intake lane" --repo akiojin/gwt --limit 20"# }),
    );
    assert_ownerless_silent(
        &event,
        workflow_policy::WorkflowContext::unknown(),
        "AC-7 case 1: read-only gh issue search",
    );
}

#[test]
fn ownerless_gwt_bin_search_envelope_stays_silent() {
    let event = event(
        "Bash",
        json!({ "command": "\"$GWT_BIN\" <<'JSON'\n{\"schema_version\":1,\"operation\":\"search\",\"params\":{\"query\":\"intake lane\",\"scopes\":[\"specs\"]}}\nJSON" }),
    );
    assert_ownerless_silent(
        &event,
        workflow_policy::WorkflowContext::unknown(),
        "AC-7 case 2: gwt-search skill's sanctioned $GWT_BIN envelope",
    );
}

#[test]
fn ownerless_read_only_loop_with_command_substitution_stays_silent() {
    let event = event(
        "Bash",
        json!({ "command": "for f in $(rg -l \"SessionKind\" crates); do rg -n \"intake\" \"$f\"; done" }),
    );
    assert_ownerless_silent(
        &event,
        workflow_policy::WorkflowContext::unknown(),
        "AC-7 case 3: read-only rg loop with command substitution",
    );
}

#[test]
fn ownerless_agent_memory_write_outside_worktree_stays_silent() {
    let event = event(
        "Write",
        json!({
            "file_path": "/Users/someone/.claude/projects/-Users-someone-repo/memory/project_note.md",
            "content": "# note",
        }),
    );
    assert_ownerless_silent(
        &event,
        workflow_policy::WorkflowContext::unknown(),
        "AC-7 case 4: agent persistent memory outside the worktree",
    );
}

#[test]
fn ownerless_issue_create_envelope_stays_silent() {
    let event = event(
        "Bash",
        json!({ "command": json_envelope_command(
            "issue.create",
            json!({ "title": "bug: x", "body": "- [ ] AC-1: repro" }),
        ) }),
    );
    assert_ownerless_silent(
        &event,
        workflow_policy::WorkflowContext::unknown(),
        "AC-7 / AC-2: ownerless issue registration (#3356)",
    );
}

#[test]
fn spec_owner_without_plan_or_tasks_implementation_edit_stays_silent() {
    // The owner/plan/tasks distinction no longer exists in WorkflowContext:
    // a spec owner with missing plan/tasks evaluates exactly like any other
    // session, so the removed `requires_spec_plan_tasks` block cannot return.
    let event = event(
        "Edit",
        json!({ "file_path": "src/lib.rs", "old_string": "x", "new_string": "y" }),
    );
    assert_ownerless_silent(
        &event,
        workflow_policy::WorkflowContext::unknown(),
        "AC-7 case 6: spec owner before plan/tasks refresh (requires_spec_plan_tasks removed)",
    );
}

/// Issue #4680 (AC-3): the PM registers a new Issue only after it has
/// established which SPEC owns the area. #4677 was registered standalone
/// while SPEC-1921 owned it, because the contract asked for a keyword search
/// and a keyword search answers a different question.
#[test]
fn pm_registration_is_denied_until_the_spec_survey_has_run() {
    for operation in ["issue.create", "issue.spec.create"] {
        let event = event(
            "Bash",
            json!({ "command": json_envelope_command(operation, json!({ "title": "x" })) }),
        );
        let output = evaluate(
            &event,
            workflow_policy::WorkflowContext::unknown()
                .with_pm_session(true)
                .with_pm_spec_survey_fresh(false),
        )
        .unwrap_or_else(|| panic!("{operation} should be denied without a survey"));
        let rendered = format!("{output:?}");
        assert!(
            rendered.contains("issue.spec.list"),
            "{operation} denial should name the remedy: {rendered}"
        );
        for recovery_step in ["all addenda", "current develop", "owner_check"] {
            assert!(
                rendered.contains(recovery_step),
                "missing recovery step: {rendered}"
            );
        }
    }
}

/// Issue #4680 (AC-4): the gate asks whether the PM looked, never what it
/// found. Once the survey is on file every registration passes, including one
/// for an area no spec owns — the failure mode SPEC #3245 removed the owner
/// guard for was exactly a classifier that had to be right.
#[test]
fn pm_registration_passes_once_the_spec_survey_is_on_file() {
    for operation in ["issue.create", "issue.spec.create"] {
        let event = event(
            "Bash",
            json!({ "command": json_envelope_command(operation, json!({ "title": "x" })) }),
        );
        assert!(
            evaluate(
                &event,
                workflow_policy::WorkflowContext::unknown()
                    .with_pm_session(true)
                    .with_pm_spec_survey_fresh(true),
            )
            .is_none(),
            "{operation} should pass once the survey is recorded"
        );
    }
}

/// Issue #4680 (AC-4): implementation agents never call `issue.create` — they
/// post Issue proposals to the Board and the PM registers them — so gating a
/// non-PM session would deny an operation it does not perform.
#[test]
fn the_spec_survey_gate_applies_only_to_the_pm_session() {
    let event = event(
        "Bash",
        json!({ "command": json_envelope_command("issue.create", json!({ "title": "x" })) }),
    );
    assert!(
        evaluate(
            &event,
            workflow_policy::WorkflowContext::unknown()
                .with_pm_session(false)
                .with_pm_spec_survey_fresh(false),
        )
        .is_none(),
        "a non-PM session should register unconditionally"
    );
}

/// Issue #4680 (AC-4): the gate covers registration alone. The survey itself,
/// and every other PM operation, stay open — otherwise the remedy for the
/// denial would itself be denied.
#[test]
fn the_spec_survey_gate_leaves_the_survey_and_other_operations_open() {
    for operation in [
        "issue.spec.list",
        "issue.edit",
        "issue.spec.edit",
        "issue.comment",
        "issue.monitor.status",
        "board.post",
    ] {
        let event = event(
            "Bash",
            json!({ "command": json_envelope_command(operation, json!({})) }),
        );
        assert!(
            evaluate(
                &event,
                workflow_policy::WorkflowContext::unknown()
                    .with_pm_session(true)
                    .with_pm_spec_survey_fresh(false),
            )
            .is_none(),
            "{operation} must not be gated by the registration survey"
        );
    }
}

/// The managed Codex hook refuses the direct forms a repository declares, with
/// no hook of the repository's own (#8670).
#[test]
fn codex_tool_calls_follow_the_bans_the_repository_declares() {
    let dir = tempfile::tempdir().unwrap();
    let home = dunce::canonicalize(dir.path()).unwrap();
    let repo = home.join("repo");
    std::fs::create_dir_all(repo.join(".codex")).unwrap();
    assert!(gwt_core::process::hidden_command("git")
        .args(["init", "-q"])
        .arg(&repo)
        .status()
        .unwrap()
        .success());
    let payload = home.join("payload.json");
    let run = |command: &str| {
        let call = serde_json::json!({
            "session_id": "s", "turn_id": "t", "cwd": repo, "tool_name": "Bash",
            "tool_input": {"command": command}
        });
        std::fs::write(&payload, call.to_string()).unwrap();
        let output = gwt_core::process::hidden_command(env!("CARGO_BIN_EXE_gwtd"))
            .args(["hook", "event", "PreToolUse"])
            .current_dir(&repo)
            .stdin(std::fs::File::open(&payload).unwrap())
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("CODEX_HOME", home.join(".codex"))
            .env_remove("GWT_SESSION_ID")
            .env_remove("GWT_SESSION_RUNTIME_PATH")
            .env_remove("GWT_PROJECT_ROOT")
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap()
    };
    assert!(!run("git reset --hard").contains("deny"));
    std::fs::write(
        repo.join(".codex/gwt-direct-bans.json"),
        r#"{"bans":["RESET"]}"#,
    )
    .unwrap();
    assert!(run("git reset --hard").contains("gwt DENY-RESET"));
    assert!(!run("git reset").contains("deny"));
}
