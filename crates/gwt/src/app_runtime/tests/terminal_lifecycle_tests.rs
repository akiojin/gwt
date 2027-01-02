use super::*;

#[test]
fn load_log_entries_from_dir_returns_outcome_with_no_skipped_lines() {
    let dir = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(dir.path());
    write_canonical_log_file(dir.path(), &[PROD_LINE_INFO]);

    let outcome = super::super::load_log_entries_from_dir(dir.path()).expect("read ok");

    assert_eq!(outcome.entries.len(), 1);
    assert_eq!(outcome.entries[0].message, "PTY resize completed");
    assert_eq!(outcome.diagnostics.skipped, 0);
}

#[test]
fn load_log_entries_from_dir_counts_skipped_lines() {
    let dir = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(dir.path());
    write_canonical_log_file(
        dir.path(),
        &[PROD_LINE_INFO, MALFORMED_LINE, PROD_LINE_INFO],
    );

    let outcome = super::super::load_log_entries_from_dir(dir.path()).expect("read ok");

    assert_eq!(outcome.entries.len(), 2);
    assert_eq!(outcome.diagnostics.skipped, 1);
}

// Issue #5016 T-LGAP: the Logs surface keeps 1000 entries, so a re-read after
// a transport gap must not decode and send the whole day.
#[test]
fn load_log_entries_from_dir_is_bounded_to_the_latest_entries() {
    let dir = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(dir.path());
    let lines: String = (0..1005)
        .map(|index| {
            format!(
                "{{\"timestamp\":\"2026-05-20T09:00:00Z\",\"level\":\"INFO\",\"fields\":{{\"message\":\"event {index}\"}},\"target\":\"gwt\"}}\n"
            )
        })
        .collect();
    fs::write(current_log_file(dir.path()), lines).expect("write log");

    let outcome = super::super::load_log_entries_from_dir(dir.path()).expect("read ok");
    assert_eq!(outcome.entries.len(), 1000);
    assert_eq!(outcome.entries[0].message, "event 5");
    assert_eq!(outcome.entries[999].message, "event 1004");
}

#[test]
fn load_log_entries_from_dir_returns_empty_outcome_when_file_missing() {
    let dir = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(dir.path());

    let outcome = super::super::load_log_entries_from_dir(dir.path()).expect("read ok");

    assert!(outcome.entries.is_empty());
    assert_eq!(outcome.diagnostics.skipped, 0);
}

#[test]
fn skipped_lines_warning_is_warn_severity_and_includes_count_and_path() {
    let diagnostics = gwt_core::logging::ReadDiagnostics {
        path: PathBuf::from("/tmp/gwt.log.2026-05-20"),
        skipped: 3,
    };

    let event = super::super::skipped_lines_warning(&diagnostics);

    assert_eq!(event.severity, LogLevel::Warn);
    assert_eq!(event.source, "gwt_core::logging::reader");
    assert!(event.message.contains("Skipped 3 malformed lines"));
    assert!(event.message.contains("/tmp/gwt.log.2026-05-20"));
}

#[test]
fn skipped_lines_warning_singular_for_one_line() {
    let diagnostics = gwt_core::logging::ReadDiagnostics {
        path: PathBuf::from("/tmp/x.log"),
        skipped: 1,
    };

    let event = super::super::skipped_lines_warning(&diagnostics);

    assert!(event.message.contains("Skipped 1 malformed line "));
}

#[test]
fn os_url_open_command_keeps_oauth_query_intact_and_avoids_cmd() {
    // Regression: `cmd /C start "" <url>` truncated OAuth authorize URLs at
    // the first `&`, dropping redirect_uri/scope/state and breaking Slack
    // sign-in. The opener must pass the whole URL as one argument and must
    // not route through cmd.exe (whose shell parsing splits on `&`).
    let url = "https://slack.com/oauth/v2/authorize?client_id=A&redirect_uri=http%3A%2F%2F127.0.0.1%3A8765%2Foauth%2Fcallback&scope=chat%3Awrite%2Cchannels%3Aread&state=xyz";
    let (program, args) = super::super::os_url_open_command(url);

    assert!(
        args.iter().any(|arg| arg == url),
        "the full URL must be passed as a single intact argument, got {args:?}"
    );
    assert_ne!(program, "cmd", "must not open URLs through cmd.exe");
    assert!(
        !args.iter().any(|arg| arg.contains("start")),
        "must not use the cmd `start` builtin which splits on &: {args:?}"
    );
}

/// SPEC-2359 Phase W-15 (FR-380): the Backfill kind reaches the frontend as
/// "backfill" on the wire.
#[test]
fn workspace_work_event_kind_wire_maps_backfill() {
    assert_eq!(
        super::super::workspace_work_event_kind_wire(
            gwt_core::workspace_projection::WorkEventKind::Backfill
        ),
        "backfill"
    );
}

/// SPEC-2359 Phase W-15 (FR-379/FR-382, T-547): a real linked worktree with no
/// Work record is backfilled by `reconcile_workspace_worktrees` and surfaces
/// on the Workspace list as a Paused row. Repeated reconciliation is
/// idempotent (SC-255).
#[test]
fn app_runtime_reconcile_workspace_worktrees_backfills_existing_worktree() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    for args in [
        ["config", "user.email", "test@example.com"].as_slice(),
        ["config", "user.name", "Test User"].as_slice(),
        ["commit", "--allow-empty", "-m", "init"].as_slice(),
    ] {
        let output = fixture_git_command(&repo)
            .args(args)
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let worktree = temp.path().join("repo-foo");
    let output = fixture_git_command(&repo)
        .args([
            "worktree",
            "add",
            "-q",
            "-b",
            "work/foo",
            worktree.to_str().unwrap(),
        ])
        .output()
        .expect("git worktree add");
    assert!(
        output.status.success(),
        "git worktree add failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    // SPEC-2359 Phase W-15 (FR-382): deliberately NO saved WorkspaceProjection
    // (current.json) and NO live agent session — a fresh home must still
    // surface backfilled records (the list must not depend on live agents or
    // on a previously launched project).
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    runtime.reconcile_workspace_worktrees(&repo);
    runtime.reconcile_workspace_worktrees(&repo);

    let work_items_path = gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(&repo);
    let projection =
        gwt_core::workspace_projection::load_workspace_work_items_from_path(&work_items_path)
            .expect("load works")
            .expect("works projection exists");
    let expected_main = gwt_core::workspace_projection::canonical_work_id(
        &repo,
        repo_head_branch(&repo).as_deref(),
        None,
    );
    let expected_foo =
        gwt_core::workspace_projection::canonical_work_id(&repo, Some("work/foo"), None)
            .expect("canonical id");
    assert!(
        projection
            .work_items
            .iter()
            .any(|item| item.id == expected_foo),
        "work/foo worktree must be backfilled: {:?}",
        projection
            .work_items
            .iter()
            .map(|item| item.id.clone())
            .collect::<Vec<_>>()
    );
    let foo_count = projection
        .work_items
        .iter()
        .filter(|item| item.id == expected_foo)
        .count();
    assert_eq!(foo_count, 1, "repeated reconcile must not duplicate items");
    let _ = expected_main;

    assert_eq!(
        load_tracked_work_events(&worktree).len(),
        1,
        "exactly one backfill event after two reconciles"
    );

    let view = runtime
        .build_active_work_projection_for_tab_for_test("tab-1", &runtime.tabs[0])
        .expect("projection view");
    let row = view
        .active_works
        .iter()
        .find(|work| work.id == expected_foo)
        .expect("backfilled Workspace row on the surface");
    assert_eq!(row.lifecycle_state, "paused");
    assert_eq!(row.branch.as_deref(), Some("work/foo"));
}

#[test]
fn startup_orphan_intake_prune_dispatch_returns_before_inspection_finishes() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();

    let worker = super::super::startup::spawn_startup_orphan_intake_prune_with(
        vec![repo.clone()],
        move |project_root| {
            started_tx
                .send(project_root.to_path_buf())
                .expect("signal worker start");
            release_rx.recv().expect("release worker");
            0
        },
    )
    .expect("spawn startup recovery worker");

    assert_eq!(started_rx.recv().expect("worker started"), repo);
    assert!(
        !worker.is_finished(),
        "startup dispatch must return while the safety inspection remains blocked"
    );
    release_tx.send(()).expect("release worker");
    worker.join().expect("startup recovery worker joins");
}

#[test]
fn planned_orphan_intake_path_is_not_queued_for_auto_resume_while_prune_is_blocked() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    // Restore remains eligible only while this checkout has unlanded work.
    run_git(
        &repo,
        &["commit", "--allow-empty", "-m", "unlanded restore fixture"],
    );

    let planned_parent = temp.path().join("planned");
    let retained_parent = temp.path().join("retained");
    fs::create_dir_all(&planned_parent).expect("create planned parent");
    fs::create_dir_all(&retained_parent).expect("create retained parent");
    let planned_intake = planned_parent.join(".intake-race");
    let retained_same_basename = retained_parent.join(".intake-race");
    let manager = gwt_git::WorktreeManager::new(&repo);
    manager
        .create_detached("HEAD", &planned_intake)
        .expect("create planned detached intake");
    run_git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "work/intake-lookalike",
            retained_same_basename
                .to_str()
                .expect("retained worktree path"),
        ],
    );
    assert_eq!(
        planned_intake.file_name(),
        retained_same_basename.file_name(),
        "the control session must share the basename so exclusion cannot use a name prefix"
    );

    let plan = crate::plan_orphan_intake_worktree_prune(&repo).expect("startup prune plan");
    let planned_paths = plan
        .detached_worktree_paths()
        .iter()
        .cloned()
        .collect::<HashSet<_>>();
    assert!(
        planned_paths
            .iter()
            .any(|planned| same_worktree_path(planned, &planned_intake)),
        "the plan may canonicalize a path alias but must retain the same detached worktree"
    );
    assert!(
        !planned_paths
            .iter()
            .any(|planned| same_worktree_path(planned, &retained_same_basename)),
        "a branch-backed worktree with the same basename is not in the detached prune plan"
    );

    let mut persisted = empty_workspace_state();
    for (window_id, session_id) in [
        ("planned-agent", "session-planned-intake"),
        ("retained-agent", "session-retained-intake"),
    ] {
        let mut window =
            sample_window(window_id, WindowPreset::Agent, WindowProcessStatus::Stopped);
        window.agent_id = Some("codex".to_string());
        window.session_id = Some(session_id.to_string());
        persisted.windows.push(window);
    }
    persisted.next_z_index = 3;
    let tab = ProjectTabRuntime {
        id: "tab-repo".to_string(),
        title: "Repo".to_string(),
        project_root: repo.clone(),
        kind: ProjectKind::Git,
        workspace: WindowRegistry::from_persisted(persisted),
        migration_pending: false,
        main_worktree_root_cache: std::sync::Arc::new(std::sync::OnceLock::new()),
    };
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-repo"));
    for (session_id, native_session_id, worktree_path, branch) in [
        (
            "session-planned-intake",
            "native-planned-intake",
            planned_intake.as_path(),
            "work/planned-intake",
        ),
        (
            "session-retained-intake",
            "native-retained-intake",
            retained_same_basename.as_path(),
            "work/intake-lookalike",
        ),
    ] {
        let mut session = gwt_agent::Session::new(worktree_path, branch, gwt_agent::AgentId::Codex);
        session.id = session_id.to_string();
        session.agent_session_id = Some(native_session_id.to_string());
        session.restore_window_on_startup = true;
        session.record_hook_event("Stop");
        session.record_completed_stop();
        session
            .save(&runtime.sessions_dir)
            .expect("save resumable session");
    }

    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let worker = super::super::startup::spawn_startup_orphan_intake_prune_with(
        vec![(repo, plan)],
        move |_job| {
            started_tx.send(()).expect("signal prune worker start");
            release_rx.recv().expect("release prune worker");
            0
        },
    )
    .expect("spawn blocked prune worker");
    started_rx.recv().expect("prune worker reached barrier");

    runtime.queue_startup_auto_resume_sessions(&planned_paths);

    let pending_session_ids = runtime
        .pending_startup_auto_resume_sessions
        .iter()
        .map(|pending| pending.session.id.as_str())
        .collect::<Vec<_>>();

    release_tx.send(()).expect("release prune worker");
    worker.join().expect("prune worker joins");

    assert_eq!(
        pending_session_ids,
        vec!["session-retained-intake"],
        "only the exact detached path in the prune plan must be excluded"
    );
}

/// SPEC-2359 Phase W-16 (FR-402, T-571): a Workspace row whose record has no
/// agents gains them from the machine-local session ledger — sessions whose
/// TOML carries the same repo hash and branch attach to the row with their
/// conversation history, and `session_agent_total` reports the count.
#[test]
fn app_runtime_active_work_projection_attaches_registry_sessions() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    for args in [
        ["config", "user.email", "test@example.com"].as_slice(),
        ["config", "user.name", "Test User"].as_slice(),
        ["commit", "--allow-empty", "-m", "init"].as_slice(),
    ] {
        let output = gwt_core::process::hidden_command("git")
            .args(args)
            .current_dir(&repo)
            .output()
            .expect("run git");
        assert!(output.status.success());
    }
    let worktree = temp.path().join("repo-foo");
    let output = gwt_core::process::hidden_command("git")
        .args([
            "worktree",
            "add",
            "-q",
            "-b",
            "work/foo",
            worktree.to_str().unwrap(),
        ])
        .current_dir(&repo)
        .output()
        .expect("git worktree add");
    assert!(output.status.success());

    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));

    // Machine-local ledger entry for the branch (no record agents exist).
    let mut session =
        gwt_agent::Session::new(&worktree, "work/foo", gwt_agent::AgentId::ClaudeCode);
    session.agent_session_id = Some("conv-1".to_string());
    session.session_history = vec![gwt_agent::AgentSessionHistoryEntry {
        agent_session_id: "conv-1".to_string(),
        started_at: gwt_core::timestamp::UtcTimestamp::now(),
    }];
    assert!(
        session.repo_hash.is_some(),
        "fixture session must derive the repo hash from its worktree"
    );
    session.save(&runtime.sessions_dir).expect("save session");

    runtime.reconcile_workspace_worktrees(&repo);

    let view = runtime
        .build_active_work_projection_for_tab_for_test("tab-1", &runtime.tabs[0])
        .expect("projection view");
    let expected_id =
        gwt_core::workspace_projection::canonical_work_id(&repo, Some("work/foo"), None).unwrap();
    let row = view
        .active_works
        .iter()
        .find(|work| work.id == expected_id)
        .expect("backfilled Workspace row");
    assert_eq!(
        row.agents.len(),
        1,
        "ledger session must attach to the branch Workspace"
    );
    assert_eq!(row.agents[0].session_id, session.id);
    assert_eq!(row.agents[0].display_name, "Claude Code");
    assert_eq!(row.agents[0].sessions.len(), 1);
    assert_eq!(row.agents[0].sessions[0].agent_session_id, "conv-1");
    assert_eq!(
        row.works.len(),
        1,
        "backfilled Workspace has one child Work"
    );
    assert_eq!(
        row.works[0].agents.len(),
        1,
        "ledger session must also attach to the child Work"
    );
    assert_eq!(row.works[0].agents[0].session_id, session.id);
    assert_eq!(row.works[0].agents[0].sessions.len(), 1);
    assert_eq!(
        row.works[0].agents[0].sessions[0].agent_session_id,
        "conv-1"
    );
    assert_eq!(row.session_agent_total, 1);
}

/// SPEC-2359 Phase W-16 (FR-402): the wire cap applies to the row's TOTAL
/// agents (record agents included), not just registry additions — a
/// decomposed legacy row can carry hundreds of record agents and must not
/// flood the workspace payload. The uncapped count rides
/// `session_agent_total`, newest agents win.
#[test]
fn attach_registry_sessions_caps_total_agents_on_the_wire() {
    let agents: Vec<gwt::ActiveWorkAgentView> = (0..12)
        .map(|index| gwt::ActiveWorkAgentView {
            stuck: None,
            session_id: format!("rec-{index:02}"),
            window_id: None,
            agent_color: None,
            agent_id: format!("custom-agent-{index:02}"),
            agent_name: None,
            display_name: format!("Claude {index:02}"),
            affiliation_status: "assigned".to_string(),
            workspace_id: None,
            status_category: "idle".to_string(),
            current_focus: None,
            title_summary: None,
            branch: None,
            worktree_path: None,
            last_board_entry_id: None,
            last_board_entry_kind: None,
            coordination_scope: None,
            updated_at: format!("2026-06-10T12:{index:02}:00Z"),
            sessions: Vec::new(),
        })
        .collect();
    let mut works = vec![gwt::ActiveWorkItemView {
        linked_issue_numbers: Vec::new(),
        id: "work-develop-7ea5aa57".to_string(),
        title: "develop".to_string(),
        status_category: "idle".to_string(),
        status_text: "Paused".to_string(),
        summary: None,
        progress_summary: None,
        work_summary: None,
        owner: None,
        next_action: None,
        active_agents: 0,
        blocked_agents: 0,
        branch: Some("develop".to_string()),
        worktree_path: None,
        managed_hook_health: None,
        pr_number: None,
        pr_url: None,
        pr_state: None,
        board_refs: Default::default(),
        agents,
        works: Vec::new(),
        lifecycle_state: "paused".to_string(),
        closed_at: None,
        session_agent_total: 0,
        merged_into_base: false,
        workspace_key: None,
        remote_only: false,
        done_equivalent: false,
        cleanup_candidate: None,
        cleanup_blocked_reason: None,
        updated_at: String::new(),
    }];

    super::super::attach_registry_sessions_to_active_works(
        &mut works,
        &[],
        None,
        &std::collections::HashMap::new(),
        scanned_without_branches(),
    );

    assert_eq!(works[0].session_agent_total, 12, "uncapped count reported");
    assert_eq!(
        works[0].agents.len(),
        crate::workspace_session_registry::REGISTRY_SESSION_CAP,
        "wire payload capped"
    );
    assert_eq!(
        works[0].agents[0].session_id, "rec-11",
        "newest agents win the cap"
    );
}

/// User verification 2026-06-17 (follow-up): Workspace detail is a session
/// summary, not a live process inventory. Per agent identity only the latest
/// entry stays; live (active/running/blocked) duplicates are collapsed too.
#[test]
fn attach_registry_sessions_keeps_latest_entry_per_agent_identity() {
    fn agent_with_conv(
        session_id: &str,
        display_name: &str,
        status_category: &str,
        updated_at: &str,
        conversation: &str,
    ) -> gwt::ActiveWorkAgentView {
        gwt::ActiveWorkAgentView {
            stuck: None,
            session_id: session_id.to_string(),
            window_id: None,
            agent_color: None,
            agent_id: String::new(),
            agent_name: None,
            display_name: display_name.to_string(),
            affiliation_status: "assigned".to_string(),
            workspace_id: None,
            status_category: status_category.to_string(),
            current_focus: None,
            title_summary: None,
            branch: None,
            worktree_path: None,
            last_board_entry_id: None,
            last_board_entry_kind: None,
            coordination_scope: None,
            updated_at: updated_at.to_string(),
            sessions: vec![gwt::WorkspaceHistorySessionView {
                agent_session_id: conversation.to_string(),
                started_at: updated_at.to_string(),
                is_active: true,
                resumable: true,
            }],
        }
    }

    let mut works = vec![gwt::ActiveWorkItemView {
        linked_issue_numbers: Vec::new(),
        id: "work-develop-7ea5aa57".to_string(),
        title: "develop".to_string(),
        status_category: "idle".to_string(),
        status_text: "Paused".to_string(),
        summary: None,
        progress_summary: None,
        work_summary: None,
        owner: None,
        next_action: None,
        active_agents: 0,
        blocked_agents: 0,
        branch: Some("develop".to_string()),
        worktree_path: None,
        managed_hook_health: None,
        pr_number: None,
        pr_url: None,
        pr_state: None,
        board_refs: Default::default(),
        agents: vec![
            agent_with_conv(
                "c1",
                "Claude Code",
                "idle",
                "2026-06-11T10:00:00Z",
                "conv-c1",
            ),
            agent_with_conv(
                "c2",
                "Claude Code",
                "idle",
                "2026-06-12T02:00:00Z",
                "conv-c2",
            ),
            agent_with_conv(
                "c3",
                "Claude Code",
                "idle",
                "2026-06-10T08:00:00Z",
                "conv-c3",
            ),
            agent_with_conv("x1", "Codex", "idle", "2026-06-09T00:00:00Z", "conv-x1"),
            // A live agent of the same identity is still a duplicate in the
            // Workspace session summary.
            agent_with_conv(
                "c-live",
                "Claude Code",
                "active",
                "2026-06-08T00:00:00Z",
                "conv-l",
            ),
        ],
        works: Vec::new(),
        lifecycle_state: "paused".to_string(),
        closed_at: None,
        session_agent_total: 0,
        merged_into_base: false,
        workspace_key: None,
        remote_only: false,
        done_equivalent: false,
        cleanup_candidate: None,
        cleanup_blocked_reason: None,
        updated_at: String::new(),
    }];

    super::super::attach_registry_sessions_to_active_works(
        &mut works,
        &[],
        None,
        &std::collections::HashMap::new(),
        scanned_without_branches(),
    );

    let agents = &works[0].agents;
    let ids: Vec<&str> = agents
        .iter()
        .map(|agent| agent.session_id.as_str())
        .collect();
    assert!(
        ids.contains(&"c2"),
        "newest Claude Code history entry stays"
    );
    assert!(ids.contains(&"x1"), "the other agent identity stays");
    assert!(
        !ids.contains(&"c-live"),
        "older live duplicate collapses under the latest Claude Code row"
    );
    assert!(!ids.contains(&"c1"), "older duplicates collapse");
    assert!(!ids.contains(&"c3"), "older duplicates collapse");
    assert_eq!(agents.len(), 2);
    assert_eq!(
        works[0].session_agent_total, 5,
        "hidden same-agent candidates stay counted for the '+N more sessions' summary"
    );
}

#[test]
fn workspace_execution_diagnosis_view_preserves_backend_classification() {
    let view = super::super::workspace_execution_diagnosis_view(
        gwt::cli::execution_state::ExecutionDiagnosisSnapshot {
            schema_version: 1,
            ecr_status: gwt::cli::execution_state::ExecutionDiagnosisState::Blocked,
            owner_kind: Some(gwt::cli::execution_state::ExecutionOwnerKind::Spec),
            owner_number: Some(3393),
            blocked_reason: Some("verification evidence is stale".to_string()),
            missing_verification: Some("user confirmation".to_string()),
            generation_id: Some("generation-2".to_string()),
            binding_state: gwt::cli::execution_state::ExecutionBindingState::Stale,
            binding_cause: "current_session_not_authorized".to_string(),
            verification_state: "stale_fingerprint".to_string(),
            trivial_reason: None,
            generated_outputs: vec!["artifacts/report.json".to_string()],
            capability_generation: Some(3),
            continuation: None,
            workspace_update_applicable: Some(false),
            workspace_update_applicability_reason: Some(
                "workspace_update_authority_mismatch".to_string(),
            ),
            obligation_revival: None,
            binding_repair: None,
            repair: None,
            work_event_receipt_generation_id: Some("generation-1".to_string()),
            work_event_receipt_matches_current_generation: Some(false),
            settlement: Some(
                gwt::cli::verification_record::WorkEventSettlementStatus::Blocked(
                    gwt::cli::verification_record::WorkEventSettlementBlocker::MissingUpstream,
                ),
            ),
            settlement_dirty_paths: Vec::new(),
            settlement_severity: "warning".to_string(),
            settlement_obligation_open: true,
            open_obligations: vec!["user_verification".to_string()],
            recovery_probes: Vec::new(),
            available_recoveries: vec!["verify.run".to_string(), "execution.reopen".to_string()],
            recovery_hint: None,
            warnings: vec!["Host status is temporarily unavailable".to_string()],
            launch_route: Some("manual".to_string()),
            permission_decision: None,
            permission_readiness: None,
        },
    );

    assert_eq!(view.ecr_status, "blocked");
    assert_eq!(view.binding_state, "stale");
    assert_eq!(view.verification_state, "stale_fingerprint");
    assert_eq!(view.capability_generation, Some(3));
    assert_eq!(
        view.work_event_receipt_generation_id.as_deref(),
        Some("generation-1")
    );
    assert_eq!(
        view.work_event_receipt_matches_current_generation,
        Some(false)
    );
    assert_eq!(
        view.generated_outputs,
        vec!["artifacts/report.json".to_string()]
    );
    assert_eq!(view.settlement_severity, "warning");
    assert_eq!(
        view.settlement,
        Some(serde_json::json!({"blocked": "missing_upstream"}))
    );
    assert_eq!(
        view.available_recoveries,
        vec!["verify.run", "execution.reopen"]
    );
}

