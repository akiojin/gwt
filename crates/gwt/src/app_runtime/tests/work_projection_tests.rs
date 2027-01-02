use super::*;

#[test]
fn landed_request_uses_project_scoped_background_reply() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    let tab = sample_project_tab("tab-1", "Repo", repo, ProjectKind::Git, &[]);
    let (mut runtime, recorded) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let key = runtime.test_context().project_key.clone();
    let scope = ClientScope::Project(key.clone());
    let request: FrontendEvent = serde_json::from_value(serde_json::json!({
        "kind": "load_landed_metric", "request_id": "3b8889da-4478-4689-9d66-33a68407a0f0"
    }))
    .unwrap();
    assert!(runtime
        .handle_frontend_event_in_scope("client".into(), request, &scope)
        .is_empty());
    let task = tasks.lock().unwrap().remove(0);
    task();
    let events = std::mem::take(&mut *recorded.lock().unwrap());
    let replies: Vec<_> = events
        .into_iter()
        .filter_map(|event| match event {
            UserEvent::ProjectCompletion { event, .. } => match *event {
                UserEvent::Dispatch(events) => Some(events),
                _ => None,
            },
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0].target, DispatchTarget::Project(key));
    let value = serde_json::to_value(&replies[0].event).unwrap();
    assert_eq!(value["kind"], "landed_metric");
    assert_eq!(value["request_id"], "3b8889da-4478-4689-9d66-33a68407a0f0");
    assert!(value["count"].is_null());
}

fn attachment_target(runtime: &AppRuntime, id: &str) -> serde_json::Value {
    let installed = &runtime.runtimes[id];
    serde_json::json!({ "project_key": runtime.test_context().project_key.to_string(),
        "session_id": runtime.active_agent_sessions[id].session_id,
        "host_id": format!("{}:{}", installed.owner_identity.pid, installed.owner_identity.host_started_at),
        "runtime_incarnation": installed.incarnation })
}

pub(super) fn qualified_attachment_event(
    runtime: &AppRuntime,
    id: &str,
    mut value: serde_json::Value,
) -> FrontendEvent {
    value["expected_target"] = attachment_target(runtime, id);
    value["operation_id"] = value
        .get("operation_id")
        .cloned()
        .unwrap_or(serde_json::json!("fixture-attachment"));
    serde_json::from_value(value).unwrap()
}

pub(super) fn drain_attachment_work(runtime: &mut AppRuntime) -> Vec<OutboundEvent> {
    let BlockingTaskSpawner::Queued(tasks) = &runtime.blocking_tasks else {
        panic!("queued fixture")
    };
    let tasks = tasks.clone();
    let AppEventProxy::Stub(recorded) = &runtime.proxy else {
        panic!("recording fixture")
    };
    let recorded = recorded.clone();
    let mut events = Vec::new();
    let mut unrelated = Vec::new();
    loop {
        let work = std::mem::take(&mut *tasks.lock().unwrap());
        let completed = std::mem::take(&mut *recorded.lock().unwrap());
        if work.is_empty() && completed.is_empty() {
            recorded.lock().unwrap().extend(unrelated);
            return events;
        }
        for task in work {
            task();
        }
        for event in completed {
            // Initial shared-fixture snapshot/census workers belong to their
            // own handlers, not attachment acceptance. Preserve them intact.
            if !matches!(
                recorded_project_payload(&event),
                UserEvent::AttachmentPromptReady { .. }
                    | UserEvent::RemoteRuntimeCommandComplete(_)
                    | UserEvent::Dispatch(_)
            ) {
                unrelated.push(event);
                continue;
            }
            let Some(event) = runtime.accept_project_completion(event) else {
                continue;
            };
            match event {
                UserEvent::AttachmentPromptReady { operation, prompt } => {
                    events.extend(runtime.inject_attachment_prompt_events(*operation, prompt))
                }
                UserEvent::RemoteRuntimeCommandComplete(completion) => {
                    events.extend(runtime.handle_remote_runtime_command_complete(*completion))
                }
                UserEvent::Dispatch(progress) => events.extend(progress),
                _ => unreachable!("filtered attachment completion"),
            }
        }
    }
}

fn assert_attachment_phase(events: &[OutboundEvent], phase: AttachmentProgressPhase) {
    assert!(events.iter().any(|event| matches!(&event.event, BackendEvent::AttachmentProgress { phase: actual, .. } if *actual == phase)), "missing {phase:?}: {events:?}");
}

#[test]
fn local_agent_activity_reports_an_observed_empty_project() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    let tab = sample_project_tab("tab-1", "Repo", repo, ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    assert!(runtime
        .active_work_projection_reply("client", "tab-1")
        .is_some());
    assert_eq!(
        tasks.lock().unwrap().len(),
        2,
        "first hydration schedules independent census and Work preparation"
    );
    runtime.active_work_projection_reply("reconnected-client", "tab-1");
    assert_eq!(
        tasks.lock().unwrap().len(),
        2,
        "refresh bursts keep one census and one Work worker"
    );
    let view = runtime
        .build_active_work_projection_for_tab_for_test("tab-1", &runtime.tabs[0])
        .unwrap();
    let wire = serde_json::to_value(view).unwrap();
    assert_eq!(
        wire["local_agent_activity"]["agents"],
        serde_json::json!([])
    );
    assert_eq!(
        wire["local_agent_activity"]["project_key"],
        runtime.project_key_for_tab("tab-1").unwrap().to_string()
    );
    assert!(gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(
        wire["local_agent_activity"]["observed_at"]
            .as_str()
            .unwrap()
    )
    .is_ok());
}

#[test]
fn local_agent_activity_cache_removes_retired_members_without_redating_proof() {
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    let tab = sample_project_tab("tab-1", "Repo", repo, ProjectKind::Git, &[]);
    let runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let mut view = runtime
        .build_active_work_projection_for_tab_for_test("tab-1", &runtime.tabs[0])
        .unwrap();
    let activity = view.local_agent_activity.as_mut().unwrap();
    activity
        .agents
        .as_mut()
        .unwrap()
        .push(gwt::LocalAgentActivityAgentView {
            window_id: "tab-1::retired".into(),
            session_id: "retired-session".into(),
            runtime_incarnation: 17,
            issue_number: Some(4777),
            is_pm: false,
            current_task: None,
            next_trigger: None,
            user_action: None,
            review_dispatch: false,
            agent_name: None,
            verification: None,
        });
    let observed_at = activity.observed_at.clone();
    runtime
        .project_state_for_tab("tab-1")
        .unwrap()
        .active_work_projection_cache
        .borrow_mut()
        .insert("tab-1".into(), view);
    let patch = runtime
        .cached_active_work_projection_broadcast_for_tab("tab-1")
        .unwrap();
    let wire = serde_json::to_value(patch.event).unwrap();
    assert_eq!(
        wire["projection"]["local_agent_activity"]["agents"],
        serde_json::json!([])
    );
    assert_eq!(
        wire["projection"]["local_agent_activity"]["observed_at"],
        observed_at
    );
    assert!(runtime
        .active_work_projection_reply("client", "tab-1")
        .is_none());
    assert!(!runtime
        .project_state_for_tab("tab-1")
        .unwrap()
        .active_work_projection_payload_cache
        .borrow()
        .contains_key("tab-1"));
}

#[test]
fn app_runtime_work_singleton_treats_legacy_branches_as_alias() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    let tab = sample_project_tab("tab-1", "Repo", repo, ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));

    runtime.create_window_events(&runtime.test_context(), WindowPreset::Branches, None);
    let legacy = runtime
        .tab("tab-1")
        .expect("tab")
        .workspace
        .persisted()
        .windows[0]
        .clone();
    let events = runtime.create_window_events(&runtime.test_context(), WindowPreset::Work, None);
    let windows = &runtime
        .tab("tab-1")
        .expect("tab")
        .workspace
        .persisted()
        .windows;

    assert_eq!(windows.len(), 1, "Branches and Work must share identity");
    assert_eq!(windows[0].id, legacy.id);
    assert_eq!(windows[0].preset, WindowPreset::Issue);
    assert!(windows[0].z_index > legacy.z_index);
    assert!(events
        .iter()
        .any(|event| matches!(event.event, BackendEvent::WorkspaceState { .. })));
    assert!(!events
        .iter()
        .any(|event| matches!(event.event, BackendEvent::TerminalStatus { .. })));
}

#[test]
fn app_runtime_work_singleton_refocuses_existing_work_surface() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    let tab = sample_project_tab(
        "tab-1",
        "Repo",
        repo,
        ProjectKind::Git,
        &[WindowPreset::Work, WindowPreset::Board],
    );
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let board_id = combined_window_id("tab-1", "board-1");

    runtime.focus_window_events(&board_id);
    let before = runtime.tab("tab-1").expect("tab").workspace.persisted();
    assert!(
        before
            .windows
            .iter()
            .find(|window| window.id == "board-1")
            .expect("Board")
            .z_index
            > before
                .windows
                .iter()
                .find(|window| window.id == "work-1")
                .expect("Work")
                .z_index
    );

    let events = runtime.create_window_events(&runtime.test_context(), WindowPreset::Work, None);
    let after = runtime.tab("tab-1").expect("tab").workspace.persisted();
    let work = after
        .windows
        .iter()
        .find(|window| window.id == "work-1")
        .expect("reused Work tab");
    let board = after
        .windows
        .iter()
        .find(|window| window.id == "board-1")
        .expect("Board surface");

    assert_eq!(after.windows.len(), 2);
    assert!(
        work.z_index > board.z_index,
        "reuse must focus the existing Work surface"
    );
    assert!(events
        .iter()
        .any(|event| matches!(event.event, BackendEvent::WorkspaceState { .. })));
}

