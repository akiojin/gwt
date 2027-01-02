use super::*;

fn write_pm_pause_fixture(repo: &Path, paused: bool) {
    let path = gwt::pm_registry::pm_prefs_path_for_repo_path(repo);
    let mut value: serde_json::Value =
        serde_json::from_slice(&fs::read(&path).expect("PM prefs")).expect("PM prefs JSON");
    value["settings"]["paused"] = paused.into();
    fs::write(path, serde_json::to_vec(&value).expect("pause JSON")).expect("write pause");
}

#[test]
fn paused_pm_retains_needs_human_and_fatal_deltas_for_one_resume_wake() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, _) = pm_wake_fixture(&temp);
    seed_quiet_standing_supervision(&repo);
    let monitor_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let monitor_before = fs::read(&monitor_path).expect("Monitor prefs");
    let baseline = [pm_wake_inbox_item(41, gwt::MonitorInboxState::Queued)];
    assert!(runtime
        .pm_wake_decision_at(&repo, &baseline, "2026-08-10T01:00:00Z")
        .is_none());
    write_pm_pause_fixture(&repo, true);
    let mut failed = pm_wake_inbox_item(41, gwt::MonitorInboxState::AgentFailed);
    failed.error_message = Some("fatal agent failure".into());
    let accumulated = [
        failed,
        pm_wake_inbox_item(42, gwt::MonitorInboxState::NeedsHuman),
    ];
    assert!(runtime
        .pm_wake_decision_at(&repo, &accumulated, "2026-08-10T01:01:00Z")
        .is_none());
    assert!(runtime
        .pm_periodic_wake_decision_at(&repo, "2026-08-10T01:01:00Z")
        .is_none());
    write_pm_pause_fixture(&repo, false);
    let wake = runtime
        .pm_wake_decision_at(&repo, &accumulated, "2026-08-10T01:01:00Z")
        .expect("resume must reconcile the retained snapshot");
    assert!(wake.prompt.contains("needs_human:42"));
    assert!(wake.prompt.contains("failed:41"));
    assert!(runtime
        .pm_periodic_wake_decision_at(&repo, "2026-08-10T01:01:00Z")
        .is_none());
    assert!(runtime
        .pm_wake_decision_at(&repo, &accumulated, "2026-08-10T02:00:00Z")
        .is_none());
    // managed-hooks-v2 FR-065: the criteria of running work changed.
    let mut changed = accumulated.clone();
    changed[0].criteria_change = Some(
        serde_json::from_value(serde_json::json!({
            "noticed_at": "2026-08-10T03:00:00Z", "revision": "r", "added": ["AC-3"]
        }))
        .unwrap(),
    );
    let wake = runtime
        .pm_wake_decision_at(&repo, &changed, "2026-08-10T03:00:00Z")
        .expect("the change is news");
    assert!(wake.prompt.contains("criteria_changed:41"));
    assert!(wake.prompt.contains("added: AC-3"));
    write_pm_pause_fixture(&repo, true);
    assert!(runtime
        .pm_periodic_wake_decision_at(&repo, "2026-08-10T02:00:00Z")
        .is_none());
    assert_eq!(
        fs::read(monitor_path).expect("Monitor prefs unchanged"),
        monitor_before
    );
}

#[test]
fn paused_pm_blocks_queued_and_pending_wakes_but_accepts_direct_input() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, window_id) = pm_wake_fixture(&temp);
    seed_quiet_standing_supervision(&repo);
    let _pane = attach_live_pm_pane(&mut runtime, &window_id);
    runtime.pm_periodic_wake_events_at(&repo, "2026-08-10T01:00:00Z");
    // Pause after scheduling, before physical delivery.
    write_pm_pause_fixture(&repo, true);
    drain_pm_wake_delivery_tasks(&mut runtime);
    assert!(
        runtime
            .project_state_for_root(&repo)
            .unwrap()
            .pending_pm_wakes
            .contains_key(&window_id),
        "the queued worker must defer instead of injecting while paused"
    );
    assert_pm_pane_is_not_in_protected_inject(&runtime, &window_id);
    runtime.flush_pending_pm_wake(&window_id);
    assert!(runtime
        .project_state_for_root(&repo)
        .unwrap()
        .pending_pm_wakes
        .contains_key(&window_id));
    assert_pm_pane_is_not_in_protected_inject(&runtime, &window_id);
    runtime.terminal_input_events(&window_id, "hello PM");
    assert!(
        runtime.pane_has_unsent_user_input(&window_id),
        "direct user input stays available"
    );
    let prefs =
        gwt::pm_registry::load_pm_prefs(&gwt::pm_registry::pm_prefs_path_for_repo_path(&repo))
            .expect("PM prefs");
    assert_eq!(
        serde_json::to_value(prefs).unwrap()["settings"]["paused"],
        true
    );
}

/// A wake that waited behind a busy PM is dropped once the person writes to
/// it, and one is lost with the pane that it was for. What the wake was for is
/// still news then.
#[test]
fn a_held_wake_that_is_dropped_leaves_its_news_unseen() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, pm_id) = pm_wake_fixture(&temp);
    gwt::overall_pm::set_enabled(true).unwrap();
    let monitor = test_monitor_with_prefs(
        gwt::SchedulerConfig::default(),
        gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&repo)).unwrap(),
    );
    let now = "2026-12-26T01:00:00Z";
    let rows = vec![pm_wake_inbox_item(42, gwt::MonitorInboxState::NeedsHuman)];
    let tick = gwt::pm_quiet::Tick::read(
        &repo,
        &monitor,
        Some(rows),
        &Default::default(),
        now,
        Default::default,
    );
    let Ok(wake) =
        runtime.pm_periodic_wake_decision_for_monitor_with_tick_at(&repo, &monitor, now, &tick)
    else {
        panic!("a change wakes the PM");
    };
    assert_eq!(tick.reason(&repo, now), None, "it is being told");
    // The answer comes from a pane that is gone.
    let context = runtime.test_context();
    let _ = runtime.pm_wake_delivery_complete(crate::app_runtime::pm::PmWakeDelivery {
        context,
        decision: wake.clone(),
        owner_pane_id: pm_id.clone(),
        incarnation: 1,
        owner_identity: gwt::daemon_subscriber::ProjectOwnerIdentity {
            pid: 1,
            host_started_at: 1,
            host_instance_id: "gone".into(),
        },
        result: Err("pane incarnation mismatch".into()),
        detail: None,
    });
    assert_eq!(tick.reason(&repo, now), Some(gwt::pm_quiet::Reason::Round));

    tick.woken(&repo, &gwt::pm_quiet::Reason::Round, now)
        .unwrap();
    runtime
        .project_state_for_root_mut(&repo)
        .unwrap()
        .pending_pm_wakes
        .insert(pm_id.clone(), wake);
    gwt::pm_registry::save_pm_loop_state(
        &gwt::pm_registry::pm_loop_state_path_for_repo_path(&repo),
        &Default::default(),
    )
    .unwrap();

    runtime.flush_pending_pm_wake(&pm_id);

    assert_eq!(tick.reason(&repo, now), Some(gwt::pm_quiet::Reason::Round));
}

#[test]
fn paused_pm_retains_agent_idle_edges_until_resume() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, pm_id) = pm_wake_fixture(&temp);
    seed_quiet_standing_supervision(&repo);
    let stale_wake = runtime
        .pm_periodic_wake_decision_at(&repo, "2026-08-10T01:00:00Z")
        .expect("normal wake before Pause");

    gwt::pm_registry::set_pm_paused(&repo, true).unwrap();
    runtime.handle_runtime_hook_event(runtime_hook_state("running", "other-session"));
    runtime.handle_runtime_hook_event(runtime_hook_state("idle", "other-session"));
    assert!(
        runtime
            .pm_agent_idle_wake_decision_at(&repo, "2026-08-10T02:00:00Z")
            .is_none(),
        "Pause retains the Agent idle edge without waking the PM"
    );

    gwt::pm_registry::set_pm_paused(&repo, false).unwrap();
    runtime
        .project_state_for_root_mut(&repo)
        .unwrap()
        .pending_pm_wakes
        .insert(pm_id.clone(), stale_wake);
    let wake = runtime
        .pm_agent_idle_wake_decision_at(&repo, "2026-08-10T02:00:00Z")
        .expect("Resume delivers the retained edge despite an old normal pending wake");
    assert_eq!(wake.window_id, pm_id);
    assert!(wake.prompt.contains("[gwt] Agent idle:"));
    assert!(runtime
        .pm_agent_idle_wake_decision_at(&repo, "2026-08-10T02:00:00Z")
        .is_none());

    gwt::pm_registry::set_pm_paused(&repo, true).unwrap();
    runtime.handle_runtime_hook_event(runtime_hook_state("running", "other-session"));
    runtime.handle_runtime_hook_event(runtime_hook_state("idle", "other-session"));
    assert!(
        runtime
            .pm_agent_idle_wake_decision_at(&repo, "2026-08-10T03:00:00Z")
            .is_none(),
        "a second Pause also retains new Agent idle edges"
    );
}

#[test]
fn resumed_pm_reconciles_fatal_only_monitor_work_after_restart() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, _) = pm_wake_fixture(&temp);
    let mut monitor = test_monitor_with_prefs(
        gwt::SchedulerConfig::default(),
        gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&repo)).unwrap(),
    );
    let mut failed = pm_wake_inbox_item(41, gwt::MonitorInboxState::LaunchFailed);
    failed.error_message = Some("fatal launch failure".into());
    monitor.inbox = vec![failed];
    // A fresh runtime has no pre-pause delta baseline to compare against.
    assert!(runtime
        .pm_wake_decision_at(&repo, &monitor.inbox, "2026-08-10T01:00:00Z")
        .is_none());
    assert!(
        runtime
            .pm_periodic_wake_decision_for_monitor_at(&repo, &monitor, "2026-08-10T01:00:00Z")
            .is_some(),
        "fatal-only standing work must reconcile after resume/restart"
    );
    assert!(runtime
        .pm_periodic_wake_decision_for_monitor_at(&repo, &monitor, "2026-08-10T01:00:00Z")
        .is_none());
}

#[test]
fn agent_idle_wake_rechecks_a_pm_turn_started_before_physical_delivery() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, pm_id) = pm_wake_fixture(&temp);
    let _pane = attach_live_pm_pane(&mut runtime, &pm_id);
    runtime.handle_runtime_hook_event(runtime_hook_state("running", "other-session"));
    runtime.handle_runtime_hook_event(runtime_hook_state("idle", "other-session"));
    let context = runtime.project_context_for_root(&repo).unwrap();
    runtime.pm_agent_idle_wake_events(&context);
    let pm = owner_runtime_probe(&runtime, &pm_id);
    pm.with_agent_environment(|| {
        gwt::daemon_runtime::handle_runtime_state("PreToolUse", "{}")
            .expect("the actual PM starts a managed turn before delivery");
    });
    assert_eq!(
        gwt_agent::SessionRuntimeState::load(&gwt_agent::runtime_state_path(
            &runtime.sessions_dir,
            &registered_pm_session_id(&repo),
        ))
        .unwrap()
        .status,
        gwt_agent::AgentStatus::Running,
        "the native PM is busy before its queued idle notification is delivered"
    );
    runtime.handle_runtime_hook_event(runtime_hook_state(
        "running",
        &registered_pm_session_id(&repo),
    ));
    drain_pm_wake_delivery_tasks(&mut runtime);
    assert!(
        gwt::pm_registry::load_pm_loop_state(&gwt::pm_registry::pm_loop_state_path_for_repo_path(
            &repo
        ))
        .unwrap()
        .last_wake_at
        .is_none(),
        "a new PM turn must retain the queued edge instead of submitting it"
    );
    pm.with_agent_environment(|| {
        gwt::daemon_runtime::handle_runtime_state("Stop", "{}")
            .expect("the actual PM completes its managed turn");
    });
    runtime.handle_runtime_hook_event(runtime_hook_state("idle", &registered_pm_session_id(&repo)));
    assert!(
        runtime
            .pm_agent_idle_wake_decision_at(&repo, "2026-08-10T01:00:00Z")
            .is_some(),
        "the first quiet cycle can retry the retained edge"
    );
}

#[test]
fn agent_idle_wake_does_not_treat_session_start_as_a_finished_turn() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, _) = pm_wake_fixture(&temp);
    runtime.handle_runtime_hook_event(runtime_hook_state_for_event(
        "idle",
        "SessionStart",
        "other-session",
    ));
    assert!(
        runtime
            .pm_agent_idle_wake_decision_at(&repo, "2026-08-10T01:00:00Z")
            .is_none(),
        "a pane's launch-time Running placeholder is not an observed turn"
    );
}

#[test]
fn agent_idle_wake_delivery_excludes_other_wakes_until_completion() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, pm_id) = pm_wake_fixture(&temp);
    seed_quiet_standing_supervision(&repo);
    let _pane = attach_live_pm_pane(&mut runtime, &pm_id);
    runtime.pm_wake_decision_at(&repo, &[], "2026-08-10T01:00:00Z");
    runtime.handle_runtime_hook_event(runtime_hook_state("running", "other-session"));
    runtime.handle_runtime_hook_event(runtime_hook_state("idle", "other-session"));
    let context = runtime.project_context_for_root(&repo).unwrap();
    runtime.pm_agent_idle_wake_events(&context);
    assert!(
        runtime
            .pm_wake_decision_at(
                &repo,
                &[pm_wake_inbox_item(43, gwt::MonitorInboxState::Queued)],
                "2026-08-10T01:00:00Z"
            )
            .is_none(),
        "a queued idle delivery owns this quiet window"
    );
    assert!(runtime
        .pm_periodic_wake_decision_at(&repo, "2026-08-10T01:00:00Z")
        .is_none());
    drain_pm_wake_delivery_tasks(&mut runtime);
    assert!(gwt::pm_registry::load_pm_loop_state(
        &gwt::pm_registry::pm_loop_state_path_for_repo_path(&repo)
    )
    .unwrap()
    .last_wake_at
    .is_some());
}