#[test]
fn attach_registry_sessions_preserves_same_identity_agent_per_child_work() {
    let older = workspace_test_agent_with_conversation(
        "older-session",
        "2026-07-12T01:00:00Z",
        "older-conv",
    );
    let newer = workspace_test_agent_with_conversation(
        "newer-session",
        "2026-07-13T01:00:00Z",
        "newer-conv",
    );
    let mut works = vec![workspace_test_work(
        vec![older.clone(), newer.clone()],
        vec![
            workspace_test_child("work-session-older-session", vec![older]),
            workspace_test_child("work-session-newer-session", vec![newer]),
        ],
    )];

    super::super::attach_registry_sessions_to_active_works(
        &mut works,
        &[],
        None,
        &std::collections::HashMap::new(),
        scanned_without_branches(),
    );

    assert_eq!(
        works[0]
            .agents
            .iter()
            .map(|agent| agent.session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["newer-session"],
        "the Workspace summary still keeps only the latest agent identity"
    );
    for (work_id, session_id) in [
        ("work-session-older-session", "older-session"),
        ("work-session-newer-session", "newer-session"),
    ] {
        let child = works[0]
            .works
            .iter()
            .find(|child| child.id == work_id)
            .expect("child Work");
        assert_eq!(
            child
                .agents
                .iter()
                .map(|agent| agent.session_id.as_str())
                .collect::<Vec<_>>(),
            vec![session_id],
            "each child Work must preserve its own Agent and Session"
        );
    }
}

#[test]
fn attach_registry_sessions_keeps_usable_agent_only_within_one_child_work() {
    let usable = workspace_test_agent_with_conversation(
        "usable-session",
        "2026-07-12T01:00:00Z",
        "usable-conv",
    );
    let mut empty = workspace_test_agent_with_conversation(
        "empty-session",
        "2026-07-13T01:00:00Z",
        "discarded-conv",
    );
    empty.sessions.clear();
    let mut works = vec![workspace_test_work(
        vec![usable.clone(), empty.clone()],
        vec![workspace_test_child("work-combined", vec![usable, empty])],
    )];

    super::super::attach_registry_sessions_to_active_works(
        &mut works,
        &[],
        None,
        &std::collections::HashMap::new(),
        scanned_without_branches(),
    );

    assert_eq!(
        works[0].works[0]
            .agents
            .iter()
            .map(|agent| agent.session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["usable-session"],
        "one child Work renders one canonical Agent identity and prefers its usable conversation"
    );
    assert_eq!(
        works[0]
            .agents
            .iter()
            .map(|agent| agent.session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["usable-session"],
        "the Workspace summary uses the same conversation-aware identity selection"
    );
}

#[test]
fn attach_registry_sessions_preserves_punctuation_distinct_custom_agent_identities() {
    let mut hyphenated = workspace_test_agent_with_conversation(
        "custom-hyphen-session",
        "2026-07-13T01:00:00Z",
        "custom-hyphen-conversation",
    );
    hyphenated.agent_id = "my-agent".to_string();
    hyphenated.display_name = "my-agent".to_string();
    let mut compact = workspace_test_agent_with_conversation(
        "custom-compact-session",
        "2026-07-12T01:00:00Z",
        "custom-compact-conversation",
    );
    compact.agent_id = "myagent".to_string();
    compact.display_name = "myagent".to_string();
    let mut works = vec![workspace_test_work(
        vec![hyphenated.clone(), compact.clone()],
        vec![workspace_test_child(
            "work-custom-agents",
            vec![hyphenated, compact],
        )],
    )];

    super::super::attach_registry_sessions_to_active_works(
        &mut works,
        &[],
        None,
        &std::collections::HashMap::new(),
        scanned_without_branches(),
    );

    assert_eq!(
        works[0].works[0]
            .agents
            .iter()
            .map(|agent| agent.agent_id.as_str())
            .collect::<Vec<_>>(),
        vec!["my-agent", "myagent"],
        "unknown custom agent commands retain exact trimmed spelling; punctuation is identity-significant",
    );
    assert_eq!(
        works[0]
            .agents
            .iter()
            .map(|agent| agent.agent_id.as_str())
            .collect::<Vec<_>>(),
        vec!["my-agent", "myagent"],
    );
}

#[test]
fn attach_registry_sessions_collapses_same_conversation_across_child_works() {
    let older = workspace_test_agent_with_conversation(
        "older-session",
        "2026-07-12T01:00:00Z",
        "shared-conv",
    );
    let newer = workspace_test_agent_with_conversation(
        "newer-session",
        "2026-07-13T01:00:00Z",
        "shared-conv",
    );
    let mut works = vec![workspace_test_work(
        vec![older.clone(), newer.clone()],
        vec![
            workspace_test_child("work-session-older-session", vec![older]),
            workspace_test_child("work-session-newer-session", vec![newer]),
        ],
    )];

    super::super::attach_registry_sessions_to_active_works(
        &mut works,
        &[],
        None,
        &std::collections::HashMap::new(),
        scanned_without_branches(),
    );

    assert!(
        works[0].works[0].agents.is_empty(),
        "the older sibling must not retain a duplicate conversation"
    );
    assert_eq!(
        works[0].works[1].agents[0].session_id, "newer-session",
        "the newest sibling owns the shared conversation"
    );
    assert_eq!(works[0].session_agent_total, 1);
}

#[test]
fn attach_registry_sessions_caps_agents_across_all_child_works() {
    let agents = (0..12)
        .map(|index| {
            workspace_test_agent_with_conversation(
                &format!("session-{index:02}"),
                &format!("2026-07-12T{index:02}:00:00Z"),
                &format!("conv-{index:02}"),
            )
        })
        .collect::<Vec<_>>();
    let child_works = agents
        .iter()
        .cloned()
        .map(|agent| {
            workspace_test_child(&format!("work-session-{}", agent.session_id), vec![agent])
        })
        .collect();
    let mut works = vec![workspace_test_work(agents, child_works)];

    super::super::attach_registry_sessions_to_active_works(
        &mut works,
        &[],
        None,
        &std::collections::HashMap::new(),
        scanned_without_branches(),
    );

    assert_eq!(
        works[0]
            .works
            .iter()
            .map(|child| child.agents.len())
            .sum::<usize>(),
        crate::workspace_session_registry::REGISTRY_SESSION_CAP,
        "the wire cap applies to the union of child Work agents"
    );
    assert!(
        works[0]
            .works
            .iter()
            .take(4)
            .all(|child| child.agents.is_empty()),
        "the oldest sessions fall outside the cap"
    );
}

#[test]
fn attach_registry_sessions_assigns_shared_session_to_one_canonical_child_work() {
    let agent = workspace_test_agent_with_conversation(
        "shared-session",
        "2026-07-13T01:00:00Z",
        "shared-conv",
    );
    let mut child_works = (0..11)
        .map(|index| workspace_test_child(&format!("legacy-work-{index:02}"), vec![agent.clone()]))
        .collect::<Vec<_>>();
    child_works.insert(
        5,
        workspace_test_child("work-session-shared-session", vec![agent.clone()]),
    );
    let mut works = vec![workspace_test_work(vec![agent], child_works)];

    super::super::attach_registry_sessions_to_active_works(
        &mut works,
        &[],
        None,
        &std::collections::HashMap::new(),
        scanned_without_branches(),
    );

    assert_eq!(
        works[0]
            .works
            .iter()
            .map(|child| child.agents.len())
            .sum::<usize>(),
        1,
        "one payload Agent must not be duplicated across child Works"
    );
    assert_eq!(
        works[0]
            .works
            .iter()
            .find(|child| child.id == "work-session-shared-session")
            .expect("canonical child Work")
            .agents[0]
            .session_id,
        "shared-session",
        "the canonical session-derived child owns the shared Agent"
    );
    assert_eq!(works[0].session_agent_total, 1);
}

#[test]
fn attach_registry_sessions_assigns_shared_session_to_latest_legacy_child_work() {
    let agent = workspace_test_agent_with_conversation(
        "shared-session",
        "2026-07-13T01:00:00Z",
        "shared-conv",
    );
    let mut older = workspace_test_child("legacy-work-older", vec![agent.clone()]);
    older.updated_at = "2026-07-12T01:00:00Z".to_string();
    let mut newer = workspace_test_child("legacy-work-newer", vec![agent.clone()]);
    newer.updated_at = "2026-07-13T01:00:00Z".to_string();
    let mut works = vec![workspace_test_work(vec![agent], vec![older, newer])];

    super::super::attach_registry_sessions_to_active_works(
        &mut works,
        &[],
        None,
        &std::collections::HashMap::new(),
        scanned_without_branches(),
    );

    assert!(works[0].works[0].agents.is_empty());
    assert_eq!(
        works[0].works[1].agents[0].session_id, "shared-session",
        "the latest compatible legacy child owns the shared Agent"
    );
}

#[test]
fn attach_registry_sessions_recomputes_agent_counters_after_identity_collapse() {
    fn agent_view(
        session_id: &str,
        display_name: &str,
        status_category: &str,
        updated_at: &str,
    ) -> gwt::ActiveWorkAgentView {
        gwt::ActiveWorkAgentView {
            stuck: None,
            session_id: session_id.to_string(),
            window_id: None,
            agent_color: None,
            agent_id: String::new(),
            agent_name: None,
            display_name: display_name.to_string(),
            affiliation_status: "assigned".to_string(),
            workspace_id: None,
            status_category: status_category.to_string(),
            current_focus: None,
            title_summary: None,
            branch: None,
            worktree_path: None,
            last_board_entry_id: None,
            last_board_entry_kind: None,
            coordination_scope: None,
            updated_at: updated_at.to_string(),
            sessions: vec![gwt::WorkspaceHistorySessionView {
                agent_session_id: format!("conv-{session_id}"),
                started_at: updated_at.to_string(),
                is_active: true,
                resumable: true,
            }],
        }
    }

    let mut works = vec![gwt::ActiveWorkItemView {
        linked_issue_numbers: Vec::new(),
        id: "work-develop-7ea5aa57".to_string(),
        title: "develop".to_string(),
        status_category: "active".to_string(),
        status_text: "Active".to_string(),
        summary: None,
        progress_summary: None,
        work_summary: None,
        owner: None,
        next_action: None,
        active_agents: 99,
        blocked_agents: 99,
        branch: Some("develop".to_string()),
        worktree_path: None,
        managed_hook_health: None,
        pr_number: None,
        pr_url: None,
        pr_state: None,
        board_refs: Default::default(),
        agents: vec![
            agent_view(
                "claude-old",
                "Claude Code",
                "active",
                "2026-06-10T00:00:00Z",
            ),
            agent_view(
                "claude-new",
                "Claude Code",
                "running",
                "2026-06-11T00:00:00Z",
            ),
            agent_view("codex-blocked", "Codex", "blocked", "2026-06-09T00:00:00Z"),
        ],
        works: Vec::new(),
        lifecycle_state: "active".to_string(),
        closed_at: None,
        session_agent_total: 0,
        merged_into_base: false,
        workspace_key: None,
        remote_only: false,
        done_equivalent: false,
        cleanup_candidate: None,
        cleanup_blocked_reason: None,
        updated_at: String::new(),
    }];

    super::super::attach_registry_sessions_to_active_works(
        &mut works,
        &[],
        None,
        &std::collections::HashMap::new(),
        scanned_without_branches(),
    );

    let ids: Vec<&str> = works[0]
        .agents
        .iter()
        .map(|agent| agent.session_id.as_str())
        .collect();
    assert_eq!(
        ids,
        vec!["claude-new", "codex-blocked"],
        "latest visible agent per identity determines counters"
    );
    assert_eq!(works[0].active_agents, 1);
    assert_eq!(works[0].blocked_agents, 1);
}

/// User verification 2026-06-12 (follow-up): a record agent whose ledger TOML
/// is gone and that recorded no identity and no conversation renders as a
/// dead "Agent / No session yet" group whose Resume cannot work. Such ghosts
/// are dropped from the view; identifiable or conversation-bearing agents stay.
#[test]
fn attach_registry_sessions_drops_ghost_agents_without_identity_or_sessions() {
    fn bare_agent(session_id: &str, display_name: &str) -> gwt::ActiveWorkAgentView {
        gwt::ActiveWorkAgentView {
            stuck: None,
            session_id: session_id.to_string(),
            window_id: None,
            agent_color: None,
            agent_id: String::new(),
            agent_name: None,
            display_name: display_name.to_string(),
            affiliation_status: "assigned".to_string(),
            workspace_id: None,
            status_category: "idle".to_string(),
            current_focus: None,
            title_summary: None,
            branch: None,
            worktree_path: None,
            last_board_entry_id: None,
            last_board_entry_kind: None,
            coordination_scope: None,
            updated_at: "2026-06-12T02:00:00Z".to_string(),
            sessions: Vec::new(),
        }
    }

    let mut works = vec![gwt::ActiveWorkItemView {
        linked_issue_numbers: Vec::new(),
        id: "work-work-x-12345678".to_string(),
        title: "work/x".to_string(),
        status_category: "idle".to_string(),
        status_text: "Paused".to_string(),
        summary: None,
        progress_summary: None,
        work_summary: None,
        owner: None,
        next_action: None,
        active_agents: 0,
        blocked_agents: 0,
        branch: Some("work/x".to_string()),
        worktree_path: None,
        managed_hook_health: None,
        pr_number: None,
        pr_url: None,
        pr_state: None,
        board_refs: Default::default(),
        agents: vec![
            bare_agent("gwt-ghost", ""),
            bare_agent("gwt-named", "Claude Code"),
        ],
        works: Vec::new(),
        lifecycle_state: "paused".to_string(),
        closed_at: None,
        session_agent_total: 0,
        merged_into_base: false,
        workspace_key: None,
        remote_only: false,
        done_equivalent: false,
        cleanup_candidate: None,
        cleanup_blocked_reason: None,
        updated_at: String::new(),
    }];

    super::super::attach_registry_sessions_to_active_works(
        &mut works,
        &[],
        None,
        &std::collections::HashMap::new(),
        scanned_without_branches(),
    );

    let agents = &works[0].agents;
    assert_eq!(
        agents.len(),
        1,
        "the identity-less, session-less ghost is dropped"
    );
    assert_eq!(agents[0].session_id, "gwt-named");
    assert_eq!(works[0].session_agent_total, 1);
}

/// User verification 2026-06-12: Work records written without agent metadata
/// (older record paths) rendered as an anonymous "Agent" group. The view
/// borrows display_name / agent_id from the ledger TOML keyed by the gwt
/// session id, so the group is named whenever the ledger still knows it.
#[test]
fn agent_view_borrows_identity_from_ledger_when_record_has_none() {
    let mut session = gwt_agent::Session::new(
        std::path::PathBuf::from("/tmp/none"),
        "work/foo",
        gwt_agent::AgentId::ClaudeCode,
    );
    session.id = "gwt-session-anon".to_string();
    session.display_name = "Claude Code".to_string();
    let mut index = std::collections::HashMap::new();
    index.insert("gwt-session-anon", &session);

    let agent_ref = gwt_core::workspace_projection::WorkAgentRef {
        session_id: "gwt-session-anon".to_string(),
        agent_id: None,
        display_name: None,
        updated_at: gwt_core::timestamp::UtcTimestamp::now(),
        attached_by: None,
    };
    let view = super::super::workspace_work_agent_view_from_ref(
        &agent_ref,
        &index,
        scanned_without_branches(),
    );
    assert_eq!(view.display_name.as_deref(), Some("Claude Code"));
    assert!(view.agent_id.is_some(), "agent_id borrowed from the ledger");
}

/// User verification 2026-06-12: a Resume creates a NEW gwt session for the
/// SAME agent conversation, so the row showed two Work groups with the same
/// conversation id ("Agent" 15m ago + "Claude Code" 1d ago). Agents whose
/// latest conversation matches collapse into one row — newest wins, and a
/// missing display_name is borrowed from the duplicate.
#[test]
fn attach_registry_sessions_dedupes_agents_sharing_a_conversation() {
    fn agent_view(
        session_id: &str,
        display_name: &str,
        updated_at: &str,
        conversation: &str,
    ) -> gwt::ActiveWorkAgentView {
        let agent_id = if display_name == "Codex" {
            "codex"
        } else {
            "claude"
        };
        gwt::ActiveWorkAgentView {
            stuck: None,
            session_id: session_id.to_string(),
            window_id: None,
            agent_color: None,
            agent_id: agent_id.to_string(),
            agent_name: None,
            display_name: display_name.to_string(),
            affiliation_status: "assigned".to_string(),
            workspace_id: None,
            status_category: "idle".to_string(),
            current_focus: None,
            title_summary: None,
            branch: None,
            worktree_path: None,
            last_board_entry_id: None,
            last_board_entry_kind: None,
            coordination_scope: None,
            updated_at: updated_at.to_string(),
            sessions: vec![gwt::WorkspaceHistorySessionView {
                agent_session_id: conversation.to_string(),
                started_at: updated_at.to_string(),
                is_active: true,
                resumable: true,
            }],
        }
    }

    let mut works = vec![gwt::ActiveWorkItemView {
        linked_issue_numbers: Vec::new(),
        id: "work-work-x-12345678".to_string(),
        title: "work/x".to_string(),
        status_category: "idle".to_string(),
        status_text: "Paused".to_string(),
        summary: None,
        progress_summary: None,
        work_summary: None,
        owner: None,
        next_action: None,
        active_agents: 0,
        blocked_agents: 0,
        branch: Some("work/x".to_string()),
        worktree_path: None,
        managed_hook_health: None,
        pr_number: None,
        pr_url: None,
        pr_state: None,
        board_refs: Default::default(),
        agents: vec![
            // Resume-created record agent: no display_name recorded yet.
            agent_view("gwt-new", "", "2026-06-12T02:05:00Z", "conv-shared"),
            // The original session for the same conversation, a day older.
            agent_view(
                "gwt-old",
                "Claude Code",
                "2026-06-10T04:15:00Z",
                "conv-shared",
            ),
            // A different conversation must survive untouched.
            agent_view("gwt-other", "Codex", "2026-06-11T00:00:00Z", "conv-other"),
        ],
        works: Vec::new(),
        lifecycle_state: "paused".to_string(),
        closed_at: None,
        session_agent_total: 0,
        merged_into_base: false,
        workspace_key: None,
        remote_only: false,
        done_equivalent: false,
        cleanup_candidate: None,
        cleanup_blocked_reason: None,
        updated_at: String::new(),
    }];

    super::super::attach_registry_sessions_to_active_works(
        &mut works,
        &[],
        None,
        &std::collections::HashMap::new(),
        scanned_without_branches(),
    );

    let agents = &works[0].agents;
    assert_eq!(agents.len(), 2, "shared conversation collapses to one row");
    let kept = agents
        .iter()
        .find(|agent| agent.sessions[0].agent_session_id == "conv-shared")
        .expect("shared conversation row");
    assert_eq!(kept.session_id, "gwt-new", "newest gwt session wins");
    assert_eq!(
        kept.display_name, "Claude Code",
        "missing display_name is borrowed from the duplicate"
    );
    assert!(agents
        .iter()
        .any(|agent| agent.sessions[0].agent_session_id == "conv-other"));
    assert_eq!(
        works[0].session_agent_total, 2,
        "the collapsed duplicate is not counted as a hidden extra session"
    );
}

/// User verification 2026-06-19: a legacy branchless Work record can carry
/// agent refs from multiple branches. Once such refs reach a branch-backed row,
/// the row must drop sessions whose ledger branch/worktree belongs to another
/// Workspace so the same Codex conversation is not shown under two Workspaces.
#[test]
fn attach_registry_sessions_filters_agents_from_other_workspace_rows() {
    fn agent_view(
        session_id: &str,
        display_name: &str,
        conversation: &str,
    ) -> gwt::ActiveWorkAgentView {
        gwt::ActiveWorkAgentView {
            stuck: None,
            session_id: session_id.to_string(),
            window_id: None,
            agent_color: None,
            agent_id: display_name.to_ascii_lowercase().replace(' ', "-"),
            agent_name: None,
            display_name: display_name.to_string(),
            affiliation_status: "assigned".to_string(),
            workspace_id: None,
            status_category: "idle".to_string(),
            current_focus: None,
            title_summary: None,
            branch: None,
            worktree_path: None,
            last_board_entry_id: None,
            last_board_entry_kind: None,
            coordination_scope: None,
            updated_at: "2026-06-19T13:49:00Z".to_string(),
            sessions: vec![gwt::WorkspaceHistorySessionView {
                agent_session_id: conversation.to_string(),
                started_at: "2026-06-19T13:49:00Z".to_string(),
                is_active: true,
                resumable: true,
            }],
        }
    }

    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let issue_worktree = temp.path().join("unity-cli/work/issue-206");
    let other_worktree = temp.path().join("unity-cli/work/20260616-1102");
    fs::create_dir_all(&issue_worktree).expect("issue worktree");
    fs::create_dir_all(&other_worktree).expect("other worktree");

    let mut issue_session = gwt_agent::Session::new(
        &issue_worktree,
        "work/issue-206",
        gwt_agent::AgentId::ClaudeCode,
    );
    issue_session.id = "78992500-1502-4ab2-8e67-04f79803e013".to_string();
    issue_session.agent_session_id = Some("33939943-240d-461f-bf90-e7b5497e4ee8".to_string());
    issue_session.display_name = "Claude Code".to_string();
    let mut other_session = gwt_agent::Session::new(
        &other_worktree,
        "work/20260616-1102",
        gwt_agent::AgentId::Codex,
    );
    other_session.id = "5b907840-31ee-48d5-a7e3-277c93fda63b".to_string();
    other_session.agent_session_id = Some("019ed018-c208-7183-bb6e-b08ba2ef4981".to_string());
    other_session.display_name = "Codex".to_string();
    let mut session_index = std::collections::HashMap::new();
    session_index.insert(issue_session.id.as_str(), &issue_session);
    session_index.insert(other_session.id.as_str(), &other_session);

    let mut works = vec![gwt::ActiveWorkItemView {
        linked_issue_numbers: Vec::new(),
        id: "work-work-issue-206-a0668517".to_string(),
        title: "contribution docs PR".to_string(),
        status_category: "idle".to_string(),
        status_text: "Paused".to_string(),
        summary: None,
        progress_summary: None,
        work_summary: None,
        owner: Some("Issue #206".to_string()),
        next_action: None,
        active_agents: 0,
        blocked_agents: 0,
        branch: Some("work/issue-206".to_string()),
        worktree_path: Some(issue_worktree.display().to_string()),
        managed_hook_health: None,
        pr_number: None,
        pr_url: None,
        pr_state: None,
        board_refs: Default::default(),
        agents: vec![
            agent_view(
                &issue_session.id,
                "Claude Code",
                "33939943-240d-461f-bf90-e7b5497e4ee8",
            ),
            agent_view(
                &other_session.id,
                "Codex",
                "019ed018-c208-7183-bb6e-b08ba2ef4981",
            ),
        ],
        works: Vec::new(),
        lifecycle_state: "paused".to_string(),
        closed_at: None,
        session_agent_total: 0,
        merged_into_base: false,
        workspace_key: None,
        remote_only: false,
        done_equivalent: false,
        cleanup_candidate: None,
        cleanup_blocked_reason: None,
        updated_at: "2026-06-19T13:49:00Z".to_string(),
    }];

    super::super::attach_registry_sessions_to_active_works(
        &mut works,
        &[],
        None,
        &session_index,
        scanned_without_branches(),
    );

    let agents = &works[0].agents;
    assert_eq!(agents.len(), 1, "only sessions owned by this row stay");
    assert_eq!(agents[0].display_name, "Claude Code");
    assert_eq!(
        agents[0].sessions[0].agent_session_id,
        "33939943-240d-461f-bf90-e7b5497e4ee8"
    );
    assert!(
        agents
            .iter()
            .flat_map(|agent| agent.sessions.iter())
            .all(|session| session.agent_session_id != "019ed018-c208-7183-bb6e-b08ba2ef4981"),
        "Codex conversation from work/20260616-1102 must not appear on work/issue-206"
    );
}

/// SPEC-2359 Phase W-16 (FR-402 follow-up, user verification 2026-06-10): on
/// this machine none of the ledger TOMLs carry `session_history` (the field
/// is newer than the sessions), but almost all carry `agent_session_id` (the
/// latest conversation). The view must synthesize that latest conversation as
/// a single Session row instead of rendering "No session yet" everywhere.
#[test]
fn agent_view_synthesizes_latest_conversation_when_history_is_empty() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let worktree = temp.path().join("worktree");
    fs::create_dir_all(&worktree).expect("create worktree");
    let mut session =
        gwt_agent::Session::new(&worktree, "work/foo", gwt_agent::AgentId::ClaudeCode);
    session.id = "gwt-session-1".to_string();
    session.agent_session_id = Some("conv-latest".to_string());
    session.session_history = Vec::new();
    let mut index = std::collections::HashMap::new();
    index.insert(session.id.as_str(), &session);

    let agent_ref = gwt_core::workspace_projection::WorkAgentRef {
        session_id: "gwt-session-1".to_string(),
        agent_id: Some("claude".to_string()),
        display_name: Some("Claude Code".to_string()),
        updated_at: gwt_core::timestamp::UtcTimestamp::now(),
        attached_by: None,
    };

    let view = super::super::workspace_work_agent_view_from_ref(
        &agent_ref,
        &index,
        scanned_without_branches(),
    );

    assert_eq!(
        view.sessions.len(),
        1,
        "latest conversation must be synthesized when history is empty"
    );
    assert_eq!(view.sessions[0].agent_session_id, "conv-latest");
    assert!(view.sessions[0].is_active);
    assert!(view.sessions[0].resumable);
}

#[test]
fn agent_view_marks_session_history_only_when_worktree_and_branch_are_missing() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let mut session = gwt_agent::Session::new(
        temp.path().join("deleted-worktree"),
        "feature/deleted-session-row",
        gwt_agent::AgentId::ClaudeCode,
    );
    session.id = "gwt-session-missing-branch".to_string();
    session.agent_session_id = Some("conv-latest".to_string());
    let mut index = std::collections::HashMap::new();
    index.insert(session.id.as_str(), &session);

    let agent_ref = gwt_core::workspace_projection::WorkAgentRef {
        session_id: session.id.clone(),
        agent_id: Some("claude".to_string()),
        display_name: Some("Claude Code".to_string()),
        updated_at: gwt_core::timestamp::UtcTimestamp::now(),
        attached_by: None,
    };

    let view = super::super::workspace_work_agent_view_from_ref(
        &agent_ref,
        &index,
        scanned_without_branches(),
    );

    assert_eq!(view.sessions.len(), 1);
    assert!(
        !view.sessions[0].resumable,
        "missing worktree plus missing local/origin branch is history-only"
    );
}

#[test]
fn agent_view_keeps_session_resumable_when_missing_worktree_branch_exists() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let branch = "feature/session-row-resume";
    run_git(&repo, &["branch", branch]);
    let mut session = gwt_agent::Session::new(
        temp.path().join("deleted-worktree"),
        branch,
        gwt_agent::AgentId::ClaudeCode,
    );
    session.id = "gwt-session-existing-branch".to_string();
    session.agent_session_id = Some("conv-latest".to_string());
    let mut index = std::collections::HashMap::new();
    index.insert(session.id.as_str(), &session);

    let agent_ref = gwt_core::workspace_projection::WorkAgentRef {
        session_id: session.id.clone(),
        agent_id: Some("claude".to_string()),
        display_name: Some("Claude Code".to_string()),
        updated_at: gwt_core::timestamp::UtcTimestamp::now(),
        attached_by: None,
    };

    let known_branch_refs = super::super::resume_branch_refs_snapshot(&repo);
    let view = super::super::workspace_work_agent_view_from_ref(
        &agent_ref,
        &index,
        super::super::ResumeBranchIndex::scanned(Some(&known_branch_refs)),
    );

    assert_eq!(view.sessions.len(), 1);
    assert!(
        view.sessions[0].resumable,
        "available branch lets exact Session Resume re-materialize the worktree"
    );
}