#[test]
fn app_runtime_work_singleton_preserves_historical_duplicates() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    let owner = Arc::new(owner_fixture_block_on(production_owner_fixture(&repo)));
    let tab = sample_project_tab(
        "tab-1",
        "Repo",
        repo.clone(),
        ProjectKind::Git,
        &[WindowPreset::Work, WindowPreset::Branches],
    );
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    runtime.test_project_owners.insert(repo.clone(), owner);

    runtime.create_window_events(&runtime.test_context(), WindowPreset::Work, None);
    let windows = &runtime
        .tab("tab-1")
        .expect("tab")
        .workspace
        .persisted()
        .windows;

    assert_eq!(
        windows.len(),
        2,
        "reuse must not purge historical duplicates"
    );
    assert!(windows.iter().any(|window| window.id == "work-1"));
    assert!(windows.iter().any(|window| window.id == "branches-1"));
    assert_eq!(
        windows
            .iter()
            .max_by_key(|window| window.z_index)
            .expect("focused singleton")
            .id,
        "branches-1"
    );

    assert!(runtime.persist_dispatcher.wait_idle());
    let persisted = load_workspace_state(&workspace_state_path(&repo))
        .expect("persisted historical Work windows");
    let ids: Vec<_> = persisted.windows.iter().map(|w| w.id.as_str()).collect();
    assert_eq!(ids, ["branches-1"], "the next start keeps the one in use");
}

/// Issue #7007: one pane shows one screen, so a second Logs window is never
/// seen and only makes every page read more.
#[test]
fn app_runtime_every_screen_is_opened_once() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    let tab = sample_project_tab("tab-1", "Repo", repo, ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    for _ in 0..2 {
        for preset in [
            WindowPreset::Issue,
            WindowPreset::Logs,
            WindowPreset::Settings,
            WindowPreset::Index,
        ] {
            runtime.create_window_events(&runtime.test_context(), preset, None);
        }
    }
    let ids: Vec<_> = runtime
        .tab("tab-1")
        .expect("tab")
        .workspace
        .persisted()
        .windows
        .iter()
        .map(|window| window.id.clone())
        .collect();
    assert_eq!(ids.len(), 4, "{ids:?}");
}

#[test]
fn app_runtime_work_singleton_preserves_shell_multi_instance_runtime() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    let owner = Arc::new(owner_fixture_block_on(production_owner_fixture(&repo)));
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    runtime.test_project_owners.insert(repo, owner);
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;

    runtime.create_window_events(&runtime.test_context(), WindowPreset::Shell, None);
    runtime.create_window_events(&runtime.test_context(), WindowPreset::Shell, None);
    drain_owner_launch_fixtures(&mut runtime, &tasks);
    let shell_ids = runtime
        .tab("tab-1")
        .expect("tab")
        .workspace
        .persisted()
        .windows
        .iter()
        .filter(|window| window.preset == WindowPreset::Shell)
        .map(|window| combined_window_id("tab-1", &window.id))
        .collect::<Vec<_>>();

    assert_eq!(shell_ids.len(), 2);
    assert_eq!(runtime.runtimes.len(), 2);
    let physical = shell_ids
        .iter()
        .map(|id| owner_runtime_probe(&runtime, id).pty)
        .collect::<Vec<_>>();
    assert!(
        !Arc::ptr_eq(&physical[0], &physical[1]),
        "each Shell has its own physical owner runtime"
    );
    for shell_id in shell_ids {
        runtime.close_window_events(&shell_id);
    }
    drain_queued_blocking_tasks(&tasks);
    assert!(
        physical.iter().all(|pty| pty.try_wait().unwrap().is_some()),
        "both actual Shell children are reaped"
    );
}

// SPEC-2359 Workspace → Work → Session: a Work row (keyed by the gwt session
// id / launch) is enriched with its Session history (agent-tool conversation
// UUIDs) read from the persisted Session, with the latest marked active.
#[test]
fn workspace_work_agent_view_attaches_session_history() {
    let mut session = gwt_agent::Session::new("/tmp/wt", "feature/x", gwt_agent::AgentId::Codex);
    session.id = "work-1".to_string();
    session.agent_session_id = Some("conv-2".to_string());
    session.session_history = vec![
        gwt_agent::AgentSessionHistoryEntry {
            agent_session_id: "conv-1".to_string(),
            started_at: gwt_core::timestamp::UtcTimestamp::now(),
        },
        gwt_agent::AgentSessionHistoryEntry {
            agent_session_id: "conv-2".to_string(),
            started_at: gwt_core::timestamp::UtcTimestamp::now(),
        },
    ];
    let sessions = vec![session];
    let index = super::super::work_session_index(&sessions);

    let agent_ref = gwt_core::workspace_projection::WorkAgentRef {
        session_id: "work-1".to_string(),
        agent_id: Some("codex".to_string()),
        display_name: Some("Codex".to_string()),
        updated_at: gwt_core::timestamp::UtcTimestamp::now(),
        attached_by: None,
    };
    let view = super::super::workspace_work_agent_view_from_ref(
        &agent_ref,
        &index,
        scanned_without_branches(),
    );

    let ids: Vec<&str> = view
        .sessions
        .iter()
        .map(|session| session.agent_session_id.as_str())
        .collect();
    assert_eq!(ids, vec!["conv-1", "conv-2"]);
    assert!(!view.sessions[0].is_active);
    assert!(view.sessions[1].is_active, "latest conversation is active");

    // A Work with no persisted Session yields an empty Session list, not a panic.
    let empty_index = super::super::work_session_index(&[]);
    let empty_view = super::super::workspace_work_agent_view_from_ref(
        &agent_ref,
        &empty_index,
        scanned_without_branches(),
    );
    assert!(empty_view.sessions.is_empty());
}

#[test]
fn work_agent_views_carry_the_color_of_their_tool() {
    let color = |agent_id: Option<&str>, display_name: &str| {
        super::super::workspace_work_agent_view_from_ref(
            &gwt_core::workspace_projection::WorkAgentRef {
                session_id: "work-1".to_string(),
                agent_id: agent_id.map(str::to_string),
                display_name: Some(display_name.to_string()),
                updated_at: gwt_core::timestamp::UtcTimestamp::now(),
                attached_by: None,
            },
            &super::super::work_session_index(&[]),
            scanned_without_branches(),
        )
        .agent_color
    };
    for agent in [
        gwt_agent::AgentId::Antigravity,
        gwt_agent::AgentId::MuseCode,
        gwt_agent::AgentId::Codex,
    ] {
        // The name can say anything; it decides nothing.
        assert_eq!(
            color(Some(agent.command()), "My claude helper"),
            Some(agent.default_color())
        );
    }
    assert_eq!(color(None, "Claude Code"), None);
}

#[test]
fn start_work_launch_uses_repo_global_work_items_and_worktree_local_event() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let project_root = temp.path().join("workspace-home");
    let (bare, _develop_worktree) = init_managed_workspace_with_develop_worktree(&project_root);
    let worktree = project_root.join("work").join("issue-3412");
    std::fs::create_dir_all(worktree.parent().expect("worktree parent")).expect("worktree parent");
    run_git(
        &bare,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "work/issue-3412",
            worktree.to_str().expect("worktree path"),
            "develop",
        ],
    );
    let mut session = sample_active_agent_session("tab-1", "window-3412");
    session.session_id = "session-launch-3412".to_string();
    session.branch_name = "work/issue-3412".to_string();
    session.worktree_path = worktree.clone();
    session.agent_project_root = project_root.display().to_string();

    save_start_work_workspace_projection(
        &project_root,
        &session,
        "develop",
        Some(3412),
        None,
        None,
        Some(&std::collections::HashSet::from([session
            .session_id
            .clone()])),
    )
    .expect("Start Work launch publication");

    let current = gwt_core::workspace_projection::load_workspace_projection(&project_root)
        .expect("load current")
        .expect("current projection");
    let agent = current
        .latest_agent_for_session(&session.session_id)
        .expect("launch agent");
    assert!(agent.is_assigned());
    let work_id = agent.workspace_id.as_deref().expect("assigned Work id");
    let work_items = gwt_core::workspace_projection::load_workspace_work_items(&project_root)
        .expect("load WorkItems")
        .expect("WorkItems");
    let work = work_items
        .work_items
        .iter()
        .find(|item| item.id == work_id)
        .expect("materialized Work");
    assert_eq!(work.owner.as_deref(), Some("Issue #3412"));
    assert!(work
        .agents
        .iter()
        .any(|agent| agent.session_id == session.session_id));
    let launch_events = load_tracked_work_events(&worktree);
    assert_eq!(
        launch_events
            .iter()
            .filter(|event| {
                event.work_item_id == work_id
                    && event.agent_session_id.as_deref() == Some(session.session_id.as_str())
                    && event.kind == gwt_core::workspace_projection::WorkEventKind::Start
            })
            .count(),
        1,
        "launch must persist exactly one matching Start event",
    );
    assert_eq!(
        materialized_project_state_sots("works.json"),
        vec![gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(&project_root)],
        "launch must not create a topology-dependent worktree WorkItems SOT"
    );
    assert_eq!(
        materialized_project_state_sots("current.json"),
        vec![gwt_core::paths::gwt_workspace_projection_path_for_repo_path(&project_root)],
        "launch must not create a topology-dependent worktree Project State SOT"
    );

    let tab = sample_project_tab(
        "tab-1",
        "Workspace Home",
        project_root.clone(),
        ProjectKind::Git,
        &[],
    );
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    runtime
        .active_agent_sessions
        .insert(session.window_id.clone(), session.clone());
    let view = runtime
        .build_active_work_projection_for_tab_for_test("tab-1", &runtime.tabs[0])
        .expect("repo-global active Work view");
    let live_rows = view
        .active_works
        .iter()
        .filter(|work| work.id == work_id)
        .collect::<Vec<_>>();
    assert_eq!(
        live_rows.len(),
        1,
        "the live Work must surface exactly once"
    );
    assert_eq!(live_rows[0].lifecycle_state, "active");
    assert_eq!(live_rows[0].active_agents, 1);
    gwt::project_runtime::workspace::paused_work_record_task(
        &project_root,
        &session,
        gwt_core::timestamp::UtcTimestamp::now(),
    )
    .expect("canonical stopped Work task")();
    gwt_core::workspace_projection::mark_workspace_agent_stopped(
        &project_root,
        &session.session_id,
        Some(&session.window_id),
    )
    .expect("canonical stopped Work projection");
    runtime.active_agent_sessions.remove(&session.window_id);
    let stopped_items = gwt_core::workspace_projection::load_workspace_work_items(&project_root)
        .expect("load stopped repo-global WorkItems")
        .expect("stopped repo-global WorkItems");
    let stopped = stopped_items
        .work_items
        .iter()
        .find(|item| item.id == work_id)
        .expect("stopped canonical Work");
    assert!(
        stopped
            .events
            .iter()
            .any(|event| event.kind == gwt_core::workspace_projection::WorkEventKind::Pause),
        "stop must append Pause to the same Session-bound Work"
    );
    assert_eq!(
        materialized_project_state_sots("works.json"),
        vec![gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(&project_root)],
        "stop must not create a worktree-specific WorkItems SOT"
    );
    let mut saved = gwt_core::workspace_projection::load_workspace_projection(&project_root)
        .expect("load stopped current projection")
        .expect("stopped current projection");
    saved.git_details = None;
    gwt_core::workspace_projection::save_workspace_projection(&project_root, &saved)
        .expect("clear current execution-container hint");
    let stopped_view = runtime
        .build_active_work_projection_for_tab_for_test("tab-1", &runtime.tabs[0])
        .expect("stopped repo-global Work view");
    let paused_rows = stopped_view
        .active_works
        .iter()
        .filter(|work| work.id == work_id)
        .collect::<Vec<_>>();
    assert_eq!(
        paused_rows.len(),
        1,
        "repo-global WorkItems must keep one Paused Work visible"
    );
    assert_eq!(paused_rows[0].lifecycle_state, "paused");
    assert_eq!(paused_rows[0].active_agents, 0);
}