#[test]
fn agent_idle_wake_completion_ignores_a_replaced_pm_pane() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, pm_id) = pm_wake_fixture(&temp);
    let _pane = attach_live_pm_pane(&mut runtime, &pm_id);
    runtime.handle_runtime_hook_event(runtime_hook_state("running", "other-session"));
    runtime.handle_runtime_hook_event(runtime_hook_state("idle", "other-session"));
    runtime.blocking_tasks = BlockingTaskSpawner::queued().0;
    let context = runtime.project_context_for_root(&repo).unwrap();
    runtime.pm_agent_idle_wake_events(&context);
    // Completion belongs to the original PTY, even at an unchanged window id.
    let BlockingTaskSpawner::Queued(tasks) = &runtime.blocking_tasks else {
        panic!("queued worker")
    };
    assert_eq!(tasks.lock().unwrap().len(), 1);
    let tasks = Arc::clone(tasks);
    let previous = owner_runtime_probe(&runtime, &pm_id);
    let owner = project_owner_fixture(&mut runtime, &pm_id);
    owner_fixture_block_on(
        owner.command(gwt::project_runtime::events::OwnerCommand::Close {
            id: previous.id.clone(),
            incarnation: previous.incarnation,
        }),
    )
    .expect("retire the actual PM before replacing it at the same GUI id");
    assert!(previous.pty.tree_exit_confirmed());
    gwt::pm_registry::deregister_pm(
        &gwt::pm_registry::pm_prefs_path_for_repo_path(&repo),
        &previous.session.as_ref().unwrap().id,
    )
    .expect("intentional stop clears the old PM registration before NEW");
    let _replacement = attach_live_pm_pane(&mut runtime, &pm_id);
    let successor = owner_runtime_probe(&runtime, &pm_id);
    assert_ne!(successor.incarnation, previous.incarnation);
    assert!(!Arc::ptr_eq(&successor.pty, &previous.pty));
    runtime.blocking_tasks = BlockingTaskSpawner::Queued(tasks);
    drain_pm_wake_delivery_tasks(&mut runtime);
    assert!(gwt::pm_registry::load_pm_loop_state(
        &gwt::pm_registry::pm_loop_state_path_for_repo_path(&repo)
    )
    .unwrap()
    .last_wake_at
    .is_none());
}

/// Issue #3932 AC-1/2/4: manual and Monitor panes share the hook edge;
/// neither repeated Idle nor an unrelated PM Stop creates another signal.
#[test]
fn agent_idle_wake_is_immediate_and_rearms_only_after_running() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, pm_id) = pm_wake_fixture(&temp);
    let agent_id = "tab-1::other-window";
    runtime
        .tab_mut("tab-1")
        .unwrap()
        .workspace
        .set_purpose_title("other-window", Some("修正担当".into()));
    runtime
        .tab_mut("tab-1")
        .unwrap()
        .workspace
        .set_linked_issue_number("other-window", Some(3932));
    runtime.handle_runtime_hook_event(runtime_hook_state("running", "other-session"));
    runtime.handle_runtime_hook_event(runtime_hook_state("idle", "other-session"));
    let first = runtime
        .pm_agent_idle_wake_decision_at(&repo, "2026-08-10T01:00:00Z")
        .expect("manual Agent idle wakes without a scan");
    assert_eq!(first.window_id, pm_id);
    assert!(
        first.prompt.contains("[gwt] Agent idle: 修正担当 (#3932)"),
        "{}",
        first.prompt
    );
    runtime.handle_runtime_hook_event(runtime_hook_state("idle", "other-session"));
    assert!(runtime
        .pm_agent_idle_wake_decision_at(&repo, "2026-08-10T02:00:00Z")
        .is_none());

    seed_quiet_standing_supervision(&repo); // the same pane is now Monitor-bound
    runtime.handle_runtime_hook_event(runtime_hook_state("running", "other-session"));
    runtime.handle_runtime_hook_event(runtime_hook_state("idle", "other-session"));
    assert!(runtime
        .pm_agent_idle_wake_decision_at(&repo, "2026-08-10T02:00:00Z")
        .is_some());
    runtime.handle_runtime_hook_event(runtime_hook_state(
        "running",
        &registered_pm_session_id(&repo),
    ));
    runtime.handle_runtime_hook_event(runtime_hook_state("idle", &registered_pm_session_id(&repo)));
    assert!(runtime
        .pm_agent_idle_wake_decision_at(&repo, "2026-08-10T03:00:00Z")
        .is_none());
    assert_eq!(
        runtime.window_status(agent_id),
        Some(WindowProcessStatus::Idle)
    );
}

/// pm-agent FR-224, AC-148: the PM heard of an agent and did nothing. gwt
/// names the agent again until it runs or its reason is recorded.
#[test]
fn an_agent_the_pm_left_is_named_again_until_it_runs_or_has_a_reason() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, pm_id) = pm_wake_fixture(&temp);
    let _pane = attach_live_pm_pane(&mut runtime, &pm_id);
    let agent = "tab-1::other-window";
    let workspace = &mut runtime.tab_mut("tab-1").unwrap().workspace;
    workspace.set_purpose_title("other-window", Some("修正担当".into()));
    workspace.set_linked_issue_number("other-window", Some(42));
    seed_quiet_standing_supervision(&repo);
    insert_test_pane_runtime(&mut runtime, agent);
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let turn = |runtime: &mut AppRuntime, status: WindowProcessStatus| {
        runtime.runtimes.get_mut(agent).unwrap().status = status;
        runtime.window_hook_states.insert(agent.into(), status);
        runtime.observe_pm_agent_idle_transition(agent, status);
    };
    let read = |now: &str| {
        let monitor = test_monitor_with_prefs(
            gwt::SchedulerConfig::default(),
            gwt::load_scheduler_prefs(&prefs_path).unwrap(),
        );
        let none = Default::default();
        let tick = gwt::pm_quiet::Tick::read(&repo, &monitor, None, &none, now, Default::default);
        (monitor, tick)
    };
    // One scheduled look, and the words that the PM then gets about its agents.
    let look = |runtime: &mut AppRuntime, time: &str| {
        let now = format!("2027-01-02T{time}:00Z");
        runtime.side_list_change();
        runtime.remind_pm_of_agents_left(&repo, &now, &read(&now).1);
        runtime
            .pm_agent_idle_wake_decision_at(&repo, &now)
            .map(|decision| decision.prompt)
    };
    turn(&mut runtime, WindowProcessStatus::Running);
    turn(&mut runtime, WindowProcessStatus::Idle);

    let first = look(&mut runtime, "00:00").expect("the stop itself");
    assert!(!first.contains("reminder"), "{first}");
    assert_eq!(look(&mut runtime, "00:05"), None);
    let again = look(&mut runtime, "00:10").expect("nobody moved it on");
    assert!(
        again.contains("修正担当 (#42) still waits after 10 min, reminder 1 of 3"),
        "{again}"
    );
    assert!(again.contains("scheduler.wait"), "{again}");
    assert!(!again.trim_end_matches('\r').contains(['\r', '\n']));
    assert_eq!(look(&mut runtime, "00:20"), None, "not at every look");

    // It runs again, so the next stop is a new one.
    turn(&mut runtime, WindowProcessStatus::Running);
    assert_eq!(look(&mut runtime, "01:30"), None);
    turn(&mut runtime, WindowProcessStatus::Idle);
    let new = look(&mut runtime, "01:35").expect("a new stop");
    assert!(!new.contains("reminder"), "{new}");

    // The PM records what it waits for.
    let mut prefs = gwt::load_scheduler_prefs(&prefs_path).unwrap();
    let wait = serde_json::json!({
        "reason": "the other PR comes first",
        "resume_condition": "it is merged",
        "since": "2027-01-02T01:36:00Z",
        "declared_at": "2027-01-02T01:36:00Z",
    });
    prefs.autonomous_records[0].wait = Some(serde_json::from_value(wait).unwrap());
    gwt::save_scheduler_prefs(&prefs_path, &prefs).unwrap();
    assert_eq!(look(&mut runtime, "02:30"), None, "it has a reason");
    prefs.autonomous_records[0].wait = None;
    gwt::save_scheduler_prefs(&prefs_path, &prefs).unwrap();
    assert_eq!(look(&mut runtime, "02:35"), None);
    assert!(look(&mut runtime, "02:40").is_some(), "the reason is gone");

    // Turned off, the PM hears nothing.
    write_pm_pause_fixture(&repo, true);
    assert_eq!(look(&mut runtime, "03:30"), None);
    write_pm_pause_fixture(&repo, false);

    // The scheduled tick itself is what looks. The PM just began a turn, and
    // the reminder waits for its end.
    let loop_path = gwt::pm_registry::pm_loop_state_path_for_repo_path(&repo);
    let mut clock = gwt::pm_registry::load_pm_loop_state(&loop_path).unwrap();
    clock.last_user_prompt_at = Some("2027-01-02T03:30:30Z".into());
    gwt::pm_registry::save_pm_loop_state(&loop_path, &clock).unwrap();
    runtime.runtimes.get_mut(&pm_id).unwrap().status = WindowProcessStatus::Running;
    let now = "2027-01-02T03:31:00Z";
    let (monitor, tick) = read(now);
    runtime.pm_periodic_wake_events_for_prepared_monitor_at(&repo, &monitor, now, &tick);
    runtime.runtimes.get_mut(&pm_id).unwrap().status = WindowProcessStatus::Idle;
    let held = runtime
        .pm_agent_idle_wake_decision_at(&repo, "2027-01-02T04:00:00Z")
        .expect("kept until the PM is free");
    assert!(held.prompt.contains("reminder 2 of 3"), "{}", held.prompt);
}

/// Issue #5876 T-9a: a native capacity turn-ender is actionable even without Stop.
#[test]
fn codex_capacity_wait_notifies_pm_once_with_its_reason() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, pm_id) = pm_wake_fixture(&temp);
    let id = "tab-1::other-window";
    let screen = "■ Selected model is at capacity. Please try again later.\n› ";
    runtime.handle_runtime_hook_event(runtime_hook_state("running", "other-session"));
    runtime.observe_provider_api_error(id, Some(screen));
    assert_eq!(
        runtime.window_status(id),
        Some(WindowProcessStatus::Waiting)
    );
    let snapshot = runtime
        .scheduler_window_snapshot_for_tab("tab-1", "2026-08-10T01:00:00Z")
        .unwrap();
    let pane = snapshot
        .windows
        .iter()
        .find(|pane| pane.window_id == id)
        .unwrap();
    assert_eq!(pane.status, WindowProcessStatus::Waiting);
    assert!(pane
        .hold_reason
        .as_deref()
        .unwrap()
        .contains("Selected model is at capacity"));
    let wake = runtime
        .pm_agent_idle_wake_decision_at(&repo, "2026-08-10T01:00:00Z")
        .expect("capacity-ended turn must notify the PM");
    assert_eq!(wake.window_id, pm_id);
    assert!(
        wake.prompt.contains("Selected model is at capacity"),
        "{}",
        wake.prompt
    );
    runtime.observe_provider_api_error(id, Some(screen));
    runtime.recompute_window_state(id);
    assert!(runtime
        .pm_agent_idle_wake_decision_at(&repo, "2026-08-10T02:00:00Z")
        .is_none());
    assert!(
        runtime.active_agent_sessions.contains_key(id),
        "keep the same conversation"
    );
}

/// pm-agent FR-3431-R7: nothing goes on by itself after an interruption.
#[test]
fn an_interrupted_codex_turn_notifies_the_pm_once() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, _pm_id) = pm_wake_fixture(&temp);
    let id = "tab-1::other-window";
    let screen = "■ Conversation interrupted - use /feedback if something went wrong\n› ";
    runtime.handle_runtime_hook_event(runtime_hook_state("running", "other-session"));
    runtime.observe_provider_api_error(id, Some(screen));
    let wake = runtime
        .pm_agent_idle_wake_decision_at(&repo, "2026-08-10T01:00:00Z")
        .expect("the PM learns that the turn was cut off");
    assert!(
        wake.prompt.contains("Conversation interrupted"),
        "{}",
        wake.prompt
    );
    runtime.observe_provider_api_error(id, Some(screen));
    assert!(runtime
        .pm_agent_idle_wake_decision_at(&repo, "2026-08-10T02:00:00Z")
        .is_none());
}

#[test]
fn codex_capacity_wake_waits_for_pm_but_drops_a_recovered_pane() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, _) = pm_wake_fixture(&temp);
    let id = "tab-1::other-window";
    let screen = "■ Selected model is at capacity";
    runtime.handle_runtime_hook_event(runtime_hook_state("running", "other-session"));
    runtime.handle_runtime_hook_event(runtime_hook_state(
        "running",
        &registered_pm_session_id(&repo),
    ));
    runtime.observe_provider_api_error(id, Some(screen));
    assert!(runtime
        .pm_agent_idle_wake_decision_at(&repo, "2026-08-10T01:00:00Z")
        .is_none());
    runtime.handle_runtime_hook_event(runtime_hook_state("idle", &registered_pm_session_id(&repo)));
    write_pm_pause_fixture(&repo, true);
    assert!(runtime
        .pm_agent_idle_wake_decision_at(&repo, "2026-08-10T01:01:00Z")
        .is_none());
    write_pm_pause_fixture(&repo, false);
    assert!(runtime
        .pm_agent_idle_wake_decision_at(&repo, "2026-08-10T01:02:00Z")
        .is_some());

    runtime.observe_provider_api_error(id, Some("Resuming work\n› "));
    assert_eq!(
        runtime.window_status(id),
        Some(WindowProcessStatus::Running)
    );
    runtime.observe_provider_api_error(id, Some(screen));
    runtime.observe_provider_api_error(id, Some("Resuming work\n› "));
    assert!(runtime
        .pm_agent_idle_wake_decision_at(&repo, "2026-08-10T02:00:00Z")
        .is_none());
}