/// Issue #3611: the snapshot is keyed by short ref name, so both the local
/// (`work/x`) and the remote-tracking (`origin/work/x`) form must satisfy the
/// same check the retired `git show-ref refs/heads` + `refs/remotes/origin`
/// pair performed.
#[test]
fn resume_branch_index_matches_local_and_origin_ref_names() {
    let refs = HashSet::from([
        "work/local-only".to_string(),
        "origin/work/remote-only".to_string(),
    ]);
    let index = super::super::ResumeBranchIndex::scanned(Some(&refs));

    assert!(index.branch_exists("work/local-only"));
    assert!(index.branch_exists("work/remote-only"));
    assert!(index.branch_exists("origin/work/remote-only"));
    assert!(index.branch_exists("refs/remotes/origin/work/remote-only"));
    assert!(!index.branch_exists("work/deleted"));
    assert!(!index.branch_exists("   "));
}

/// Issue #3611: before the first background scan there is no snapshot to
/// consult. Answering "not resumable" would hide a working Resume control on
/// every project open, so an unscanned project stays optimistic — the Launch
/// Wizard re-verifies branch existence before it materializes anything.
#[test]
fn resume_branch_index_stays_optimistic_until_the_project_is_scanned() {
    let unscanned = super::super::ResumeBranchIndex::scanned(None);
    assert!(unscanned.branch_exists("work/not-yet-scanned"));
    assert!(
        !unscanned.branch_exists(""),
        "an empty branch name is never materializable"
    );

    let no_branches = HashSet::new();
    let scanned_empty = super::super::ResumeBranchIndex::scanned(Some(&no_branches));
    assert!(
        !scanned_empty.branch_exists("work/not-yet-scanned"),
        "a completed scan that found nothing is a real negative verdict"
    );
}

/// Issue #3611: a live worktree is decided by a filesystem stat alone — no
/// snapshot needed and no process, even when the branch is unknown.
#[test]
fn resume_branch_index_accepts_existing_worktree_without_branch_evidence() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let worktree = temp.path().join("live-worktree");
    fs::create_dir_all(&worktree).expect("create worktree");
    let session = gwt_agent::Session::new(&worktree, "work/unknown", gwt_agent::AgentId::Codex);

    assert!(
        super::super::ResumeBranchIndex::scanned(Some(&HashSet::new()))
            .session_exact_resume_materializable(&session)
    );
}

/// SPEC-2359 Phase W-16 (FR-403): the Workspace list is ordered by last
/// update, newest first — rows with fresher records or fresher ledger
/// sessions float to the top, stale backfill rows sink.
#[test]
fn active_works_are_sorted_by_latest_update_descending() {
    let row = |id: &str, branch: &str, updated_at: &str| gwt::ActiveWorkItemView {
        linked_issue_numbers: Vec::new(),
        id: id.to_string(),
        title: branch.to_string(),
        status_category: "idle".to_string(),
        status_text: "Paused".to_string(),
        summary: None,
        progress_summary: None,
        work_summary: None,
        owner: None,
        next_action: None,
        active_agents: 0,
        blocked_agents: 0,
        branch: Some(branch.to_string()),
        worktree_path: None,
        managed_hook_health: None,
        pr_number: None,
        pr_url: None,
        pr_state: None,
        board_refs: Default::default(),
        agents: Vec::new(),
        works: Vec::new(),
        lifecycle_state: "paused".to_string(),
        closed_at: None,
        session_agent_total: 0,
        merged_into_base: false,
        workspace_key: None,
        remote_only: false,
        done_equivalent: false,
        cleanup_candidate: None,
        cleanup_blocked_reason: None,
        updated_at: updated_at.to_string(),
    };
    let mut works = vec![
        row("work-old", "work/old", "2026-05-01T00:00:00Z"),
        row("work-new", "work/new", "2026-06-10T09:00:00Z"),
        row("work-mid", "work/mid", "2026-06-01T00:00:00Z"),
    ];
    // The mid row carries a fresher ledger session than its record stamp, so
    // it must outrank the 06-10 09:00 row.
    works[2].agents.push(gwt::ActiveWorkAgentView {
        stuck: None,
        session_id: "sess-fresh".to_string(),
        window_id: None,
        agent_color: None,
        agent_id: "claude".to_string(),
        agent_name: None,
        display_name: "Claude".to_string(),
        affiliation_status: "assigned".to_string(),
        workspace_id: None,
        status_category: "idle".to_string(),
        current_focus: None,
        title_summary: None,
        branch: None,
        worktree_path: None,
        last_board_entry_id: None,
        last_board_entry_kind: None,
        coordination_scope: None,
        updated_at: "2026-06-10T12:00:00Z".to_string(),
        sessions: Vec::new(),
    });

    super::super::attach_registry_sessions_to_active_works(
        &mut works,
        &[],
        None,
        &std::collections::HashMap::new(),
        scanned_without_branches(),
    );

    let order: Vec<&str> = works.iter().map(|work| work.id.as_str()).collect();
    assert_eq!(
        order,
        vec!["work-mid", "work-new", "work-old"],
        "rows sort by max(record updated_at, agents updated_at) descending"
    );
}

/// SPEC-2359 W-15 (FR-386): rows flagged merged ("safe to delete") via the
/// background scan cache (canonical branch match) or the recorded PR state.
#[test]
fn mark_merged_active_works_flags_cache_and_pr_state() {
    let row = |branch: Option<&str>, pr_state: Option<&str>| gwt::ActiveWorkItemView {
        linked_issue_numbers: Vec::new(),
        id: "w".to_string(),
        title: "t".to_string(),
        status_category: "idle".to_string(),
        status_text: "Paused".to_string(),
        summary: None,
        progress_summary: None,
        work_summary: None,
        owner: None,
        next_action: None,
        active_agents: 0,
        blocked_agents: 0,
        branch: branch.map(str::to_string),
        worktree_path: None,
        managed_hook_health: None,
        pr_number: None,
        pr_url: None,
        pr_state: pr_state.map(str::to_string),
        board_refs: Default::default(),
        agents: Vec::new(),
        works: Vec::new(),
        lifecycle_state: "paused".to_string(),
        closed_at: None,
        session_agent_total: 0,
        merged_into_base: false,
        workspace_key: None,
        remote_only: false,
        done_equivalent: false,
        cleanup_candidate: None,
        cleanup_blocked_reason: None,
        updated_at: String::new(),
    };
    let mut works = vec![
        row(Some("origin/work/merged"), None),
        row(Some("work/open"), None),
        row(None, Some("MERGED")),
    ];
    let merged: HashMap<String, gwt_core::timestamp::UtcTimestamp> = [(
        "work/merged".to_string(),
        gwt_core::timestamp::UtcTimestamp::now(),
    )]
    .into_iter()
    .collect();

    super::super::mark_merged_active_works(&mut works, Some(&merged), None);

    assert!(
        works[0].merged_into_base,
        "cache match (origin/ normalized)"
    );
    assert!(
        !works[1].merged_into_base,
        "unmerged branch stays unflagged"
    );
    assert!(works[2].merged_into_base, "PR state merged flags the row");
}

#[test]
fn dirty_worktree_pr_state_merged_does_not_flag_or_cleanup() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    run_git(&repo, &["init", "-q", "-b", "develop"]);
    run_git(&repo, &["config", "user.name", "Codex"]);
    run_git(&repo, &["config", "user.email", "codex@example.com"]);
    fs::write(repo.join("README.md"), "repo\n").expect("write readme");
    run_git(&repo, &["add", "README.md"]);
    run_git(&repo, &["commit", "-qm", "init"]);
    run_git(&repo, &["checkout", "-q", "-b", "work/dirty"]);
    fs::write(repo.join("local-change.txt"), "current edits\n").expect("write dirty file");

    let mut works = vec![gwt::ActiveWorkItemView {
        linked_issue_numbers: Vec::new(),
        id: "w-dirty".to_string(),
        title: "Dirty work".to_string(),
        status_category: "idle".to_string(),
        status_text: "Paused".to_string(),
        summary: None,
        progress_summary: None,
        work_summary: None,
        owner: None,
        next_action: None,
        active_agents: 0,
        blocked_agents: 0,
        branch: Some("work/dirty".to_string()),
        worktree_path: Some(repo.display().to_string()),
        managed_hook_health: None,
        pr_number: Some(123),
        pr_url: None,
        pr_state: Some("MERGED".to_string()),
        board_refs: Default::default(),
        agents: Vec::new(),
        works: Vec::new(),
        lifecycle_state: "paused".to_string(),
        closed_at: None,
        session_agent_total: 0,
        merged_into_base: false,
        workspace_key: None,
        remote_only: false,
        done_equivalent: false,
        cleanup_candidate: None,
        cleanup_blocked_reason: None,
        updated_at: "2026-06-10T12:00:00Z".to_string(),
    }];

    let mut missing_cache = works.clone();
    super::super::mark_merged_active_works(&mut missing_cache, None, None);
    super::super::mark_workspace_cleanup_candidates(&mut missing_cache, None, None, &[], None);
    assert!(
        !missing_cache[0].merged_into_base,
        "missing dirty cache fails closed for PR-derived merged state"
    );
    assert_eq!(
        missing_cache[0].cleanup_candidate, None,
        "missing dirty cache fails closed for cleanup"
    );

    let dirty_branches = HashSet::from(["work/dirty".to_string()]);
    super::super::mark_merged_active_works(&mut works, None, Some(&dirty_branches));
    super::super::mark_workspace_cleanup_candidates(
        &mut works,
        None,
        Some(&dirty_branches),
        &[],
        Some(&HashSet::new()),
    );

    assert!(
        !works[0].merged_into_base,
        "dirty current worktree must not inherit an old merged PR badge"
    );
    assert_eq!(
        works[0].cleanup_candidate, None,
        "dirty current worktree must not become cleanup-ready from old PR state"
    );

    let mut clean_works = works.clone();
    let clean_branches = HashSet::new();
    super::super::mark_merged_active_works(&mut clean_works, None, Some(&clean_branches));
    super::super::mark_workspace_cleanup_candidates(
        &mut clean_works,
        None,
        Some(&clean_branches),
        &[],
        Some(&HashSet::new()),
    );
    assert!(
        clean_works[0].merged_into_base,
        "clean cache evidence preserves the merged PR badge"
    );
    assert!(
        clean_works[0].cleanup_candidate.is_some(),
        "clean cache evidence preserves merged PR cleanup eligibility"
    );
}

/// SPEC-2359 W-15 (FR-386): apply_work_merge_status stores the scan result
/// and the next projection build flags the matching rows.
#[test]
fn apply_work_merge_status_caches_and_flags_rows() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    let now = gwt_core::timestamp::UtcTimestamp::now();
    gwt_core::workspace_projection::record_workspace_work_event(&repo, {
        let mut event = gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Update,
            "work-merged-row",
            now,
        );
        event.title = Some("merged work".to_string());
        event.execution_container = Some(
            gwt_core::workspace_projection::WorkspaceExecutionContainerRef {
                branch: Some("work/merged".to_string()),
                worktree_path: None,
                pr_number: None,
                pr_url: None,
                pr_state: None,
            },
        );
        event
    })
    .expect("record work");

    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let merged: HashMap<String, gwt_core::timestamp::UtcTimestamp> = [(
        "work/merged".to_string(),
        gwt_core::timestamp::UtcTimestamp::now(),
    )]
    .into_iter()
    .collect();
    let _ = runtime.apply_work_merge_status(
        &repo,
        merged,
        HashMap::new(),
        HashSet::new(),
        HashSet::new(),
        None,
    );

    let view = runtime
        .build_active_work_projection_for_tab_for_test("tab-1", &runtime.tabs[0])
        .expect("projection view");
    let row = view
        .active_works
        .iter()
        .find(|work| work.id == "work-merged-row")
        .expect("row");
    assert!(row.merged_into_base, "cached merge scan flags the row");
}

#[cfg(unix)]
#[test]
fn spawn_work_merge_status_scan_skips_dirty_worktree_branch() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    run_git(&repo, &["init", "-q", "-b", "develop"]);
    run_git(&repo, &["config", "user.name", "Codex"]);
    run_git(&repo, &["config", "user.email", "codex@example.com"]);
    fs::write(repo.join("README.md"), "seed\n").expect("seed");
    run_git(&repo, &["add", "README.md"]);
    run_git(&repo, &["commit", "-qm", "seed"]);
    run_git(&repo, &["branch", "work/dirty"]);
    run_git(
        &repo,
        &["update-ref", "refs/remotes/origin/develop", "develop"],
    );
    fs::write(repo.join("local-change.txt"), "uncommitted\n").expect("dirty file");
    let _child = KillOnDrop(
        gwt_core::process::hidden_command("sh")
            .arg("-c")
            .arg("exec sleep 30")
            .current_dir(&repo)
            .spawn()
            .expect("spawn live cwd process"),
    );

    gwt_core::workspace_projection::record_workspace_work_event(&repo, {
        let mut event = gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Update,
            "work-dirty-row",
            gwt_core::timestamp::UtcTimestamp::now(),
        );
        event.title = Some("dirty work".to_string());
        event.execution_container = Some(
            gwt_core::workspace_projection::WorkspaceExecutionContainerRef {
                branch: Some("work/dirty".to_string()),
                worktree_path: Some(repo.clone()),
                pr_number: None,
                pr_url: None,
                pr_state: None,
            },
        );
        event
    })
    .expect("record work");

    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (runtime, events) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    runtime.spawn_work_merge_status_scan(repo.clone());

    wait_for_recorded_event("dirty work merge status", &events, |events| {
        events.iter().any(|event| {
            matches!(
                recorded_project_payload(event),
                UserEvent::WorkMergeStatus {
                    project_root,
                    ..
                } if project_root == &repo
            )
        })
    });

    let snapshot = events.lock().expect("event log").clone();
    let (_, merged_branches, cleanup_ready_branches, dirty_branches, live_process_branches) =
        snapshot
            .iter()
            .find_map(|event| match recorded_project_payload(event) {
                UserEvent::WorkMergeStatus {
                    project_root,
                    merged_branches,
                    cleanup_ready_branches,
                    dirty_branches,
                    live_process_branches,
                    ..
                } if project_root == &repo => Some((
                    project_root,
                    merged_branches,
                    cleanup_ready_branches,
                    dirty_branches,
                    live_process_branches,
                )),
                _ => None,
            })
            .expect("work merge status event");

    assert!(
        merged_branches.is_empty(),
        "dirty worktree branch must not render as merged: {merged_branches:?}"
    );
    assert!(
        cleanup_ready_branches.is_empty(),
        "dirty worktree branch must not become cleanup-ready: {cleanup_ready_branches:?}"
    );
    assert_eq!(
        dirty_branches,
        &HashSet::from(["work/dirty".to_string()]),
        "background scan publishes the dirty branch verdict"
    );
    assert_eq!(
        live_process_branches,
        &HashSet::from(["work/dirty".to_string()]),
        "background scan publishes live-process protection with the same completion"
    );
}

/// Issue #4009: gwt rewrites `.codex/hooks.json` on every materialization and
/// appends to its own `.gwt/` namespace on every Work event, so a naive
/// "any status entry means dirty" verdict marked practically every worktree
/// dirty and left `CLEAN UP READY` reporting 0. Only changes outside gwt's own
/// namespaces count as work the user could lose.
#[test]
fn spawn_work_merge_status_scan_treats_gwt_runtime_writes_as_clean() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(repo.join(".codex")).expect("create repo");
    run_git(&repo, &["init", "-q", "-b", "develop"]);
    run_git(&repo, &["config", "user.name", "Codex"]);
    run_git(&repo, &["config", "user.email", "codex@example.com"]);
    fs::write(repo.join("README.md"), "seed\n").expect("seed");
    fs::write(repo.join(".codex/hooks.json"), "{\n  \"hooks\": {}\n}\n").expect("seed hooks");
    run_git(&repo, &["add", "README.md", ".codex/hooks.json"]);
    run_git(&repo, &["commit", "-qm", "seed"]);
    run_git(&repo, &["branch", "work/issue-3447"]);
    run_git(
        &repo,
        &["update-ref", "refs/remotes/origin/develop", "develop"],
    );
    // The materialization rewrite every launch performs: same managed shape,
    // different bytes, so git reports a tracked modification.
    fs::write(repo.join(".codex/hooks.json"), "{ \"hooks\": {} }\n").expect("rewrite hooks");
    // Issue #3447: the canonical agent work log is bookkeeping too. Leave it
    // untracked, so a collapsed `?? tasks/` status must be expanded safely.
    fs::create_dir_all(repo.join("tasks")).expect("create tasks");
    fs::write(repo.join("tasks/todo.md"), "agent work log\n").expect("write work log");

    // Recording the Work event is what writes `.gwt/work/`, exactly as the
    // runtime does in a real worktree.
    gwt_core::workspace_projection::record_workspace_work_event(&repo, {
        let mut event = gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Done,
            "work-gwt-writes-row",
            gwt_core::timestamp::UtcTimestamp::now(),
        );
        event.title = Some("gwt writes only".to_string());
        event.status_category = Some(gwt_core::workspace_projection::WorkspaceStatusCategory::Done);
        event.execution_container = Some(
            gwt_core::workspace_projection::WorkspaceExecutionContainerRef {
                branch: Some("work/issue-3447".to_string()),
                worktree_path: Some(repo.clone()),
                pr_number: None,
                pr_url: None,
                pr_state: None,
            },
        );
        event
    })
    .expect("record work");

    // Guard the premise: the naive verdict this replaces saw a dirty worktree
    // here, which is exactly why `CLEAN UP READY` reported 0.
    let status = gwt_git::diff::get_status(&repo).expect("status");
    assert!(
        !status.is_empty(),
        "fixture must leave gwt's own writes uncommitted"
    );

    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (mut runtime, events) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    runtime.spawn_work_merge_status_scan(repo.clone());

    wait_for_recorded_event("gwt-write work merge status", &events, |events| {
        events.iter().any(|event| {
            matches!(
                recorded_project_payload(event),
                UserEvent::WorkMergeStatus {
                    project_root,
                    ..
                } if project_root == &repo
            )
        })
    });

    let snapshot = events.lock().expect("event log").clone();
    let (cleanup_ready_branches, dirty_branches) = snapshot
        .iter()
        .find_map(|event| match recorded_project_payload(event) {
            UserEvent::WorkMergeStatus {
                project_root,
                cleanup_ready_branches,
                dirty_branches,
                ..
            } if project_root == &repo => Some((cleanup_ready_branches, dirty_branches)),
            _ => None,
        })
        .expect("work merge status event");

    assert!(
        dirty_branches.is_empty(),
        "gwt's own runtime writes must not make a branch dirty: {dirty_branches:?}"
    );
    assert!(
        cleanup_ready_branches.contains_key("work/issue-3447"),
        "a change-free branch whose only diff is gwt's own writes stays cleanup-ready: \
         {cleanup_ready_branches:?}"
    );
    // The worker must warm the persistent cache, not a private per-scan copy.
    let tips = gwt_git::refs::branch_tip_snapshot(&repo).expect("tips");
    let caches = runtime.work_merge_status_cache.borrow();
    let mut cache = caches
        .get(&repo)
        .expect("project merge cache")
        .lock()
        .unwrap();
    let before = gwt_core::process::thread_git_spawn_count();
    assert!(cache
        .readiness
        .base_target(&repo, "work/issue-3447", &tips)
        .unwrap()
        .is_some());
    assert_eq!(gwt_core::process::thread_git_spawn_count() - before, 0);
    drop(cache);
    drop(caches);
    runtime.forget_project_caches(&repo);
    assert!(!runtime.work_merge_status_cache.borrow().contains_key(&repo));

    // A project may keep production code in the same directory. Ignoring all
    // of `tasks/` would silently discard it alongside the agent work log.
    fs::write(repo.join("tasks/worker.rs"), "fn main() {}\n").expect("write production task");
    assert!(super::super::work_branch_has_dirty_worktree(
        &super::super::WorkBranchScanTarget {
            branch: "work/issue-3447".to_string(),
            worktree_paths: vec![repo],
            has_merged_pr: false,
        }
    ));
}