// #3065: the Workspace Resume context must come from the resumed branch's
// own Work item — never from the repo-shared current projection, whose
// identity may belong to a different Work.
#[test]
fn workspace_resume_context_prefers_work_item_over_shared_projection() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let project_state_root = temp.path().join("workspace-home");
    let worktree = temp.path().join("workspace-home/work/foo");
    std::fs::create_dir_all(&worktree).expect("worktree dir");

    // Shared current projection carries a foreign work's identity.
    let mut shared = gwt_core::workspace_projection::WorkspaceProjection::default_for_project(
        &project_state_root,
    );
    shared.title = "gwt-manage-pr".to_string();
    shared.owner = Some("SPEC-2359".to_string());
    shared.next_action = Some("foreign next action".to_string());
    gwt_core::workspace_projection::save_workspace_projection(&project_state_root, &shared)
        .expect("save shared projection");

    // The resumed branch has its own Work item with its own identity.
    let now = gwt_core::timestamp::UtcTimestamp::now();
    let work_id = gwt_core::workspace_projection::canonical_work_id(
        &project_state_root,
        Some("work/foo"),
        Some(&worktree),
    )
    .expect("canonical id");
    let mut event = gwt_core::workspace_projection::WorkEvent::new(
        gwt_core::workspace_projection::WorkEventKind::Start,
        work_id,
        now,
    );
    event.title = Some("fix foo".to_string());
    event.owner = Some("Issue #42".to_string());
    event.next_action = Some("own next action".to_string());
    event.execution_container = Some(
        gwt_core::workspace_projection::WorkspaceExecutionContainerRef {
            branch: Some("work/foo".to_string()),
            worktree_path: Some(worktree.clone()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        },
    );
    record_legacy_workspace_work_event_for_test(&project_state_root, event)
        .expect("record work event");

    let context = super::super::workspace_resume_context_for_work_item(
        &project_state_root,
        Some("work/foo"),
        &worktree,
    );
    assert_eq!(context.title.as_deref(), Some("fix foo"));
    assert_eq!(context.owner.as_deref(), Some("Issue #42"));
    assert_eq!(context.next_action.as_deref(), Some("own next action"));

    // Issue #9839: what the finished Work waited for does not open the next one.
    let work_id = gwt_core::workspace_projection::canonical_work_id(
        &project_state_root,
        Some("work/foo"),
        Some(&worktree),
    )
    .expect("canonical id");
    let mut waiting = gwt_core::workspace_projection::WorkEvent::new(
        gwt_core::workspace_projection::WorkEventKind::Update,
        work_id.clone(),
        now + time::Duration::seconds(1),
    );
    waiting.summary = Some("The check waits for its turn".to_string());
    waiting.next_action = Some("Wait for the check".to_string());
    let said = |event| {
        record_legacy_workspace_work_event_for_test(&project_state_root, event)
            .expect("record work event");
        let context = super::super::workspace_resume_context_for_work_item(
            &project_state_root,
            Some("work/foo"),
            &worktree,
        );
        (context.summary, context.next_action)
    };
    assert_eq!(
        said(waiting),
        (
            Some("The check waits for its turn".to_string()),
            Some("Wait for the check".to_string())
        )
    );
    let done = gwt_core::workspace_projection::WorkEvent::new(
        gwt_core::workspace_projection::WorkEventKind::Done,
        work_id,
        now + time::Duration::seconds(2),
    );
    assert_eq!(said(done), (None, None));

    // Unknown container: neutral context — never the shared identity.
    let fallback = super::super::workspace_resume_context_for_work_item(
        &project_state_root,
        Some("work/unknown"),
        &project_state_root.join("work/unknown"),
    );
    assert_eq!(fallback.owner, None, "shared owner must not leak");
    assert_eq!(fallback.title, None, "shared title must not leak");
    assert_eq!(fallback.next_action, None);
}

// #3065: launch saves retain only live agent sessions in the shared
// projection so dead entries stop accumulating ("765 active agents").
#[test]
fn save_workspace_launch_projection_retains_only_live_agents() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).expect("repo dir");
    let mut session = sample_active_agent_session("tab-1", "win-1");
    session.worktree_path = repo.clone();

    let work_id = gwt_core::workspace_projection::canonical_work_id(
        &repo,
        Some(&session.branch_name),
        Some(&session.worktree_path),
    )
    .expect("canonical id");
    let mut shared =
        gwt_core::workspace_projection::WorkspaceProjection::default_for_project(&repo);
    shared.id = work_id.clone();
    shared
        .agents
        .push(workspace_agent_summary_for_test("dead-1", Some(&work_id)));
    gwt_core::workspace_projection::save_workspace_projection(&repo, &shared)
        .expect("save shared projection");

    let live: std::collections::HashSet<String> =
        std::iter::once(session.session_id.clone()).collect();
    let context = WorkspaceResumeContext {
        title: None,
        owner: None,
        summary: None,
        next_action: None,
    };
    save_workspace_launch_projection(
        &repo,
        &session,
        Some("develop"),
        None,
        None,
        Some(&context),
        WorkspaceLaunchProjectionKind::StartWork,
        Some(&live),
    )
    .expect("save launch projection");

    let stored = gwt_core::workspace_projection::load_workspace_projection(&repo)
        .expect("load")
        .expect("projection exists");
    assert!(
        stored
            .agents
            .iter()
            .all(|agent| agent.session_id != "dead-1"),
        "dead agent session is dropped"
    );
    assert!(
        stored
            .agents
            .iter()
            .any(|agent| agent.session_id == session.session_id),
        "launching session is kept"
    );
    assert_eq!(stored.status_text, "Codex is running");
}

// SPEC-2359 US-80 (FR-427/FR-429): a Start-Work Shell registers as a
// first-class Work and is not pruned when an agent later launches on another
// branch.
#[test]
fn save_shell_work_projection_registers_shell_and_survives_agent_launch() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).expect("repo dir");

    let existing = sample_active_agent_session("another-owner", "other-agent");
    save_assigned_workspace_projection_for_test(&repo, &existing).expect("existing agent");

    // シナリオ1: registering a Start-Work Shell makes it a Work in the projection.
    gwt::project_runtime::workspace::save_shell_work_projection(
        &repo,
        "tab-1:shell-3",
        Some(repo.join("wt-shell")),
        Some("work/shell-x".to_string()),
    )
    .expect("register shell work");

    let stored = gwt_core::workspace_projection::load_workspace_projection(&repo)
        .expect("load")
        .expect("projection exists");
    assert!(
        stored
            .agents
            .iter()
            .any(|a| a.session_id == existing.session_id),
        "a Shell registration must preserve an agent belonging to another owner"
    );
    let shell = stored
        .agents
        .iter()
        .find(|agent| agent.is_shell_work())
        .expect("shell work present");
    assert_eq!(shell.session_id, "tab-1:shell-3");
    assert_eq!(shell.display_name, "Shell");
    assert_eq!(shell.branch.as_deref(), Some("work/shell-x"));

    // シナリオ3 / FR-429: launching an agent on a different branch keeps the
    // running Shell Work.
    let session = sample_active_agent_session("tab-2", "win-2");
    save_assigned_workspace_projection_for_test(&repo, &session).expect("agent launch save");

    let after = gwt_core::workspace_projection::load_workspace_projection(&repo)
        .expect("load")
        .expect("projection exists");
    assert!(
        after
            .agents
            .iter()
            .any(|agent| agent.is_shell_work() && agent.session_id == "tab-1:shell-3"),
        "agent launch on another branch must keep the Shell Work"
    );
    assert!(
        after
            .agents
            .iter()
            .any(|agent| !agent.is_shell_work() && agent.session_id == session.session_id),
        "the launched agent is present"
    );
}