/// AC-3: use the final composed status, including human/quota overlays.
#[test]
fn agent_idle_wake_excludes_waiting_and_waiting_release() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, _) = pm_wake_fixture(&temp);
    let id = "tab-1::other-window";
    runtime.handle_runtime_hook_event(runtime_hook_state("running", "other-session"));
    runtime.handle_runtime_hook_event(runtime_hook_state_for_event(
        "waiting",
        "PreToolUse",
        "other-session",
    ));
    assert!(runtime
        .pm_agent_idle_wake_decision_at(&repo, "2026-08-10T01:00:00Z")
        .is_none());
    runtime.handle_runtime_hook_event(runtime_hook_state("idle", "other-session"));
    assert!(runtime
        .pm_agent_idle_wake_decision_at(&repo, "2026-08-10T01:00:00Z")
        .is_none());

    runtime.handle_runtime_hook_event(runtime_hook_state("running", "other-session"));
    runtime
        .window_approval_waiting
        .insert(id.into(), Default::default());
    runtime
        .window_hook_states
        .insert(id.into(), WindowProcessStatus::Idle);
    assert_eq!(
        runtime.recompute_window_state(id),
        Some(WindowProcessStatus::Waiting)
    );
    assert!(runtime
        .pm_agent_idle_wake_decision_at(&repo, "2026-08-10T01:00:00Z")
        .is_none());
    runtime.window_approval_waiting.remove(id);
    runtime.recompute_window_state(id);
    assert!(runtime
        .pm_agent_idle_wake_decision_at(&repo, "2026-08-10T01:00:00Z")
        .is_none());

    runtime.handle_runtime_hook_event(runtime_hook_state("running", "other-session"));
    runtime.provider_quota_holds.insert(
        id.into(),
        gwt::SchedulerFailure::ProviderUsageLimit {
            provider: "codex".into(),
            resets_at: None,
            evidence: None,
        },
    );
    runtime
        .window_hook_states
        .insert(id.into(), WindowProcessStatus::Idle);
    assert_eq!(
        runtime.recompute_window_state(id),
        Some(WindowProcessStatus::Waiting)
    );
    assert!(runtime
        .pm_agent_idle_wake_decision_at(&repo, "2026-08-10T01:00:00Z")
        .is_none());
}

/// AC-5: no inbox snapshot is needed when the PM turn ends; clock quietness
/// remains authoritative, and a held signal is consumed exactly once.
#[test]
fn agent_idle_wake_survives_busy_pm_and_recent_loop_clock() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, pm_id) = pm_wake_fixture(&temp);
    let loop_path = gwt::pm_registry::pm_loop_state_path_for_repo_path(&repo);
    gwt::pm_registry::save_pm_loop_state(
        &loop_path,
        &gwt::pm_registry::PmLoopState {
            last_continued_at: Some("2026-08-10T01:00:00Z".into()),
            ..Default::default()
        },
    )
    .unwrap();
    runtime.handle_runtime_hook_event(runtime_hook_state(
        "running",
        &registered_pm_session_id(&repo),
    ));
    runtime.handle_runtime_hook_event(runtime_hook_state("running", "other-session"));
    runtime.handle_runtime_hook_event(runtime_hook_state("idle", "other-session"));
    assert!(
        runtime
            .pm_agent_idle_wake_decision_at(&repo, "2026-08-10T02:00:00Z")
            .is_none(),
        "busy is retained even past the old stuck-pane override"
    );
    assert!(gwt::pm_registry::load_pm_loop_state(&loop_path)
        .unwrap()
        .last_wake_at
        .is_none());
    runtime.handle_runtime_hook_event(runtime_hook_state("idle", &registered_pm_session_id(&repo)));
    assert!(
        runtime
            .pm_agent_idle_wake_decision_at(&repo, "2026-08-10T01:00:30Z")
            .is_none(),
        "Stop does not bypass quiet clocks"
    );
    let decision = runtime
        .pm_agent_idle_wake_decision_at(&repo, "2026-08-10T01:01:00Z")
        .expect("first quiet after the turn delivers the held edge");
    assert_eq!(decision.window_id, pm_id);
    assert!(runtime
        .pm_agent_idle_wake_decision_at(&repo, "2026-08-10T02:00:00Z")
        .is_none());
}

/// AC-1: the shared composer guard retains the idle signal, and the final
/// payload stays one bounded UTF-8 line even for a long window title.
#[test]
fn agent_idle_wake_holds_composer_and_bounds_the_delivered_prompt() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, pm_id) = pm_wake_fixture(&temp);
    let _pane = attach_live_pm_pane(&mut runtime, &pm_id);
    runtime
        .tab_mut("tab-1")
        .unwrap()
        .workspace
        .set_purpose_title("other-window", Some("担当\n".repeat(400)));
    runtime.terminal_input_events(&pm_id, "unfinished prompt");
    runtime.handle_runtime_hook_event(runtime_hook_state("running", "other-session"));
    runtime.handle_runtime_hook_event(runtime_hook_state("idle", "other-session"));
    assert!(runtime
        .pm_agent_idle_wake_decision_at(&repo, "2026-08-10T01:00:00Z")
        .is_none());
    runtime.terminal_input_events(&pm_id, "\u{15}");
    assert!(
        runtime
            .pm_agent_idle_wake_decision_at(&repo, "2026-08-10T01:00:00Z")
            .is_none(),
        "queued composer clearing must wait for the owner's input ACK"
    );
    drain_browser_owner_input(&mut runtime);
    let decision = runtime
        .pm_agent_idle_wake_decision_at(&repo, "2026-08-10T01:00:00Z")
        .expect("clearing the composer retains the edge");
    let prompt = decision.delivery_prompt();
    assert!(prompt.len() <= 960, "{} bytes", prompt.len());
    assert!(prompt.ends_with('\r'));
    assert!(!prompt[..prompt.len() - 1].contains(['\n', '\r']));
}

/// T-093 (FR-012): a parked PM is woken by a NeedsHuman transition, the wake
/// targets exactly the registered PM's pane, and the loop budget is re-armed.
#[test]
fn pm_wake_targets_only_the_registered_pm_pane_on_new_needs_human() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, pm_window_id) = pm_wake_fixture(&temp);

    // Parked long ago: budget exhausted, last continuation stale.
    let loop_path = gwt::pm_registry::pm_loop_state_path_for_repo_path(&repo);
    gwt::pm_registry::save_pm_loop_state(
        &loop_path,
        &gwt::pm_registry::PmLoopState {
            consecutive_continuations: 12,
            last_continued_at: Some("2026-08-08T00:00:00Z".to_string()),
            ..gwt::pm_registry::PmLoopState::default()
        },
    )
    .expect("seed parked loop state");

    // Baseline observation: never wakes, only records what is already there.
    let baseline = [pm_wake_inbox_item(41, gwt::MonitorInboxState::Queued)];
    assert!(
        runtime
            .pm_wake_decision_at(&repo, &baseline, "2026-08-08T01:00:00Z")
            .is_none(),
        "the first observation is a baseline, not a wake"
    );

    // A new NeedsHuman row after the baseline is a wake.
    let now_with_escalation = [
        pm_wake_inbox_item(41, gwt::MonitorInboxState::Queued),
        pm_wake_inbox_item(42, gwt::MonitorInboxState::NeedsHuman),
    ];
    let decision = runtime
        .pm_wake_decision_at(&repo, &now_with_escalation, "2026-08-08T01:01:00Z")
        .expect("a new NeedsHuman row must wake the parked PM");
    assert_eq!(
        decision.window_id, pm_window_id,
        "the wake reaches the registered PM pane and nothing else"
    );
    assert!(
        decision.prompt.contains("issue.monitor.status"),
        "the prompt instructs one reconcile cycle: {}",
        decision.prompt
    );
    assert!(
        decision.prompt.ends_with('\r'),
        "the prompt must submit itself"
    );

    let rearmed = gwt::pm_registry::load_pm_loop_state(&loop_path).expect("loop state");
    assert_eq!(
        rearmed.consecutive_continuations, 0,
        "a wake re-arms the parked loop budget"
    );

    // The same snapshot again is consumed: no second wake for old news.
    assert!(
        runtime
            .pm_wake_decision_at(&repo, &now_with_escalation, "2026-08-08T02:00:00Z")
            .is_none(),
        "an already-woken signal set must not wake twice"
    );
}

/// T-093: while the loop is (recently) active the wake is suppressed but the
/// signal is retained, so a floor-stopped loop is still revived later.
#[test]
fn pm_wake_suppression_during_active_loop_retries_on_the_next_snapshot() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, _pm_window_id) = pm_wake_fixture(&temp);

    let loop_path = gwt::pm_registry::pm_loop_state_path_for_repo_path(&repo);
    gwt::pm_registry::save_pm_loop_state(
        &loop_path,
        &gwt::pm_registry::PmLoopState {
            consecutive_continuations: 3,
            last_continued_at: Some("2026-08-08T01:00:30Z".to_string()),
            ..gwt::pm_registry::PmLoopState::default()
        },
    )
    .expect("seed active loop state");

    assert!(
        runtime
            .pm_wake_decision_at(&repo, &[], "2026-08-08T01:00:40Z")
            .is_none(),
        "baseline"
    );
    let escalated = [pm_wake_inbox_item(42, gwt::MonitorInboxState::NeedsHuman)];
    assert!(
        runtime
            .pm_wake_decision_at(&repo, &escalated, "2026-08-08T01:00:50Z")
            .is_none(),
        "an actively-looping PM handles the event itself; no interrupt"
    );
    // The next snapshot after the interval elapses still carries the (unconsumed)
    // signal and wakes.
    assert!(
        runtime
            .pm_wake_decision_at(&repo, &escalated, "2026-08-08T01:02:00Z")
            .is_some(),
        "a retained signal wakes once the loop has gone quiet"
    );
}

/// Issue #4258 AC-1/AC-2/AC-3: a quiet loop clock is not enough — a PM pane
/// that is mid-turn (Running) or at a prompt (Waiting) holds the delta wake,
/// and the held signals fire together once the pane is Idle.
#[test]
fn pm_wake_holds_the_delta_while_the_pm_pane_is_busy_and_fires_once_idle() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, pm_window_id) = pm_wake_fixture(&temp);
    let loop_path = gwt::pm_registry::pm_loop_state_path_for_repo_path(&repo);
    gwt::pm_registry::save_pm_loop_state(
        &loop_path,
        &gwt::pm_registry::PmLoopState {
            last_continued_at: Some("2026-08-08T01:00:00Z".to_string()),
            ..gwt::pm_registry::PmLoopState::default()
        },
    )
    .expect("seed quiet loop state");
    assert!(runtime
        .pm_wake_decision_at(&repo, &[], "2026-08-08T01:01:30Z")
        .is_none());

    runtime
        .window_hook_states
        .insert(pm_window_id.clone(), WindowProcessStatus::Running);
    let first = [pm_wake_inbox_item(42, gwt::MonitorInboxState::NeedsHuman)];
    assert!(
        runtime
            .pm_wake_decision_at(&repo, &first, "2026-08-08T01:02:00Z")
            .is_none(),
        "a Running PM pane must not be interrupted by a delta wake"
    );

    runtime
        .window_hook_states
        .insert(pm_window_id.clone(), WindowProcessStatus::Waiting);
    let second = [
        pm_wake_inbox_item(42, gwt::MonitorInboxState::NeedsHuman),
        pm_wake_inbox_item(43, gwt::MonitorInboxState::NeedsHuman),
    ];
    assert!(
        runtime
            .pm_wake_decision_at(&repo, &second, "2026-08-08T01:02:30Z")
            .is_none(),
        "a Waiting PM pane would read the wake as its prompt answer"
    );
    assert!(
        gwt::pm_registry::load_pm_loop_state(&loop_path)
            .expect("loop state")
            .last_wake_at
            .is_none(),
        "a held wake must not stamp the wake clock"
    );

    runtime.window_hook_states.remove(&pm_window_id);
    let decision = runtime
        .pm_wake_decision_at(&repo, &second, "2026-08-08T01:02:40Z")
        .expect("the held delta fires once the PM pane is Idle");
    assert_eq!(decision.window_id, pm_window_id);
    assert!(
        decision.prompt.contains("needs_human:42") && decision.prompt.contains("needs_human:43"),
        "signals held across the busy period arrive as one prompt: {}",
        decision.prompt
    );
}

/// Issue #4258 AC-1/AC-3: the periodic wake is held by a busy PM pane the
/// same way, and fires on the first tick after the pane is Idle.
#[test]
fn periodic_wake_holds_while_the_pm_pane_is_busy_and_fires_once_idle() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, pm_window_id) = pm_wake_fixture(&temp);
    seed_quiet_standing_supervision(&repo);
    // Quiet for the 60s interval, but well inside the busy-deferral bound.
    let loop_path = gwt::pm_registry::pm_loop_state_path_for_repo_path(&repo);
    gwt::pm_registry::save_pm_loop_state(
        &loop_path,
        &gwt::pm_registry::PmLoopState {
            last_continued_at: Some("2026-08-10T00:58:30Z".to_string()),
            ..gwt::pm_registry::PmLoopState::default()
        },
    )
    .expect("seed recently quiet loop");

    for busy in [WindowProcessStatus::Running, WindowProcessStatus::Waiting] {
        runtime
            .window_hook_states
            .insert(pm_window_id.clone(), busy);
        assert!(
            runtime
                .pm_periodic_wake_decision_at(&repo, "2026-08-10T01:00:00Z")
                .is_none(),
            "a {busy:?} PM pane must not receive the scheduled tick"
        );
    }
    assert!(
        gwt::pm_registry::load_pm_loop_state(&loop_path)
            .expect("loop state")
            .last_wake_at
            .is_none(),
        "a held tick must not stamp the wake clock"
    );

    runtime.window_hook_states.remove(&pm_window_id);
    let decision = runtime
        .pm_periodic_wake_decision_at(&repo, "2026-08-10T01:00:10Z")
        .expect("the first tick after the pane is Idle wakes the PM");
    assert_eq!(decision.window_id, pm_window_id);
}