#[test]
fn spawn_work_merge_status_scan_preserves_historical_merged_pr_cleanup_path() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    let historical_worktree = temp.path().join("historical-worktree");
    fs::create_dir_all(&repo).expect("create repo");
    run_git(&repo, &["init", "-q", "-b", "develop"]);
    run_git(&repo, &["config", "user.name", "Codex"]);
    run_git(&repo, &["config", "user.email", "codex@example.com"]);
    fs::write(repo.join("README.md"), "seed\n").expect("seed");
    run_git(&repo, &["add", "README.md"]);
    run_git(&repo, &["commit", "-qm", "seed"]);
    run_git(&repo, &["branch", "work/historical-merged"]);
    run_git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            historical_worktree.to_str().expect("utf-8 worktree"),
            "work/historical-merged",
        ],
    );
    fs::write(historical_worktree.join("feature.txt"), "historical\n").expect("historical feature");
    run_git(&historical_worktree, &["add", "feature.txt"]);
    run_git(
        &historical_worktree,
        &["commit", "-qm", "feat: historical work"],
    );
    run_git(
        &repo,
        &["update-ref", "refs/remotes/origin/develop", "develop"],
    );

    record_legacy_workspace_work_event_for_test(&repo, {
        let mut event = gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Pr,
            "work-historical-merged-row",
            gwt_core::timestamp::UtcTimestamp::now(),
        );
        event.title = Some("Historical merged work".to_string());
        event.execution_container = Some(
            gwt_core::workspace_projection::WorkspaceExecutionContainerRef {
                branch: Some("work/historical-merged".to_string()),
                worktree_path: Some(historical_worktree.clone()),
                pr_number: Some(3385),
                pr_url: None,
                pr_state: Some("MERGED".to_string()),
            },
        );
        event
    })
    .expect("record historical merged work");

    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (mut runtime, events) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    runtime.spawn_work_merge_status_scan(repo.clone());

    wait_for_recorded_event("historical merged work status", &events, |events| {
        events.iter().any(|event| {
            matches!(
                recorded_project_payload(event),
                UserEvent::WorkMergeStatus {
                    project_root,
                    ..
                } if project_root == &repo
            )
        })
    });
    let event = events
        .lock()
        .expect("event log")
        .iter()
        .find_map(|event| match recorded_project_payload(event) {
            UserEvent::WorkMergeStatus {
                project_root,
                merged_branches,
                cleanup_ready_branches,
                dirty_branches,
                live_process_branches,
                known_branch_refs,
            } if project_root == &repo => Some((
                merged_branches.clone(),
                cleanup_ready_branches.clone(),
                dirty_branches.clone(),
                live_process_branches.clone(),
                known_branch_refs.clone(),
            )),
            _ => None,
        })
        .expect("historical work merge status");
    let _ = runtime.apply_work_merge_status(&repo, event.0, event.1, event.2, event.3, event.4);

    let view = runtime
        .build_active_work_projection_for_tab_for_test("tab-1", &runtime.tabs[0])
        .expect("projection view");
    let row = view
        .active_works
        .iter()
        .find(|work| work.id == "work-historical-merged-row")
        .expect("historical merged row");

    assert!(
        row.cleanup_candidate.is_some() || row.cleanup_blocked_reason.is_some(),
        "a recorded merged PR with a local historical worktree must retain a Clean Up path \
         or an explicit safety blocker: {row:?}"
    );
}

#[test]
fn work_branch_dirty_scan_failure_is_fail_closed() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let missing_worktree = temp.path().join("missing-worktree");
    let target = super::super::WorkBranchScanTarget {
        branch: "work/missing".to_string(),
        worktree_paths: vec![missing_worktree],
        has_merged_pr: true,
    };

    assert!(
        super::super::work_branch_has_dirty_worktree(&target),
        "an unreadable worktree must block merged and cleanup classification"
    );
}

#[test]
fn work_merge_scan_checks_dirty_state_only_for_actionable_branches() {
    let readiness = gwt_git::branch::CleanupReadinessTarget {
        target: gwt_git::branch::MergeTargetRef::new(
            gwt_git::branch::MergeTarget::Develop,
            "origin/develop",
        ),
        reason: gwt_git::branch::CleanupReadinessReason::Merged,
    };

    assert!(
        !super::super::work_merge_scan_needs_dirty_check(None, false),
        "an unready historical branch without a merged PR cannot consume a dirty verdict"
    );
    assert!(
        super::super::work_merge_scan_needs_dirty_check(Some(&readiness), false),
        "cleanup readiness must remain guarded by a current dirty verdict"
    );
    assert!(
        super::super::work_merge_scan_needs_dirty_check(None, true),
        "a recorded merged PR must remain guarded by a current dirty verdict"
    );
}

#[test]
fn work_branch_scan_targets_preserve_merged_pr_dirty_guard() {
    let now = gwt_core::timestamp::UtcTimestamp::now();
    let mut projection = gwt_core::workspace_projection::WorkItemsProjection::empty(now);
    let mut event = gwt_core::workspace_projection::WorkEvent::new(
        gwt_core::workspace_projection::WorkEventKind::Pr,
        "work-merged-pr",
        now,
    );
    event.execution_container = Some(
        gwt_core::workspace_projection::WorkspaceExecutionContainerRef {
            branch: Some("origin/work/merged-pr".to_string()),
            worktree_path: Some(PathBuf::from("/tmp/work-merged-pr")),
            pr_number: Some(42),
            pr_url: None,
            pr_state: Some("MERGED".to_string()),
        },
    );
    let _ = projection.apply_event(event);

    let targets = super::super::work_branch_scan_targets(&projection);

    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].branch, "work/merged-pr");
    assert!(
        targets[0].has_merged_pr,
        "case-insensitive merged PR metadata must request a dirty-worktree guard"
    );
}

/// Issue #8121: on 2026-12-26 one agent start ran about a thousand Git
/// processes on a host with hundreds of finished worktrees. A worktree that
/// comes says nothing about the others.
#[test]
fn starting_work_measures_only_the_new_worktree() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let develop = ["update-ref", "refs/remotes/origin/develop"];
    run_git(&repo, &[&develop[..], &["HEAD"]].concat());
    let start = |name: &str| {
        let (branch, worktree) = (format!("work/{name}"), temp.path().join(name));
        let path = worktree.to_str().unwrap();
        run_git(&repo, &["worktree", "add", "-q", "-b", &branch, path]);
        run_git(
            &repo,
            &["config", &format!("branch.{branch}.remote"), "origin"],
        );
        let mut event = gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Update,
            name,
            gwt_core::timestamp::UtcTimestamp::now(),
        );
        event.execution_container = Some(
            gwt_core::workspace_projection::WorkspaceExecutionContainerRef {
                branch: Some(branch),
                worktree_path: Some(worktree.clone()),
                pr_number: None,
                pr_url: None,
                pr_state: None,
            },
        );
        record_legacy_workspace_work_event_for_test(&repo, event).expect("record work");
        worktree
    };
    let finished = ["one", "two", "three"].map(start);
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let context = runtime.project_context_for_root(&repo).unwrap();
    let mut cache = super::super::WorkMergeScanCache::default();
    let mut scan = || {
        let mut result = None;
        let events = capture_tracing_events(|| {
            result = AppRuntime::prepare_work_merge_status_scan(&context, &mut cache);
        });
        let label = |event: &CapturedTracingEvent| {
            let started = event.fields.get("phase").is_some_and(|it| it == "start");
            (event.target == "gwt.process.summary" && started)
                .then(|| event.fields["label"].clone())
        };
        let labels: Vec<_> = events.iter().filter_map(label).collect();
        let measured = labels.iter().filter(|it| it.contains(" status "));
        let measured = measured.count();
        let Some(UserEvent::WorkMergeStatus {
            merged_branches,
            dirty_branches,
            ..
        }) = result
        else {
            panic!("the scan reports a status");
        };
        let mut merged: Vec<_> = merged_branches.into_keys().collect();
        merged.sort();
        let mut dirty: Vec<_> = dirty_branches.into_iter().collect();
        dirty.sort();
        (measured, merged, dirty)
    };
    let all = ["work/one", "work/three", "work/two"].map(str::to_owned);
    assert_eq!(scan(), (3, all.to_vec(), Vec::new()));
    // Some systems still report what was written just before the watch began.
    for _ in 0..50 {
        if scan().0 == 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(100)); // test-hygiene: allow-sleep lets the notices of the setup arrive
    }

    let git = repo.join(".git");
    let exclude = fs::read(git.join("info/exclude")).unwrap_or_default();
    let new = start("zero");
    // What gwt writes beside Git's own files while it prepares the worktree.
    fs::create_dir_all(git.join("info")).unwrap();
    fs::write(git.join("info/exclude"), exclude).unwrap();
    let holder = git.join("gwt-config-write.lock.holder.json");
    fs::write(&holder, "{}").unwrap();
    fs::remove_file(&holder).unwrap();
    // The start fetched a newer base, and dropped a merged remote branch.
    let moved = gwt_core::process::hidden_command("git")
        .args(["commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "moved"])
        .current_dir(&repo)
        .output()
        .expect("a newer base");
    let moved = String::from_utf8(moved.stdout).unwrap();
    run_git(&repo, &[&develop[..], &[moved.trim()]].concat());
    run_git(&repo, &["pack-refs", "--include", "refs/remotes/*"]);
    std::thread::sleep(Duration::from_millis(300)); // test-hygiene: allow-sleep lets the notices of these writes arrive
    let mut merged = [&all[..], &["work/zero".to_owned()]].concat();
    assert_eq!(scan(), (1, merged.clone(), Vec::new()));

    // Neither the watch from before nor the one of the new worktree is lost.
    for (worktree, branch) in [(&finished[0], "work/one"), (&new, "work/zero")] {
        fs::write(worktree.join("unsaved.txt"), "mine").unwrap();
        // test-hygiene: allow-wall-clock-deadline Real notify-to-Git contract; only bounds a hung OS delivery probe.
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        loop {
            let (_, clean, dirty) = scan();
            if dirty.iter().any(|it| it == branch) {
                merged.retain(|it| it != branch);
                assert_eq!(clean, merged);
                break;
            }
            // test-hygiene: allow-wall-clock-deadline Real OS delivery liveness bound, not a latency or ordering assertion.
            assert!(std::time::Instant::now() < deadline, "{branch} is watched");
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

#[test]
fn work_merge_scan_unchanged_inputs_spawn_no_git() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    run_git(&repo, &["branch", "work/reuse"]);
    run_git(
        &repo,
        &["update-ref", "refs/remotes/origin/develop", "HEAD"],
    );
    let external_ignore = temp.path().join("external-ignore");
    fs::write(&external_ignore, "ignored-user-change.txt\n").unwrap();
    run_git(
        &repo,
        &[
            "config",
            "core.excludesFile",
            external_ignore.to_str().unwrap(),
        ],
    );
    fs::write(repo.join("ignored-user-change.txt"), "uncommitted\n").unwrap();
    record_legacy_workspace_work_event_for_test(&repo, {
        let mut event = gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Update,
            "work-reuse",
            gwt_core::timestamp::UtcTimestamp::now(),
        );
        event.execution_container = Some(
            gwt_core::workspace_projection::WorkspaceExecutionContainerRef {
                branch: Some("work/reuse".into()),
                worktree_path: Some(repo.clone()),
                pr_number: None,
                pr_url: None,
                pr_state: None,
            },
        );
        event
    })
    .expect("record work");
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let mut context = runtime.project_context_for_root(&repo).unwrap();
    let mut cache = super::super::WorkMergeScanCache::default();
    let first = AppRuntime::prepare_work_merge_status_scan(&context, &mut cache).unwrap();
    assert!(
        matches!(first, UserEvent::WorkMergeStatus { merged_branches, .. } if merged_branches.contains_key("work/reuse"))
    );
    let before = gwt_core::process::thread_git_spawn_count();
    let repeated = AppRuntime::prepare_work_merge_status_scan(&context, &mut cache).unwrap();
    assert!(
        matches!(repeated, UserEvent::WorkMergeStatus { merged_branches, .. } if merged_branches.contains_key("work/reuse"))
    );
    assert_eq!(
        gwt_core::process::thread_git_spawn_count() - before,
        0,
        "a repeated unchanged scan must reuse its complete Git result; cached={:?}, observed={:?}",
        cache.last_inputs,
        cache.inputs.current_revision()
    );

    // Compare the pre-change worker body with the warm input cache on the
    // same immutable repository, retaining #5116's warm SHA-pair cache.
    let targets = super::super::work_branch_scan_targets(
        &gwt_core::workspace_projection::load_or_synthesize_workspace_work_items(&repo).unwrap(),
    );
    let control = capture_tracing_events(|| {
        for _ in 0..10 {
            let _ = AppRuntime::measure_work_merge_status_scan(
                repo.clone(),
                &mut cache.readiness,
                &targets,
                HashSet::new(),
                |target| {
                    super::super::work_branch_dirty_state(target, super::super::worktree_is_dirty)
                },
            );
            gwt_git::refs::branch_tip_subjects(&repo).unwrap();
        }
    });
    let treatment = capture_tracing_events(|| {
        for _ in 0..10 {
            AppRuntime::prepare_work_merge_status_scan(&context, &mut cache).unwrap();
            assert!(!cache.measured);
        }
    });
    let counts = |events: &[CapturedTracingEvent]| {
        let mut labels = std::collections::BTreeMap::<String, usize>::new();
        for event in events.iter().filter(|event| {
            event.target == "gwt.process.summary"
                && event
                    .fields
                    .get("phase")
                    .is_some_and(|phase| phase == "start")
        }) {
            *labels.entry(event.fields["label"].clone()).or_default() += 1;
        }
        labels
    };
    let control = counts(&control);
    let treatment = counts(&treatment);
    assert_eq!(
        control.get("git --no-optional-locks status --porcelain=v1 --untracked-files=all"),
        Some(&10)
    );
    assert!(treatment.is_empty());
    println!(
        "merge_scan_process_measurement={}",
        serde_json::json!({
            "requests": 10,
            "scope": "unchanged local merge and tip scans; remote PR-title TTL excluded",
            "control": control, "treatment": treatment,
            "normalization": "multiply by 12 for 120 unchanged requests/hour; not a fleet-hour observation"
        })
    );

    // Reopening clears the UI's tip subjects. The new generation must run
    // the worker's tip-subject measurement even when Git inputs are unchanged.
    context.generation += 1;
    AppRuntime::prepare_work_merge_status_scan(&context, &mut cache).unwrap();
    assert!(
        cache.measured,
        "reopened project must republish tip subjects"
    );
    let before = gwt_core::process::thread_git_spawn_count();
    AppRuntime::prepare_work_merge_status_scan(&context, &mut cache).unwrap();
    assert!(!cache.measured);
    assert_eq!(gwt_core::process::thread_git_spawn_count(), before);

    let revision = cache.inputs.current_revision().unwrap();
    fs::write(&external_ignore, "").unwrap();
    assert_ne!(
        cache.inputs.observe(&repo, std::slice::from_ref(&repo)),
        Some(revision),
        "an external ignore edit must invalidate the dirty verdict"
    );
    let external_dirty = AppRuntime::prepare_work_merge_status_scan(&context, &mut cache).unwrap();
    assert!(
        matches!(external_dirty, UserEvent::WorkMergeStatus { dirty_branches, .. }
        if dirty_branches.contains("work/reuse"))
    );
    fs::write(&external_ignore, "ignored-user-change.txt\n").unwrap();
    AppRuntime::prepare_work_merge_status_scan(&context, &mut cache).unwrap();

    let revision = cache.inputs.current_revision().unwrap();
    fs::write(repo.join("user-change.txt"), "uncommitted\n").unwrap();
    // test-hygiene: allow-wall-clock-deadline Real notify-to-Git invalidation contract; only bounds a hung OS delivery probe.
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while cache.inputs.current_revision() == Some(revision) {
        assert!(
            // test-hygiene: allow-wall-clock-deadline Real OS delivery liveness bound, not a latency or ordering assertion.
            std::time::Instant::now() < deadline,
            "dirty edit must invalidate scan"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    let dirty = AppRuntime::prepare_work_merge_status_scan(&context, &mut cache).unwrap();
    assert!(
        matches!(dirty, UserEvent::WorkMergeStatus { merged_branches, dirty_branches, .. }
        if merged_branches.is_empty() && dirty_branches.contains("work/reuse"))
    );

    run_git(&repo, &["branch", "work/absent"]);
    let absent = temp.path().join("absent");
    record_legacy_workspace_work_event_for_test(&repo, {
        let mut event = gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Update,
            "work-absent",
            gwt_core::timestamp::UtcTimestamp::now(),
        );
        event.execution_container = Some(
            gwt_core::workspace_projection::WorkspaceExecutionContainerRef {
                branch: Some("work/absent".into()),
                worktree_path: Some(absent.clone()),
                pr_number: None,
                pr_url: None,
                pr_state: None,
            },
        );
        event
    })
    .unwrap();
    // Start watching after this scenario's refs and projection are in place.
    cache = super::super::WorkMergeScanCache::default();
    let missing = AppRuntime::prepare_work_merge_status_scan(&context, &mut cache).unwrap();
    assert!(
        matches!(missing, UserEvent::WorkMergeStatus { dirty_branches, .. }
        if dirty_branches.contains("work/absent"))
    );
    let before = gwt_core::process::thread_git_spawn_count();
    AppRuntime::prepare_work_merge_status_scan(&context, &mut cache).unwrap();
    assert_eq!(
        gwt_core::process::thread_git_spawn_count(),
        before,
        "an unchanged absent worktree must reuse its conservative dirty verdict"
    );
    run_git(
        &repo,
        &["worktree", "add", absent.to_str().unwrap(), "work/absent"],
    );
    let recreated = AppRuntime::prepare_work_merge_status_scan(&context, &mut cache).unwrap();
    assert!(
        cache.measured,
        "worktree reappearance must invalidate reuse"
    );
    assert!(
        matches!(recreated, UserEvent::WorkMergeStatus { merged_branches, .. }
        if merged_branches.contains_key("work/absent"))
    );
}

#[test]
fn work_merge_scan_coalesces_requests_while_worker_is_active() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir(&repo).unwrap();
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let context = runtime.project_context_for_root(&repo).unwrap();
    let mut worker = runtime
        .work_merge_scan_queue
        .workers
        .request(context.clone())
        .unwrap();
    for _ in 0..10 {
        runtime.spawn_work_merge_status_scan_with_pr_titles(repo.clone(), true);
    }
    assert!(
        !runtime.work_merge_status_cache.borrow()[&repo]
            .lock()
            .unwrap()
            .measured,
        "a burst cannot start a competing Git worker"
    );
    assert!(runtime.work_merge_scan_queue.take_pr_request(&context));
    assert!(!runtime.work_merge_scan_queue.take_pr_request(&context));
    assert_eq!(worker.finish_pass(), Some(context.clone()));
    let mut reopened = context.clone();
    reopened.generation += 1;
    assert!(runtime
        .work_merge_scan_queue
        .request(reopened.clone(), true)
        .is_none());
    assert!(
        !runtime.work_merge_scan_queue.take_pr_request(&context),
        "old generations cannot consume reopened PR requests"
    );
    assert!(runtime.work_merge_scan_queue.take_pr_request(&reopened));
    assert_eq!(worker.finish_pass(), Some(reopened));
    assert_eq!(
        worker.finish_pass(),
        None,
        "the burst becomes one follow-up"
    );
}

#[test]
fn spawn_work_merge_status_scan_clears_stale_cache_when_no_targets_remain() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);

    gwt_core::workspace_projection::record_workspace_work_event(&repo, {
        let mut event = gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Done,
            "work-terminal-row",
            gwt_core::timestamp::UtcTimestamp::now(),
        );
        event.title = Some("terminal work".to_string());
        event.status_category = Some(gwt_core::workspace_projection::WorkspaceStatusCategory::Done);
        event.execution_container = Some(
            gwt_core::workspace_projection::WorkspaceExecutionContainerRef {
                branch: Some("work/merged".to_string()),
                worktree_path: None,
                pr_number: None,
                pr_url: None,
                pr_state: None,
            },
        );
        event
    })
    .expect("record terminal work");

    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (runtime, events) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    runtime.spawn_work_merge_status_scan(repo.clone());

    wait_for_recorded_event("empty work merge status", &events, |events| {
        events.iter().any(|event| {
            matches!(
                recorded_project_payload(event),
                UserEvent::WorkMergeStatus {
                    project_root,
                    merged_branches,
                    cleanup_ready_branches,
                    dirty_branches,
                    ..
                } if project_root == &repo
                    && merged_branches.is_empty()
                    && cleanup_ready_branches.is_empty()
                    && dirty_branches.is_empty()
            )
        })
    });
}