// SPEC-2359 US-80 (FR-429): the Active Work broadcast rebuild prunes dead
// agents but must keep Shell Works (no agent session), otherwise a
// just-registered shell would vanish from the broadcast.
#[test]
fn retain_live_workspace_agents_keeps_shell_work_with_no_live_sessions() {
    let repo = std::path::Path::new("/repo");
    let now = gwt_core::timestamp::UtcTimestamp::now();
    let mut projection =
        gwt_core::workspace_projection::WorkspaceProjection::default_for_project(repo);
    projection.agents.push(
        gwt_core::workspace_projection::WorkspaceAgentSummary::shell_work(
            "tab-1:shell-3",
            Some(repo.join("wt-x")),
            Some("work/x".to_string()),
            gwt_core::workspace_projection::WorkspaceStatusCategory::Active,
            now,
        ),
    );
    projection
        .agents
        .push(workspace_agent_summary_for_test("dead-agent", None));

    super::super::retain_live_workspace_agents(&mut projection, &[], now);

    assert!(
        projection.agents.iter().any(|agent| agent.is_shell_work()),
        "shell work survives the broadcast retain with no live sessions"
    );
    assert!(
        !projection
            .agents
            .iter()
            .any(|agent| agent.session_id == "dead-agent"),
        "dead agent is pruned"
    );
    assert!(
        projection.has_current_agents(),
        "a lone shell keeps the projection out of the idle reset"
    );
}

// SPEC-2359 US-80 (FR-430, シナリオ1/2): a Shell Work summary surfaces as a
// Work row in the Active Work projection view, and an agent on the same branch
// groups into the same Work.
#[test]
fn active_work_view_surfaces_shell_work_and_groups_with_same_branch_agent() {
    let repo = std::path::Path::new("/repo");
    let now = gwt_core::timestamp::UtcTimestamp::now();
    let mut projection =
        gwt_core::workspace_projection::WorkspaceProjection::default_for_project(repo);
    projection.agents.push(
        gwt_core::workspace_projection::WorkspaceAgentSummary::shell_work(
            "tab-1:shell-3",
            Some(repo.join("wt-x")),
            Some("work/x".to_string()),
            gwt_core::workspace_projection::WorkspaceStatusCategory::Active,
            now,
        ),
    );

    let view = super::super::active_work_projection_from_saved(projection.clone());
    assert_eq!(
        view.active_agents, 1,
        "the shell work surfaces as one active work row"
    );

    // Same-branch agent groups into one Work (FR-430 / シナリオ2).
    let mut agent = workspace_agent_summary_for_test("agent-1", None);
    agent.branch = Some("work/x".to_string());
    agent.worktree_path = Some(repo.join("wt-x"));
    projection.agents.push(agent);
    let grouped = super::super::active_work_projection_from_saved(projection);
    assert_eq!(
        grouped.active_agents, 2,
        "shell + agent on the same branch both appear as active rows"
    );
}

#[test]
fn image_paste_prepare_uses_drop_files_relative_path_reference() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let payload = base64::engine::general_purpose::STANDARD.encode(b"image-bytes");
    let agent_root = temp.path().display().to_string();

    let prepared = super::super::prepare_image_paste_file(
        temp.path(),
        &agent_root,
        &payload,
        "image/png",
        Some("../Screen Shot.png"),
        "20260507-160000",
    )
    .expect("prepare image paste");
    let expected_path = temp
        .path()
        .join(".gwt")
        .join("drop-files")
        .join("20260507-160000-screen-shot.png");

    assert_eq!(prepared.bytes.as_deref(), Some(&b"image-bytes"[..]));
    assert_eq!(prepared.storage_path, expected_path);
    assert_eq!(
        prepared.agent_path,
        ".gwt/drop-files/20260507-160000-screen-shot.png"
    );
    assert_eq!(
        prepared.prompt_text,
        "Image file: .gwt/drop-files/20260507-160000-screen-shot.png"
    );
}

#[test]
fn image_paste_prepare_uses_docker_project_root_reference() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let payload = base64::engine::general_purpose::STANDARD.encode(b"jpeg-bytes");

    let prepared = super::super::prepare_image_paste_file(
        temp.path(),
        "/workspace/project",
        &payload,
        "image/jpeg",
        Some("Clipboard Image"),
        "20260507-160001",
    )
    .expect("prepare docker image paste");

    assert_eq!(
        prepared.storage_path,
        temp.path()
            .join(".gwt")
            .join("drop-files")
            .join("20260507-160001-clipboard-image.jpg")
    );
    assert_eq!(
        prepared.agent_path,
        ".gwt/drop-files/20260507-160001-clipboard-image.jpg"
    );
    assert_eq!(
        prepared.prompt_text,
        "Image file: .gwt/drop-files/20260507-160001-clipboard-image.jpg"
    );
}

#[test]
fn image_paste_prepare_rejects_unsupported_mime_and_empty_payload() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let payload = base64::engine::general_purpose::STANDARD.encode(b"gif-bytes");

    let unsupported = super::super::prepare_image_paste_file(
        temp.path(),
        "/workspace/project",
        &payload,
        "image/gif",
        Some("unsupported.gif"),
        "20260507-160002",
    );
    assert!(matches!(
        unsupported,
        Err(super::super::ImagePasteError::UnsupportedMimeType(mime)) if mime == "image/gif"
    ));

    let empty = super::super::prepare_image_paste_file(
        temp.path(),
        "/workspace/project",
        "",
        "image/png",
        None,
        "20260507-160003",
    );
    assert!(matches!(
        empty,
        Err(super::super::ImagePasteError::EmptyPayload)
    ));
}

#[test]
fn image_paste_legacy_valid_body_also_refuses_before_staging() {
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let (mut runtime, probe, window_id) = owner_browser_input_fixture(temp.path());
    let event = serde_json::from_value(serde_json::json!({"kind":"paste_image","id":window_id,
        "data_base64":base64::engine::general_purpose::STANDARD.encode(b"webp-bytes"), "mime_type":"image/webp"})).unwrap();
    let before = probe.pty.ordinary_input_revision();
    assert_attachment_phase(
        &runtime.handle_frontend_event("client-1".into(), event),
        AttachmentProgressPhase::Failed,
    );
    assert_eq!(probe.pty.ordinary_input_revision(), before);
    assert!(!probe
        .session
        .as_ref()
        .unwrap()
        .worktree_path
        .join(".gwt/drop-files")
        .exists());
}

#[test]
fn uploaded_image_paste_event_saves_file_under_drop_files() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let (mut runtime, probe, window_id) = owner_browser_input_fixture(temp.path());
    let worktree = probe.session.as_ref().unwrap().worktree_path.clone();
    let uploaded_path = temp.path().join("image-upload.tmp");
    fs::write(&uploaded_path, b"png-upload").expect("write uploaded image");
    runtime
        .attachment_uploads
        .insert(
            "image-upload-1".to_string(),
            UploadedAttachment {
                path: uploaded_path.clone(),
                filename: "Screenshot.png".to_string(),
                mime_type: Some("image/png".to_string()),
                size: 10,
            },
        )
        .expect("register image upload");

    let event: FrontendEvent = qualified_attachment_event(
        &runtime,
        &window_id,
        serde_json::json!({
            "kind": "paste_image_uploaded",
            "id": window_id,
            "upload_id": "image-upload-1",
            "mime_type": "image/png",
            "filename": "Screenshot.png",
            "size": 10
        }),
    );

    let input_before = probe.pty.ordinary_input_revision().unwrap();
    let events = runtime.handle_frontend_event("client-1".to_string(), event);

    assert_attachment_phase(&events, AttachmentProgressPhase::Queued);
    assert_attachment_phase(
        &drain_attachment_work(&mut runtime),
        AttachmentProgressPhase::Attached,
    );
    assert!(
        probe.pty.ordinary_input_revision().unwrap() == input_before + 1,
        "the actual owner committed the attachment prompt"
    );
    let drop_dir = worktree.join(".gwt").join("drop-files");
    let files = fs::read_dir(&drop_dir)
        .expect("read drop dir")
        .collect::<Result<Vec<_>, _>>()
        .expect("collect drop files");
    assert_eq!(files.len(), 1, "expected one saved uploaded image");
    assert_eq!(
        fs::read(files[0].path()).expect("read saved image"),
        b"png-upload"
    );
    assert!(
        !uploaded_path.exists(),
        "uploaded temp image should be removed"
    );
    assert!(
        !worktree.join(".gwt").join("paste-images").exists(),
        "uploaded image paste must not create legacy paste-images"
    );
}

#[test]
fn image_paste_event_ignores_non_agent_terminal_window() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let worktree = temp.path().join("repo");
    fs::create_dir_all(&worktree).expect("create worktree");
    let tab_id = "tab-1";
    let raw_window_id = "shell-1";
    let window_id = combined_window_id(tab_id, raw_window_id);
    let tab = sample_project_tab_with_window_at(
        tab_id,
        raw_window_id,
        worktree.clone(),
        WindowPreset::Shell,
        WindowProcessStatus::Running,
    );
    let (mut runtime, _events) = sample_runtime_with_events(temp.path(), vec![tab], Some(tab_id));
    let payload = base64::engine::general_purpose::STANDARD.encode(b"png-bytes");
    let event: FrontendEvent = serde_json::from_value(serde_json::json!({
        "kind": "paste_image",
        "id": window_id,
        "data_base64": payload,
        "mime_type": "image/png",
        "filename": "capture.png"
    }))
    .expect("deserialize paste image event");

    let events = runtime.handle_frontend_event("client-1".to_string(), event);

    assert_attachment_phase(&events, AttachmentProgressPhase::Failed);
    assert!(
        !worktree.join(".gwt").join("drop-files").exists(),
        "non-agent terminal paste must not create image files"
    );
}