/// Issue #4258 AC-4: a pane stuck on Running (a missed Stop hook, #3809)
/// cannot hold wakes forever — past the bound the wake fires anyway. A
/// Waiting pane never gets that override: the injected text would answer
/// its prompt.
#[test]
fn pm_wake_busy_deferral_is_bounded_for_running_but_not_for_waiting() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, pm_window_id) = pm_wake_fixture(&temp);
    // Last loop activity an hour ago: far past the deferral bound.
    seed_quiet_standing_supervision(&repo);

    runtime
        .window_hook_states
        .insert(pm_window_id.clone(), WindowProcessStatus::Waiting);
    assert!(
        runtime
            .pm_periodic_wake_decision_at(&repo, "2026-08-10T01:00:00Z")
            .is_none(),
        "a Waiting PM pane is never overridden"
    );

    runtime
        .window_hook_states
        .insert(pm_window_id.clone(), WindowProcessStatus::Running);
    runtime.window_last_output_at.insert(
        pm_window_id.clone(),
        "2026-08-10T00:59:59Z".parse().unwrap(),
    );
    assert!(
        runtime
            .pm_periodic_wake_decision_at(&repo, "2026-08-10T01:00:00Z")
            .is_none(),
        "an old loop clock must not interrupt a PM that is still producing output"
    );
    runtime.window_last_output_at.remove(&pm_window_id);
    let decision = runtime
        .pm_periodic_wake_decision_at(&repo, "2026-08-10T01:00:00Z")
        .expect("a Running pane past the deferral bound is woken anyway");
    assert_eq!(decision.window_id, pm_window_id);
    assert!(
        decision.prompt.is_ascii(),
        "the canonical system prompt must survive the real Windows provider unchanged"
    );

    seed_quiet_standing_supervision(&repo);
    let _pane = attach_live_pm_pane(&mut runtime, &pm_window_id);
    let physical = owner_runtime_probe(&runtime, &pm_window_id);
    let owner = project_owner_fixture(&mut runtime, &pm_window_id);
    let running = owner_runtime_status_event(&owner, &physical, "Running", "PreToolUse");
    runtime.handle_project_owner_event(
        &runtime.test_context(),
        1,
        owner.client().identity().unwrap(),
        running,
    );
    runtime.window_last_output_at.remove(&pm_window_id);
    let runtime_path =
        gwt_agent::runtime_state_path(&runtime.sessions_dir, &registered_pm_session_id(&repo));
    let mut observed = gwt_agent::SessionRuntimeState::load(&runtime_path)
        .expect("the actual registered PM's physical runtime record");
    observed.status = gwt_agent::AgentStatus::Running;
    observed.runtime_incarnation = Some(runtime.runtimes[&pm_window_id].incarnation);
    observed.source_event = Some("Stop".into());
    observed.last_activity_at = "2026-08-10T00:00:00Z".parse().unwrap();
    observed.active_tool_calls = Some(Default::default());
    observed.save(&runtime_path).unwrap();
    assert!(runtime.pm_periodic_wake_decision_at(&repo, "2026-08-10T01:00:00Z").is_none(),
        "a real Running turn, including resident Stop continuation, must not be aged into an idle prompt");
    observed.status = gwt_agent::AgentStatus::Idle;
    observed.last_completed_hook_event_at = Some(observed.updated_at);
    observed.save(&runtime_path).unwrap();
    assert!(
        runtime
            .pm_periodic_wake_decision_at(&repo, "2026-08-10T01:00:00Z")
            .is_some(),
        "an exact completed Idle sidecar recovers a stale GUI Running observation"
    );
}

#[test]
fn pm_wake_next_decision_reloads_updated_loop_interval() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, pm_window_id) = pm_wake_fixture(&temp);
    let prefs_path = gwt::pm_registry::pm_prefs_path_for_repo_path(&repo);
    gwt::pm_registry::mutate_pm_prefs(&prefs_path, |prefs| {
        prefs.settings.loop_interval_secs = 60;
    })
    .expect("seed sixty-second interval");
    let registration_before = gwt::pm_registry::load_pm_prefs(&prefs_path)
        .expect("load seeded prefs")
        .registration;
    let loop_path = gwt::pm_registry::pm_loop_state_path_for_repo_path(&repo);
    gwt::pm_registry::save_pm_loop_state(
        &loop_path,
        &gwt::pm_registry::PmLoopState {
            last_continued_at: Some("2026-08-08T01:00:00Z".to_string()),
            ..gwt::pm_registry::PmLoopState::default()
        },
    )
    .expect("seed active loop state");

    assert!(
        runtime
            .pm_wake_decision_at(&repo, &[], "2026-08-08T01:00:20Z")
            .is_none(),
        "first snapshot is the baseline"
    );
    let escalated = [pm_wake_inbox_item(42, gwt::MonitorInboxState::NeedsHuman)];
    assert!(
        runtime
            .pm_wake_decision_at(&repo, &escalated, "2026-08-08T01:00:30Z")
            .is_none(),
        "sixty-second interval suppresses the retained signal"
    );

    gwt::pm_registry::mutate_pm_prefs(&prefs_path, |prefs| {
        prefs.settings.loop_interval_secs = 10;
    })
    .expect("lower loop interval");

    let decision = runtime
        .pm_wake_decision_at(&repo, &escalated, "2026-08-08T01:00:30Z")
        .expect("next wake decision must reload the ten-second interval");
    assert_eq!(decision.window_id, pm_window_id);
    assert!(
        runtime
            .project_state(&runtime.test_context())
            .unwrap()
            .pending_pm_launches
            .is_empty(),
        "wake must not restart PM"
    );
    assert_eq!(
        gwt::pm_registry::load_pm_prefs(&prefs_path)
            .expect("reload PM prefs")
            .registration,
        registration_before,
        "the hot interval update must preserve the live registration"
    );
}

/// T-093 negative space: no registration, a dead PM pane, or a disabled
/// Monitor never wake anything — and never target another session's pane.
#[test]
fn pm_wake_never_fires_without_a_live_registered_pm_or_with_monitor_off() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, pm_window_id) = pm_wake_fixture(&temp);

    assert!(
        runtime
            .pm_wake_decision_at(&repo, &[], "2026-08-08T01:00:00Z")
            .is_none(),
        "baseline"
    );
    let escalated = [pm_wake_inbox_item(42, gwt::MonitorInboxState::NeedsHuman)];

    // Monitor off: the user parked the project; stay silent.
    let monitor_prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let mut monitor_prefs = gwt::load_scheduler_prefs(&monitor_prefs_path).expect("prefs");
    monitor_prefs.enabled = false;
    gwt::save_scheduler_prefs(&monitor_prefs_path, &monitor_prefs).expect("save prefs");
    assert!(
        runtime
            .pm_wake_decision_at(&repo, &escalated, "2026-08-08T01:01:00Z")
            .is_none(),
        "a disabled Monitor must not wake the PM"
    );
    monitor_prefs.enabled = true;
    gwt::save_scheduler_prefs(&monitor_prefs_path, &monitor_prefs).expect("save prefs");

    // Dead PM pane: the crash-resume path owns recovery, not the wake path.
    runtime.active_agent_sessions.remove(&pm_window_id);
    let escalated_more = [
        pm_wake_inbox_item(42, gwt::MonitorInboxState::NeedsHuman),
        pm_wake_inbox_item(43, gwt::MonitorInboxState::NeedsHuman),
    ];
    assert!(
        runtime
            .pm_wake_decision_at(&repo, &escalated_more, "2026-08-08T01:02:00Z")
            .is_none(),
        "a dead PM pane is never woken (and no other pane is targeted)"
    );

    // No registration at all: nothing to wake.
    let prefs_path = gwt::pm_registry::pm_prefs_path_for_repo_path(&repo);
    gwt::pm_registry::deregister_pm(&prefs_path, &registered_pm_session_id(&repo))
        .expect("deregister");
    let escalated_again = [
        pm_wake_inbox_item(42, gwt::MonitorInboxState::NeedsHuman),
        pm_wake_inbox_item(43, gwt::MonitorInboxState::NeedsHuman),
        pm_wake_inbox_item(44, gwt::MonitorInboxState::NeedsHuman),
    ];
    assert!(
        runtime
            .pm_wake_decision_at(&repo, &escalated_again, "2026-08-08T01:03:00Z")
            .is_none(),
        "no registration, no wake"
    );
}

/// SPEC-3431 FR-021 (review fix): an explicit "Open PM" click starts the PM
/// even while the crash-backoff floor is in the future — the floor damps only
/// the automatic respawn ladder, never the user's own button.
#[test]
fn explicit_pm_open_bypasses_the_crash_backoff_floor() {
    let _pm_gate = super::super::pm::test_gate::PmEnsureTestGuard::enable();
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    // Issue #4375: hold the blocking queue so the accepted PM preparation
    // gate can be observed without running Git in the remote-less fixture.
    runtime.blocking_tasks = BlockingTaskSpawner::queued().0;

    // A crashed PM registration whose backoff floor is far in the future, with
    // no live pane and no materializable session (forces the fresh-spawn arm).
    let prefs_path = gwt::pm_registry::pm_prefs_path_for_repo_path(&repo);
    let mut registration = pm_registration_fixture("pm-session-crashed", &repo);
    registration.consecutive_crashes = 3;
    registration.next_not_before = Some("2999-01-01T00:00:00Z".to_string());
    gwt::pm_registry::try_register_pm(&prefs_path, registration, |_| false)
        .expect("seed crashed registration");

    let automatic =
        runtime.ensure_pm_agent_for_tab("tab-1", super::super::pm::PmEnsureTrigger::Automatic);
    assert!(
        runtime
            .project_state(&runtime.test_context())
            .unwrap()
            .pending_pm_launches
            .is_empty(),
        "the automatic ladder must keep honouring the backoff floor"
    );
    assert!(
        runtime
            .project_state(&runtime.test_context())
            .unwrap()
            .pending_pm_worktree_preparations
            .is_empty(),
        "the backoff floor must stop the automatic ladder before it prepares the worktree"
    );
    drop(automatic);

    runtime.ensure_pm_agent_for_tab("tab-1", super::super::pm::PmEnsureTrigger::Explicit);

    assert!(
        runtime
            .project_state(&runtime.test_context())
            .unwrap()
            .pending_pm_worktree_preparations
            .contains(&repo),
        "FR-021: the explicit launcher must prepare the PM worktree despite the backoff floor"
    );
}

/// SPEC-3431 T-093 (review fix): a PM that a human just prompted is busy with
/// that conversation — monitor activity must not be injected into it; the
/// signal is retained and delivered once the conversation has gone quiet.
#[test]
fn pm_wake_defers_to_an_active_human_conversation() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, _pm_window_id) = pm_wake_fixture(&temp);

    let loop_path = gwt::pm_registry::pm_loop_state_path_for_repo_path(&repo);
    gwt::pm_registry::save_pm_loop_state(
        &loop_path,
        &gwt::pm_registry::PmLoopState {
            last_user_prompt_at: Some("2026-08-08T01:00:00Z".to_string()),
            ..gwt::pm_registry::PmLoopState::default()
        },
    )
    .expect("seed conversation state");

    assert!(
        runtime
            .pm_wake_decision_at(&repo, &[], "2026-08-08T01:00:05Z")
            .is_none(),
        "baseline"
    );
    let escalated = [pm_wake_inbox_item(42, gwt::MonitorInboxState::NeedsHuman)];
    assert!(
        runtime
            .pm_wake_decision_at(&repo, &escalated, "2026-08-08T01:00:10Z")
            .is_none(),
        "a PM in an active human conversation must not receive injected input"
    );
    assert!(
        runtime
            .pm_wake_decision_at(&repo, &escalated, "2026-08-08T01:02:00Z")
            .is_some(),
        "the retained signal wakes once the conversation has gone quiet"
    );
}

#[test]
fn malformed_or_old_quiet_timestamps_can_select_a_prompt_but_never_refresh_head() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let _gwt_home = ScopedGwtHome::set(temp.path().join(".gwt"));
    let (repo, mut runtime, _pm_window_id) = pm_wake_fixture(&temp);
    let origin = temp.path().join("wake-origin.git");
    run_git(
        temp.path(),
        &["init", "--bare", origin.to_str().expect("origin path")],
    );
    run_git(
        &repo,
        &[
            "remote",
            "set-url",
            "origin",
            origin.to_str().expect("origin"),
        ],
    );
    run_git(&repo, &["config", "user.name", "Wake Test"]);
    run_git(&repo, &["config", "user.email", "wake@example.com"]);
    run_git(&repo, &["checkout", "-b", "develop"]);
    fs::write(repo.join("README.md"), "A\n").expect("write A");
    run_git(&repo, &["add", "README.md"]);
    run_git(&repo, &["commit", "-qm", "A"]);
    run_git(&repo, &["push", "-u", "origin", "develop"]);
    let pm_worktree = create_detached_pm_worktree_fixture(&repo);
    let commit_a = git_stdout(&pm_worktree, &["rev-parse", "HEAD"]);
    fs::write(repo.join("README.md"), "B\n").expect("write B");
    run_git(&repo, &["commit", "-am", "B"]);
    run_git(&repo, &["push", "origin", "develop"]);
    gwt::save_scheduler_prefs(
        &gwt::scheduler_prefs_path_for_repo_path(&repo),
        &gwt::SchedulerPrefs {
            enabled: true,
            ..gwt::SchedulerPrefs::default()
        },
    )
    .expect("monitor prefs for stable remote identity");
    let prefs_path = gwt::pm_registry::pm_prefs_path_for_repo_path(&repo);
    gwt::pm_registry::try_register_pm(
        &prefs_path,
        pm_registration_fixture("pm-session-live", &pm_worktree),
        |_| false,
    )
    .expect("register canonical PM");
    gwt::pm_registry::save_pm_loop_state(
        &gwt::pm_registry::pm_loop_state_path_for_repo_path(&repo),
        &gwt::pm_registry::PmLoopState {
            last_continued_at: Some("malformed".to_string()),
            last_user_prompt_at: Some("2020-01-01T00:00:00Z".to_string()),
            ..gwt::pm_registry::PmLoopState::default()
        },
    )
    .expect("quiet state");

    assert!(runtime
        .pm_wake_decision_at(&repo, &[], "2026-08-29T00:00:00Z")
        .is_none());
    assert!(runtime
        .pm_wake_decision_at(
            &repo,
            &[pm_wake_inbox_item(42, gwt::MonitorInboxState::NeedsHuman)],
            "2026-08-29T00:01:00Z",
        )
        .is_some());
    assert_eq!(
        git_stdout(&pm_worktree, &["rev-parse", "HEAD"]),
        commit_a,
        "quiet-time prompt selection has no fetch or re-point authority"
    );
}