#[test]
fn apply_work_merge_status_caches_no_changes_cleanup_readiness() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    let worktree = repo.join("work/no-changes");
    fs::create_dir_all(&worktree).expect("create worktree");
    record_legacy_workspace_work_event_for_test(&repo, {
        let mut event = gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Update,
            "work-no-changes-row",
            gwt_core::timestamp::UtcTimestamp::now(),
        );
        event.title = Some("no changes work".to_string());
        event.execution_container = Some(
            gwt_core::workspace_projection::WorkspaceExecutionContainerRef {
                branch: Some("work/no-changes".to_string()),
                worktree_path: Some(worktree.clone()),
                pr_number: None,
                pr_url: None,
                pr_state: None,
            },
        );
        event
    })
    .expect("record work");

    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let cleanup_ready: HashMap<String, String> =
        [("work/no-changes".to_string(), "no_changes".to_string())]
            .into_iter()
            .collect();
    let _ = runtime.apply_work_merge_status(
        &repo,
        HashMap::new(),
        cleanup_ready,
        HashSet::new(),
        HashSet::new(),
        None,
    );

    let view = runtime
        .build_active_work_projection_for_tab_for_test("tab-1", &runtime.tabs[0])
        .expect("projection view");
    let row = view
        .active_works
        .iter()
        .find(|work| work.id == "work-no-changes-row")
        .expect("row");
    let candidate = row
        .cleanup_candidate
        .as_ref()
        .expect("no-changes readiness produces cleanup candidate");

    assert_eq!(candidate.reason, "no_changes");
    assert!(!row.merged_into_base, "no-changes is not a merged badge");

    let _ = runtime.apply_work_merge_status(
        &repo,
        HashMap::new(),
        HashMap::new(),
        HashSet::new(),
        HashSet::new(),
        None,
    );
    let view = runtime
        .build_active_work_projection_for_tab_for_test("tab-1", &runtime.tabs[0])
        .expect("projection view after cache clear");
    let row = view
        .active_works
        .iter()
        .find(|work| work.id == "work-no-changes-row")
        .expect("row after cache clear");
    assert_eq!(
        row.cleanup_candidate, None,
        "empty readiness result clears stale no-changes cleanup candidate"
    );
}

// SPEC-2359 W-17 (FR-396): when a client's queue dropped streamed output,
// the repair path re-sends a fresh full snapshot — client-scoped, and only
// for panes that still have a live runtime.
#[test]
fn client_pane_snapshot_repair_replies_with_snapshots_for_known_panes_only() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let tab = sample_project_tab(
        "tab-1",
        "Repo",
        temp.path().to_path_buf(),
        ProjectKind::Git,
        &[WindowPreset::Shell],
    );
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    runtime.blocking_tasks = BlockingTaskSpawner::queued().0;
    let shell_id = combined_window_id("tab-1", "shell-1");
    insert_test_pane_runtime(&mut runtime, &shell_id);
    process_test_owner_output(&mut runtime, &shell_id, b"hello-repair");

    let mut events = runtime.client_pane_snapshot_repair_events(
        "client-9",
        &[shell_id.clone(), "tab-1::missing-pane".to_string()],
    );
    events.extend(drain_owner_snapshot_completions(&mut runtime));
    let events = events
        .into_iter()
        .filter(|event| matches!(event.event, BackendEvent::TerminalSnapshot { .. }))
        .collect::<Vec<_>>();

    assert_eq!(events.len(), 1, "unknown panes produce no repair events");
    assert!(
        matches!(&events[0].target, DispatchTarget::Client(id) if id == "client-9"),
        "repair snapshot is scoped to the requesting client"
    );
    match &events[0].event {
        BackendEvent::TerminalSnapshot { id, data_base64 } => {
            assert_eq!(id, &shell_id);
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(data_base64)
                .expect("snapshot base64");
            assert!(
                String::from_utf8_lossy(&bytes).contains("hello-repair"),
                "snapshot carries the pane's current screen content"
            );
        }
        other => panic!("expected TerminalSnapshot, got {other:?}"),
    }
    close_test_owner_runtime(&mut runtime, &shell_id);
}

// Issue #6476: a phone gets its own Project's tab and that Project's panes.
#[test]
fn mobile_resync_answers_from_the_requested_project_only() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let tabs = ["tab-1", "tab-2"].map(|id| {
        let root = temp.path().join(id);
        fs::create_dir_all(&root).expect("project");
        sample_project_tab(id, id, root, ProjectKind::Git, &[WindowPreset::Shell])
    });
    let mut runtime = sample_runtime(temp.path(), tabs.into(), Some("tab-1"));
    runtime.blocking_tasks = BlockingTaskSpawner::queued().0;
    let pane = combined_window_id("tab-2", "shell-1");
    for tab in ["tab-1", "tab-2"] {
        let pane = combined_window_id(tab, "shell-1");
        insert_test_pane_runtime(&mut runtime, &pane);
        process_test_owner_output(&mut runtime, &pane, tab.as_bytes());
    }
    let project = runtime.project_tab_incarnations["tab-2"]
        .project_key
        .clone();
    let (reply, mut tabs) = tokio::sync::mpsc::channel(1);
    let mut request = gwt::mobile_transport::MobileResync {
        client_id: "mobile-1".into(),
        project: project.clone(),
        screens: gwt::mobile_transport::MobileScreens::Of(vec!["tab-1::shell-1".into()]),
        reply,
    };
    // The list alone, without the screens of terminals that it does not have.
    assert!(runtime.mobile_resync_events(&request).is_empty());
    let tab = tabs.try_recv().expect("the Project's tab");
    assert_eq!(tab.workspace.windows[0].id, pane);
    request.screens = gwt::mobile_transport::MobileScreens::All;
    let mut events = runtime.mobile_resync_events(&request);
    events.extend(drain_owner_snapshot_completions(&mut runtime));
    let tab = tabs.try_recv().expect("the Project's tab");
    assert_eq!(tab.project_key, project.as_str());
    assert_eq!(tab.workspace.windows[0].id, pane);
    let snapshots: Vec<_> = events
        .iter()
        .filter_map(|event| match &event.event {
            BackendEvent::TerminalSnapshot { id, .. } => {
                Some((id, &event.target, &event.terminal_project))
            }
            _ => None,
        })
        .collect();
    assert_eq!(snapshots.len(), 1);
    let (id, target, owner) = snapshots[0];
    assert_eq!(id, &pane);
    assert!(matches!(target, DispatchTarget::Client(client) if client == "mobile-1"));
    assert_eq!(owner.as_ref(), Some(&project));

    request.project = gwt_core::repo_hash::ProjectKey::parse("0123456789abcdef").unwrap();
    assert!(runtime.mobile_resync_events(&request).is_empty());
    assert!(tabs.try_recv().is_err(), "an unknown Project gets nothing");
    for tab in ["tab-1", "tab-2"] {
        close_test_owner_runtime(&mut runtime, &combined_window_id(tab, "shell-1"));
    }
}

// Issue #4095 AC-1 / AC-2: a snapshot serialized while the PTY reader is ahead
// of the event loop already contains chunks whose `terminal_output` has not
// been dispatched yet. Replaying those chunks after the snapshot re-applies
// relative cursor moves on a screen that already moved — the "✻ Fro" fragment
// rows and overlapping lines from the field screenshot. Both the
// queue-pressure repair snapshot (client-1) and a scrollback re-sync on
// reconnect (client-2) must leave the client screen identical to the pane's.
#[test]
fn pane_snapshot_never_replays_spinner_redraw_chunks_it_already_contains() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let project = temp.path().join("project");
    fs::create_dir_all(&project).expect("project");
    let tab = sample_project_tab(
        "tab-1",
        "Repo",
        project,
        ProjectKind::Git,
        &[WindowPreset::Agent],
    );
    let window_id = tab
        .workspace
        .persisted()
        .windows
        .iter()
        .map(|window| combined_window_id("tab-1", &window.id))
        .next()
        .expect("agent window");
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    runtime.blocking_tasks = BlockingTaskSpawner::queued().0;
    insert_test_pane_runtime(&mut runtime, &window_id);
    let (incarnation, pane) = {
        let window_runtime = runtime.runtimes.get(&window_id).expect("runtime");
        (
            window_runtime.incarnation,
            owner_runtime_probe(&runtime, &window_id).pane,
        )
    };

    let repair_queue = ClientQueue::default();
    let resync_queue = ClientQueue::default();
    let mut resync_connected = false;
    let mut undispatched: Vec<(Vec<u8>, u64)> = Vec::new();
    for (index, chunk) in spinner_redraw_pty_chunks().into_iter().enumerate() {
        // Reader thread: parse under the pane lock and note the position.
        let seq = {
            let mut pane = pane.lock().expect("pane lock");
            pane.process_bytes(&chunk);
            pane.output_seq()
        };
        undispatched.push((chunk, seq));
        // The event loop lags behind the reader for chunks 8..=19.
        let reader_ahead = (8..=19).contains(&index);
        if index == 19 {
            let mut events = runtime
                .client_pane_snapshot_repair_events("client-1", std::slice::from_ref(&window_id));
            events.extend(runtime.frontend_sync_events("client-2"));
            events.extend(drain_owner_snapshot_completions(&mut runtime));
            for event in events {
                match &event.target {
                    DispatchTarget::Client(client) if client == "client-1" => {
                        repair_queue.enqueue(&prepare_outbound_event(&event))
                    }
                    DispatchTarget::Client(client) if client == "client-2" => {
                        resync_queue.enqueue(&prepare_outbound_event(&event))
                    }
                    _ => false,
                };
            }
            resync_connected = true;
        }
        if !reader_ahead || index == 19 {
            for (data, seq) in undispatched.drain(..) {
                for event in runtime.handle_runtime_output_event(
                    window_id.clone(),
                    incarnation,
                    data,
                    seq,
                    None,
                ) {
                    let prepared = prepare_outbound_event(&event);
                    repair_queue.enqueue(&prepared);
                    if resync_connected {
                        resync_queue.enqueue(&prepared);
                    }
                }
            }
        }
    }

    let (expected_rows, expected_cursor) = {
        let pane = pane.lock().expect("pane lock");
        (pane.screen().contents(), pane.screen().cursor_position())
    };
    for (client, queue) in [
        ("client-1 repair", &repair_queue),
        ("client-2 resync", &resync_queue),
    ] {
        let replayed = replay_client_terminal(queue);
        assert_eq!(
            replayed.screen().contents(),
            expected_rows,
            "{client}: client screen must equal the pane screen after the snapshot"
        );
        assert_eq!(
            replayed.screen().cursor_position(),
            expected_cursor,
            "{client}: client cursor must equal the pane cursor after the snapshot"
        );
    }
}

#[test]
fn issue_5351_applied_update_drains_are_cleared_before_cross_project_launch_and_scan() {
    // This verifies successful reconciliation, not elapsed disk I/O time.
    let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(Instant::now());
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    for (case, version) in [env!("CARGO_PKG_VERSION"), "0.1.0"].into_iter().enumerate() {
        // Each case owns its project store and launch worker Session directory.
        let case_root = temp.path().join(format!("case-{case}"));
        let drain_root = case_root.join("drain");
        let target_root = case_root.join("target");
        fs::create_dir_all(&drain_root).unwrap();
        fs::create_dir_all(&target_root).unwrap();
        init_repo_with_initial_commit(&drain_root);
        init_repo_with_initial_commit(&target_root);
        seed_owner_fixture_roster(&target_root, 8);
        configure_owner_fixture_tools(&target_root, &["codex"]);
        gwt::agent_registry::ensure_active_for_project(&target_root).unwrap();
        gwt::agent_registry::ensure_active_for_project(&drain_root).unwrap();
        let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&drain_root);
        let tabs = vec![
            sample_project_tab("drain", "drain", drain_root, ProjectKind::Git, &[]),
            sample_project_tab("target", "target", target_root, ProjectKind::Git, &[]),
        ];
        let mut prefs = gwt::load_scheduler_prefs(&prefs_path).unwrap();
        prefs.update_drain = Some(gwt::SchedulerUpdateDrain {
            version: version.into(),
            since: "2026-10-13T00:00:00Z".into(),
            reason: gwt::SchedulerUpdateDrainReason::Auto,
            automatic: None,
            blocking: Vec::new(),
        });
        gwt::save_scheduler_prefs(&prefs_path, &prefs).unwrap();
        let mut expected_persisted: gwt::SchedulerPrefs =
            serde_json::from_slice(&fs::read(&prefs_path).unwrap()).unwrap();
        let mut runtime = sample_runtime(&case_root, tabs, Some("target"));
        persist_lifecycle_host_catalog(&runtime);
        let config = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex)
            .branch("work/issue-5351-test")
            .build();
        let id = spawn_owner_codex_fixture(&mut runtime, "target", config, None);
        expected_persisted.update_drain = None;
        let actual_persisted: gwt::SchedulerPrefs =
            serde_json::from_slice(&fs::read(&prefs_path).unwrap()).unwrap();
        assert_eq!(actual_persisted, expected_persisted);
        close_test_owner_runtime(&mut runtime, &id);

        // Next-scan reconciliation also works without a resume marker or daemon.
        prefs = gwt::load_scheduler_prefs(&prefs_path).unwrap();
        prefs.update_drain = Some(gwt::SchedulerUpdateDrain {
            version: version.into(),
            since: "2026-10-13T00:00:00Z".into(),
            reason: gwt::SchedulerUpdateDrainReason::Manual,
            automatic: None,
            blocking: Vec::new(),
        });
        gwt::save_scheduler_prefs(&prefs_path, &prefs).unwrap();
        let context = runtime.project_context("drain").unwrap();
        assert!(AppRuntime::read_project_auto_update_drain(&context).is_none());
        assert!(gwt::load_scheduler_prefs(&prefs_path)
            .unwrap()
            .update_drain
            .is_none());
    }
}

fn persist_lifecycle_host_catalog(runtime: &AppRuntime) {
    // The owner discovers cross-project holds through the canonical UI catalog.
    // This is tab persistence, never a replacement Agent Session registry.
    let state = gwt::PersistedSessionState {
        tabs: runtime
            .tabs
            .iter()
            .map(|tab| gwt::PersistedSessionTabState {
                id: tab.id.clone(),
                title: tab.title.clone(),
                project_root: tab.project_root.clone(),
                kind: tab.kind,
                migration_pending: tab.migration_pending,
            })
            .collect(),
        legacy_active_tab_id: None,
        recent_projects: Vec::new(),
    };
    gwt::save_session_state(&gwt_core::paths::gwt_session_state_path(), &state).unwrap();
}

fn stage_host_drain_update(temp: &Path, version: &str) {
    let payload = temp.join("staged-gwt");
    fs::write(&payload, b"staged payload").unwrap();
    gwt_core::update::persist_pending_update_manifest(&gwt_core::update::PendingUpdateManifest {
        version: version.into(),
        asset_url: "https://example.invalid/update".into(),
        payload: gwt_core::update::PreparedPayload::PortableBinary { path: payload },
        downloaded_at: "2026-10-13T00:00:00Z".into(),
        origin: gwt_core::update::PendingUpdateOrigin::Automatic,
        auto_apply_deferred: false,
        target_exe: None,
    })
    .unwrap();
}

#[test]
fn manual_successor_early_admission_cancel_requires_actual_cleanup_proof() {
    use gwt::cli::execution_state::{self as execution, ContinuationAttemptStatus as Attempt};
    use gwt::project_runtime::{events::OwnerCommand, test_support::OwnerLaunchStage};
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("manual-early-admission");
    fs::create_dir_all(&repo).unwrap();
    init_repo_with_initial_commit(&repo);
    run_git(&repo, &["branch", "-M", "work/issue-2359"]);
    run_git(
        &repo,
        &["update-ref", "refs/remotes/origin/develop", "HEAD"],
    );
    let operation_id = uuid::Uuid::new_v4().to_string();
    let (authority, choice) = owner_fresh_launch_seed(
        &repo,
        &operation_id,
        execution::ExecutionOwnerKind::Issue,
        2359,
        false,
    );
    let predecessor_binding = choice.expected_binding.clone();
    let ledger = execution::load_generation_ledger(&repo, authority)
        .unwrap()
        .unwrap();
    let predecessor_generation = ledger.current_generation().unwrap().identity.clone();
    let sessions = gwt_core::paths::gwt_sessions_dir();
    let predecessor_path = sessions.join(format!(
        "{}.toml",
        choice.expected_predecessor.as_ref().unwrap().session_id
    ));
    let predecessor_before = fs::read(&predecessor_path).unwrap();
    let work_before = tracked_workspace_work_store_snapshot(&repo);
    let executor = tokio::runtime::Runtime::new().unwrap();
    let owner = executor.block_on(production_owner_fixture(&repo));
    let command = owner_fresh_agent_command(&owner, &repo, choice, None);
    let manual = matches!(&command, OwnerCommand::LaunchAgent { metadata, config, .. }
        if metadata.launch_feedback_context.is_none() && metadata.manual_successor.is_some()
            && !config.suppress_execution_control);
    let immutable_request = serde_json::to_value(&command).unwrap();
    // Freeze the normal Manual request before introducing this private hold.
    let observed: Result<serde_json::Value, String> = executor.block_on(async {
        if !manual {
            return Err("not the ordinary Manual execution-control route".into());
        }
        stage_host_drain_update(temp.path(), "99.0.0");
        let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
        let mut prefs = gwt::load_scheduler_prefs(&prefs_path).map_err(|e| e.to_string())?;
        prefs.update_drain = Some(gwt::SchedulerUpdateDrain {
            version: "99.0.0".into(),
            since: "2026-10-13T00:00:00Z".into(),
            reason: gwt::SchedulerUpdateDrainReason::Auto,
            automatic: None,
            blocking: Vec::new(),
        });
        gwt::save_scheduler_prefs(&prefs_path, &prefs).map_err(|e| e.to_string())?;
        let checkpoint = owner.pause_next_agent_launch_at(OwnerLaunchStage::MaterializedBeforeInstall).await?;
        let client = owner.client();
        let mut launch = tokio::spawn(async move { client.command(command).await });
        let mut early = None;
        let captured = tokio::select! {
            result = &mut launch => { early = Some(result); None },
            // test-hygiene: allow-wall-clock-deadline hang guard for the actual early-admission checkpoint
            result = tokio::time::timeout(Duration::from_secs(30), checkpoint.wait()) => result.ok(),
        };
        // No assertions while paused: preserve handles and release/join on Err too.
        let premise: Result<_, String> = (|| {
            let captured = captured.as_ref().ok_or("missing early-admission checkpoint")?;
            if captured.operation_id != operation_id || !captured.current.load(Ordering::Acquire)
                || captured.session.is_some() || captured.session_id.is_some()
                || captured.pty.is_some() || captured.pending_fresh_execution.is_some() {
                return Err("checkpoint is not current and unmaterialized".into());
            }
            let prepared = execution::continuation_attempt_for_operation(&repo, authority, &operation_id)
                .map_err(|e| e.to_string())?.ok_or("no actual preparation")?;
            let candidate = &prepared.request.initial_session_id;
            let recovery_path = gwt::session_launch::durable_launch_recovery_path(&sessions, candidate)?;
            let recovery: gwt::session_launch::recovery::DurableLaunchRecoveryRecord = serde_json::from_slice(
                &fs::read(&recovery_path).map_err(|e| e.to_string())?,
            ).map_err(|e| e.to_string())?;
            let files = [
                recovery_path,
                sessions.join(format!("{candidate}.toml")),
                gwt_agent::runtime_state_path(&sessions, candidate),
            ];
            if prepared.status != Attempt::Prepared || prepared.request.operation_id != operation_id
                || prepared.predecessor != predecessor_generation || recovery.session_id != *candidate
                || recovery.owner()? != authority || !matches!(&recovery.kind,
                    gwt::session_launch::recovery::DurableLaunchRecoveryKind::FreshSuccessor { operation_id: known } if known == &operation_id)
                || !files[1..].iter().all(|p| fs::symlink_metadata(p).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)) {
                return Err("exact Prepared/recovery/no-Session premise is absent".into());
            }
            Ok((prepared, files, recovery))
        })();
        let mut cancel = None;
        let mut revoked = false;
        if let (Ok(_), Some(captured)) = (&premise, captured.as_ref()) {
            let client = owner.client();
            let request = OwnerCommand::PendingCancelExact {
                id: captured.id.clone(),
                operation_id: captured.operation_id.clone(),
                expected_request: immutable_request.clone(),
            };
            cancel = Some(tokio::spawn(async move { client.command(request).await }));
            // test-hygiene: allow-wall-clock-deadline hang guard for actual exact cancellation admission while paused
            revoked = tokio::time::timeout(Duration::from_secs(30), async {
                while captured.current.load(Ordering::Acquire) {
                    tokio::task::yield_now().await;
                }
            }).await.is_ok();
        }
        checkpoint.release();
        let launch = match early {
            Some(result) => result,
            None => launch.await,
        };
        let cancel = match cancel {
            Some(cancel) => Some(cancel.await),
            None => None,
        };
        let (prepared, files, recovery) = premise?;
        let launch = launch.map_err(|e| e.to_string())?;
        let cancel = cancel.ok_or("cancel not started")?.map_err(|e| e.to_string())?;
        let after = execution::continuation_attempt_for_operation(&repo, authority, &operation_id)
            .map_err(|e| e.to_string())?.ok_or("unknown attempt after worker")?;
        let absent = files.iter().map(|p| match fs::symlink_metadata(p) {
            Ok(_) => Ok(false),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(true),
            Err(e) => Err(e.to_string()),
        }).collect::<Result<Vec<_>, _>>()?;
        let recovery_after = if absent[0] {
            None
        } else {
            Some(serde_json::from_slice::<gwt::session_launch::recovery::DurableLaunchRecoveryRecord>(
                &fs::read(&files[0]).map_err(|e| e.to_string())?,
            ).map_err(|e| e.to_string())?)
        };
        Ok(serde_json::json!({
            "launch_result": if launch.is_ok() { "ok" } else { "err" },
            "cancel_result": if cancel.is_ok() { "ok" } else { "err" },
            "cancel_reconciliation_error": cancel.as_ref().err().is_some_and(|detail|
                detail == "cancelled launch cleanup requires exact reconciliation"),
            "revoked": revoked, "host_hold_error": launch.as_ref().err().is_some_and(|detail|
                detail.contains("Host update_drain") && detail.contains("release.update.defer {\"version\":\"99.0.0\"}")),
            "cancelled": cancel.as_ref().ok().and_then(|receipt| receipt["cancelled"].as_bool()),
            "cancel_exact": cancel.as_ref().is_ok_and(|receipt| receipt["id"] == immutable_request["id"]
                && receipt["operation_id"].as_str() == Some(operation_id.as_str())),
            "attempt_exact": after.request == prepared.request, "attempt_status": after.status,
            "attempt_unchanged": after == prepared, "recovery_unchanged": recovery_after.as_ref() == Some(&recovery),
            "recovery_absent": absent[0], "session_absent": absent[1], "sidecar_absent": absent[2],
            "predecessor_session_unchanged": fs::read(&predecessor_path).map_err(|e| e.to_string())? == predecessor_before,
            "predecessor_binding_unchanged": execution::current_execution_binding(&repo, authority).map_err(|e| e.to_string())? == Some(predecessor_binding),
            "work_unchanged": tracked_workspace_work_store_snapshot(&repo) == work_before,
        }))
    });
    let deferred = gwt_core::update::defer_pending_update("99.0.0");
    executor.block_on(owner.shutdown());
    deferred.expect("setup/inconclusive: private staged hold release");
    let summary = observed.expect("setup/inconclusive: Manual early-admission cancellation");
    let cleaned_ack = summary["cancelled"] == true && summary["cancel_exact"] == true;
    let reconciliation = summary["cancel_reconciliation_error"] == true;
    assert!(
        summary["revoked"] == true
            && summary["host_hold_error"] == true
            && (cleaned_ack || reconciliation)
            && summary["attempt_exact"] == true
            && summary["attempt_status"] != serde_json::json!(Attempt::Activated),
        "setup/inconclusive: {summary}"
    );
    assert!(
        summary["session_absent"] == true
            && summary["sidecar_absent"] == true
            && summary["predecessor_session_unchanged"] == true
            && summary["predecessor_binding_unchanged"] == true
            && summary["work_unchanged"] == true
            && if cleaned_ack {
                summary["attempt_status"] == serde_json::json!(Attempt::Aborted)
                    && summary["recovery_absent"] == true
            } else {
                summary["attempt_status"] == serde_json::json!(Attempt::Prepared)
                    && summary["attempt_unchanged"] == true
                    && summary["recovery_absent"] == false
                    && summary["recovery_unchanged"] == true
            },
        "cleanup consistency: {summary}"
    );
    assert!(
        cleaned_ack,
        "exact cancellation before Session materialization must finish cleanup: {summary}"
    );
}