#[test]
fn clipboard_upload_failure_records_cause_and_target_without_stopping_agent() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let worktree = temp.path().join("repo");
    fs::create_dir_all(&worktree).unwrap();
    let window_id = combined_window_id("tab-1", "pm");
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "pm",
        worktree.clone(),
        WindowPreset::Agent,
        WindowProcessStatus::Running,
    );
    let (mut runtime, _) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let message =
        "Could not upload pasted image. HTTP 500: failed to create upload directory: access denied";
    let event = serde_json::from_value(serde_json::json!({
        "kind": "attachment_upload_failed", "id": window_id,
        "operation_id": "paste-failure", "message": message,
    }))
    .expect("deserialize clipboard failure");
    assert!(runtime
        .handle_frontend_event("client-1".into(), event)
        .is_empty());
    let errors = gwt_core::error_ledger::list_since(None).unwrap();
    let error = errors
        .iter()
        .find(|error| error.message == message)
        .expect("clipboard cause in errors.list");
    assert_eq!(
        serde_json::to_value(error.kind).unwrap(),
        "attachment_failure"
    );
    assert_eq!(error.target.window_id.as_deref(), Some(window_id.as_str()));
    assert_eq!(
        error.target.project_root.as_deref(),
        Some(worktree.to_string_lossy().as_ref())
    );
    assert_eq!(
        error.context.get("operation_id").map(String::as_str),
        Some("paste-failure")
    );
    assert_eq!(
        runtime.tab("tab-1").unwrap().workspace.persisted().windows[0].status,
        WindowProcessStatus::Running
    );
}

#[test]
fn file_attachment_prepare_copies_host_native_path_under_drop_files() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let worktree = temp.path().join("repo");
    fs::create_dir_all(&worktree).expect("create worktree");
    let source = temp.path().join("report.pdf");
    fs::write(&source, b"host-pdf").expect("write source file");

    let prepared = super::super::prepare_file_attachment(
        &worktree,
        &worktree.display().to_string(),
        gwt_agent::LaunchRuntimeTarget::Host,
        &gwt::FileAttachment::NativePath {
            path: source.display().to_string(),
        },
        "20260524-attach",
        ContentLimits::default(),
        &AttachmentUploadStore::in_system_temp(),
    )
    .expect("prepare host native path attachment");

    let expected_path = worktree
        .join(".gwt")
        .join("drop-files")
        .join("20260524-attach-report.pdf");
    assert_eq!(prepared.bytes, None);
    assert_eq!(prepared.source_path.as_deref(), Some(source.as_path()));
    assert_eq!(
        prepared.storage_path.as_deref(),
        Some(expected_path.as_path())
    );
    assert_eq!(
        prepared.agent_path,
        ".gwt/drop-files/20260524-attach-report.pdf"
    );
    assert_eq!(
        super::super::format_file_attachment_prompt(&[prepared.agent_path]),
        "File: \".gwt/drop-files/20260524-attach-report.pdf\""
    );
}

#[test]
fn file_attachment_prepare_copies_inline_file_under_worktree() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let worktree = temp.path().join("repo");
    fs::create_dir_all(&worktree).expect("create worktree");
    let payload = base64::engine::general_purpose::STANDARD.encode(b"notes-bytes");

    let prepared = super::super::prepare_file_attachment(
        &worktree,
        &worktree.display().to_string(),
        gwt_agent::LaunchRuntimeTarget::Host,
        &gwt::FileAttachment::Inline {
            filename: "../Notes 2026.txt".to_string(),
            mime_type: Some("application/octet-stream".to_string()),
            size: 11,
            data_base64: payload,
        },
        "20260524-inline",
        ContentLimits::default(),
        &AttachmentUploadStore::in_system_temp(),
    )
    .expect("prepare inline file attachment");

    let expected_path = worktree
        .join(".gwt")
        .join("drop-files")
        .join("20260524-inline-notes-2026.txt");
    assert_eq!(prepared.bytes.as_deref(), Some(&b"notes-bytes"[..]));
    assert_eq!(
        prepared.storage_path.as_deref(),
        Some(expected_path.as_path())
    );
    assert_eq!(
        prepared.agent_path,
        ".gwt/drop-files/20260524-inline-notes-2026.txt"
    );
}

#[test]
fn file_attachment_prepare_preserves_japanese_unicode_basename() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let worktree = temp.path().join("repo");
    fs::create_dir_all(&worktree).expect("create worktree");
    let payload = base64::engine::general_purpose::STANDARD.encode(b"unicode-notes");

    let prepared = super::super::prepare_file_attachment(
        &worktree,
        &worktree.display().to_string(),
        gwt_agent::LaunchRuntimeTarget::Host,
        &gwt::FileAttachment::Inline {
            filename: "../資料 日本語.txt".to_string(),
            mime_type: Some("text/plain".to_string()),
            size: 13,
            data_base64: payload,
        },
        "20260604-inline",
        ContentLimits::default(),
        &AttachmentUploadStore::in_system_temp(),
    )
    .expect("prepare unicode filename attachment");

    assert_eq!(
        prepared.storage_path.as_deref(),
        Some(
            worktree
                .join(".gwt")
                .join("drop-files")
                .join("20260604-inline-資料-日本語.txt")
                .as_path()
        )
    );
    assert_eq!(
        prepared.agent_path,
        ".gwt/drop-files/20260604-inline-資料-日本語.txt"
    );
    assert_eq!(
        super::super::format_file_attachment_prompt(&[prepared.agent_path]),
        "File: \".gwt/drop-files/20260604-inline-資料-日本語.txt\""
    );
}

#[test]
fn file_attachment_prepare_copies_native_file_for_docker_agent_path() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let worktree = temp.path().join("repo");
    fs::create_dir_all(&worktree).expect("create worktree");
    let source = temp.path().join("Data Set.bin");
    fs::write(&source, b"docker-bytes").expect("write source file");

    let prepared = super::super::prepare_file_attachment(
        &worktree,
        "/workspace/project",
        gwt_agent::LaunchRuntimeTarget::Docker,
        &gwt::FileAttachment::NativePath {
            path: source.display().to_string(),
        },
        "20260524-docker",
        ContentLimits::default(),
        &AttachmentUploadStore::in_system_temp(),
    )
    .expect("prepare docker native file attachment");

    assert_eq!(prepared.bytes, None);
    assert_eq!(prepared.source_path.as_deref(), Some(source.as_path()));
    assert_eq!(
        prepared.storage_path.as_deref(),
        Some(
            worktree
                .join(".gwt")
                .join("drop-files")
                .join("20260524-docker-data-set.bin")
                .as_path()
        )
    );
    assert_eq!(
        prepared.agent_path,
        ".gwt/drop-files/20260524-docker-data-set.bin"
    );
}

#[test]
fn file_attachment_prepare_rejects_invalid_items() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let worktree = temp.path().join("repo");
    fs::create_dir_all(&worktree).expect("create worktree");
    let payload = base64::engine::general_purpose::STANDARD.encode(b"too-large");
    let limits = ContentLimits {
        text_max_bytes: 16,
        binary_chunk_max_bytes: 3,
    };

    let too_large = super::super::prepare_file_attachment(
        &worktree,
        "/workspace/project",
        gwt_agent::LaunchRuntimeTarget::Host,
        &gwt::FileAttachment::Inline {
            filename: "large.dat".to_string(),
            mime_type: None,
            size: 9,
            data_base64: payload,
        },
        "20260524-large",
        limits,
        &AttachmentUploadStore::in_system_temp(),
    );
    assert!(matches!(
        too_large,
        Err(super::super::FileAttachmentError::TooLarge { size: 9, limit: 3 })
    ));

    let directory = super::super::prepare_file_attachment(
        &worktree,
        "/workspace/project",
        gwt_agent::LaunchRuntimeTarget::Host,
        &gwt::FileAttachment::NativePath {
            path: temp.path().display().to_string(),
        },
        "20260524-dir",
        ContentLimits::default(),
        &AttachmentUploadStore::in_system_temp(),
    );
    assert!(matches!(
        directory,
        Err(super::super::FileAttachmentError::NotAFile(path)) if path == temp.path().display().to_string()
    ));
}

#[test]
fn file_attachment_prompt_formats_single_and_multiple_paths_without_newlines() {
    let single = super::super::format_file_attachment_prompt(&["/tmp/a\"b\nc.txt".to_string()]);
    assert_eq!(single, "File: \"/tmp/a\\\"b\\nc.txt\"");
    assert!(
        !single.contains('\n'),
        "single-file prompt must never inject a newline"
    );

    let multiple = super::super::format_file_attachment_prompt(&[
        "/tmp/a.txt".to_string(),
        "C:\\tmp\\b\r.txt".to_string(),
    ]);
    assert_eq!(
        multiple,
        "Files: [\"/tmp/a.txt\", \"C:\\\\tmp\\\\b\\r.txt\"]"
    );
    assert!(
        !multiple.contains('\r') && !multiple.contains('\n'),
        "multi-file prompt must stay on one terminal input line"
    );
}