/// Issue #3497: the PM must come up on a bare-layout project — a project
/// root that is not itself a git repository but contains the bare `<name>.git`
/// the worktrees hang off. The launch paths resolve this layout through
/// `main_worktree_root`; the PM worktree preparation used the raw project
/// root and died with "not a git repository", leaving the PM silently absent.
#[test]
fn pm_spawn_prepares_the_worktree_for_a_bare_layout_project() {
    let _pm_gate = super::super::pm::test_gate::PmEnsureTestGuard::enable();
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let canonical_home = fs::canonicalize(temp.path()).expect("canonical test home");
    let _home = ScopedGwtHome::set(&canonical_home);
    let _gwt_home = ScopedGwtHome::set(canonical_home.join(".gwt"));

    // A seed repository with one commit, cloned bare into the layout the
    // user actually opens: parent/ (not a repo) containing parent/repo.git.
    let seed = temp.path().join("seed");
    fs::create_dir_all(&seed).expect("seed dir");
    init_repo_with_initial_commit(&seed);
    run_git(&seed, &["branch", "-M", "develop"]);
    let parent = temp.path().join("parent");
    fs::create_dir_all(&parent).expect("parent dir");
    let clone = gwt_core::process::hidden_command("git")
        .args([
            "clone",
            "--bare",
            seed.to_str().expect("seed utf8"),
            parent.join("repo.git").to_str().expect("bare utf8"),
        ])
        .output()
        .expect("run git clone");
    assert!(
        clone.status.success(),
        "bare clone failed: {}",
        String::from_utf8_lossy(&clone.stderr)
    );

    let tab = sample_project_tab("tab-1", "Repo", parent.clone(), ProjectKind::Git, &[]);
    let (mut runtime, recorded_events) =
        sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));

    runtime.ensure_pm_agent_for_tab("tab-1", super::super::pm::PmEnsureTrigger::Explicit);

    drain_pm_worktree_preparation(&mut runtime, &recorded_events);

    assert!(
        !runtime
            .project_state(&runtime.test_context())
            .unwrap()
            .pending_pm_launches
            .is_empty(),
        "the PM spawn must survive the bare layout instead of dying on \
         worktree preparation"
    );
}

/// Issue #3505 / FR-108(b): the periodic wake re-arms a quiet PM when
/// standing supervision work exists — no new signal delta required — and the
/// wake clock keeps it from stacking prompts inside one quiet window.
#[test]
fn periodic_wake_rearms_a_quiet_pm_with_standing_work() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, pm_window_id) = pm_wake_fixture(&temp);

    // Standing supervision work: one launched issue in the durable prefs.
    let monitor_prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let mut monitor = test_monitor_with_prefs(
        gwt::SchedulerConfig {
            enabled: true,
            max_active: 2,
            ..gwt::SchedulerConfig::default()
        },
        gwt::load_scheduler_prefs(&monitor_prefs_path).expect("prefs"),
    );
    gwt::scan_scheduler_candidates(
        &mut monitor,
        &[pm_wake_inbox_item(42, gwt::MonitorInboxState::Queued).issue],
        "2026-08-10T00:00:00Z",
    );
    monitor.complete_active_launch(42, "tab-1::other-window");
    gwt::save_scheduler_prefs(&monitor_prefs_path, &monitor.prefs()).expect("save prefs");

    // Quiet loop: parked long ago.
    let loop_path = gwt::pm_registry::pm_loop_state_path_for_repo_path(&repo);
    gwt::pm_registry::save_pm_loop_state(
        &loop_path,
        &gwt::pm_registry::PmLoopState {
            consecutive_continuations: 12,
            last_continued_at: Some("2026-08-10T00:00:00Z".to_string()),
            ..gwt::pm_registry::PmLoopState::default()
        },
    )
    .expect("seed loop state");

    let decision = runtime
        .pm_periodic_wake_decision_at(&repo, "2026-08-10T01:00:00Z")
        .expect("standing work must periodically wake a quiet PM");
    assert_eq!(decision.window_id, pm_window_id);
    assert!(decision.prompt.contains("issue.monitor.status"));
    assert!(decision.prompt.ends_with('\r'));

    let rearmed = gwt::pm_registry::load_pm_loop_state(&loop_path).expect("state");
    assert_eq!(rearmed.consecutive_continuations, 0, "budget re-armed");
    assert!(rearmed.last_wake_at.is_some(), "wake clock stamped");

    // The wake clock suppresses an immediate repeat.
    assert!(
        runtime
            .pm_periodic_wake_decision_at(&repo, "2026-08-10T01:00:10Z")
            .is_none(),
        "one quiet window gets at most one injected prompt"
    );
}

/// common-pm-per-terminal AC-020: with the overall PM in use, a PM is woken by
/// a change, by open work that stays the same for long, and by nothing else.
#[test]
fn with_the_overall_pm_a_quiet_project_is_left_alone_until_something_changes() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, _) = pm_wake_fixture(&temp);
    gwt::overall_pm::set_enabled(true).unwrap();
    let mut monitor = test_monitor_with_prefs(
        gwt::SchedulerConfig::default(),
        gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&repo)).unwrap(),
    );
    let candidates = [42, 43].map(|number| {
        let mut issue = pm_wake_inbox_item(number, gwt::MonitorInboxState::Queued).issue;
        issue.number = number;
        issue
    });
    monitor.terminal_queue_push(&[42, 43], "test", "2026-12-26T00:00:00Z");
    gwt::scan_scheduler_candidates(&mut monitor, &candidates, "2026-12-26T00:00:00Z");
    assert_eq!(monitor.inbox.len(), 2);
    let mut woken = |monitor: &gwt::SchedulerState, time: &str| {
        let now = format!("2026-12-26T{time}:00Z");
        let tick = gwt::pm_quiet::Tick::read(
            &repo,
            monitor,
            None,
            &Default::default(),
            &now,
            Default::default,
        );
        runtime
            .pm_periodic_wake_decision_for_monitor_with_tick_at(&repo, monitor, &now, &tick)
            .is_ok()
    };

    assert!(woken(&monitor, "01:00"));
    assert!(!woken(&monitor, "01:05"));
    assert!(!woken(&monitor, "01:29"));
    assert!(woken(&monitor, "01:30"), "open work stood still for long");
    monitor.escalate_to_needs_human(42, gwt::NeedsHumanKind::UserChoiceRequired, "choose");
    assert!(woken(&monitor, "01:35"));
    assert!(!woken(&monitor, "01:40"));
    monitor.escalate_to_needs_human(43, gwt::NeedsHumanKind::UserChoiceRequired, "choose");
    assert!(woken(&monitor, "01:45"));
    assert!(!woken(&monitor, "23:00"), "all of it waits for the user");
    // Somebody writes an Issue on GitHub that nobody queued yet.
    let cache = gwt::issue_cache::issue_cache_root_for_repo_path_or_detached(&repo);
    gwt_github::Cache::new(cache)
        .write_snapshot(&super::sample_issue_snapshot(44, "New", &[], "", ""))
        .unwrap();
    assert!(woken(&monitor, "23:01"));
    let loop_path = gwt::pm_registry::pm_loop_state_path_for_repo_path(&repo);
    let is_one_round = || {
        let state = gwt::pm_registry::load_pm_loop_state(&loop_path);
        state.expect("loop state").is_one_round
    };
    assert!(!is_one_round());

    gwt::overall_pm::set_enabled(false).unwrap();
    assert!(
        woken(&monitor, "23:05"),
        "off, it looks on its own after a while"
    );
    assert!(is_one_round());
    assert!(!woken(&monitor, "23:06"), "and less often after each look");
    assert!(woken(&monitor, "23:07"));

    // A project whose daemon scans: the saved state holds no Issues, so what
    // the daemon published last counts.
    gwt::overall_pm::set_enabled(true).unwrap();
    let saved = test_monitor_with_prefs(gwt::SchedulerConfig::default(), monitor.prefs());
    assert!(saved.inbox.is_empty());
    let standing = std::cell::RefCell::new(std::collections::BTreeSet::new());
    let criteria = std::cell::RefCell::new(None);
    let old = std::cell::RefCell::new(std::collections::BTreeSet::new());
    let reason = |state, gone: [u64; 1]| {
        let mut rows = vec![pm_wake_inbox_item(42, state)];
        rows[0].criteria_change = criteria.borrow().clone();
        let now = "2026-12-27T00:00:00Z";
        let premises = gwt::decision_premises::Premises {
            gone_issues: gone.into(),
            old: old.borrow().clone(),
        };
        let tick = gwt::pm_quiet::Tick::read(&repo, &saved, Some(rows), &premises, now, || {
            standing.borrow().clone()
        });
        let reason = tick.reason(&repo, now);
        if let Some(reason) = &reason {
            tick.woken(&repo, reason, now).unwrap();
        }
        reason
    };
    let round = Some(gwt::pm_quiet::Reason::Round);
    assert_eq!(reason(gwt::MonitorInboxState::Launched, [7]), round);
    assert_eq!(reason(gwt::MonitorInboxState::Launched, [7]), None);
    // A second open question is news although the first still waits, and so is
    // each change of the criteria an agent works on.
    for change in ["question-1", "question-2"] {
        standing.borrow_mut().insert(change.to_string());
        assert_eq!(reason(gwt::MonitorInboxState::Launched, [7]), round);
        assert_eq!(reason(gwt::MonitorInboxState::Launched, [7]), None);
    }
    for revision in ["one", "two"] {
        let change = serde_json::json!({"noticed_at": "2026-12-27T00:00:00Z",
            "revision": revision, "added": ["AC-3"]});
        *criteria.borrow_mut() = Some(serde_json::from_value(change).unwrap());
        assert_eq!(reason(gwt::MonitorInboxState::Launched, [7]), round);
        assert_eq!(reason(gwt::MonitorInboxState::Launched, [7]), None);
    }
    assert_eq!(reason(gwt::MonitorInboxState::AgentFailed, [7]), round);
    assert_eq!(reason(gwt::MonitorInboxState::AgentFailed, [8]), round);
    // Questions that got old are told together, once (decision-queue FR-036).
    *old.borrow_mut() = ["one:1".to_string(), "two:1".to_string()].into();
    assert_eq!(reason(gwt::MonitorInboxState::AgentFailed, [8]), round);
    assert_eq!(reason(gwt::MonitorInboxState::AgentFailed, [8]), None);
}

/// SPEC #4320 AC-3/AC-7: an unresolved Concern is standing supervision work
/// even after the Monitor owner queue and active-launch inventory are empty.
#[test]
fn periodic_wake_rearms_a_quiet_pm_with_an_unresolved_concern() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, pm_window_id) = pm_wake_fixture(&temp);

    gwt_core::concern::ConcernStore::for_repo(&repo)
        .create(
            serde_json::from_value(serde_json::json!({
                "summary": "restored windows remain visible",
                "symptom_measurement": {
                    "kind": "shell_command",
                    "command": "printf '{\"count\":1}'"
                },
                "baseline": {"count": 1},
                "verification_predicate": {
                    "pointer": "/count",
                    "op": "eq",
                    "expected": 0
                },
                "owner_issues": [42]
            }))
            .expect("valid NewConcern fixture"),
        )
        .expect("create unresolved Concern");
    assert!(
        gwt_core::concern::has_unresolved_concerns(&repo).expect("read valid Concern store"),
        "fixture must exercise the readable unresolved-Concern path"
    );

    let loop_path = gwt::pm_registry::pm_loop_state_path_for_repo_path(&repo);
    gwt::pm_registry::save_pm_loop_state(
        &loop_path,
        &gwt::pm_registry::PmLoopState {
            consecutive_continuations: 12,
            last_continued_at: Some("2026-08-10T00:00:00Z".to_string()),
            ..gwt::pm_registry::PmLoopState::default()
        },
    )
    .expect("seed quiet loop");

    let decision = runtime
        .pm_periodic_wake_decision_at(&repo, "2026-08-10T01:00:00Z")
        .expect("an unresolved Concern must periodically wake a quiet PM");
    assert_eq!(decision.window_id, pm_window_id);
}

