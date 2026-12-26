use super::*;
use gwt::issue_monitor::{TaskStopActor, TaskStopState};

/// SPEC issue-monitor-autonomous-mode FR-175, AC-184: the agents a person
/// started end with their task, and the task says who stopped it and why.
#[test]
fn stopping_a_task_ends_the_agents_a_person_started_on_it() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo_with_initial_commit(&repo);
    let mut tab = sample_project_tab_with_window_at(
        "tab-1",
        "agent-1",
        repo.clone(),
        WindowPreset::Agent,
        WindowProcessStatus::Running,
    );
    let mut persisted = tab.workspace.persisted().clone();
    persisted.windows[0].agent_id = Some("claude".into());
    persisted.windows[0].linked_issue_number = Some(42);
    tab.workspace = WindowRegistry::from_persisted(persisted);
    let window = combined_window_id("tab-1", "agent-1");
    let (mut runtime, recorded) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    runtime.register_window("tab-1", "agent-1");
    insert_test_pane_runtime(&mut runtime, &window);
    runtime
        .window_pty_statuses
        .insert(window.clone(), WindowProcessStatus::Running);
    let owner = project_owner_fixture(&mut runtime, &window);
    let context = runtime.test_context();
    let state = runtime.project_state_mut(&context).unwrap();
    state.project_owner_connection_id = 1;
    state.project_owner_identity = owner.client().identity().cloned();
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;

    let mut stop = |issue_number: u64, how: &str| {
        recorded.lock().unwrap().clear();
        let request = serde_json::from_value(serde_json::json!({
            "kind": "stop_task", "request_id": 7, "issue_number": issue_number,
            "how": how, "reason": "wrong plan"
        }))
        .unwrap();
        runtime.handle_frontend_event("client".into(), request);
        // The app thread hands the stop over before anything else runs.
        let task = tasks.lock().unwrap().remove(0);
        task();
        let event = recorded.lock().unwrap().pop().unwrap();
        let Some(UserEvent::TaskStopComplete(completion)) =
            runtime.accept_project_completion(event)
        else {
            panic!("expected the end of the stop");
        };
        let reply = runtime
            .task_stop_complete_events(*completion)
            .into_iter()
            .find_map(|event| match event.event {
                BackendEvent::StopTaskResult {
                    request_id: 7,
                    issue_number: number,
                    error,
                } if number == issue_number => Some(error),
                _ => None,
            })
            .expect("the screen that asked gets its answer");
        drain_browser_owner_input(&mut runtime);
        (reply, runtime.window_status(&window))
    };

    let running = Some(WindowProcessStatus::Running);
    let (error, status) = stop(41, "now");
    assert!(error.unwrap().contains("No agent works"));
    assert_eq!(status, running);
    let (error, status) = stop(42, "after_save");
    assert!(error.unwrap().contains("started by hand"));
    assert_eq!(status, running);

    let (error, status) = stop(42, "now");
    assert_eq!(error, None);
    assert_eq!(status, Some(WindowProcessStatus::Stopped));
    let path = gwt::issue_monitor_prefs_path_for_repo_path(&repo);
    let prefs = gwt::load_issue_monitor_prefs(&path).unwrap();
    let monitor = gwt::IssueMonitorState::with_prefs(Default::default(), prefs);
    let [record] = monitor.task_stop_views().try_into().unwrap();
    assert_eq!(
        (record.issue_number, record.state),
        (42, TaskStopState::Stopped)
    );
    assert_eq!(record.by, Some(TaskStopActor::Person));
    assert_eq!(record.reason.as_deref(), Some("wrong plan"));
    assert!(record.at.is_some());
}