#[test]
fn file_attachment_event_saves_inline_file_under_worktree() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let (mut runtime, probe, window_id) = owner_browser_input_fixture(temp.path());
    let worktree = probe.session.as_ref().unwrap().worktree_path.clone();

    let payload = base64::engine::general_purpose::STANDARD.encode(b"text-bytes");
    let event: FrontendEvent = qualified_attachment_event(
        &runtime,
        &window_id,
        serde_json::json!({
            "kind": "attach_files",
            "id": window_id,
            "files": [
                {
                    "source": "inline",
                    "filename": "notes.txt",
                    "mime_type": "text/plain",
                    "size": 10,
                    "data_base64": payload
                }
            ]
        }),
    );

    let input_before = probe.pty.ordinary_input_revision().unwrap();
    let events = runtime.handle_frontend_event("client-1".to_string(), event);

    assert_attachment_phase(&events, AttachmentProgressPhase::Queued);
    assert_attachment_phase(
        &drain_attachment_work(&mut runtime),
        AttachmentProgressPhase::Attached,
    );
    assert!(
        probe.pty.ordinary_input_revision().unwrap() == input_before + 1,
        "the actual owner committed the attachment prompt"
    );
    let drop_dir = worktree.join(".gwt").join("drop-files");
    let files = fs::read_dir(&drop_dir)
        .expect("read drop dir")
        .collect::<Result<Vec<_>, _>>()
        .expect("collect drop files");
    assert_eq!(files.len(), 1, "expected one saved dropped file");
    assert_eq!(
        fs::read(files[0].path()).expect("read saved file"),
        b"text-bytes"
    );
}

#[test]
fn file_attachment_event_saves_native_path_under_drop_files() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let (mut runtime, probe, window_id) = owner_browser_input_fixture(temp.path());
    let worktree = probe.session.as_ref().unwrap().worktree_path.clone();
    let source = temp.path().join("large-host-file.bin");
    fs::write(&source, b"native-bytes").expect("write native source");

    let event: FrontendEvent = qualified_attachment_event(
        &runtime,
        &window_id,
        serde_json::json!({
            "kind": "attach_files",
            "id": window_id,
            "files": [
                {
                    "source": "native_path",
                    "path": source.display().to_string()
                }
            ]
        }),
    );

    let input_before = probe.pty.ordinary_input_revision().unwrap();
    let events = runtime.handle_frontend_event("client-1".to_string(), event);

    assert_attachment_phase(&events, AttachmentProgressPhase::Queued);
    assert_attachment_phase(
        &drain_attachment_work(&mut runtime),
        AttachmentProgressPhase::Attached,
    );
    assert!(
        probe.pty.ordinary_input_revision().unwrap() == input_before + 1,
        "the actual owner committed the attachment prompt"
    );
    let drop_dir = worktree.join(".gwt").join("drop-files");
    let files = fs::read_dir(&drop_dir)
        .expect("read drop dir")
        .collect::<Result<Vec<_>, _>>()
        .expect("collect drop files");
    assert_eq!(files.len(), 1, "expected one saved native file");
    assert_eq!(
        fs::read(files[0].path()).expect("read saved file"),
        b"native-bytes"
    );
    assert!(
        files[0]
            .file_name()
            .to_string_lossy()
            .ends_with("large-host-file.bin"),
        "saved native file should keep sanitized source basename"
    );
}

#[test]
fn file_attachment_event_saves_uploaded_file_under_drop_files() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let (mut runtime, probe, window_id) = owner_browser_input_fixture(temp.path());
    let worktree = probe.session.as_ref().unwrap().worktree_path.clone();
    let uploaded_path = temp.path().join("upload.tmp");
    fs::write(&uploaded_path, b"uploaded-bytes").expect("write uploaded temp");
    runtime
        .attachment_uploads
        .insert(
            "upload-1".to_string(),
            UploadedAttachment {
                path: uploaded_path.clone(),
                filename: "Browser Large.bin".to_string(),
                mime_type: Some("application/octet-stream".to_string()),
                size: 14,
            },
        )
        .expect("register upload");

    let event: FrontendEvent = qualified_attachment_event(
        &runtime,
        &window_id,
        serde_json::json!({
            "kind": "attach_files",
            "id": window_id,
            "files": [
                {
                    "source": "uploaded",
                    "upload_id": "upload-1",
                    "filename": "Browser Large.bin",
                    "mime_type": "application/octet-stream",
                    "size": 14
                }
            ]
        }),
    );

    let input_before = probe.pty.ordinary_input_revision().unwrap();
    let events = runtime.handle_frontend_event("client-1".to_string(), event);

    assert_attachment_phase(&events, AttachmentProgressPhase::Queued);
    assert_attachment_phase(
        &drain_attachment_work(&mut runtime),
        AttachmentProgressPhase::Attached,
    );
    assert!(
        probe.pty.ordinary_input_revision().unwrap() == input_before + 1,
        "the actual owner committed the attachment prompt"
    );
    let drop_dir = worktree.join(".gwt").join("drop-files");
    let files = fs::read_dir(&drop_dir)
        .expect("read drop dir")
        .collect::<Result<Vec<_>, _>>()
        .expect("collect drop files");
    assert_eq!(files.len(), 1, "expected one saved uploaded file");
    assert_eq!(
        fs::read(files[0].path()).expect("read saved file"),
        b"uploaded-bytes"
    );
    assert!(
        !uploaded_path.exists(),
        "uploaded temp file should be removed after staging"
    );
}

#[test]
fn file_attachment_operation_dispatches_failed_progress_without_prompt_on_stage_failure() {
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let (mut runtime, probe, window_id) = owner_browser_input_fixture(temp.path());
    let event = qualified_attachment_event(
        &runtime,
        &window_id,
        serde_json::json!({
            "kind":"attach_files", "id":window_id, "operation_id":"attachment-op-fail",
            "files":[{"source":"native_path","path":temp.path().display().to_string()}]
        }),
    );
    let before = probe.pty.ordinary_input_revision();
    assert_attachment_phase(
        &runtime.handle_frontend_event("client-1".into(), event),
        AttachmentProgressPhase::Queued,
    );
    let events = drain_attachment_work(&mut runtime);
    assert_attachment_phase(&events, AttachmentProgressPhase::Failed);
    assert!(!events.iter().any(|event| matches!(
        event.event,
        BackendEvent::AttachmentProgress {
            phase: AttachmentProgressPhase::Attached,
            ..
        }
    )));
    // It stays in the list of errors, as a failed picture does.
    let recorded = gwt_core::error_ledger::list_since(None).unwrap();
    assert_eq!(recorded.len(), 1, "{recorded:?}");
    assert_eq!(
        recorded[0].kind,
        gwt_core::error_ledger::ErrorKind::AttachmentFailure
    );
    assert_eq!(recorded[0].context["operation_id"], "attachment-op-fail");
    assert_eq!(probe.pty.ordinary_input_revision(), before);
}

#[test]
fn file_attachment_copy_reports_byte_progress() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let source = temp.path().join("日本語-source.bin");
    let storage = temp
        .path()
        .join("repo")
        .join(".gwt")
        .join("drop-files")
        .join("20260604-日本語-source.bin");
    let payload = vec![b'x'; 192 * 1024 + 7];
    fs::write(&source, &payload).expect("write source file");
    let prepared = super::super::PreparedFileAttachment {
        bytes: None,
        source_path: Some(source.clone()),
        remove_source_after_save: false,
        storage_path: Some(storage.clone()),
        agent_path: ".gwt/drop-files/20260604-日本語-source.bin".to_string(),
    };
    let mut progress = Vec::new();

    super::super::save_file_attachment_with_progress(&prepared, |bytes_done, bytes_total| {
        progress.push((bytes_done, bytes_total));
    })
    .expect("copy attachment with progress");

    assert_eq!(fs::read(&storage).expect("read copied file"), payload);
    assert!(
            progress.len() >= 3,
            "copy should report an initial sample, at least one chunk, and final completion: {progress:?}"
        );
    assert_eq!(progress.first(), Some(&(0, Some(192 * 1024 + 7))));
    assert_eq!(
        progress.last(),
        Some(&(192 * 1024 + 7, Some(192 * 1024 + 7)))
    );
    assert!(
        progress
            .windows(2)
            .all(|pair| pair[0].0 <= pair[1].0 && pair[0].1 == pair[1].1),
        "copy progress must be monotonic with stable total: {progress:?}"
    );
}

#[test]
fn file_attachment_event_saves_prepared_files_incrementally() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let (mut runtime, probe, window_id) = owner_browser_input_fixture(temp.path());
    let worktree = probe.session.as_ref().unwrap().worktree_path.clone();
    let valid_payload = base64::engine::general_purpose::STANDARD.encode(b"saved-first");
    let event: FrontendEvent = qualified_attachment_event(
        &runtime,
        &window_id,
        serde_json::json!({
            "kind": "attach_files",
            "id": window_id,
            "files": [
                {
                    "source": "inline",
                    "filename": "first.txt",
                    "mime_type": "text/plain",
                    "size": 11,
                    "data_base64": valid_payload
                },
                {
                    "source": "inline",
                    "filename": "invalid.txt",
                    "mime_type": "text/plain",
                    "size": 4,
                    "data_base64": "not base64"
                }
            ]
        }),
    );

    let events = runtime.handle_frontend_event("client-1".to_string(), event);

    assert_attachment_phase(&events, AttachmentProgressPhase::Queued);
    let before = probe.pty.ordinary_input_revision();
    assert_attachment_phase(
        &drain_attachment_work(&mut runtime),
        AttachmentProgressPhase::Failed,
    );
    assert_eq!(probe.pty.ordinary_input_revision(), before);
    let drop_dir = worktree.join(".gwt").join("drop-files");
    let files = fs::read_dir(&drop_dir)
        .expect("read drop dir")
        .collect::<Result<Vec<_>, _>>()
        .expect("collect drop files");
    assert_eq!(
        files.len(),
        1,
        "first attachment should be saved before a later file fails",
    );
    assert_eq!(
        fs::read(files[0].path()).expect("read saved file"),
        b"saved-first"
    );
}