/// A transient Concern-store read failure must retain supervision eligibility;
/// treating it as an empty store could park the only process that can repair or
/// report the unobservable Concern state.
#[test]
fn periodic_wake_remains_eligible_when_the_concern_store_is_unreadable() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, _pm_window_id) = pm_wake_fixture(&temp);

    let repo_hash = detect_repo_hash(&repo).expect("repo hash");
    let concerns_path = gwt_core::paths::gwt_project_dir(&repo_hash)
        .join("project-state")
        .join("concerns.json");
    fs::create_dir_all(concerns_path.parent().expect("project-state directory"))
        .expect("create project-state directory");
    fs::write(&concerns_path, b"{ malformed concern store")
        .expect("write malformed Concern fixture");

    let loop_path = gwt::pm_registry::pm_loop_state_path_for_repo_path(&repo);
    gwt::pm_registry::save_pm_loop_state(
        &loop_path,
        &gwt::pm_registry::PmLoopState {
            consecutive_continuations: 12,
            last_continued_at: Some("2026-08-10T00:00:00Z".to_string()),
            ..gwt::pm_registry::PmLoopState::default()
        },
    )
    .expect("seed quiet loop");

    assert!(
        runtime
            .pm_periodic_wake_decision_at(&repo, "2026-08-10T01:00:00Z")
            .is_some(),
        "an unreadable Concern store must keep periodic supervision eligible"
    );
}

#[test]
fn periodic_wake_uses_the_scheduled_snapshot_for_queue_only_work() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, pm_window_id) = pm_wake_fixture(&temp);
    let monitor_prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let mut monitor = test_monitor_with_prefs(
        gwt::SchedulerConfig::default(),
        gwt::load_scheduler_prefs(&monitor_prefs_path).expect("prefs"),
    );
    monitor.terminal_queue_push(&[42], "operator", "2026-07-28T00:00:00Z");
    gwt::save_scheduler_prefs(&monitor_prefs_path, &monitor.prefs())
        .expect("persist scheduled queue membership");
    gwt::scan_scheduler_candidates(
        &mut monitor,
        &[pm_wake_inbox_item(42, gwt::MonitorInboxState::Queued).issue],
        "2026-08-10T00:00:00Z",
    );
    let loop_path = gwt::pm_registry::pm_loop_state_path_for_repo_path(&repo);
    gwt::pm_registry::save_pm_loop_state(
        &loop_path,
        &gwt::pm_registry::PmLoopState {
            consecutive_continuations: 12,
            last_continued_at: Some("2026-08-10T00:00:00Z".to_string()),
            ..gwt::pm_registry::PmLoopState::default()
        },
    )
    .expect("seed quiet loop");

    runtime
        .project_state_mut(&runtime.test_context())
        .unwrap()
        .scheduler_scheduled_scans_in_flight
        .insert(monitor_prefs_path.clone());
    let events = runtime.complete_scheduled_scan_for_test(
        &repo,
        &monitor_prefs_path,
        "2026-08-10T01:00:00Z",
        Ok(ScheduledSchedulerScanOutcome::Applied(Box::new(monitor))),
    );
    assert!(events.iter().any(|event| matches!(
        &event.event,
        BackendEvent::SchedulerStatus { status } if status.queue_len == 1
    )));
    assert_eq!(
        gwt::pm_registry::load_pm_loop_state(&loop_path)
            .expect("completion wake state")
            .last_wake_at
            .as_deref(),
        Some("2026-08-10T01:00:00Z"),
        "completion injects one periodic wake for queue-only standing work"
    );
    assert!(
        runtime
            .pm_periodic_wake_decision_at(&repo, "2026-08-10T01:00:10Z")
            .is_none(),
        "the shared wake clock suppresses an immediate duplicate"
    );
    assert!(runtime.active_agent_sessions.contains_key(&pm_window_id));
}

#[test]
fn scheduled_completion_rearms_periodic_wake_for_needs_human_work() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, _pm_window_id) = pm_wake_fixture(&temp);
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let mut monitor = test_monitor_with_prefs(
        gwt::SchedulerConfig::default(),
        gwt::load_scheduler_prefs(&prefs_path).expect("prefs"),
    );
    gwt::scan_scheduler_candidates(
        &mut monitor,
        &[pm_wake_inbox_item(42, gwt::MonitorInboxState::Queued).issue],
        "2026-08-10T00:00:00Z",
    );
    monitor.escalate_to_needs_human(
        42,
        gwt::NeedsHumanKind::UserChoiceRequired,
        "operator decision required",
    );
    gwt::save_scheduler_prefs(&prefs_path, &monitor.prefs()).expect("needs-human prefs");
    let loop_path = gwt::pm_registry::pm_loop_state_path_for_repo_path(&repo);
    gwt::pm_registry::save_pm_loop_state(
        &loop_path,
        &gwt::pm_registry::PmLoopState {
            consecutive_continuations: 12,
            last_continued_at: Some("2026-08-10T00:00:00Z".to_string()),
            ..gwt::pm_registry::PmLoopState::default()
        },
    )
    .expect("quiet loop");
    runtime
        .project_state_mut(&runtime.test_context())
        .unwrap()
        .scheduler_scheduled_scans_in_flight
        .insert(prefs_path.clone());

    let events = runtime.complete_scheduled_scan_for_test(
        &repo,
        &prefs_path,
        "2026-08-10T01:00:00Z",
        Ok(ScheduledSchedulerScanOutcome::Applied(Box::new(monitor))),
    );

    assert!(events.iter().any(|event| matches!(
        &event.event,
        BackendEvent::SchedulerStatus { status }
            if status.autonomous_issues.iter().any(|issue| {
                issue.issue_number == 42 && issue.needs_human
            })
    )));
    assert_eq!(
        gwt::pm_registry::load_pm_loop_state(&loop_path)
            .expect("completion wake state")
            .last_wake_at
            .as_deref(),
        Some("2026-08-10T01:00:00Z")
    );
}

#[test]
fn both_wake_prompts_carry_the_open_escalation_bodies() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, _pm_window_id) = pm_wake_fixture(&temp);
    let entry_id = seed_open_escalation(
        &repo,
        "2338",
        "事象: execution.reopen が immutable で拒否\n\
         原因: Completed ECR\n\
         依頼: fresh launch を手配してほしい\n\
         再開条件: #2338 に紐づく新しい pane\n待ちの種類: 環境",
    );

    // The delta wake: baseline first, then one genuinely new signal.
    assert!(runtime
        .pm_wake_decision_at(&repo, &[], "2026-08-18T01:00:00Z")
        .is_none());
    let escalated = [pm_wake_inbox_item(42, gwt::MonitorInboxState::NeedsHuman)];
    let delta = runtime
        .pm_wake_decision_at(&repo, &escalated, "2026-08-18T01:01:00Z")
        .expect("a fresh signal must wake the quiet PM");

    // The periodic wake, standing on the escalation alone: no queue, no active
    // launch, no autonomous needs_human row.
    let periodic = runtime
        .pm_periodic_wake_decision_at(&repo, "2026-08-18T01:05:00Z")
        .expect("an open escalation is standing supervision work on its own");

    for (prompt, label) in [
        (delta.delivery_prompt(), "delta"),
        (periodic.delivery_prompt(), "periodic"),
    ] {
        assert!(
            prompt.contains("UNRESOLVED BLOCKED ESCALATIONS (1)"),
            "{label} wake must name the standing blockers; got: {prompt}"
        );
        assert!(
            prompt.contains("fresh launch を手配してほしい"),
            "{label} wake must carry the body, not just a count; got: {prompt}"
        );
        assert!(
            prompt.contains(&format!("params.resolves:[\"{entry_id}\"]")),
            "{label} wake must hand back the handle that closes it; got: {prompt}"
        );
        assert!(
            !prompt.trim_end_matches('\r').contains('\n'),
            "{label} wake is typed into a pane and must stay one line; got: {prompt}"
        );
    }
}

#[test]
fn a_resolved_escalation_leaves_the_wake_prompts_unchanged() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, _pm_window_id) = pm_wake_fixture(&temp);
    let entry_id = seed_open_escalation(
        &repo,
        "2338",
        "事象: 拒否\n原因: immutable\n依頼: fresh launch\n再開条件: 新 pane\n待ちの種類: 環境",
    );
    let mut resolution = gwt_core::coordination::BoardEntry::new(
        gwt_core::coordination::AuthorKind::User,
        "You",
        gwt_core::coordination::BoardEntryKind::Decision,
        "fresh launch を手配しました",
        None,
        None,
        vec![],
        vec!["2338".to_string()],
    );
    resolution.resolves_entry_ids = vec![entry_id];
    gwt_core::coordination::post_entry(&repo, resolution).expect("post resolution");

    let periodic = runtime
        .pm_periodic_wake_decision_at(&repo, "2026-08-18T01:05:00Z")
        .expect("an active PM keeps reconciling after the escalation is resolved");
    assert!(!periodic
        .delivery_prompt()
        .contains("UNRESOLVED BLOCKED ESCALATIONS"));
}

#[test]
fn task_aware_delta_wake_fits_pty_queue_with_maximum_issue_numbers() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, _) = pm_wake_fixture(&temp);
    seed_quiet_standing_supervision(&repo);
    assert!(runtime
        .pm_wake_decision_at(&repo, &[], "2026-08-17T01:00:00Z")
        .is_none());
    let inbox: Vec<_> = (0..5)
        .map(|offset| pm_wake_inbox_item(u64::MAX - offset, gwt::MonitorInboxState::AgentFailed))
        .collect();
    let wake = runtime
        .pm_wake_decision_at(&repo, &inbox, "2026-08-17T01:01:00Z")
        .expect("new failures wake the PM");
    assert!(wake.prompt.contains("pm.request_tasks.read"));
    assert!(wake.prompt.len() < 1024, "{} bytes", wake.prompt.len());
}

#[test]
fn wake_prompts_ask_for_a_report_only_when_the_cycle_changed_something() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, _pm_window_id) = pm_wake_fixture(&temp);

    // Standing supervision work so the periodic wake is eligible on its own.
    let monitor_prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let mut monitor = test_monitor_with_prefs(
        gwt::SchedulerConfig {
            enabled: true,
            max_active: 2,
            ..gwt::SchedulerConfig::default()
        },
        gwt::load_scheduler_prefs(&monitor_prefs_path).expect("prefs"),
    );
    gwt::scan_scheduler_candidates(
        &mut monitor,
        &[pm_wake_inbox_item(42, gwt::MonitorInboxState::Queued).issue],
        "2026-08-17T00:00:00Z",
    );
    monitor.complete_active_launch(42, "tab-1::other-window");
    gwt::save_scheduler_prefs(&monitor_prefs_path, &monitor.prefs()).expect("save prefs");

    // The delta wake: baseline, then one genuinely new signal.
    assert!(runtime
        .pm_wake_decision_at(&repo, &[], "2026-08-17T01:00:00Z")
        .is_none());
    let escalated = [pm_wake_inbox_item(42, gwt::MonitorInboxState::NeedsHuman)];
    let delta = runtime
        .pm_wake_decision_at(&repo, &escalated, "2026-08-17T01:01:00Z")
        .expect("a fresh signal must wake the quiet PM");
    assert_wake_prompt_reports_only_on_change(&delta.prompt, "the delta wake prompt");
    assert!(
        delta.prompt.contains("pm.request_tasks.read"),
        "a delta wake must direct the PM to reconcile saved requests"
    );
    assert!(delta.prompt.contains("absent or unreadable is unresolved"));
    assert!(delta.prompt.len() < 1024, "{} bytes", delta.prompt.len());

    // The periodic wake, one quiet window later.
    let periodic = runtime
        .pm_periodic_wake_decision_at(&repo, "2026-08-17T01:05:00Z")
        .expect("standing work must periodically wake a quiet PM");
    assert_wake_prompt_reports_only_on_change(&periodic.prompt, "the periodic wake prompt");
    assert!(
        periodic.prompt.contains("pm.request_tasks.read"),
        "a periodic wake must direct the PM to reconcile saved requests"
    );
    assert!(periodic
        .prompt
        .contains("absent or unreadable is unresolved"));
    assert!(
        periodic.prompt.len() < 1024,
        "{} bytes",
        periodic.prompt.len()
    );
    let again = gwt::pm_registry::PM_AGAIN_WAKE_INSTRUCTION;
    assert!(super::super::pm::supervision_prompt(again).len() < 1024);

    // Issue #3632 FR-4/AC-5: the cycle a silent PM just ran is still visible
    // outside the conversation, so "quiet" stays distinguishable from "dead"
    // without a keepalive line in the chat.
    let loop_path = gwt::pm_registry::pm_loop_state_path_for_repo_path(&repo);
    assert_eq!(
        gwt::pm_registry::load_pm_loop_state(&loop_path)
            .expect("loop state")
            .last_wake_at
            .as_deref(),
        Some("2026-08-17T01:05:00Z"),
        "pm-loop.json must record the wake even when the cycle reports nothing"
    );
}

/// Issue #3505 / FR-108(b): a delta wake and the periodic wake share the wake
/// clock, so one tick never stacks two prompts into the PM pane.
#[test]
fn delta_and_periodic_wakes_do_not_double_fire_in_one_window() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, _pm_window_id) = pm_wake_fixture(&temp);

    // Standing work so the periodic wake would be eligible on its own.
    let monitor_prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let mut monitor = test_monitor_with_prefs(
        gwt::SchedulerConfig {
            enabled: true,
            max_active: 2,
            ..gwt::SchedulerConfig::default()
        },
        gwt::load_scheduler_prefs(&monitor_prefs_path).expect("prefs"),
    );
    gwt::scan_scheduler_candidates(
        &mut monitor,
        &[pm_wake_inbox_item(42, gwt::MonitorInboxState::Queued).issue],
        "2026-08-10T00:00:00Z",
    );
    monitor.complete_active_launch(42, "tab-1::other-window");
    gwt::save_scheduler_prefs(&monitor_prefs_path, &monitor.prefs()).expect("save prefs");

    // Baseline then a delta wake.
    assert!(runtime
        .pm_wake_decision_at(&repo, &[], "2026-08-10T01:00:00Z")
        .is_none());
    let escalated = [pm_wake_inbox_item(42, gwt::MonitorInboxState::NeedsHuman)];
    assert!(runtime
        .pm_wake_decision_at(&repo, &escalated, "2026-08-10T01:01:00Z")
        .is_some());

    // The periodic wake in the same window must stand down.
    assert!(
        runtime
            .pm_periodic_wake_decision_at(&repo, "2026-08-10T01:01:00Z")
            .is_none(),
        "the delta wake's stamp must suppress the periodic wake"
    );
}