#[test]
fn issue_5351_update_drain_host_hold_requires_pending_update_and_supports_host_wide_release() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let project = temp.path().join("drain");
    fs::create_dir_all(&project).unwrap();
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&project);
    let prefs = gwt::SchedulerPrefs {
        enabled: true,
        update_drain: Some(gwt::SchedulerUpdateDrain {
            version: "99.0.0".into(),
            since: "2026-10-13T00:00:00Z".into(),
            reason: gwt::SchedulerUpdateDrainReason::Auto,
            automatic: Some(true),
            blocking: Vec::new(),
        }),
        ..Default::default()
    };
    gwt::save_scheduler_prefs(&prefs_path, &prefs).unwrap();
    let runtime = sample_runtime(
        temp.path(),
        vec![sample_project_tab(
            "drain",
            "drain",
            project,
            ProjectKind::Git,
            &[],
        )],
        Some("drain"),
    );
    assert!(runtime.host_update_drain_launch_hold().unwrap().is_none());
    assert_eq!(gwt::load_scheduler_prefs(&prefs_path).unwrap(), prefs);
    stage_host_drain_update(temp.path(), "99.0.0");
    let hold = runtime.host_update_drain_launch_hold().unwrap().unwrap();
    assert!(
        hold.contains("release.update.defer {\"version\":\"99.0.0\"}"),
        "{hold}"
    );
    gwt_core::update::defer_pending_update("99.0.0").unwrap();
    assert!(runtime.host_update_drain_launch_hold().unwrap().is_none());
}

#[test]
fn issue_5062_update_drain_prevents_new_agent_windows_in_other_projects() {
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    stage_host_drain_update(temp.path(), "99.0.0");
    let drain_root = temp.path().join("drain");
    let target_root = temp.path().join("target");
    fs::create_dir_all(&drain_root).expect("drain project");
    fs::create_dir_all(&target_root).expect("target project");
    init_repo_with_initial_commit(&drain_root);
    init_repo_with_initial_commit(&target_root);
    let mut prefs = gwt::SchedulerPrefs {
        update_drain: Some(gwt::SchedulerUpdateDrain {
            version: "99.0.0".to_string(),
            since: "2026-10-10T08:21:17Z".to_string(),
            reason: gwt::SchedulerUpdateDrainReason::Auto,
            automatic: None,
            blocking: Vec::new(),
        }),
        ..Default::default()
    };
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&drain_root);
    gwt::save_scheduler_prefs(&prefs_path, &prefs).expect("seed drain");
    let tabs = vec![
        sample_project_tab("drain", "gwt", drain_root, ProjectKind::Git, &[]),
        sample_project_tab(
            "target",
            "llmlb",
            target_root.clone(),
            ProjectKind::Git,
            &[],
        ),
    ];
    let mut runtime = sample_runtime(temp.path(), tabs, Some("target"));
    persist_lifecycle_host_catalog(&runtime);
    pin_live_pm_fixture_agents(&runtime, temp.path());
    seed_owner_fixture_roster(&target_root, 8);
    let owner = Arc::new(owner_fixture_block_on(production_owner_fixture(
        &target_root,
    )));
    runtime
        .test_project_owners
        .insert(target_root.clone(), owner.clone());
    let config = || {
        gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex)
            .working_dir(&target_root)
            .branch("work/issue-5062-test")
            .build()
    };
    let result = owner_monitor_admission_error(&owner, config(), None, None);
    assert!(result.contains("update_drain"), "{result:?}");
    assert!(runtime
        .tab("target")
        .expect("tab")
        .workspace
        .persisted()
        .windows
        .is_empty());

    prefs.update_drain = None;
    gwt::save_scheduler_prefs(&prefs_path, &prefs).expect("release drain");
    let id = spawn_owner_codex_fixture(&mut runtime, "target", config(), None);
    assert_eq!(
        runtime
            .tab("target")
            .expect("tab")
            .workspace
            .persisted()
            .windows
            .len(),
        1
    );
    assert!(owner_runtime_probe(&runtime, &id)
        .pty
        .try_wait()
        .unwrap()
        .is_none());
    close_test_owner_runtime(&mut runtime, &id);
}

#[test]
fn issue_5062_update_drain_holds_direct_agent_presets_in_other_projects() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    stage_host_drain_update(temp.path(), "99.0.0");
    let drain_root = temp.path().join("drain");
    let target_root = temp.path().join("target");
    fs::create_dir_all(&drain_root).unwrap();
    fs::create_dir_all(&target_root).unwrap();
    init_repo(&drain_root);
    init_repo(&target_root);
    gwt::save_scheduler_prefs(
        &gwt::scheduler_prefs_path_for_repo_path(&drain_root),
        &gwt::SchedulerPrefs {
            update_drain: Some(gwt::SchedulerUpdateDrain {
                version: "99.0.0".into(),
                since: "2026-10-10T08:21:17Z".into(),
                reason: gwt::SchedulerUpdateDrainReason::Auto,
                automatic: None,
                blocking: Vec::new(),
            }),
            ..Default::default()
        },
    )
    .unwrap();
    let tabs = vec![
        sample_project_tab("drain", "gwt", drain_root, ProjectKind::Git, &[]),
        sample_project_tab(
            "target",
            "llmlb",
            target_root,
            ProjectKind::Git,
            &[WindowPreset::Claude, WindowPreset::Codex],
        ),
    ];
    let mut runtime = sample_runtime(temp.path(), tabs, Some("target"));
    // A pre-fix launch must stop before spawning a real installed provider.
    let invalid_profile = temp.path().join("invalid-profile.toml");
    fs::write(&invalid_profile, "[").unwrap();
    runtime.profile_config_path = Some(invalid_profile);
    let windows = runtime
        .tab("target")
        .unwrap()
        .workspace
        .persisted()
        .windows
        .clone();
    for window in windows {
        let events = runtime.start_window("target", &window.id, window.preset);
        assert!(
            events.iter().any(|event| matches!(
                &event.event,
                BackendEvent::TerminalStatus { detail: Some(detail), .. }
                    if detail.contains("update_drain")
            )),
            "direct {:?} must explain the host hold",
            window.preset
        );
    }
    assert!(runtime.runtimes.is_empty());
    assert!(runtime.active_agent_sessions.is_empty());
}

#[test]
fn app_runtime_spawn_agent_window_dedupes_inflight_launch_for_same_work() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let build_config = || {
        gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex)
            .branch("work/20260610-inflight")
            .build()
    };

    runtime
        .spawn_agent_window("tab-1", build_config(), None)
        .expect("first spawn");
    runtime
        .spawn_agent_window("tab-1", build_config(), None)
        .expect("second spawn");

    let tab = runtime.tab("tab-1").expect("tab");
    let agent_windows = tab
        .workspace
        .persisted()
        .windows
        .iter()
        .filter(|window| window.preset == WindowPreset::Agent)
        .count();
    assert_eq!(
        agent_windows, 1,
        "in-flight re-click must not spawn a duplicate agent window"
    );
}

// SPEC-2359 W-17 (FR-398): a successful Resume replies a client-scoped
// `workspace_resume_agent_started` ack so pending UI settles deterministically.
#[test]
fn resume_workspace_agent_replies_started_ack_to_requesting_client() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    let sessions_dir = temp.path().join("sessions");
    fs::create_dir_all(&sessions_dir).expect("create sessions dir");
    let session = gwt_agent::Session::new(&repo, "feature/resume-ack", gwt_agent::AgentId::Codex);
    session.save(&sessions_dir).expect("save session");

    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));

    let events = runtime.resume_workspace_agent_events(
        &runtime.test_context(),
        "client-7",
        "resume-operation-7".to_string(),
        session.id.clone(),
        None,
    );

    let ack = events
        .iter()
        .find(|event| {
            matches!(
                &event.event,
                BackendEvent::WorkspaceResumeAgentStarted { session_id, .. }
                    if session_id == &session.id
            )
        })
        .expect("started ack present");
    assert!(
        matches!(&ack.target, DispatchTarget::Client(id) if id == "client-7"),
        "ack is scoped to the requesting client"
    );
    match &ack.event {
        BackendEvent::WorkspaceResumeAgentStarted {
            operation_id,
            branch,
            ..
        } => {
            assert_eq!(operation_id, "resume-operation-7");
            assert_eq!(branch.as_deref(), Some("feature/resume-ack"));
        }
        other => panic!("expected started ack, got {other:?}"),
    }
}

/// A Claude Code conversation resumes only under the account its saved Session
/// recorded, and the launch reads that account from the Session it continues.
#[test]
fn saved_session_resume_names_the_session_its_conversation_came_from() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let mut session =
        gwt_agent::Session::new(&repo, "feature/resume", gwt_agent::AgentId::ClaudeCode);
    session.agent_session_id = Some("saved-conversation".into());

    let config = runtime
        .saved_session_resume_config(&session, true, None)
        .expect("resume configuration");

    assert_eq!(config.session_mode, gwt_agent::SessionMode::Resume);
    assert_eq!(
        config.resume_session_id.as_deref(),
        Some("saved-conversation")
    );
    assert_eq!(
        config.predecessor_session_id.as_deref(),
        Some(session.id.as_str())
    );
}

/// Close-latency root fix (2026-06-12): stopping an agent window records the
/// Paused Work marker (FR-350) on a background thread — the works.json
/// load+save must not run on the UI event loop (it reaches megabytes and the
/// synchronous write made × clicks stall for seconds). The record itself must
/// still land before the exact stop ACK, without removing the retained window.
#[test]
fn stop_window_runtime_records_paused_work_off_the_event_loop() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    let (owner, pane) = pane_control_tests::control_owner_agent(&repo, "agent-1", 42);
    let session_id = pane.session.as_ref().unwrap().id.clone();
    let mut runtime = managed_launch_tests::managed_project_owner_projection(
        temp.path(),
        &repo,
        &owner,
        &[&pane],
    );
    let context = runtime.test_context();
    let state = runtime.project_state_mut(&context).unwrap();
    state.project_owner_connection_id = 1;
    state.project_owner_identity = owner.client().identity().cloned();
    let window_id = combined_window_id("tab-1", "agent-1");
    let before = runtime.tabs[0]
        .workspace
        .window("agent-1")
        .expect("owner-persisted Agent window")
        .clone();
    let mut owner_events = owner.subscribe();
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    runtime.stop_window_runtime(&window_id);
    assert!(
        pane.pty.try_wait().unwrap().is_none(),
        "the GUI acknowledgement only queues the physical stop"
    );
    assert_eq!(
        tasks.lock().unwrap().len(),
        1,
        "the exact close runs off the event loop"
    );
    drain_browser_owner_input(&mut runtime);
    assert!(
        pane.pty.try_wait().unwrap().is_some(),
        "the owner reaps its captured child"
    );
    let inventory = owner_fixture_block_on(
        owner.command(gwt::project_runtime::events::OwnerCommand::ListPanes),
    )
    .expect("owner mailbox barrier after the exact stop ACK");
    let retained: gwt::persistence::PersistedWindowRegistry =
        serde_json::from_value(inventory["canonical_rows"].clone()).unwrap();
    let retained = retained
        .windows
        .iter()
        .find(|row| row.id == before.id)
        .expect("STOP retains the canonical window instead of closing it");
    assert_eq!(retained.status, WindowProcessStatus::Stopped);
    assert!(!retained.persist);
    assert_eq!(retained.session_id, before.session_id);
    assert_eq!(retained.placement, before.placement);
    let saved =
        gwt::persistence::load_workspace_state(&gwt::persistence::workspace_state_path(&repo))
            .expect("durable stopped snapshot");
    assert!(
        saved.windows.iter().all(|row| row.id != before.id),
        "the retained Agent window must not be restored on the next startup"
    );
    let observed: Vec<_> = std::iter::from_fn(|| owner_events.try_recv().ok()).collect();
    assert!(!observed.iter().any(|event| matches!(event,
        gwt::project_runtime::events::OwnerEvent::WindowRemoved { id, .. } if id == &pane.id
    )));
    let final_screen = observed
        .iter()
        .find_map(|event| match event {
            gwt::project_runtime::events::OwnerEvent::Closed {
                id,
                incarnation,
                error: None,
                final_screen: Some(frame),
                ..
            } if id == &pane.id && *incarnation == pane.incarnation => Some(frame.clone()),
            _ => None,
        })
        .expect("the exact owner stop carries its reader-drained final screen");
    let identity = owner.client().identity().unwrap().clone();
    let mut projected = Vec::new();
    for event in observed {
        projected.extend(runtime.handle_project_owner_event(&context, 1, &identity, event));
    }
    assert!(
        projected.iter().any(|event| match &event.event {
            BackendEvent::WorkspaceState { workspace } => workspace
                .tabs
                .iter()
                .flat_map(|tab| &tab.workspace.windows)
                .any(|row| row.id == window_id
                    && row.status == WindowProcessStatus::Stopped
                    && !row.persist),
            _ => false,
        }),
        "STOP publishes the retained snapshot marker to existing clients"
    );
    let retained_index = projected
        .iter()
        .position(|event| {
            matches!(&event.event,
            BackendEvent::WorkspaceState { workspace }
                if workspace.tabs.iter().flat_map(|tab| &tab.workspace.windows)
                    .any(|row| row.id == window_id && !row.persist))
        })
        .unwrap();
    let stopped_index = projected
        .iter()
        .position(|event| {
            matches!(&event.event,
            BackendEvent::TerminalStatus { id, status: WindowProcessStatus::Stopped, .. }
                if id == &window_id)
        })
        .unwrap();
    assert!(
        retained_index < stopped_index,
        "the retained catalog must precede STOP status and its empty live census"
    );
    let window = runtime.tabs[0]
        .workspace
        .window(&before.id)
        .expect("the GUI keeps the same stopped window after owner publications");
    assert_eq!(window.status, WindowProcessStatus::Stopped);
    assert!(!window.persist);
    assert_eq!(window.session_id, before.session_id);
    assert_eq!(window.placement, before.placement);
    assert!(runtime.tabs[0]
        .workspace
        .persistable_state()
        .windows
        .iter()
        .all(|row| row.id != before.id));
    let stopped = &runtime.runtimes[&window_id];
    assert!(stopped.has_final_snapshot);
    assert_eq!(stopped.screen, final_screen.screen);
    assert_eq!(stopped.screen_ansi, final_screen.screen_ansi);
    assert_eq!(stopped.screen_seq, final_screen.screen_seq);
    let queued = tasks.lock().unwrap().len();
    assert!(runtime
        .update_terminal_grid_events(&window_id, 90, 30)
        .is_empty());
    assert_eq!(
        tasks.lock().unwrap().len(),
        queued,
        "a confirmed stopped PTY must not receive another resize command"
    );
    assert!(
        runtime
            .handle_remote_runtime_command_complete(super::super::RemoteRuntimeCommandCompletion {
                context: context.clone(),
                connection_id: 1,
                identity: identity.clone(),
                id: window_id.clone(),
                incarnation: pane.incarnation,
                kind: super::super::RemoteRuntimeCommandKind::Resize,
                approval_resolution_started: false,
                attachment_outcome: None,
                input_command_id: None,
                result: Err("pane incarnation mismatch".into()),
            })
            .is_empty(),
        "a late resize failure after confirmed exit is no longer actionable"
    );
    let session = gwt_agent::Session::load(
        &gwt_core::paths::gwt_sessions_dir().join(format!("{session_id}.toml")),
    )
    .unwrap();
    assert_eq!(session.status, gwt_agent::AgentStatus::Stopped);
    assert!(!session.restore_window_on_startup);
    let works = gwt_core::workspace_projection::load_workspace_work_items(&repo)
        .unwrap()
        .expect("owner-persisted Work");
    assert!(
        works.work_items.iter().any(|item| {
            item.status_category == gwt_core::workspace_projection::WorkspaceStatusCategory::Idle
                && item
                    .events
                    .iter()
                    .any(|event| event.agent_session_id.as_deref() == Some(&session_id))
        }),
        "the exact stopped Session still records its Paused Work"
    );
    owner_fixture_block_on(
        owner.command(gwt::project_runtime::events::OwnerCommand::Close {
            id: pane.id.clone(),
            incarnation: pane.incarnation,
        }),
    )
    .expect("explicit Close after STOP removes the exact retained window");
    let closed = owner_fixture_block_on(
        owner.command(gwt::project_runtime::events::OwnerCommand::ListPanes),
    )
    .unwrap();
    assert!(closed["canonical_rows"]["windows"]
        .as_array()
        .unwrap()
        .iter()
        .all(|row| row["id"] != before.id));
    assert!(
        std::iter::from_fn(|| owner_events.try_recv().ok()).any(|event| matches!(event,
            gwt::project_runtime::events::OwnerEvent::WindowRemoved { id, incarnation, .. }
                if id == pane.id && incarnation == pane.incarnation
        )),
        "explicit Close publishes removal to every connected GUI"
    );
}

#[test]
fn stop_failure_close_retry_removes_the_exact_owner_window() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    let (owner, pane) = pane_control_tests::control_owner_agent(&repo, "agent-1", 42);
    let mut events = owner.subscribe();
    let snapshot = gwt::persistence::workspace_state_path(&repo);
    fs::remove_file(&snapshot).unwrap();
    fs::create_dir(&snapshot).unwrap();
    let stopped = owner_fixture_block_on(owner.command(
        gwt::project_runtime::events::OwnerCommand::Stop {
            id: pane.id.clone(),
            incarnation: pane.incarnation,
        },
    ));
    // Repair the isolated storage before any assertion, so owner drain can
    // finish even when the deliberately failed STOP has unexpected results.
    fs::remove_dir(&snapshot).unwrap();
    assert!(stopped.is_err(), "STOP must retain its failed finalizer");
    owner_fixture_block_on(
        owner.command(gwt::project_runtime::events::OwnerCommand::Close {
            id: pane.id.clone(),
            incarnation: pane.incarnation,
        }),
    )
    .expect("Close retries the exact failed STOP after storage recovers");
    let inventory = owner_fixture_block_on(
        owner.command(gwt::project_runtime::events::OwnerCommand::ListPanes),
    )
    .unwrap();
    assert!(
        inventory["canonical_rows"]["windows"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["id"] != "agent-1"),
        "Close retry must remove the row instead of repeating STOP retention"
    );
    assert!(
        std::iter::from_fn(|| events.try_recv().ok()).any(|event| matches!(event,
            gwt::project_runtime::events::OwnerEvent::WindowRemoved { id, incarnation, .. }
                if id == pane.id && incarnation == pane.incarnation
        )),
        "successful Close retry publishes removal to every connected GUI"
    );
}

/// agent-seat-and-conversation FR-024 and AC-009: a seat without work gives back
/// its process alone. Restart continues its conversation in the same worktree.
#[test]
fn a_seat_without_work_gives_back_its_process_and_keeps_the_rest() {
    use gwt::project_runtime::events::OwnerCommand;

    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    let (owner, _) = pane_control_tests::control_owner_agent(&repo, "other", 42);
    let mut config = pane_control_tests::control_launch_config(&repo, 43);
    config.linked_issue_number = None;
    config.explicit_follow_up = false;
    let pane = pane_control_tests::control_owner_launch(&owner, "agent-1", config);
    let session = pane.session.clone().unwrap();
    let unfinished = session.worktree_path.join("unfinished.txt");
    fs::write(&unfinished, "not committed").unwrap();
    let mut runtime = managed_launch_tests::managed_project_owner_projection(
        temp.path(),
        &repo,
        &owner,
        &[&pane],
    );
    let context = runtime.test_context();
    let identity = owner.client().identity().unwrap().clone();
    let state = runtime.project_state_mut(&context).unwrap();
    state.project_owner_connection_id = 1;
    state.project_owner_identity = Some(identity.clone());
    let window_id = combined_window_id("tab-1", "agent-1");
    let release = || OwnerCommand::ReleaseSeat {
        id: pane.id.clone(),
        incarnation: pane.incarnation,
    };
    let report = |status: &str, event: &str| {
        let mut hook = runtime_hook_state_for_event(status, event, &session.id);
        hook.project_root = Some(repo.display().to_string());
        hook.branch = Some(session.branch.clone());
        assert!(owner_fixture_block_on(pane.runtime_hook(&hook))
            .unwrap()
            .is_success());
        owner_fixture_block_on(owner.command(OwnerCommand::Health)).unwrap();
    };

    // The agent took up work after the seat was looked at.
    report("Running", "UserPromptSubmit");
    assert!(owner_fixture_block_on(owner.command(release())).is_err());
    assert!(pane.pty.try_wait().unwrap().is_none());

    report("Idle", "Stop");
    let gui = runtime.runtimes.get_mut(&window_id).unwrap();
    gui.status = WindowProcessStatus::Idle;
    runtime.set_window_status("tab-1", "agent-1", WindowProcessStatus::Idle);
    runtime.refresh_project_aggregates();
    let mut owner_events = owner.subscribe();
    let (spawner, _tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let generation = runtime
        .window_lifecycle_generations
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&window_id)
        .copied();
    let observed = |session_id: &str| {
        vec![
            super::super::terminal_convergence::TerminalWindowObservation {
                window_id: window_id.clone(),
                session_id: session_id.into(),
                lifecycle_generation: generation,
                eligibility:
                    super::super::terminal_convergence::TerminalCloseEligibility::Ineligible(
                        "not_terminal",
                    ),
                without_work: true,
                issue_stopped: None,
            },
        ]
    };
    let now = Instant::now();
    runtime.terminal_convergence_observed_events_at(
        Duration::from_secs(60),
        observed("another-session"),
        now,
    );
    drain_browser_owner_input(&mut runtime);
    assert!(
        pane.pty.try_wait().unwrap().is_none(),
        "the answer for another Session ends nothing"
    );
    runtime.terminal_convergence_observed_events_at(
        Duration::from_secs(60),
        observed(&session.id),
        now,
    );
    let mut events = drain_browser_owner_input(&mut runtime);
    assert!(pane.pty.try_wait().unwrap().is_some());
    owner_fixture_block_on(owner.command(OwnerCommand::ListPanes)).unwrap();
    for event in std::iter::from_fn(|| owner_events.try_recv().ok()).collect::<Vec<_>>() {
        events.extend(runtime.handle_project_owner_event(&context, 1, &identity, event));
    }

    let window = runtime.tabs[0].workspace.window("agent-1").unwrap();
    assert_eq!(window.status, WindowProcessStatus::Stopped);
    assert!(window.released && window.persist);
    assert_eq!(fs::read_to_string(&unfinished).unwrap(), "not committed");
    let rows = || {
        gwt::persistence::load_workspace_state(&gwt::persistence::workspace_state_path(&repo))
            .unwrap()
            .windows
            .into_iter()
            .filter(|row| row.linked_issue_number.is_none())
            .map(|row| (row.status, row.released))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        rows(),
        [(WindowProcessStatus::Stopped, true)],
        "the seat is still there after gwt itself restarts"
    );
    assert!(
        super::super::startup::prepare_open_project_window_restores(
            runtime.tabs[0].workspace.persisted(),
            &gwt_core::paths::gwt_sessions_dir(),
            ProjectKind::Git,
            false,
        )
        .is_empty(),
        "and it does not take its process back by itself"
    );
    assert!(events.iter().any(|event| matches!(&event.event,
        BackendEvent::TerminalStatus { id, detail: Some(detail), .. }
            if id == &window_id && detail == gwt::idle_seats::RELEASED_DETAIL)));
    assert!(
        runtime.refresh_project_aggregates().is_empty(),
        "nobody is called for a seat that only rests"
    );

    let source = gwt_agent::Session::load(
        &gwt_core::paths::gwt_sessions_dir().join(format!("{}.toml", session.id)),
    )
    .unwrap();
    assert_eq!(source.status, gwt_agent::AgentStatus::Stopped);
    gwt_agent::save_stored_custom_agents_to_path(
        &gwt_core::paths::gwt_config_path(),
        &[gwt_agent::StoredCustomAgent::new(
            pane_control_tests::control_custom_agent(),
        )],
    )
    .unwrap();
    let restarted = owner_fixture_block_on(owner.command(OwnerCommand::RestoreSavedSession {
        id: owner.pane_id("agent-2"),
        operation_id: "restart-released-seat".into(),
        source_session_id: source.id.clone(),
        expected_source: Box::new(source.clone()),
        origin: gwt_agent::SessionLaunchOrigin::UserRestart,
        cols: 80,
        rows: 24,
    }))
    .unwrap();
    let continued = owner_fixture_block_on(
        owner.probe(
            &owner.pane_id("agent-2"),
            restarted["incarnation"]
                .as_u64()
                .unwrap_or_else(|| panic!("the seat did not come back: {restarted}")),
        ),
    )
    .unwrap();
    assert_eq!(
        continued.session.unwrap().worktree_path,
        source.worktree_path
    );
    assert_eq!(rows(), [(WindowProcessStatus::Running, false)]);
}