#[test]
fn file_attachment_event_ignores_non_agent_terminal_window() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let worktree = temp.path().join("repo");
    fs::create_dir_all(&worktree).expect("create worktree");
    let tab_id = "tab-1";
    let raw_window_id = "shell-1";
    let window_id = combined_window_id(tab_id, raw_window_id);
    let tab = sample_project_tab_with_window_at(
        tab_id,
        raw_window_id,
        worktree.clone(),
        WindowPreset::Shell,
        WindowProcessStatus::Running,
    );
    let (mut runtime, _events) = sample_runtime_with_events(temp.path(), vec![tab], Some(tab_id));
    let payload = base64::engine::general_purpose::STANDARD.encode(b"ignored");
    let event: FrontendEvent = serde_json::from_value(serde_json::json!({
        "kind": "attach_files",
        "id": window_id,
        "files": [
            {
                "source": "inline",
                "filename": "ignored.txt",
                "mime_type": "text/plain",
                "size": 7,
                "data_base64": payload
            }
        ]
    }))
    .expect("deserialize attach files event");

    let events = runtime.handle_frontend_event("client-1".to_string(), event);

    assert_attachment_phase(&events, AttachmentProgressPhase::Failed);
    assert!(
        !worktree.join(".gwt").join("drop-files").exists(),
        "non-agent terminal file drop must not create files"
    );
}

#[test]
fn attachment_outer_project_refusals_reply_without_staging() {
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let (mut runtime, probe, id) = owner_browser_input_fixture(temp.path());
    let context = runtime.test_context();
    let target = serde_json::json!({
        "project_key": context.project_key.to_string(),
        "session_id": probe.session.as_ref().unwrap().id,
        "host_id": "correlation-only-host",
        "runtime_incarnation": probe.incarnation
    });
    let path = temp.path().join("unconsumed-upload");
    fs::write(&path, b"body").unwrap();
    runtime
        .attachment_uploads
        .insert(
            "outer-upload".into(),
            UploadedAttachment {
                path: path.clone(),
                filename: "notes.txt".into(),
                mime_type: None,
                size: 4,
            },
        )
        .unwrap();
    let request = |window: &str, op: &str| {
        serde_json::from_value(serde_json::json!({
        "kind":"attach_files", "id":window, "operation_id":op, "expected_target":target,
        "files":[{"source":"uploaded","upload_id":"outer-upload","filename":"notes.txt","size":4}]
    })).unwrap()
    };
    let before = probe.pty.ordinary_input_revision();
    let unavailable = runtime.handle_frontend_event_in_scope(
        "client-original".into(),
        request(&id, "outer-missing"),
        &ClientScope::Project(gwt_core::repo_hash::ProjectKey::parse("0000000000000000").unwrap()),
    );
    let mut stale_context = context.clone();
    stale_context.generation += 1;
    let foreign = runtime.handle_frontend_event_for_project(
        &stale_context,
        "client-original".into(),
        request(&id, "outer-foreign"),
    );
    let hub = runtime.handle_frontend_event_in_scope(
        "client-original".into(),
        request(&id, "outer-hub"),
        &ClientScope::Hub,
    );
    let mut reasons = Vec::new();
    for (events, window, op) in [
        (unavailable, id.as_str(), "outer-missing"),
        (foreign, id.as_str(), "outer-foreign"),
        (hub, id.as_str(), "outer-hub"),
    ] {
        assert_eq!(
            events.len(),
            1,
            "each actual outer ingress must visibly refuse"
        );
        assert_eq!(
            events[0].target,
            gwt::project_transport::DispatchTarget::Client("client-original".into())
        );
        let wire = serde_json::to_value(&events[0].event).unwrap();
        assert_eq!(wire["id"], window);
        assert_eq!(wire["operation_id"], op);
        assert_eq!(wire["expected_target"], target);
        assert_eq!(wire["phase"], "failed");
        reasons.push(wire["message"].clone());
    }
    assert_eq!(reasons[0], reasons[1]);
    assert_eq!(reasons[0], reasons[2]);
    assert_eq!(fs::read(&path).unwrap(), b"body");
    assert!(runtime
        .attachment_uploads
        .take("outer-upload")
        .unwrap()
        .is_some());
    let BlockingTaskSpawner::Queued(tasks) = &runtime.blocking_tasks else {
        panic!("queued fixture")
    };
    assert!(tasks.lock().unwrap().is_empty());
    assert_eq!(probe.pty.ordinary_input_revision(), before);
}

#[test]
fn attachment_legacy_body_is_visibly_refused_before_staging_or_input() {
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let (mut runtime, probe, id) = owner_browser_input_fixture(temp.path());
    let before = probe.pty.ordinary_input_revision();
    let request = serde_json::from_value(serde_json::json!({
        "kind":"paste_image", "id":id, "data_base64":"not even base64", "mime_type":"image/png"
    }))
    .unwrap();
    let events = runtime.handle_frontend_event("legacy-client".into(), request);
    assert_eq!(events.len(), 1);
    let wire = serde_json::to_value(&events[0].event).unwrap();
    assert_eq!(wire["kind"], "attachment_progress");
    assert_eq!(wire["phase"], "failed");
    assert!(wire["message"].as_str().unwrap().contains("Reload"));
    assert!(!probe
        .session
        .as_ref()
        .unwrap()
        .worktree_path
        .join(".gwt/drop-files")
        .exists());
    assert_eq!(probe.pty.ordinary_input_revision(), before);
}

#[test]
fn attachment_busy_writer_refuses_without_queueing_and_exact_receipt_writes_once() {
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let (mut runtime, probe, id) = owner_browser_input_fixture(temp.path());
    let request = |runtime: &AppRuntime| {
        qualified_attachment_event(
            runtime,
            &id,
            serde_json::json!({
                "kind":"attach_files", "id":id, "files":[{"source":"inline", "filename":"notes.txt", "size":4,
                "data_base64":base64::engine::general_purpose::STANDARD.encode(b"body")}]
            }),
        )
    };
    let held = probe.pty.reserve_input_transaction().unwrap();
    let before = probe.pty.ordinary_input_revision().unwrap();
    let event = request(&runtime);
    assert_attachment_phase(
        &runtime.handle_frontend_event("client".into(), event),
        AttachmentProgressPhase::Queued,
    );
    assert_attachment_phase(
        &drain_attachment_work(&mut runtime),
        AttachmentProgressPhase::Failed,
    );
    assert_eq!(probe.pty.ordinary_input_revision().unwrap(), before);
    drop(held);
    assert_eq!(
        probe.pty.ordinary_input_revision().unwrap(),
        before,
        "no queued attachment writes on reservation release"
    );
    let event = request(&runtime);
    let queued = runtime.handle_frontend_event("client".into(), event);
    assert_attachment_phase(&queued, AttachmentProgressPhase::Queued);
    assert_eq!(probe.pty.ordinary_input_revision().unwrap(), before);
    let events = drain_attachment_work(&mut runtime);
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(
                e.event,
                BackendEvent::AttachmentProgress {
                    phase: AttachmentProgressPhase::Attached,
                    ..
                }
            ))
            .count(),
        1
    );
    assert_eq!(probe.pty.ordinary_input_revision().unwrap(), before + 1);
    assert!(
        probe.pty.has_unsent_user_input(),
        "physical body did not append Enter/CR"
    );
    assert!(
        drain_attachment_work(&mut runtime).is_empty(),
        "no automatic replay"
    );
}

#[test]
fn attachment_captured_staging_target_and_dispatched_completion_never_rebind() {
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let (mut runtime, probe, id) = owner_browser_input_fixture(temp.path());
    let request = qualified_attachment_event(
        &runtime,
        &id,
        serde_json::json!({"kind":"attach_files","id":id,
        "files":[{"source":"inline","filename":"notes.txt","size":4,"data_base64":"Ym9keQ=="}]}),
    );
    runtime.handle_frontend_event("original-client".into(), request);
    let BlockingTaskSpawner::Queued(tasks) = &runtime.blocking_tasks else {
        panic!("queued fixture")
    };
    let tasks = tasks.clone();
    let stage = tasks.lock().unwrap().pop().unwrap();
    stage();
    let AppEventProxy::Stub(recorded) = &runtime.proxy else {
        panic!("recorded fixture")
    };
    let recorded = recorded.clone();
    let captured = std::mem::take(&mut *recorded.lock().unwrap())
        .into_iter()
        .filter_map(|event| runtime.accept_project_completion(event))
        .find_map(|event| match event {
            UserEvent::AttachmentPromptReady { operation, prompt } => Some((operation, prompt)),
            _ => None,
        })
        .unwrap();
    let (operation, prompt) = captured;
    let before = probe.pty.ordinary_input_revision();
    let original_session = runtime.active_agent_sessions[&id].session_id.clone();
    runtime
        .active_agent_sessions
        .get_mut(&id)
        .unwrap()
        .session_id = "replacement-session".into();
    // Stale scoped envelopes must reach the no-start classifier, not silently vanish.
    let mut stale = operation.context.clone();
    stale.generation += 1;
    let event = UserEvent::ProjectCompletion {
        context: stale,
        event: Box::new(UserEvent::AttachmentPromptReady {
            operation: operation.clone(),
            prompt: prompt.clone(),
        }),
    };
    let Some(UserEvent::Dispatch(refused)) = runtime.accept_project_completion(event) else {
        panic!("correlated no-start must survive stale wrapper")
    };
    assert_attachment_phase(&refused, AttachmentProgressPhase::Failed);
    assert!(tasks.lock().unwrap().is_empty());
    assert_eq!(probe.pty.ordinary_input_revision(), before);
    runtime
        .active_agent_sessions
        .get_mut(&id)
        .unwrap()
        .session_id = original_session;
    assert_attachment_phase(
        &runtime.inject_attachment_prompt_events(*operation, prompt),
        AttachmentProgressPhase::Injecting,
    );
    runtime
        .active_agent_sessions
        .get_mut(&id)
        .unwrap()
        .session_id = "replacement-session".into();
    let events = drain_attachment_work(&mut runtime);
    assert_attachment_phase(&events, AttachmentProgressPhase::OutcomeUnknown);
    assert!(!events.iter().any(|e| matches!(
        e.event,
        BackendEvent::AttachmentProgress {
            phase: AttachmentProgressPhase::Attached,
            ..
        }
    )));
    assert_eq!(
        probe.pty.ordinary_input_revision(),
        before.map(|v| v + 1),
        "dispatched original owner may have written despite adoption change"
    );
}