#[test]
fn live_pm_pane_fixture_drains_input_and_reaps_its_child_at_scope_exit() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (_repo, mut runtime, window_id) = pm_wake_fixture(&temp);
    let pty = {
        let _fixture = attach_live_pm_pane(&mut runtime, &window_id);
        let pty = owner_runtime_probe(&runtime, &window_id).pty.clone();
        // Cross the macOS canonical queue limit without submitting a line.
        pty.write_input(&[b'x'; 4096]).expect("drain unsent input");
        pty
    };
    let reaped = pty.try_wait().expect("probe fixture child").is_some();
    // Keep a failing regression run from leaving the old fixture's child alive.
    pty.kill().expect("cleanup fixture child");
    assert!(
        reaped,
        "the fixture must reap its child before returning to the suite"
    );
}

/// Issue #3702 AC-1/AC-3: typing into the PM composer must not let a
/// scheduled supervision tick splice `[gwt] ...` into the unsent line.
#[test]
fn periodic_wake_does_not_inject_while_pm_pane_has_unsent_input() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, pm_window_id) = pm_wake_fixture(&temp);
    seed_quiet_standing_supervision(&repo);
    let _pm_pane = attach_live_pm_pane(&mut runtime, &pm_window_id);

    let compose = runtime.terminal_input_events(&pm_window_id, "ちゃんとbunx/npxで実行されてい");
    assert!(compose.is_empty());
    drain_pm_wake_delivery_tasks(&mut runtime);
    assert!(
        owner_runtime_probe(&runtime, &pm_window_id)
            .pane
            .lock()
            .expect("pane lock")
            .has_unsent_user_input(),
        "the typed prefix must remain unsent"
    );

    let _ = runtime.pm_periodic_wake_events_at(&repo, "2026-08-10T01:00:00Z");
    assert_pm_pane_is_not_in_protected_inject(&runtime, &pm_window_id);
    assert!(
        owner_runtime_probe(&runtime, &pm_window_id)
            .pane
            .lock()
            .expect("pane lock")
            .has_unsent_user_input(),
        "holding the tick must not consume the user's unsent composer"
    );
    // pm-agent FR-222: the PM title tells why, once it lasts.
    assert_eq!(gwt::pm_activity::pm_wake_stalled(&repo), None);
    let _ = runtime.pm_periodic_wake_events_at(&repo, "2026-08-10T03:00:00Z");
    assert_eq!(
        gwt::pm_activity::pm_wake_stalled(&repo),
        Some(gwt::pm_activity::PmActivity::WordsWait)
    );
}

/// pm-agent FR-222: words that were sent wait for nothing, however late they
/// came, so the title does not ask for them.
#[test]
fn periodic_wake_after_sent_words_does_not_tell_of_unsent_ones() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, pm_window_id) = pm_wake_fixture(&temp);
    seed_quiet_standing_supervision(&repo);
    let _pm_pane = attach_live_pm_pane(&mut runtime, &pm_window_id);

    let _ = runtime.terminal_input_events(&pm_window_id, "go on\r");
    drain_pm_wake_delivery_tasks(&mut runtime);
    assert!(!runtime.pane_has_unsent_user_input(&pm_window_id));
    for now in ["2026-08-10T01:00:00Z", "2026-08-10T03:00:00Z"] {
        let _ = runtime.pm_periodic_wake_events_at(&repo, now);
    }
    assert_ne!(
        gwt::pm_activity::pm_wake_stalled(&repo),
        Some(gwt::pm_activity::PmActivity::WordsWait)
    );
}

/// Issue #3702 AC-1: Issues activity wake uses the same inject
/// path and must also wait while the user is mid-prompt.
#[test]
fn scheduler_activity_wake_does_not_inject_while_pm_pane_has_unsent_input() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, pm_window_id) = pm_wake_fixture(&temp);
    seed_quiet_standing_supervision(&repo);
    let _pm_pane = attach_live_pm_pane(&mut runtime, &pm_window_id);

    let baseline = [pm_wake_inbox_item(41, gwt::MonitorInboxState::Queued)];
    assert!(runtime.pm_wake_events(&repo, &baseline).is_empty());

    let _ = runtime.terminal_input_events(&pm_window_id, "PMはあなた自身が全てを");
    let escalated = [
        pm_wake_inbox_item(41, gwt::MonitorInboxState::Queued),
        pm_wake_inbox_item(42, gwt::MonitorInboxState::NeedsHuman),
    ];
    let _ = runtime.pm_wake_events(&repo, &escalated);
    assert_pm_pane_is_not_in_protected_inject(&runtime, &pm_window_id);
}

/// The daemon repeats an unchanged inbox only occasionally. Its status still
/// arrives on every tick and drives the PM wake check with the inbox held.
#[test]
fn daemon_status_runs_the_pm_wake_check_with_the_inbox_already_held() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, _) = pm_wake_fixture(&temp);
    let inbox = vec![pm_wake_inbox_item(41, gwt::MonitorInboxState::Queued)];
    runtime.replace_knowledge_monitor_snapshot(&repo, &inbox);
    // The overall PM is off here, and the check still sees what is held.
    assert_eq!(runtime.inbox_for_pm_tick(&repo), Some(inbox.clone()));
    let context = runtime.test_context();
    let checked = |runtime: &AppRuntime| {
        runtime
            .project_state(&context)
            .expect("project state")
            .pm_wake_seen
            .contains_key(&repo)
    };
    assert!(!checked(&runtime), "holding an inbox is not a wake check");

    let status = gwt::SchedulerState::new(gwt::SchedulerConfig::default()).status_view();
    runtime.scheduler_daemon_status_events(&repo, Box::new(status));

    assert!(checked(&runtime));
    assert_eq!(
        runtime
            .project_state(&context)
            .expect("project state")
            .scheduler_inbox_cache
            .borrow()
            .as_deref(),
        Some(inbox.as_slice())
    );
}

/// Issue #3702 AC-4: an idle composer still receives the tick immediately.
#[test]
fn periodic_wake_injects_immediately_when_the_pm_composer_is_empty() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, pm_window_id) = pm_wake_fixture(&temp);
    seed_quiet_standing_supervision(&repo);
    let _pm_pane = attach_live_pm_pane(&mut runtime, &pm_window_id);

    let _ = runtime.pm_periodic_wake_events_at(&repo, "2026-08-10T01:00:00Z");
    drain_pm_wake_delivery_tasks(&mut runtime);
    let pty = owner_runtime_probe(&runtime, &pm_window_id)
        .pane
        .lock()
        .expect("pane lock")
        .shared_pty();
    pty.reserve_input_transaction()
        .expect("delivery completion includes the physical submit and releases its reservation");
}

/// SPEC-3431: periodic ticks are discarded while typing; submit starts a full quiet interval.
#[test]
fn held_supervision_tick_is_discarded_until_a_full_interval_after_submit() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, pm_window_id) = pm_wake_fixture(&temp);
    seed_quiet_standing_supervision(&repo);
    let _pm_pane = attach_live_pm_pane(&mut runtime, &pm_window_id);
    // test-hygiene: allow-wall-clock-deadline Epoch for the injected ScopedOperationClock only; all quiet boundaries advance that clock rather than waiting.
    let start = Instant::now() - Duration::from_secs(1000);
    let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(start);
    let owner = runtime.test_project_owners[&repo].clone();
    owner_fixture_block_on(owner.set_operation_clock(Some(start))).unwrap();

    let _ = runtime.terminal_input_events(&pm_window_id, "実行されてい");
    let _ = runtime.pm_periodic_wake_events_at(&repo, "2026-08-10T01:00:00Z");
    assert!(
        runtime
            .project_state(&runtime.test_context())
            .unwrap()
            .pending_pm_wakes
            .is_empty(),
        "a periodic tick must be discarded instead of held behind human input"
    );

    let _clock =
        gwt_core::operation_deadline::ScopedOperationClock::set(start + Duration::from_secs(59));
    owner_fixture_block_on(owner.set_operation_clock(Some(start + Duration::from_secs(59))))
        .unwrap();
    runtime.terminal_input_events(&pm_window_id, "ますか？");
    let _ = runtime.pm_periodic_wake_events_at(&repo, "2026-08-10T01:05:00Z");
    let _clock =
        gwt_core::operation_deadline::ScopedOperationClock::set(start + Duration::from_secs(60));
    owner_fixture_block_on(owner.set_operation_clock(Some(start + Duration::from_secs(60))))
        .unwrap();
    runtime.terminal_input_events(&pm_window_id, "\r");
    drain_pm_wake_delivery_tasks(&mut runtime);
    assert!(
        runtime
            .project_state(&runtime.test_context())
            .unwrap()
            .pending_pm_wakes
            .is_empty(),
        "submit must not revive either skipped tick"
    );
    let _clock =
        gwt_core::operation_deadline::ScopedOperationClock::set(start + Duration::from_secs(119));
    owner_fixture_block_on(owner.set_operation_clock(Some(start + Duration::from_secs(119))))
        .unwrap();
    assert!(runtime
        .pm_periodic_wake_decision_at(&repo, "2026-08-10T01:10:00Z")
        .is_none());
    let _clock =
        gwt_core::operation_deadline::ScopedOperationClock::set(start + Duration::from_secs(120));
    owner_fixture_block_on(owner.set_operation_clock(Some(start + Duration::from_secs(120))))
        .unwrap();
    assert!(
        runtime
            .pm_periodic_wake_decision_at(&repo, "2026-08-10T01:10:00Z")
            .is_some(),
        "a new tick becomes eligible exactly one full interval after submit"
    );
    let pty = owner_runtime_probe(&runtime, &pm_window_id)
        .pane
        .lock()
        .expect("pane lock")
        .shared_pty();
    pty.reserve_input_transaction()
        .expect("the held tick completes its physical submit before its worker returns");
}

/// SPEC-3431: clear starts the current full interval, excluding protected machine input.
#[test]
fn held_supervision_tick_is_discarded_until_the_current_interval_after_clear() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, pm_window_id) = pm_wake_fixture(&temp);
    seed_quiet_standing_supervision(&repo);
    let _pm_pane = attach_live_pm_pane(&mut runtime, &pm_window_id);
    // test-hygiene: allow-wall-clock-deadline Epoch for the injected ScopedOperationClock only; all quiet boundaries advance that clock rather than waiting.
    let start = Instant::now() - Duration::from_secs(1000);
    let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(start);
    let owner = runtime.test_project_owners[&repo].clone();
    owner_fixture_block_on(owner.set_operation_clock(Some(start))).unwrap();

    let _ = runtime.terminal_input_events(&pm_window_id, "途中の入力");
    let _ = runtime.pm_periodic_wake_events_at(&repo, "2026-08-10T01:00:00Z");
    assert!(
        runtime
            .project_state(&runtime.test_context())
            .unwrap()
            .pending_pm_wakes
            .is_empty(),
        "the composing tick must not remain pending"
    );

    let _clock =
        gwt_core::operation_deadline::ScopedOperationClock::set(start + Duration::from_secs(30));
    owner_fixture_block_on(owner.set_operation_clock(Some(start + Duration::from_secs(30))))
        .unwrap();
    let _ = runtime.terminal_input_events(&pm_window_id, "\u{0003}");
    drain_pm_wake_delivery_tasks(&mut runtime);
    assert!(
        runtime
            .project_state(&runtime.test_context())
            .unwrap()
            .pending_pm_wakes
            .is_empty(),
        "Ctrl+C must not deliver a skipped tick"
    );
    let prefs_path = gwt::pm_registry::pm_prefs_path_for_repo_path(&repo);
    gwt::pm_registry::mutate_pm_prefs(&prefs_path, |prefs| {
        prefs.settings.loop_interval_secs = 120;
    })
    .expect("update the machine-wide PM interval");
    let _clock =
        gwt_core::operation_deadline::ScopedOperationClock::set(start + Duration::from_secs(29));
    owner_fixture_block_on(owner.set_operation_clock(Some(start + Duration::from_secs(29))))
        .unwrap();
    assert!(
        runtime
            .pm_periodic_wake_decision_at(&repo, "2026-08-10T01:10:00Z")
            .is_none(),
        "a clock before the last human input is not quiet"
    );
    let _clock =
        gwt_core::operation_deadline::ScopedOperationClock::set(start + Duration::from_secs(149));
    owner_fixture_block_on(owner.set_operation_clock(Some(start + Duration::from_secs(149))))
        .unwrap();
    let probe = owner_runtime_probe(&runtime, &pm_window_id);
    let pty = probe.pty.clone();
    pty.write_machine_input(b"automated prompt\r").unwrap();
    pty.write_input(b"\x1b[1;1R").unwrap();
    gwt::project_runtime::agent_dispatch::write_pane_input_then_submit(&probe.pane, "\u{0003}")
        .unwrap();
    gwt::project_runtime::agent_dispatch::write_pane_input_and_submit_blocking(
        &probe.pane,
        "\u{0015}",
    )
    .unwrap();
    let reservation = pty.reserve_input_transaction().unwrap();
    reservation.write_input(b"machine prompt\r").unwrap();
    let revision = pty.ordinary_input_revision().unwrap();
    reservation
        .with_quiet_ordinary_input(revision, Duration::from_secs(120), || Ok(()))
        .expect_err("the physical commit needs the entire current interval");
    assert!(runtime
        .pm_periodic_wake_decision_at(&repo, "2026-08-10T01:10:00Z")
        .is_none());
    let _clock =
        gwt_core::operation_deadline::ScopedOperationClock::set(start + Duration::from_secs(150));
    owner_fixture_block_on(owner.set_operation_clock(Some(start + Duration::from_secs(150))))
        .unwrap();
    reservation
        .with_quiet_ordinary_input(revision, Duration::from_secs(120), || Ok(()))
        .expect("physical commit is allowed at the exact full boundary");
    drop(reservation);
    assert!(
        runtime
            .pm_periodic_wake_decision_at(&repo, "2026-08-10T01:10:00Z")
            .is_some(),
        "the current interval is measured from human clear, not machine input"
    );
}