/// SPEC-2359 W-16 (FR-387): the tab-change ingest trigger is throttled to
/// once per 30s per project; bootstrap / project-open callers bypass it.
#[test]
fn work_events_ingest_attempt_is_throttled_per_project() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let runtime = sample_runtime(temp.path(), Vec::new(), None);
    let root = temp.path().join("repo");

    assert!(runtime.note_work_events_ingest_attempt(&root, false));
    assert!(
        !runtime.note_work_events_ingest_attempt(&root, false),
        "second attempt within 30s is throttled"
    );
    assert!(
        runtime.note_work_events_ingest_attempt(&root, true),
        "force bypasses the throttle"
    );
    let other = temp.path().join("other");
    assert!(
        runtime.note_work_events_ingest_attempt(&other, false),
        "throttle is per project root"
    );
}

/// FR-005d: a request that came too soon is not lost. It runs once, later,
/// for all that came in between.
#[test]
fn a_work_events_ingest_that_came_too_soon_is_owed() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let runtime = sample_runtime(temp.path(), Vec::new(), None);
    let root = temp.path().join("repo");
    let owed = || runtime.deferred_work_events_ingests.borrow().len();

    runtime.spawn_work_events_ingest(root.clone(), false);
    assert_eq!(owed(), 0, "the first one starts at once");
    runtime.spawn_work_events_ingest(root.clone(), false);
    runtime.spawn_work_events_ingest(root.clone(), false);
    assert_eq!(owed(), 1);
    runtime.start_deferred_work_events_ingests();
    assert_eq!(owed(), 1, "still too soon");

    runtime.last_work_events_ingest.borrow_mut().clear();
    runtime.start_deferred_work_events_ingests();
    assert_eq!(owed(), 0);
    assert!(runtime.last_work_events_ingest.borrow().contains_key(&root));

    runtime.spawn_work_events_ingest(root.clone(), false);
    runtime.spawn_work_events_ingest(root, true);
    assert_eq!(owed(), 0, "an open settles what was owed");
}

/// Issue #3604: the rail's PR-title lookup is a single
/// `gh pr list --state all --limit 999` — up to ten GraphQL requests. It rode
/// the 30s ingest throttle, so a GUI in ordinary use re-enumerated every PR in
/// the repository twice a minute. It now has its own, far longer window.
#[test]
fn work_pr_titles_scan_has_its_own_long_window_and_is_per_project() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let runtime = sample_runtime(temp.path(), Vec::new(), None);
    let root = temp.path().join("repo");

    assert!(runtime.note_work_pr_titles_scan_attempt(&root));
    assert!(
        !runtime.note_work_pr_titles_scan_attempt(&root),
        "a second PR-title enumeration inside the window is suppressed"
    );

    let other = temp.path().join("other");
    assert!(
        runtime.note_work_pr_titles_scan_attempt(&other),
        "the window is per project root"
    );

    assert!(
        super::super::WORK_PR_TITLES_SCAN_WINDOW >= Duration::from_secs(300),
        "the window must be an order of magnitude wider than the 30s ingest throttle"
    );
}

/// Issue #3604: bounded staleness must not become unbounded staleness. Opening
/// a project is the moment a stale rail summary would be noticed, so the forced
/// ingest reopens the PR-title window.
#[test]
fn reopening_the_pr_titles_window_allows_an_immediate_refresh() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let runtime = sample_runtime(temp.path(), Vec::new(), None);
    let root = temp.path().join("repo");

    assert!(runtime.note_work_pr_titles_scan_attempt(&root));
    assert!(!runtime.note_work_pr_titles_scan_attempt(&root));

    runtime.reopen_work_pr_titles_window(&root);

    assert!(
        runtime.note_work_pr_titles_scan_attempt(&root),
        "reopening the window must allow the next enumeration through"
    );
}

#[test]
fn runtime_output_batch_does_not_wait_for_the_pane_mutex() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let tab = sample_project_tab_with_window(
        "tab-1",
        "codex-1",
        WindowPreset::Codex,
        WindowProcessStatus::Running,
    );
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let id = combined_window_id("tab-1", "codex-1");
    insert_test_pane_runtime(&mut runtime, &id);
    let incarnation = runtime.runtimes[&id].incarnation;
    let data = b"worker captured output";
    let seq = {
        let owner_probe = owner_runtime_probe(&runtime, &id);
        let mut pane = owner_probe.pane.lock().unwrap();
        pane.process_bytes(data);
        pane.output_seq()
    };
    runtime.handle_runtime_output_event(
        id.clone(),
        incarnation,
        data.to_vec(),
        seq,
        Some("worker captured output".into()),
    );
    let pane = owner_runtime_probe(&runtime, &id).pane.clone();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let holder = std::thread::spawn(move || {
        let _guard = pane.lock().unwrap();
        ready_tx.send(()).unwrap();
        // Release on failure too, so a regressed GUI wait fails instead of hanging.
        // test-hygiene: allow-wall-clock-deadline Bound a regressed GUI mutex wait; the ready channel establishes ordering.
        release_rx.recv_timeout(Duration::from_secs(10)).is_ok()
    });
    // test-hygiene: allow-wall-clock-deadline Fail if the lock-holder thread cannot start; elapsed time is not asserted.
    ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let events =
        runtime.flush_runtime_output_batches(runtime.next_runtime_output_deadline().unwrap());
    let _ = release_tx.send(());
    assert!(
        holder.join().unwrap(),
        "GUI flush waited for the PTY parser mutex"
    );
    assert!(events.iter().any(|event| matches!(&event.event,
        BackendEvent::TerminalPreview { text, .. } if text.contains("worker captured output"))));
}

#[test]
fn runtime_output_batch_keeps_stream_immediate_and_shares_latest_screen() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let (mut runtime, id) = terminal_approval_tests::runtime_state_hook_fixture(temp.path());
    let owner = project_owner_fixture(&mut runtime, &id);
    let probe = owner_runtime_probe(&runtime, &id);
    let hook = owner_runtime_status_event(&owner, &probe, "running", "PreToolUse");
    let context = runtime.test_context();
    runtime.handle_project_owner_event(&context, 1, owner.client().identity().unwrap(), hook);
    let mut owner_events = owner.subscribe();
    let incarnation = runtime.runtimes[&id].incarnation;
    let chunks: [&[u8]; 2] = [
        b"Would you like to run the following command?\r\n\r\ncargo test\r\n",
        b"> 1. Yes, proceed\r\n  2. No, and tell Codex what to do differently\r\nPress enter to confirm or esc to cancel\r\n",
    ];
    let mut bytes = Vec::new();
    let mut deadline = None;
    for chunk in chunks {
        let (seq, screen) = {
            let owner_probe = owner_runtime_probe(&runtime, &id);
            let mut pane = owner_probe.pane.lock().unwrap();
            pane.process_bytes(chunk);
            (pane.output_seq(), pane.screen().contents())
        };
        owner_fixture_block_on(owner.observe_runtime_policy(
            &probe.id,
            probe.incarnation,
            gwt_core::timestamp::UtcTimestamp::now(),
            Instant::now(),
        ))
        .unwrap();
        bytes.extend_from_slice(chunk);
        let events = runtime.handle_owner_runtime_output(id.clone(), chunk.to_vec(), seq, screen);
        assert_eq!(events.len(), 1, "only raw output is immediate");
        assert_eq!(events[0].terminal_stream_seq, Some(seq));
        assert!(
            matches!(&events[0].event, BackendEvent::TerminalOutput { data_base64, .. }
            if base64::engine::general_purpose::STANDARD.decode(data_base64).unwrap() == chunk)
        );
        let next = runtime
            .next_runtime_output_deadline()
            .expect("flush scheduled");
        assert_eq!(
            *deadline.get_or_insert(next),
            next,
            "continuous output cannot postpone the flush"
        );
    }
    assert_eq!(runtime.pending_runtime_outputs[&id].data, bytes);
    let deadline = deadline.unwrap();
    assert!(runtime
        .flush_runtime_output_batches(deadline - Duration::from_millis(100))
        .is_empty());
    assert!(
        owner_runtime_probe(&runtime, &id).policy.approval.is_some(),
        "the owner classifies the same latest rendered screen"
    );
    let events = runtime.flush_runtime_output_batches(deadline);
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event.event, BackendEvent::TerminalPreview { .. }))
            .count(),
        1
    );
    relay_approval_owner_events(&mut runtime, &id, &mut owner_events);
    assert!(
        runtime.window_status(&id) == Some(WindowProcessStatus::Waiting),
        "the same latest screen detects approval"
    );
    assert!(
        runtime.next_runtime_output_deadline().is_none(),
        "no idle wakeups after the final chunk"
    );
    assert!(runtime
        .flush_runtime_output_batches(deadline + Duration::from_secs(1))
        .is_empty());
    let events = runtime.handle_owner_runtime_output(
        id.clone(),
        vec![b'x'; gwt::pane_runtime::OUTPUT_BATCH_MAX_BYTES],
        100,
        "large burst".into(),
    );
    assert!(
        runtime.next_runtime_output_deadline().is_none(),
        "a size-limited batch flushes immediately"
    );
    assert!(events.iter().any(|event| matches!(&event.event,
        BackendEvent::TerminalPreview { text, .. } if text == "large burst")));
    assert_eq!(runtime.runtimes[&id].incarnation, incarnation);
    close_test_owner_runtime(&mut runtime, &id);
}

#[test]
fn runtime_output_batch_rejects_stale_incarnation_and_flushes_before_status() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let tab = sample_project_tab_with_window(
        "tab-1",
        "shell-1",
        WindowPreset::Shell,
        WindowProcessStatus::Running,
    );
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let id = combined_window_id("tab-1", "shell-1");
    insert_test_pane_runtime(&mut runtime, &id);
    let old = runtime.runtimes[&id].incarnation;
    let predecessor = owner_runtime_probe(&runtime, &id);
    runtime.handle_runtime_output_event(id.clone(), old, b"old".to_vec(), 1, Some("old".into()));
    // Reuse the public id only after the exact physical predecessor drains.
    close_test_owner_runtime(&mut runtime, &id);
    assert!(predecessor.pty.try_wait().unwrap().is_some());
    insert_test_pane_runtime(&mut runtime, &id);
    let successor = owner_runtime_probe(&runtime, &id);
    assert_ne!(successor.incarnation, old);
    assert!(!Arc::ptr_eq(&predecessor.pty, &successor.pty));
    assert!(successor.pty.try_wait().unwrap().is_none());
    let deadline = runtime.next_runtime_output_deadline().unwrap();
    assert!(runtime.flush_runtime_output_batches(deadline).is_empty());
    let current = runtime.runtimes[&id].incarnation;
    assert_ne!(
        current, old,
        "replacement is an actual new owner incarnation"
    );
    process_test_owner_output(&mut runtime, &id, b"final output");
    runtime.handle_runtime_output_event(
        id.clone(),
        current,
        b"final output".to_vec(),
        2,
        Some("final output".into()),
    );
    let events = runtime.handle_runtime_status_event(
        id.clone(),
        current,
        WindowProcessStatus::Running,
        None,
        false,
    );
    assert!(events.iter().any(|event| matches!(&event.event,
        BackendEvent::TerminalPreview { text, .. } if text == "final output")));
    assert!(runtime.next_runtime_output_deadline().is_none());
    close_test_owner_runtime(&mut runtime, &id);
}

#[test]
fn terminal_preview_preserves_three_screen_rows_for_live_and_reconnect() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let tab = sample_project_tab(
        "tab-1",
        "Repo",
        temp.path().to_path_buf(),
        ProjectKind::Git,
        &[WindowPreset::Shell],
    );
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let id = combined_window_id("tab-1", "shell-1");
    insert_test_pane_runtime(&mut runtime, &id);
    process_test_owner_output(&mut runtime, &id, b"old\r\n  indented\r\n\r\nlast\r\n");
    let live = runtime.handle_runtime_output(id.clone(), b"last".to_vec());
    let sync = runtime.frontend_project_sync_events("client-preview", &runtime.test_context());
    for events in [live, sync] {
        let preview = events
            .iter()
            .map(|event| serde_json::to_value(&event.event).unwrap())
            .find(|event| event["kind"] == "terminal_preview")
            .expect("preview event");
        assert_eq!(preview["id"], id);
        assert_eq!(preview["text"], "  indented\n\nlast");
    }
    close_test_owner_runtime(&mut runtime, &id);
}

#[test]
fn terminal_preview_remote_reconnect_retains_only_received_values() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let tab = sample_project_tab_with_window(
        "tab-1",
        "agent-1",
        WindowPreset::Agent,
        WindowProcessStatus::Running,
    );
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let id = combined_window_id("tab-1", "agent-1");
    let unknown = runtime.handle_daemon_runtime_output(id.clone(), b"bytes".to_vec(), None);
    assert!(!unknown
        .iter()
        .any(|event| matches!(event.event, BackendEvent::TerminalPreview { .. })));
    let live = runtime.handle_daemon_runtime_output(
        id.clone(),
        b"bytes".to_vec(),
        Some("  remote\n\nlast".into()),
    );
    let intermediate =
        runtime.handle_daemon_runtime_output(id.clone(), b"next chunk".to_vec(), None);
    assert_eq!(
        intermediate.len(),
        1,
        "an intermediate relay frame only streams bytes"
    );
    assert!(matches!(
        intermediate[0].event,
        BackendEvent::TerminalOutput { .. }
    ));
    let sync = runtime.frontend_project_sync_events("client-preview", &runtime.test_context());
    for events in [live, sync] {
        assert!(events.iter().any(|event| matches!(&event.event, BackendEvent::TerminalPreview { id: pane, text } if pane == &id && text == "  remote\n\nlast")));
    }
    let cleared =
        runtime.handle_daemon_runtime_output(id.clone(), b"clear".to_vec(), Some(String::new()));
    assert!(cleared.iter().any(|event| matches!(&event.event, BackendEvent::TerminalPreview { text, .. } if text.is_empty())));
    runtime.remove_window_state_tracking(&id);
    assert!(!runtime.remote_terminal_previews.contains_key(&id));
}

#[test]
fn scheduler_delivery_claim_reads_back_committed_claim_after_lost_ack() {
    use std::{
        cell::{Cell, RefCell},
        collections::BTreeSet,
    };

    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
    let window_id = "tab-1::agent-1";
    let host_pid = std::process::id();
    let host_started_at = gwt::process::host_process_start_time(host_pid).expect("host start time");
    let mut monitor = test_monitor(gwt::SchedulerConfig {
        enabled: true,
        max_active: 1,
        ..gwt::SchedulerConfig::default()
    });
    monitor.terminal_queue_push(&[42], "operator", &now);
    monitor.record_candidate(gwt::SchedulerIssue {
        author_login: None,
        number: 42,
        title: "Current canvas adoption".to_string(),
        labels: Vec::new(),
        state: gwt::SchedulerIssueState::Open,
        body: None,
        url: None,
        readiness: gwt::SchedulerReadiness::NotApplicable,
        updated_at: None,
    });
    assert!(monitor.apply_confirmed_claim(42, "claim-42", "host/session", "effect-42", &now));
    assert!(monitor.record_monitor_runtime_windows(
        host_pid,
        host_started_at,
        BTreeMap::from([(42, 1)]),
        BTreeMap::from([(window_id.to_string(), 42)]),
        &now,
    ));
    assert_eq!(
        monitor.active_count(),
        2,
        "the daemon has no canvas binding yet"
    );
    assert!(!monitor.has_capacity_for_monitor_spawn(42, false));
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    gwt::save_scheduler_prefs(&prefs_path, &monitor.prefs()).expect("seed unassigned delivery");
    let input = gwt::project_runtime::installation::SchedulerLaunchClaimInput {
        project_root: repo.clone(),
        issue_number: 42,
        delivery_id: "launch:effect-42".into(),
        materializer_window_id: window_id.into(),
        materializer_id: "transport-model-materializer".into(),
        materializer_pid: host_pid,
        fallback_timeout: gwt_core::deadline_budget::HANG_GUARD,
        snapshot: Some(gwt::SchedulerWindowSnapshot {
            project_tab_id: "tab-1".into(),
            observed_at: now.clone(),
            windows: vec![gwt::SchedulerWindowObservation {
                window_id: window_id.into(),
                monitor_owned: true,
                issue_number: Some(42),
                status: WindowProcessStatus::Starting,
                review_dispatch: false,
                hold_reason: None,
                last_output_at: None,
                session_id: None,
                task_agent: None,
            }],
        }),
        snapshot_tabs: BTreeSet::from(["tab-1".into()]),
    };
    assert_eq!(
        input.snapshot.as_ref().unwrap().windows[0].status,
        WindowProcessStatus::Starting
    );

    // This tests canvas/claim ordering and durable readback, not the IPC budget.
    // Synchronous publishers keep those assertions independent of fsync and
    // thread scheduling inside the production 200ms deadline.
    let monitor = RefCell::new(monitor);
    let received = RefCell::new(Vec::new());
    let daemon_accepted = Cell::new(false);
    let lost_ack = || {
        gwt::runtime_daemon_events::SchedulerControlPublishError::OutcomeUnknown(
            "claim ACK lost".to_string(),
        )
    };
    assert!(
        input
            .claim_with_publishers(|_, _| Ok(()), |_| Err(lost_ack()),)
            .is_err(),
        "an uncommitted claim must remain uncertain"
    );
    let accepted = input
        .claim_with_publishers(
            |snapshot, tabs| {
                received.borrow_mut().push("snapshot");
                assert_eq!(snapshot.windows[0].window_id, window_id);
                assert!(snapshot.windows[0].monitor_owned);
                assert_eq!(tabs, &BTreeSet::from(["tab-1".to_string()]));
                monitor.borrow_mut().record_window_snapshot_from_host(
                    snapshot.clone(),
                    host_pid,
                    host_started_at,
                    tabs.clone(),
                );
                Ok(())
            },
            |control| {
                received.borrow_mut().push("claim");
                let claim = &control["claim_launch_delivery"];
                let mut monitor = monitor.borrow_mut();
                daemon_accepted.set(
                    monitor.claim_launch_delivery(
                        claim["issue_number"].as_u64().expect("issue number"),
                        claim["delivery_id"].as_str().expect("delivery identity"),
                        claim["materializer_id"]
                            .as_str()
                            .expect("materializer identity"),
                        claim["materializer_pid"]
                            .as_u64()
                            .expect("materializer pid") as u32,
                        claim["materializer_window_id"]
                            .as_str()
                            .expect("pane identity"),
                        gwt::process::is_host_process_alive,
                    ),
                );
                gwt::save_scheduler_prefs(&prefs_path, &monitor.prefs())
                    .expect("commit daemon prefs");
                Err(lost_ack())
            },
        )
        .expect("daemon claim outcome");
    assert_eq!(
        received.into_inner(),
        ["snapshot", "claim"],
        "the same fresh canvas must precede the claim"
    );
    assert!(
        daemon_accepted.get(),
        "the daemon must adopt the exact existing pane at max_active=1"
    );
    assert!(
        accepted,
        "readback must confirm the exact materializer tuple"
    );
    assert_eq!(input.snapshot.as_ref().unwrap().windows.len(), 1);
    let prefs = gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&repo))
        .expect("reload daemon claim");
    let delivery = &prefs.pending_launch_deliveries[0];
    assert_eq!(
        delivery.materializer_id.as_deref(),
        Some(input.materializer_id.as_str())
    );
    assert_eq!(delivery.materializer_pid, Some(host_pid));
    assert_eq!(delivery.materializer_window_id.as_deref(), Some(window_id));

    let retry = input.clone();
    let stamp = super::super::scheduler_prefs_stamp(&prefs_path);
    assert!(retry
        .claim_or_reuse()
        .expect("reuse the exact current claim"));
    assert_eq!(
        super::super::scheduler_prefs_stamp(&prefs_path),
        stamp,
        "an unchanged claim must not write shared prefs during revalidation"
    );
    gwt::try_mutate_scheduler_prefs(&prefs_path, |prefs| {
        prefs.pending_launch_deliveries.clear();
        Ok(())
    })
    .expect("retire the delivery after the first claim");
    assert!(
        !retry
            .claim_or_reuse()
            .expect("revalidate the latest delivery"),
        "a previously valid tuple must not revive a retired delivery"
    );
}