#[test]
fn attachment_completion_requires_typed_original_receipt_and_timeout_is_unknown() {
    use crate::app_runtime::RemoteRuntimeCommandKind;
    use gwt::project_runtime::events::{
        OwnerAttachmentInputOutcome as Outcome, OwnerAttachmentInputReason as Reason,
        OwnerAttachmentInputReceipt, OwnerCommand, OwnerInputObservation,
    };
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let (mut runtime, _probe, id) = owner_browser_input_fixture(temp.path());
    let event = qualified_attachment_event(
        &runtime,
        &id,
        serde_json::json!({"kind":"attach_files","id":id,
        "files":[{"source":"inline","filename":"notes.txt","size":4,"data_base64":"Ym9keQ=="}]}),
    );
    runtime.handle_frontend_event("original-client".into(), event);
    let BlockingTaskSpawner::Queued(tasks) = &runtime.blocking_tasks else {
        panic!("queued fixture")
    };
    let work = std::mem::take(&mut *tasks.lock().unwrap());
    for task in work {
        task();
    }
    let AppEventProxy::Stub(recorded) = &runtime.proxy else {
        panic!("recorded fixture")
    };
    let completed = std::mem::take(&mut *recorded.lock().unwrap());
    let operation = completed
        .into_iter()
        .filter_map(|event| runtime.accept_project_completion(event))
        .find_map(|event| match event {
            UserEvent::AttachmentPromptReady { operation, .. } => Some(operation),
            _ => None,
        })
        .unwrap();
    let completion = super::super::RemoteRuntimeCommandCompletion {
        context: operation.context.clone(),
        connection_id: operation.connection_id,
        identity: operation.identity.clone(),
        id: operation.id.clone(),
        incarnation: operation.expected_target.runtime_incarnation,
        kind: super::super::RemoteRuntimeCommandKind::AttachmentInput(operation.clone()),
        approval_resolution_started: false,
        result: Ok(None),
        attachment_outcome: None,
        input_command_id: None,
    };
    // Ordinary ok/input_observation or a missing private receipt proves nothing.
    assert_attachment_phase(
        &runtime.handle_remote_runtime_command_complete(completion.clone()),
        AttachmentProgressPhase::OutcomeUnknown,
    );
    let mut timeout = completion.clone();
    timeout.result = Err("project command timed out".into());
    assert_attachment_phase(
        &runtime.handle_remote_runtime_command_complete(timeout),
        AttachmentProgressPhase::OutcomeUnknown,
    );
    let receipt = OwnerAttachmentInputReceipt {
        tag: "attachment_input_receipt".into(),
        schema_version: 1,
        pane_id: operation.owner_pane_id.clone(),
        incarnation: operation.expected_target.runtime_incarnation,
        session_id: operation.expected_target.session_id.clone(),
        outcome: Outcome::NotStarted,
        reason: Some(Reason::WriterUnavailable),
        input_observation: None,
    };
    let mut no_start = completion.clone();
    no_start.attachment_outcome = Some(receipt.clone());
    assert_attachment_phase(
        &runtime.handle_remote_runtime_command_complete(no_start.clone()),
        AttachmentProgressPhase::Failed,
    );
    let original_session = runtime.active_agent_sessions[&id].session_id.clone();
    runtime
        .active_agent_sessions
        .get_mut(&id)
        .unwrap()
        .session_id = "replacement-session".into();
    assert_attachment_phase(
        &runtime.handle_remote_runtime_command_complete(no_start),
        AttachmentProgressPhase::OutcomeUnknown,
    );
    runtime
        .active_agent_sessions
        .get_mut(&id)
        .unwrap()
        .session_id = original_session;
    let mut written = receipt;
    written.outcome = Outcome::Written;
    written.reason = None;
    // An attachment ACK cannot clear an undelivered desktop input lane.
    for chunk in ["first", "second"] {
        runtime.terminal_input_events(&id, chunk);
    }
    let in_flight = runtime.runtimes[&id].input_in_flight.unwrap();
    let observation = OwnerInputObservation {
        revision: runtime.runtimes[&id]
            .input_observation
            .map_or(1, |previous| previous.revision + 1),
        has_unsent_user_input: false,
        human_input_elapsed_ms: None,
    };
    written.input_observation = Some(observation);
    let mut matching = completion.clone();
    matching.attachment_outcome = Some(written.clone());
    assert_attachment_phase(
        &runtime.handle_remote_runtime_command_complete(matching.clone()),
        AttachmentProgressPhase::Attached,
    );
    assert!(runtime.runtimes[&id]
        .input_observation
        .is_some_and(
            |current| current.revision == observation.revision && !current.has_unsent_user_input
        ));
    assert!(runtime.pane_has_unsent_user_input(&id));
    assert_eq!(runtime.runtimes[&id].input_in_flight, Some(in_flight));
    let pending = &runtime.runtimes[&id].pending_input_commands;
    assert!(
        pending.len() == 1
            && matches!(pending.front(), Some((OwnerCommand::Input {
        id: pane_id, incarnation, data,
    }, RemoteRuntimeCommandKind::Input { reply_client: None, .. }))
        if pane_id == &operation.owner_pane_id
            && *incarnation == operation.expected_target.runtime_incarnation
            && data.as_slice() == b"second")
    );
    assert!(drain_browser_owner_input(&mut runtime).is_empty());
    assert!(
        runtime.runtimes[&id].input_in_flight.is_none()
            && runtime.runtimes[&id].pending_input_commands.is_empty()
            && runtime.pane_has_unsent_user_input(&id)
    );
    written.input_observation = Some(OwnerInputObservation {
        revision: runtime.runtimes[&id].input_observation.unwrap().revision + 1,
        ..observation
    });
    matching.attachment_outcome = Some(written.clone());
    assert_attachment_phase(
        &runtime.handle_remote_runtime_command_complete(matching),
        AttachmentProgressPhase::Attached,
    );
    assert!(!runtime.pane_has_unsent_user_input(&id));
    written.session_id = "different-session".into();
    let mut wrong = completion;
    wrong.attachment_outcome = Some(written);
    assert_attachment_phase(
        &runtime.handle_remote_runtime_command_complete(wrong),
        AttachmentProgressPhase::OutcomeUnknown,
    );
}

#[test]
fn attachment_missing_contract_and_stale_runtime_refuse_before_upload_take() {
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let (mut runtime, probe, id) = owner_browser_input_fixture(temp.path());
    let path = temp.path().join("contract-upload");
    fs::write(&path, b"body").unwrap();
    runtime
        .attachment_uploads
        .insert(
            "contract-upload".into(),
            UploadedAttachment {
                path: path.clone(),
                filename: "notes.txt".into(),
                mime_type: None,
                size: 4,
            },
        )
        .unwrap();
    let valid = serde_json::json!({"kind":"attach_files","id":id,"operation_id":"original-op",
        "expected_target":attachment_target(&runtime,&id),
        "files":[{"source":"uploaded","upload_id":"contract-upload","filename":"notes.txt","size":4}]});
    let before = probe.pty.ordinary_input_revision();
    let mut missing_target = valid.clone();
    missing_target
        .as_object_mut()
        .unwrap()
        .remove("expected_target");
    let mut missing_op = valid.clone();
    missing_op.as_object_mut().unwrap().remove("operation_id");
    let mut stale = valid;
    stale["expected_target"]["runtime_incarnation"] = serde_json::json!(probe.incarnation + 1);
    for value in [missing_target, missing_op, stale] {
        let event = serde_json::from_value(value).unwrap();
        let events = runtime.handle_frontend_event("original-client".into(), event);
        assert_eq!(events.len(), 1);
        assert_attachment_phase(&events, AttachmentProgressPhase::Failed);
    }
    assert_eq!(probe.pty.ordinary_input_revision(), before);
    assert_eq!(fs::read(&path).unwrap(), b"body");
    assert!(runtime
        .attachment_uploads
        .take("contract-upload")
        .unwrap()
        .is_some());
    let BlockingTaskSpawner::Queued(tasks) = &runtime.blocking_tasks else {
        panic!("queued fixture")
    };
    assert!(tasks.lock().unwrap().is_empty());
}

#[test]
fn board_lineage_only_follows_verified_successor_edges() {
    use gwt_core::workspace_projection::{
        successor_work_id, WorkEvent, WorkEventKind, WorkItemsProjection,
    };
    let now = gwt_core::timestamp::UtcTimestamp::now();
    let mut items = WorkItemsProjection::empty(now);
    let first = successor_work_id("initial");
    let current = successor_work_id(&first);
    for (id, parent) in [(&first, "initial"), (&current, first.as_str())] {
        let mut event = WorkEvent::new(WorkEventKind::Start, id.clone(), now);
        event.related_work_item_id = Some(parent.to_owned());
        items.apply_event(event);
    }
    let mut unrelated = WorkEvent::new(WorkEventKind::Start, "unrelated", now);
    unrelated.related_work_item_id = Some("initial".to_string());
    items.apply_event(unrelated);
    let links = super::super::workspace_views::board_predecessors(&items.work_items);
    assert_eq!(links.len(), 2);
    assert_eq!(links[&current], first);
    assert_eq!(links[&first], "initial");
}