/// Issue #3505: the scheduled tick drives the fence-aware local monitor for
/// enabled projects and stays silent for disabled ones — this is the scan
/// cadence production otherwise does not have.
#[test]
fn scheduled_tick_scans_enabled_projects_and_skips_disabled_ones() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let _gh_lock = fake_gh_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let fake_gh = write_fake_gh_issue_list(temp.path());
    let _path = prepend_fake_gh_to_path(&fake_gh);
    let _mode = ScopedEnvOverride::set("GWT_FAKE_GH_MODE", "ok");
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("repo");
    init_repo_with_initial_commit(&repo);
    disable_pm_auto_start(&repo);

    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (mut runtime, recorded) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);

    // Disabled: Tao still enqueues because checking prefs there would itself
    // be blocking I/O. The worker must observe disabled state and commit no
    // scan effects.
    gwt::save_scheduler_prefs(
        &prefs_path,
        &gwt::SchedulerPrefs {
            enabled: false,
            ..gwt::SchedulerPrefs::default()
        },
    )
    .expect("seed disabled prefs");
    let (spawner, scan_tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let disabled_prefs = fs::read(&prefs_path).expect("disabled prefs before scan");
    super::super::reset_local_scheduler_fallback_commit_count();
    let events = runtime.scheduler_scheduled_tick_events_at("2026-08-10T01:00:00Z");
    assert!(
        events.is_empty(),
        "the Tao tick only schedules background work"
    );
    let (completed_root, completed_prefs, completed_at, outcome) =
        run_scheduled_scan_to_completion(&scan_tasks, &recorded);
    assert!(matches!(
        &outcome,
        Ok(ScheduledSchedulerScanOutcome::DeferredToLiveDaemon)
    ));
    assert!(
        runtime
            .complete_scheduled_scan_for_test(
                &completed_root,
                &completed_prefs,
                &completed_at,
                outcome,
            )
            .is_empty(),
        "a disabled monitor produces no projection events"
    );
    assert_eq!(super::super::local_scheduler_fallback_commit_count(), 0);
    assert_eq!(
        fs::read(&prefs_path).expect("disabled prefs after scan"),
        disabled_prefs,
        "the disabled worker commits no scan effects"
    );

    // Enabled: the tick drives the local monitor commit path.
    gwt::save_scheduler_prefs(
        &prefs_path,
        &gwt::SchedulerPrefs {
            enabled: true,
            ..gwt::SchedulerPrefs::default()
        },
    )
    .expect("seed enabled prefs");
    let events = runtime.scheduler_scheduled_tick_events_at("2026-08-10T01:05:00Z");
    assert!(
        events.is_empty(),
        "the tao tick only schedules background work"
    );
    let (completed_root, completed_prefs, completed_at, outcome) =
        run_scheduled_scan_to_completion(&scan_tasks, &recorded);
    let events = runtime.complete_scheduled_scan_for_test(
        &completed_root,
        &completed_prefs,
        &completed_at,
        outcome,
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(&event.event, BackendEvent::SchedulerStatus { .. })),
        "the tick must produce a monitor status snapshot for the enabled project"
    );
}

/// Issue #7772 AC-1/AC-2/AC-4: an owner-managed pane reports its hook edges
/// only through `OwnerEvent::Status`. A hook-observed Running arms the wake;
/// the launch placeholder followed by SessionStart does not.
#[test]
fn agent_idle_wake_arms_from_the_owner_status_projection() {
    use gwt::project_runtime::events::OwnerEvent;
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, pm_id) = pm_wake_fixture(&temp);
    let context = runtime.project_context_for_root(&repo).unwrap();
    let identity = gwt::daemon_subscriber::ProjectOwnerIdentity {
        pid: 42,
        host_started_at: 100,
        host_instance_id: "owner".into(),
    };
    let state = runtime.project_state_mut(&context).unwrap();
    state.project_owner_connection_id = 1;
    state.project_owner_identity = Some(identity.clone());
    let mut endpoint = gwt_core::daemon::DaemonEndpoint::new(
        gwt_core::daemon::RuntimeScope::new(
            context.project_key.as_str(),
            "fixture",
            repo.clone(),
            gwt_core::daemon::RuntimeTarget::Host,
        )
        .unwrap(),
        identity.pid,
        "fixture".into(),
        "private-fixture".into(),
        "fixture".into(),
    );
    endpoint.project_transport_url = Some("http://127.0.0.1:1".into());
    runtime.runtimes.insert(
        "tab-1::other-window".into(),
        WindowRuntime::remote(
            "owner-pane".into(),
            7,
            100,
            gwt::project_runtime::client::ProjectRuntimeClient::new(&endpoint).unwrap(),
            identity.clone(),
        ),
    );
    let mut project = |status, hook_status, stopped_by: Option<&str>| {
        runtime.handle_project_owner_event(
            &context,
            1,
            &identity,
            OwnerEvent::Status {
                id: "owner-pane".into(),
                incarnation: 7,
                raw_status: WindowProcessStatus::Running,
                status,
                hook_status: Some(hook_status),
                stopped_by: stopped_by.map(str::to_owned),
                detail: None,
                exit_confirmed: false,
                exit_code: None,
            },
        );
        runtime.pm_agent_idle_wake_decision_at(&repo, "2026-08-10T01:00:00Z")
    };
    use gwt::persistence::WindowState::{Idle, Running, Starting, Waiting};
    assert!(project(Running, Starting, None).is_none());
    assert!(
        project(Idle, Idle, None).is_none(),
        "the launch placeholder followed by SessionStart is not a finished turn"
    );
    assert!(project(Running, Running, None).is_none());
    let wake = project(Idle, Idle, None).expect("a hook-observed turn end must notify the PM");
    assert_eq!(wake.window_id, pm_id);
    assert!(wake.prompt.contains("[gwt] Agent idle:"), "{}", wake.prompt);

    // pm-agent FR-3431-R7: a turn that ended early says why, once, also when
    // the pane read as waiting before the reason came.
    assert!(project(Running, Running, None).is_none());
    assert!(project(Waiting, Running, None).is_none());
    let why = "The provider reported a problem with the payment";
    let wake = project(Waiting, Running, Some(why)).expect("the PM learns why it stopped");
    assert!(wake.prompt.contains(why), "{}", wake.prompt);
    assert!(project(Waiting, Running, Some(why)).is_none(), "once");
    assert!(project(Running, Running, None).is_none());
    let cut_off = "its turn was interrupted";
    let wake = project(Idle, Idle, Some(cut_off)).expect("an interrupted turn is told apart");
    assert!(wake.prompt.contains(cut_off), "{}", wake.prompt);
}

/// Scheduler AC-017: the PM hears once that what a question asked about is
/// over, without going through every question itself.
#[test]
fn a_question_whose_issue_closed_wakes_the_pm_once() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, _) = pm_wake_fixture(&temp);
    seed_quiet_standing_supervision(&repo);
    let inbox = [pm_wake_inbox_item(41, gwt::MonitorInboxState::Queued)];
    let context = runtime.test_context();
    assert!(runtime
        .pm_wake_decision_at(&repo, &inbox, "2026-08-10T01:00:00Z")
        .is_none());

    runtime
        .project_state_mut(&context)
        .expect("project state")
        .question_premises
        .gone_issues = [45].into();
    let wake = runtime
        .pm_wake_decision_at(&repo, &inbox, "2026-08-10T01:01:00Z")
        .expect("the closed Issue is news");
    assert!(wake.prompt.contains("question_gone:45"), "{}", wake.prompt);
    runtime
        .project_state_mut(&context)
        .expect("project state")
        .question_premises
        .old = ["asked-in-november:1".to_string()].into();
    let wake = runtime
        .pm_wake_decision_at(&repo, &inbox, "2026-08-10T01:30:00Z")
        .expect("a question that got old is news");
    assert!(
        wake.prompt.contains("question_old:asked-in-november"),
        "{}",
        wake.prompt
    );
    assert!(
        runtime
            .pm_wake_decision_at(&repo, &inbox, "2026-08-10T02:00:00Z")
            .is_none(),
        "the PM is told once, also when it leaves the question open"
    );
}

/// A queued Issue that is gone, and a tool that is signed out, reach the PM
/// once; one signal stands for the tool, not one per Issue.
#[test]
fn a_gone_issue_and_a_signed_out_tool_wake_the_pm_once() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, _) = pm_wake_fixture(&temp);
    seed_quiet_standing_supervision(&repo);
    let queued = |number| pm_wake_inbox_item(number, gwt::MonitorInboxState::Queued);
    let mut inbox = vec![queued(41), queued(42), queued(43)];
    assert!(runtime
        .pm_wake_decision_at(&repo, &inbox, "2026-08-10T01:00:00Z")
        .is_none());

    inbox[0].state = gwt::MonitorInboxState::NotReady;
    inbox[0].exclusion_reason = Some(format!(
        "{}: Issue #41 is gone",
        gwt::scheduler::ISSUE_ABSENT
    ));
    for item in &mut inbox[1..] {
        item.error_message = Some(gwt::scheduler::provider_unauthenticated_message("codex"));
    }
    // A review of a task that runs waits for the same tool.
    inbox[2].state = gwt::MonitorInboxState::Launched;
    inbox[2].error_message = inbox[2]
        .error_message
        .take()
        .map(|reason| format!("independent review for PR #9 waits to start: {reason}"));
    let wake = runtime
        .pm_wake_decision_at(&repo, &inbox, "2026-08-10T01:01:00Z")
        .expect("both are news");
    assert!(wake.prompt.contains("issue_gone:41"), "{}", wake.prompt);
    assert_eq!(
        wake.prompt.matches("tool_sign_in:codex").count(),
        1,
        "{}",
        wake.prompt
    );
    assert!(runtime
        .pm_wake_decision_at(&repo, &inbox, "2026-08-10T02:00:00Z")
        .is_none());
}

/// The scheduled read finds the closed Issue off the event loop.
#[test]
fn the_scheduled_read_finds_questions_whose_issue_closed() {
    use gwt_core::decision_queue as queue;
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (repo, mut runtime, _) = pm_wake_fixture(&temp);
    seed_quiet_standing_supervision(&repo);
    queue::register(
        &repo,
        &queue::Registration {
            issue: Some(45),
            kind: Some("scope".into()),
            target: Some("export".into()),
            question: Some("Should the export hold the notes?".into()),
            materials: Some("The notes are long.".into()),
            options: vec!["Yes".into(), "No".into()],
            recommendation: Some("Yes".into()),
            reason: Some("They were asked for.".into()),
            against: Some("They may be long.".into()),
            unknowns: Some("None".into()),
            session_id: Some("session-1".into()),
            ..Default::default()
        },
    )
    .expect("question");
    let entry = gwt::issue_cache::issue_cache_root_for_repo_path_or_detached(&repo).join("45");
    fs::create_dir_all(&entry).expect("cache entry");
    fs::write(entry.join("meta.json"), r#"{"number":45,"state":"closed"}"#).expect("cache");

    runtime.complete_scheduled_scan_for_test(
        &repo,
        &gwt::scheduler_prefs_path_for_repo_path(&repo),
        "2026-08-10T01:00:00Z",
        Ok(ScheduledSchedulerScanOutcome::DeferredToLiveDaemon),
    );
    let context = runtime.test_context();
    assert_eq!(
        runtime
            .project_state(&context)
            .expect("project state")
            .question_premises
            .gone_issues,
        [45].into()
    );
}

/// agent-interruption-lifecycle FR-086: what the screen tells reaches the side
/// that decides about a wake.
#[cfg(unix)]
#[test]
fn more_backspaces_than_letters_hold_no_wake_back() {
    let _env_lock = gwt_core::test_support::env_lock();
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, probe, id) = super::owner_browser_input_fixture(temp.path());
    let line = |words: &str| {
        let rule = "─".repeat(30);
        format!("\x1b[2J\x1b[H{rule}\r\n❯ {words}\r\n{rule}\r\n  ? for shortcuts")
    };
    let draw = |words: &str| {
        probe
            .pane
            .lock()
            .unwrap()
            .process_bytes(line(words).as_bytes());
    };
    let mut wrong = Vec::new();
    for (keys, redraws) in [
        (&["a", "\x7f", "\x7f"][..], true),
        (&["a", "\x7f", "\x7f"], false),
        (&["\x7f"], false),
        (&["a\x7f\x7f"], true),
    ] {
        draw("");
        for key in keys {
            let _ = runtime.terminal_input_events(&id, key);
            let _ = super::drain_browser_owner_input(&mut runtime);
            if redraws {
                draw(if key.ends_with('a') { "a" } else { "" });
            }
        }
        let _ = super::drain_browser_owner_input(&mut runtime);
        let told = (
            probe.pty.has_unsent_user_input(),
            runtime.pane_has_unsent_user_input(&id),
        );
        if told != (false, false) {
            wrong.push((keys, redraws, told));
        }
        let _ = runtime.terminal_input_events(&id, "\x15");
        let _ = super::drain_browser_owner_input(&mut runtime);
        assert!(!runtime.pane_has_unsent_user_input(&id));
    }
    assert!(
        wrong.is_empty(),
        "still held (terminal, project): {wrong:#?}"
    );
}