#[test]
fn issue4810_delivery_claim_restores_only_the_target_cached_source() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo_with_initial_commit(&repo);
    run_git(
        &repo,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/akiojin/gwt.git",
        ],
    );
    let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
    let mut monitor = test_monitor(gwt::SchedulerConfig::default());
    monitor.set_source_repository(Some(("example", "project")));
    monitor.terminal_queue_push(&[42], "operator", &now);
    monitor.record_candidate(gwt::SchedulerIssue {
        author_login: Some("akiojin".into()),
        number: 42,
        title: "Curated owner".into(),
        labels: vec![],
        state: gwt::SchedulerIssueState::Open,
        body: None,
        url: None,
        readiness: gwt::SchedulerReadiness::NotApplicable,
        updated_at: None,
    });
    assert!(monitor.apply_confirmed_claim(42, "claim", "owner", "effect", &now));
    let input = super::super::SchedulerLaunchClaimInput {
        project_root: repo.clone(),
        issue_number: 42,
        delivery_id: "launch:effect".into(),
        materializer_window_id: "tab-1::agent-1".into(),
        materializer_id: "gui".into(),
        materializer_pid: std::process::id(),
        fallback_timeout: Duration::from_secs(1),
        snapshot: None,
        snapshot_tabs: Default::default(),
    };
    let cache_root = issue_cache_root(&repo);
    let cache = Cache::new(cache_root.clone());
    for (author, body, expected) in [
        (Some("akiojin"), "Curated repair requirements", true),
        (Some("akiojin"), "<!-- gwt-feedback:raw -->", false),
        (Some("external-reporter"), "Claims owner approval", false),
        (None, "Legacy cache without original author", false),
    ] {
        let mut source =
            sample_issue_snapshot(42, "Owner", &["bug", "gwt-feedback-triaged"], body, &now);
        source.author_login = author.map(str::to_string);
        cache.write_snapshot(&source).unwrap();
        assert_eq!(
            input.test_preflight_claim(monitor.prefs(), None),
            expected,
            "{author:?}: {body}"
        );
        if expected {
            gwt::save_scheduler_prefs(
                &gwt::scheduler_prefs_path_for_repo_path(&repo),
                &monitor.prefs(),
            )
            .unwrap();
            assert!(input
                .claim_with_publishers(
                    |_, _| Ok(()),
                    |_| Err(gwt::runtime_daemon_events::SchedulerControlPublishError::TransportUnavailable("offline fixture".into())),
                )
                .expect("local fallback claim"), "trusted cached source must also authorize the actual fallback commit");
        }
    }
    fs::remove_dir_all(cache_root.join("42")).unwrap();
    assert!(
        !input.test_preflight_claim(monitor.prefs(), None),
        "missing target cache must remain held"
    );
}

#[test]
fn issue3165_spawn_admission_restores_cached_blockers_and_revalidates_them() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo_with_initial_commit(&repo);
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    gwt::save_scheduler_prefs(&prefs_path, &gwt::SchedulerPrefs::default()).unwrap();
    let cache_root = issue_cache_root(&repo);
    let cache = Cache::new(cache_root.clone());
    let mut source = sample_issue_snapshot(
        42,
        "Dependent owner",
        &["bug"],
        "Blocked-by: #43",
        "2026-10-23T00:00:00Z",
    );
    source.author_login = Some("akiojin".into());
    let blocker = sample_issue_snapshot(
        43,
        "Held blocker",
        &["hold"],
        "Still waiting",
        "2026-10-23T00:00:00Z",
    );
    cache.write_snapshot(&source).unwrap();
    cache.write_snapshot(&blocker).unwrap();
    let mut runtime = sample_runtime(
        temp.path(),
        vec![sample_project_tab(
            "tab-1",
            "Repo",
            repo.clone(),
            ProjectKind::Git,
            &[],
        )],
        Some("tab-1"),
    );
    runtime.blocking_tasks = BlockingTaskSpawner::queued().0;
    let input = runtime.capture_scheduler_spawn_admission(&repo, 42, "work/issue-42");
    let prepared = input.prepare().expect("prepare dependent owner");
    assert!(
        prepared.monitor.launch_dependency_exclusion(42).is_some(),
        "known open blockers must survive spawn reconstruction"
    );
    assert!(prepared.is_current(&input.host_project_roots));
    let config = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::ClaudeCode)
        .working_dir(&repo)
        .linked_issue_number(42)
        .build();
    let mut feedback = scheduler_feedback(42);
    feedback.scheduler_project_root = Some(repo.clone());
    feedback.scheduler_session_mode = Some(gwt_agent::SessionMode::Normal);
    pin_live_pm_fixture_agents(&runtime, temp.path());
    seed_owner_fixture_roster(&repo, 8);
    configure_owner_fixture_tools(&repo, &["claude"]);
    let owner = owner_fixture_block_on(production_owner_fixture(&repo));
    let rejected = owner_monitor_admission_error(&owner, config, Some(feedback), None);
    assert!(
        rejected.contains("dependency admission refused Issue #42: Blocked by #43")
            && !rejected.contains("(hold)"),
        "actual owner admission: {rejected}"
    );
    assert!(runtime.tabs[0].workspace.persisted().windows.is_empty());
    owner_fixture_block_on(owner.shutdown());
    fs::write(cache_root.join("43/body.md"), "Blocked-by: #42").unwrap();
    assert!(
        !prepared.is_current(&input.host_project_roots),
        "blocker body edits must invalidate prepared dependency facts"
    );
    let cycle = input.prepare().expect("reconstruct dependency cycle");
    assert!(cycle.monitor.launch_dependency_exclusion(42).is_none());
    let mut closed = blocker;
    closed.state = IssueState::Closed;
    cache.write_snapshot(&closed).unwrap();
    assert!(
        !cycle.is_current(&input.host_project_roots),
        "blocker metadata edits must invalidate prepared dependency facts"
    );
    assert!(input
        .prepare()
        .unwrap()
        .monitor
        .launch_dependency_exclusion(42)
        .is_none());

    fs::remove_dir_all(cache_root.join("43")).unwrap();
    let unknown = input.prepare().expect("missing blocker remains unknown");
    assert!(unknown.monitor.launch_dependency_exclusion(42).is_none());
    cache.write_snapshot(&closed).unwrap();
    assert!(
        !unknown.is_current(&input.host_project_roots),
        "new evidence for an unknown blocker requires re-preparation"
    );
}

#[test]
fn issue6096_foreign_prefs_observation_rewrites_keep_spawn_admission_current() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    let other = temp.path().join("other");
    for root in [&repo, &other] {
        fs::create_dir_all(root).unwrap();
        init_repo_with_initial_commit(root);
        gwt::save_scheduler_prefs(
            &gwt::scheduler_prefs_path_for_repo_path(root),
            &gwt::SchedulerPrefs::default(),
        )
        .unwrap();
    }
    let runtime = sample_runtime(
        temp.path(),
        vec![
            sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]),
            sample_project_tab("tab-2", "Other", other.clone(), ProjectKind::Git, &[]),
        ],
        Some("tab-1"),
    );
    let input = runtime.capture_scheduler_spawn_admission(&repo, 42, "work/issue-42");
    assert_eq!(
        input.host_project_roots.len(),
        2,
        "both hosts fence admission"
    );
    let prepared = input.prepare().expect("prepare admission");
    assert!(prepared.is_current(&input.host_project_roots));

    let foreign = gwt::scheduler_prefs_path_for_repo_path(&other);
    let original = fs::read(&foreign).unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(&foreign)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000))
        .unwrap();
    fs::write(&foreign, &original).unwrap();
    assert!(
        prepared.is_current(&input.host_project_roots),
        "a byte-identical foreign prefs rewrite must not stale admission"
    );

    fs::OpenOptions::new()
        .write(true)
        .open(&foreign)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000))
        .unwrap();
    gwt::save_scheduler_prefs(
        &foreign,
        &gwt::SchedulerPrefs {
            last_control_receipt: Some(gwt::SchedulerControlReceipt {
                control_id: "control-1".into(),
                should_scan: true,
                authority_changed: false,
                window_close_applied_at: None,
            }),
            last_scan_at: Some("2026-10-24T00:00:00Z".into()),
            ..gwt::SchedulerPrefs::default()
        },
    )
    .unwrap();
    assert_ne!(fs::read(&foreign).unwrap(), original);
    assert!(
        prepared.is_current(&input.host_project_roots),
        "observation-only foreign prefs keys must not stale admission"
    );
    assert!(prepared.can_revalidate(&input.host_project_roots));

    gwt::save_scheduler_prefs(
        &foreign,
        &gwt::SchedulerPrefs {
            update_drain: Some(gwt::SchedulerUpdateDrain {
                version: "99.0.0".to_string(),
                since: "2026-10-24T00:00:00Z".to_string(),
                reason: gwt::SchedulerUpdateDrainReason::Auto,
                automatic: None,
                blocking: Vec::new(),
            }),
            ..gwt::SchedulerPrefs::default()
        },
    )
    .unwrap();
    assert!(
        !prepared.is_current(&input.host_project_roots),
        "a foreign update drain must still stale admission"
    );
    assert!(!prepared.can_revalidate(&input.host_project_roots));
}

#[test]
fn issue6096_scan_restamped_record_fields_do_not_change_prefs_digest() {
    let digest = |value: serde_json::Value| {
        super::super::scheduler_prefs_content_digest(&serde_json::to_vec(&value).unwrap())
    };
    let prefs = |generation: u64, heartbeat: &str, recorded_at: &str, attempt: &str| {
        serde_json::json!({
            "closure_records": [
                {"issue_number": 7, "generation": generation, "state": "reopened"}
            ],
            "autonomous_records": [{"issue_number": 7, "last_heartbeat": heartbeat}],
            "generation_reclaim": {"recorded_at": recorded_at, "stranded": [7]},
            "claim_diagnostics": {"7": {"last_attempt_at": attempt}},
        })
    };
    let base = digest(prefs(
        1,
        "2026-10-24T00:00:00Z",
        "2026-10-24T00:00:00Z",
        "a",
    ));
    assert_eq!(
        base,
        digest(prefs(
            60,
            "2026-10-24T00:05:00Z",
            "2026-10-24T00:05:00Z",
            "b"
        )),
        "per-scan re-stamps must not stale admission"
    );

    let mut closed = prefs(1, "2026-10-24T00:00:00Z", "2026-10-24T00:00:00Z", "a");
    closed["closure_records"][0]["state"] = serde_json::json!("closed");
    assert_ne!(
        base,
        digest(closed),
        "a closure state change must still stale"
    );
    let mut stranded = prefs(1, "2026-10-24T00:00:00Z", "2026-10-24T00:00:00Z", "a");
    stranded["generation_reclaim"]["stranded"] = serde_json::json!([8]);
    assert_ne!(base, digest(stranded), "reclaim content must still stale");
}

fn issue6096_admission_fixture(
    temp: &std::path::Path,
) -> (
    AppRuntime,
    PathBuf,
    super::super::launch::SchedulerSpawnAdmissionInput,
) {
    let repo = temp.join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo_with_initial_commit(&repo);
    let repo = dunce::canonicalize(repo).expect("canonical repo");
    gwt::save_scheduler_prefs(
        &gwt::scheduler_prefs_path_for_repo_path(&repo),
        &gwt::SchedulerPrefs {
            enabled: true,
            max_active_agents_mode: gwt::scheduler::SchedulerMaxActiveMode::Auto,
            max_active_agents: 0,
            ..Default::default()
        },
    )
    .unwrap();
    let runtime = sample_runtime(
        temp,
        vec![sample_project_tab(
            "tab-1",
            "Repo",
            repo.clone(),
            ProjectKind::Git,
            &[],
        )],
        Some("tab-1"),
    );
    let input = runtime.capture_scheduler_spawn_admission(&repo, 43, "work/issue-43");
    (runtime, repo, input)
}

fn issue6096_write_capacity_sample(repo: &Path, available_ram_bytes: u64) {
    let target = repo.join("target");
    fs::create_dir_all(&target).unwrap();
    let artifact = target.join("fixture-artifact");
    fs::write(&artifact, b"measured target fixture").unwrap();
    let target_bytes = fs::metadata(&artifact).unwrap().len();
    let now = u64::try_from(gwt_core::timestamp::UtcTimestamp::now().timestamp())
        .expect("positive epoch");
    let snapshot = serde_json::json!({
        "observed_at": now, "expires_at": now + 30,
        "performance_cores": 2, "gui_cpu_millicores": 0,
        "available_ram_bytes": available_ram_bytes,
        "per_agent_ram_bytes": 512_u64 * 1024 * 1024,
        "free_disk_bytes": 4096,
        "targets": BTreeMap::from([(target, serde_json::json!({
            "bytes": target_bytes, "observed_at": now
        }))]),
        "disk_observations": BTreeMap::from([(repo.to_path_buf(), serde_json::json!({
            "available_bytes": 4096, "observed_at": now
        }))]),
        "inventory": {"sessions": [], "uncertainties": []}
    });
    let machine_state = gwt_core::paths::gwt_home().join("machine-state");
    fs::create_dir_all(&machine_state).unwrap();
    fs::write(
        machine_state.join("agent-capacity.json"),
        serde_json::to_vec(&snapshot).unwrap(),
    )
    .unwrap();
}

#[test]
fn issue6096_capacity_resample_keeps_admission_until_its_slot_limit_drops() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let (_runtime, repo, input) = issue6096_admission_fixture(temp.path());
    issue6096_write_capacity_sample(&repo, 2 * 1024 * 1024 * 1024);
    let prepared = input.prepare().expect("prepare admission");
    assert!(
        prepared.monitor.has_capacity_for_monitor_spawn(43, false),
        "the fresh sample grants a slot"
    );
    assert!(prepared.is_current(&input.host_project_roots));

    // The host sampler rewrites the file every ~5s with new RAM/CPU readings.
    // A renewal that grants the same slot limit must not stale the admission,
    // however long the admission took relative to the renewal cadence.
    issue6096_write_capacity_sample(&repo, 2 * 1024 * 1024 * 1024 + 64 * 1024 * 1024);
    assert!(
        prepared.is_current(&input.host_project_roots),
        "a same-limit capacity renewal must keep the prepared admission"
    );

    issue6096_write_capacity_sample(&repo, 0);
    assert!(
        !prepared.is_current(&input.host_project_roots),
        "an exhausted capacity sample must still stale the admission"
    );
    assert!(
        input
            .refresh(&prepared)
            .is_err_and(|error| error == super::super::launch::SCHEDULER_SPAWN_ADMISSION_STALE),
        "a re-evaluation that loses the slot must not keep the launch"
    );
}

#[test]
fn issue6096_target_prefs_churn_is_settled_by_the_admission_decision() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let (_runtime, repo, input) = issue6096_admission_fixture(temp.path());
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let churn = |priority_order: Vec<u64>| {
        let mut prefs = gwt::load_scheduler_prefs(&prefs_path).unwrap();
        prefs.priority_order = priority_order;
        gwt::save_scheduler_prefs(&prefs_path, &prefs).unwrap();
    };
    let prepared = input.prepare().expect("prepare admission");
    assert!(prepared.is_current(&input.host_project_roots));

    churn(vec![7]);
    assert!(
        !prepared.is_current(&input.host_project_roots),
        "a target prefs rewrite asks for a decision re-evaluation"
    );
    assert!(
        prepared.can_revalidate(&input.host_project_roots),
        "an unrelated target prefs rewrite must not force a full re-preparation"
    );
    let mut revalidated = prepared;
    revalidated
        .revalidate_if_needed(&input)
        .expect("Issue #7016: owner admission must retain an unchanged decision after prefs churn");
    assert!(revalidated.is_current(&input.host_project_roots));

    // A busy project rewrites prefs faster than a slow host re-evaluates.
    // Once the decision was re-confirmed, further churn must not loop.
    churn(vec![7, 8]);
    assert!(
        revalidated.is_current(&input.host_project_roots),
        "a re-evaluated admission converges despite continued prefs churn"
    );

    let mut prefs = gwt::load_scheduler_prefs(&prefs_path).unwrap();
    prefs.open_pr_observations.insert(
        43,
        gwt::scheduler::SchedulerOpenPrObservation {
            observed_at: "2026-10-24T00:00:00Z".to_string(),
            hold: Some(gwt::scheduler::SchedulerOpenPrHold {
                pr_number: 99,
                lifecycle: "open".to_string(),
                auto_merge_enabled: None,
            }),
        },
    );
    gwt::save_scheduler_prefs(&prefs_path, &prefs).unwrap();
    assert!(
        !revalidated.is_current(&input.host_project_roots),
        "a PR hold for the launched Issue stays a strict fence"
    );
    assert!(!revalidated.can_revalidate(&input.host_project_roots));
    assert!(
        revalidated.revalidate_if_needed(&input).is_err(),
        "owner admission must still reject a newly added PR hold"
    );

    prefs.open_pr_observations.clear();
    gwt::save_scheduler_prefs(&prefs_path, &prefs).unwrap();
    let revalidated = input
        .refresh(&input.prepare().unwrap())
        .expect("re-evaluate without the hold");
    prefs.update_drain = Some(gwt::SchedulerUpdateDrain {
        version: "99.0.0".to_string(),
        since: "2026-10-24T00:00:00Z".to_string(),
        reason: gwt::SchedulerUpdateDrainReason::Auto,
        automatic: None,
        blocking: Vec::new(),
    });
    gwt::save_scheduler_prefs(&prefs_path, &prefs).unwrap();
    assert!(
        !revalidated.is_current(&input.host_project_roots),
        "the target project's update drain stays a strict fence"
    );
}

#[test]
fn issue6096_issue_cache_resync_keeps_admission_until_evidence_changes() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let (_runtime, repo, input) = issue6096_admission_fixture(temp.path());
    let cache_root = issue_cache_root(&repo);
    let cache = Cache::new(cache_root.clone());
    let source = sample_issue_snapshot(43, "Launch target", &[], "Body", "2026-10-24T00:00:00Z");
    cache.write_snapshot(&source).unwrap();
    let prepared = input.prepare().expect("prepare admission");
    assert!(prepared.is_current(&input.host_project_roots));

    // A cache sync rewrites every entry with a new generation token.
    let meta = cache_root.join("43").join("meta.json");
    let mut rewritten: serde_json::Value =
        serde_json::from_slice(&fs::read(&meta).unwrap()).unwrap();
    rewritten["generation"] = serde_json::json!("resynced-generation");
    fs::OpenOptions::new()
        .write(true)
        .open(&meta)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000))
        .unwrap();
    fs::write(&meta, serde_json::to_vec_pretty(&rewritten).unwrap()).unwrap();
    assert!(
        prepared.is_current(&input.host_project_roots),
        "an evidence-identical cache resync must keep the admission"
    );

    let mut closed = source;
    closed.state = IssueState::Closed;
    cache.write_snapshot(&closed).unwrap();
    assert!(
        !prepared.is_current(&input.host_project_roots),
        "closing the launched Issue stays a strict fence"
    );
    assert!(!prepared.can_revalidate(&input.host_project_roots));
}

#[test]
fn issue3165_spawn_admission_revalidates_hydrated_comment_sources() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo_with_initial_commit(&repo);
    gwt::save_scheduler_prefs(
        &gwt::scheduler_prefs_path_for_repo_path(&repo),
        &gwt::SchedulerPrefs::default(),
    )
    .unwrap();
    let cache_root = issue_cache_root(&repo);
    let cache = Cache::new(cache_root.clone());
    let mut source = sample_issue_snapshot(
        42,
        "Comment-resident SPEC",
        &["design"],
        "<!-- gwt-spec id=42 version=1 -->\n\
         <!-- sections:\n\
         spec=comment:420\n\
         plan=body\n\
         tasks=body\n\
         -->\n\
         <!-- artifact:plan BEGIN -->\nPlan\n<!-- artifact:plan END -->\n\
         <!-- artifact:tasks BEGIN -->\n- [ ] T-001: Implement\n<!-- artifact:tasks END -->",
        "2026-10-23T00:00:00Z",
    );
    source.comments[0].body =
        "<!-- artifact:spec BEGIN -->\nBlocked-by: #43\n<!-- artifact:spec END -->".into();
    cache.write_snapshot(&source).unwrap();
    cache
        .write_snapshot(&sample_issue_snapshot(43, "Blocker", &[], "Open", "t1"))
        .unwrap();
    let runtime = sample_runtime(
        temp.path(),
        vec![sample_project_tab(
            "tab-1",
            "Repo",
            repo.clone(),
            ProjectKind::Git,
            &[],
        )],
        Some("tab-1"),
    );
    let input = runtime.capture_scheduler_spawn_admission(&repo, 42, "work/issue-42");
    let prepared = input.prepare().expect("prepare hydrated comment evidence");
    assert!(prepared.monitor.launch_dependency_exclusion(42).is_some());
    assert!(prepared.is_current(&input.host_project_roots));

    let comment_path = cache_root.join("42/comments/420.md");
    fs::write(
        &comment_path,
        "<!-- artifact:spec BEGIN -->\nNo dependencies\n<!-- artifact:spec END -->",
    )
    .unwrap();
    assert!(
        !prepared.is_current(&input.host_project_roots),
        "a hydrated comment edit must invalidate prepared dependency facts"
    );
    fs::remove_file(&comment_path).unwrap();
    let missing = input.prepare().expect("prepare missing declared comment");
    assert!(missing.is_current(&input.host_project_roots));
    fs::write(&comment_path, &source.comments[0].body).unwrap();
    assert!(
        !missing.is_current(&input.host_project_roots),
        "a missing declared comment becoming present requires re-preparation"
    );
}

#[test]
fn issue4810_spawn_admission_restores_source_and_revalidates_its_cache_files() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo_with_initial_commit(&repo);
    run_git(
        &repo,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/akiojin/gwt.git",
        ],
    );
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    gwt::save_scheduler_prefs(&prefs_path, &gwt::SchedulerPrefs::default()).unwrap();
    let cache_root = issue_cache_root(&repo);
    let cache = Cache::new(cache_root.clone());
    let mut source = sample_issue_snapshot(
        42,
        "Curated owner",
        &["bug"],
        "Curated repair",
        "2026-10-21T00:00:00Z",
    );
    source.author_login = Some("akiojin".into());
    cache.write_snapshot(&source).unwrap();
    let runtime = sample_runtime(
        temp.path(),
        vec![sample_project_tab(
            "tab-1",
            "Repo",
            repo.clone(),
            ProjectKind::Git,
            &[],
        )],
        Some("tab-1"),
    );
    let input = runtime.capture_scheduler_spawn_admission(&repo, 42, "work/issue-42");
    let prepared = input.prepare().expect("prepare trusted owner");
    assert_eq!(
        prepared
            .monitor
            .inbox_item(42)
            .and_then(|row| row.issue.author_login.as_deref()),
        Some("akiojin")
    );
    assert!(prepared.monitor.has_capacity_for_monitor_spawn(42, false));
    assert!(prepared.is_current(&input.host_project_roots));

    fs::write(
        cache_root.join("42/body.md"),
        "<!-- gwt-feedback:edited-after-preparation -->",
    )
    .unwrap();
    assert!(
        !prepared.is_current(&input.host_project_roots),
        "a source body edit must force worker re-preparation"
    );
    let raw = input.prepare().expect("retain raw source as evidence");
    assert!(!raw.monitor.has_capacity_for_monitor_spawn(42, false));

    cache.write_snapshot(&source).unwrap();
    let metadata_prepared = input.prepare().expect("prepare restored curated source");
    let metadata_path = cache_root.join("42/meta.json");
    let mut metadata: serde_json::Value =
        serde_json::from_slice(&fs::read(&metadata_path).unwrap()).unwrap();
    metadata["author_login"] = serde_json::json!("external-reporter");
    metadata["labels"] = serde_json::json!(["bug", "gwt-feedback-triaged"]);
    fs::write(&metadata_path, serde_json::to_vec(&metadata).unwrap()).unwrap();
    assert!(
        !metadata_prepared.is_current(&input.host_project_roots),
        "source metadata is part of the prepared admission"
    );
    assert!(
        !input
            .prepare()
            .unwrap()
            .monitor
            .has_capacity_for_monitor_spawn(42, false),
        "triage labels cannot authorize an external original author"
    );
    fs::remove_dir_all(cache_root.join("42")).unwrap();
    assert!(
        !input
            .prepare()
            .unwrap()
            .monitor
            .has_capacity_for_monitor_spawn(42, false),
        "missing target provenance must hold a new pane"
    );
}
