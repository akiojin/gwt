use super::*;
use crate::app_runtime::UpdateDrainObservation;

/// The returned guard pins the GUI control budget for the calling test thread:
/// these fixtures assert the committed drain outcome through a real daemon ACK,
/// not how fast a loaded runner answers within the 200ms hot-path deadline.
#[must_use = "the control budget pin is released when the guard drops"]
fn insert_monitored_update_pane(
    runtime: &mut AppRuntime,
    id: &str,
) -> gwt_core::deadline_budget::ScopedDeadlineBudget {
    let control_budget = gwt_core::deadline_budget::ScopedDeadlineBudget::hang_guard(
        &gwt::daemon_publisher::SCHEDULER_CONTROL_BUDGET,
    );
    let root = runtime
        .tab(&runtime.window_lookup[id].tab_id)
        .unwrap()
        .project_root
        .clone();
    let owner = Arc::new(
        owner_fixture_block_on(
            gwt::project_runtime::test_support::ProjectOwnerHarness::start_with_monitor(&root),
        )
        .unwrap(),
    );
    configure_owner_fixture_start_gate(&owner);
    runtime.test_project_owners.insert(root, owner);
    insert_test_pane_runtime(runtime, id);
    runtime.runtimes.get_mut(id).unwrap().status = WindowProcessStatus::Starting;
    control_budget
}

fn committed_update_status_events(runtime: &mut AppRuntime, root: &Path) -> Vec<OutboundEvent> {
    // Outcome contracts read the durable control commit after the real daemon
    // ACK; the GUI's short status-query deadline is a separate performance seam.
    let prefs = gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(root)).unwrap();
    let monitor = gwt::SchedulerState::with_prefs(gwt::SchedulerConfig::default(), prefs);
    runtime.scheduler_daemon_status_events(root, Box::new(monitor.status_view()))
}

#[test]
fn issue_7015_update_drain_ignores_ownerless_starting_rows_but_protects_pending_launches() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo_with_initial_commit(&repo);
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "ghost",
        repo.clone(),
        WindowPreset::Agent,
        WindowProcessStatus::Starting,
    );
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    runtime.rebuild_window_lookup();
    assert!(
        runtime.capture_update_quiescence_inputs().0.is_empty(),
        "saved Starting rows have neither an owner pane nor a process"
    );

    runtime.blocking_tasks = BlockingTaskSpawner::queued().0;
    let config = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex)
        .working_dir(&repo)
        .suppress_execution_control()
        .build();
    runtime.spawn_agent_window("tab-1", config, None).unwrap();
    let panes = runtime.capture_update_quiescence_inputs().0;
    assert_eq!(
        panes.len(),
        1,
        "a queued physical launch still protects the update boundary"
    );
    assert_ne!(panes[0].window_id, "tab-1::ghost");
    let pending_id = panes[0].window_id.clone();
    let address = runtime.window_lookup[&pending_id].clone();
    runtime.set_window_status(&address.tab_id, &address.raw_id, WindowProcessStatus::Error);
    assert_eq!(
        runtime.capture_update_quiescence_inputs().0[0].state,
        WindowProcessStatus::Starting,
        "a pending successor overrides an old diagnostic presentation"
    );

    runtime.pending_launch_completions.clear();
    insert_test_pane_runtime(&mut runtime, "tab-1::ghost");
    assert_eq!(
        runtime.capture_update_quiescence_inputs().0.len(),
        1,
        "the authenticated owner pane has a real child process"
    );
    runtime
        .runtimes
        .get_mut("tab-1::ghost")
        .unwrap()
        .exit_confirmed = true;
    assert!(
        runtime.capture_update_quiescence_inputs().0.is_empty(),
        "a retained exited projection is not a live process"
    );
    close_test_owner_runtime(&mut runtime, "tab-1::ghost");
}

#[test]
fn repository_labels_read_runs_off_thread_for_the_requesting_project() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let active = temp.path().join("active");
    let requested = temp.path().join("requested");
    for root in [&active, &requested] {
        fs::create_dir_all(root).unwrap();
        init_repo_with_initial_commit(root);
    }
    let cache = gwt::issue_cache::issue_cache_root_for_repo_path(&requested).unwrap();
    let (owner, repo) = gwt::scheduler_worker::github_remote_owner_and_repo(&requested).unwrap();
    fs::create_dir_all(&cache).unwrap();
    fs::write(
        cache.join("repository-labels.json"),
        serde_json::to_vec(&serde_json::json!({
            "repository": format!("{owner}/{repo}"),
            "labels": [{"name":"backend","color":"123abc"}],
        }))
        .unwrap(),
    )
    .unwrap();
    let tabs = vec![
        sample_project_tab("active", "Active", active, ProjectKind::Git, &[]),
        sample_project_tab(
            "requested",
            "Requested",
            requested.clone(),
            ProjectKind::Git,
            &[],
        ),
    ];
    let (mut runtime, recorded) = sample_runtime_with_events(temp.path(), tabs, Some("active"));
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let context = runtime.project_context("requested").unwrap();
    let event = serde_json::from_value(serde_json::json!({
        "kind": "get_repository_labels", "refresh": false,
    }))
    .expect("repository label request");
    assert!(runtime
        .handle_frontend_event_for_project(&context, "requesting-client".into(), event)
        .is_empty());
    assert_eq!(tasks.lock().unwrap().len(), 1);
    assert!(recorded.lock().unwrap().is_empty());
    drain_queued_blocking_tasks(&tasks);
    let completion = recorded.lock().unwrap().pop().unwrap();
    let UserEvent::Dispatch(events) = recorded_project_payload(&completion) else {
        panic!("repository labels reply expected");
    };
    let reply = &events[0];
    assert!(
        matches!(&reply.target, DispatchTarget::Client(client_id) if client_id == "requesting-client")
    );
    let payload = serde_json::to_value(&reply.event).unwrap();
    assert_eq!(payload["project_root"], requested.display().to_string());
    assert_eq!(payload["loaded"], true);
    assert_eq!(payload["labels"][0]["name"], "backend");
    assert!(payload["error"].is_null());
}

#[test]
fn repeated_cached_owner_launch_failure_logs_one_error_and_preserves_notifications() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir(&repo).unwrap();
    let other_repo = temp.path().join("other-repo");
    fs::create_dir(&other_repo).unwrap();
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let other_tab = sample_project_tab("tab-2", "Other", other_repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab, other_tab], Some("tab-1"));
    let context = runtime.project_context("tab-1").unwrap();
    let other_context = runtime.project_context("tab-2").unwrap();
    let request = super::super::DeferredSchedulerLaunch {
        project_root: repo,
        issue_number: 6934,
        linked_issue_kind: LinkedIssueKind::Issue,
        delivery_id: Some("failed-owner-delivery".into()),
        launch_session_strategy: gwt::SchedulerLaunchSessionStrategy::ResumeIfSafe,
        reservation_id: None,
    };
    let captured = Arc::new(Mutex::new(Vec::new()));
    let dispatch =
        tracing::Dispatch::new(tracing_subscriber::registry().with(CaptureTracingLayer {
            events: captured.clone(),
        }));
    let notifications = tracing::dispatcher::with_default(&dispatch, || {
        let mut notifications = Vec::new();
        for reason in [
            "publish ack timeout; exact cleanup remains pending",
            "owner endpoint unavailable",
        ] {
            for observation in 0..601 {
                let mut request = request.clone();
                request.delivery_id =
                    (observation % 3 != 0).then(|| format!("failed-owner-delivery-{observation}"));
                notifications.extend(runtime.schedule_scheduler_launch_failure(
                    context.clone(),
                    request,
                    reason.into(),
                    None,
                ));
            }
        }
        let mut other_request = request.clone();
        other_request.project_root = other_repo;
        notifications.extend(runtime.schedule_scheduler_launch_failure(
            other_context,
            other_request,
            "owner endpoint unavailable".into(),
            None,
        ));
        notifications.extend(runtime.schedule_scheduler_launch_failure(
            context,
            request,
            "owner endpoint unavailable".into(),
            None,
        ));
        notifications
    });
    let errors = captured
        .lock()
        .unwrap()
        .iter()
        .filter(|event| {
            event.level == Level::ERROR
                && event.target == "gwt.launch.timing"
                && event
                    .fields
                    .get("message")
                    .is_some_and(|message| message == "Issues launch did not reach an owner pane")
        })
        .count();
    assert_eq!(
        errors, 3,
        "each project logs a new cause once across changing or absent deliveries"
    );
    assert_eq!(
        notifications
            .iter()
            .filter(|event| matches!(event.event, BackendEvent::SchedulerToast { .. }))
            .count(),
        1204,
        "notification aggregation retains its existing raw observation path"
    );
}

#[test]
fn issue_6996_cached_finalizer_timeout_does_not_repeat_error_notifications() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir(&repo).unwrap();
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let context = runtime.project_context("tab-1").unwrap();
    let request = super::super::DeferredSchedulerLaunch {
        project_root: repo,
        issue_number: 6996,
        linked_issue_kind: LinkedIssueKind::Issue,
        delivery_id: Some("finalizer-timeout-delivery".into()),
        launch_session_strategy: gwt::SchedulerLaunchSessionStrategy::ResumeIfSafe,
        reservation_id: None,
    };
    let message = "workspace finalizer fresh-launch-6996 timed out after 120000ms while publishing launch Work; live external commit did not finish before operation deadline";
    assert_eq!(
        runtime
            .schedule_scheduler_launch_failure(
                context.clone(),
                request.clone(),
                message.into(),
                None,
            )
            .len(),
        1
    );
    for replay in 0..5 {
        assert!(
            runtime
                .schedule_scheduler_launch_failure(
                    context.clone(),
                    request.clone(),
                    message.replace("120000ms", &format!("{}ms", 120000 + replay * 5000)),
                    None,
                )
                .is_empty(),
            "cached timeout keeps recovery state without another error toast"
        );
    }
    assert_eq!(
        runtime
            .schedule_scheduler_launch_failure(
                context,
                request,
                message.replace("fresh-launch-6996", "fresh-launch-next"),
                None,
            )
            .len(),
        1,
        "a different finalizer still reports its own timeout"
    );
}

fn commit_scheduler_preparations(
    runtime: &mut AppRuntime,
    queued: &BlockingTestTaskQueue,
    recorded: &Arc<Mutex<Vec<UserEvent>>>,
) -> Vec<OutboundEvent> {
    let mut events = Vec::new();
    let observe_competing_first = runtime.scheduler_materializer_id == "gui-a"
        && std::thread::current().name().is_some_and(|name| name == "app_runtime::tests::scheduler_claim_tests::competing_scheduler_subscribers_materialize_one_durable_delivery");
    let mut owner_completion_seen = false;
    let mut runtime_outcome_seen = false;
    // Dispatch facts and the actual owner's launch reply, leaving the separate
    // delivery ACK transaction queued for the caller's phase assertions.
    loop {
        drain_queued_blocking_tasks(queued);
        loop {
            let completion = {
                let mut recorded = recorded.lock().unwrap();
                recorded
                    .iter()
                    .position(|event| {
                        matches!(
                            recorded_project_payload(event),
                            UserEvent::SchedulerLaunchPrepared(_)
                                | UserEvent::RemoteOwnerLaunchComplete(_)
                        )
                    })
                    .map(|index| into_recorded_project_payload(recorded.remove(index)))
            };
            match completion {
                Some(UserEvent::SchedulerLaunchPrepared(prepared)) => {
                    events.extend(runtime.handle_scheduler_launch_prepared(*prepared));
                }
                Some(UserEvent::RemoteOwnerLaunchComplete(completion)) => {
                    let observation = observe_competing_first.then(|| {
                        use crate::app_runtime::RemoteOwnerLaunchOutcome as Outcome;
                        let (outcome, detail) = match &completion.result {
                            Err(error) => ("rpc_pipeline_error", error.as_str()),
                            Ok(Outcome::Runtime(..)) => ("runtime", ""),
                            Ok(Outcome::RetainedManualFailure(failure)) => ("retained_manual_failure", failure.detail.as_str()),
                            Ok(Outcome::Withdrawn) => ("withdrawn", ""),
                            Ok(Outcome::MonitorFailureClosed { detail }) => ("monitor_failure_closed", detail.as_str()),
                            Ok(Outcome::CompensatedFailure(failure)) => ("compensated_failure", failure.error.as_str()),
                            Ok(Outcome::Failed { failure, .. }) => ("failed", failure.detail.as_str()),
                            Ok(Outcome::DiagnosticClosed { detail, .. }) => ("diagnostic_closed", detail.as_deref().unwrap_or_default()),
                            Ok(Outcome::NaturallyClosed { .. }) => ("naturally_closed", ""),
                        };
                        let lower = detail.to_ascii_lowercase();
                        let (client_unresolved, client_ok, client_err, identity_present, owner_identity_matches) = {
                            let client = completion.client_cell.lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            let identity = client.as_ref().and_then(|client| client.as_ref().ok())
                                .and_then(|client| client.identity());
                            (client.is_none(), client.as_ref().is_some_and(Result::is_ok),
                                client.as_ref().is_some_and(Result::is_err), identity.is_some(),
                                identity.is_some_and(|identity| runtime.project_state(&completion.context)
                                    .and_then(|state| state.project_owner_identity.as_ref())
                                    .is_none_or(|accepted| accepted == identity)))
                        };
                        let pending = runtime.pending_launch_completions.get(&completion.window_id);
                        let facts = serde_json::json!({
                            "outcome": outcome,
                            "failure_kind": gwt::scheduler::MonitorFailureKind::classify(detail).slug(),
                            "has_detail": !detail.is_empty(),
                            "admission_stale": detail.contains(gwt::project_runtime::installation::SCHEDULER_SPAWN_ADMISSION_STALE),
                            "capacity_occupied": lower.contains("as many tasks run now"),
                            "no_idle_member": lower.contains("no idle agent member"),
                            "codex_config_lock": lower.contains("codex") && lower.contains("config") && lower.contains("lock"),
                            "timeout": lower.contains("timeout") || lower.contains("timed out") || lower.contains("deadline"),
                            "cleanup_pending": lower.contains("cleanup") || lower.contains("reconciliation"),
                            "client_unresolved": client_unresolved, "client_ok": client_ok, "client_err": client_err,
                            "identity_present": identity_present, "accepted_owner_absent_or_matches_client": owner_identity_matches,
                            "context_current": runtime.project_context_is_current(&completion.context),
                            "generation_current": runtime.window_lifecycle_generations.lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .get(&completion.window_id).copied() == Some(completion.generation),
                            "window_project_matches": runtime.project_key_for_window(&completion.window_id) == Some(&completion.context.project_key),
                            "pending_exists": pending.is_some(),
                            "pending_generation_matches": pending.is_some_and(|pending| pending.generation == completion.generation),
                            "pending_operation_matches": pending.is_some_and(|pending| pending.operation_id == completion.operation_id),
                            "pending_pane_matches": pending.is_some_and(|pending| pending.owner_pane_id == completion.owner_pane_id),
                            "pending_current": pending.is_some_and(|pending| pending.current.load(Ordering::Acquire)),
                        });
                        owner_completion_seen = true;
                        runtime_outcome_seen = matches!(&completion.result, Ok(Outcome::Runtime(..)));
                        // Capture before consume, but preserve the original GUI
                        // processing and cleanup for every actual outcome.
                        (completion.window_id.clone(), runtime_outcome_seen, facts)
                    });
                    events.extend(runtime.handle_remote_owner_launch_complete(*completion));
                    if let Some((window, was_runtime, facts)) = observation {
                        let installed = runtime.runtimes.contains_key(&window);
                        if !was_runtime || !installed {
                            eprintln!("competing_owner_result_after_handler runtime_outcome={was_runtime} gui_projection_installed={installed} facts={facts}");
                        }
                    }
                }
                None => break,
                _ => unreachable!("matched Monitor launch completion"),
            }
        }
        if runtime.scheduler_launch_preparations.is_empty()
            && runtime.pending_launch_completions.is_empty()
        {
            if observe_competing_first && runtime.runtimes.is_empty() {
                eprintln!("competing_missing_projection_phase owner_completion_seen={owner_completion_seen} runtime_outcome_seen={runtime_outcome_seen}");
            }
            return events;
        }
    }
}

#[test]
fn issue_3809_settings_refresh_uses_the_same_project_background_worker() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    let other = temp.path().join("other");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&other).unwrap();
    init_repo_with_initial_commit(&repo);
    init_repo_with_initial_commit(&other);
    let tabs = vec![
        sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]),
        sample_project_tab("tab-2", "Other", other.clone(), ProjectKind::Git, &[]),
    ];
    let mut runtime = sample_runtime(temp.path(), tabs, Some("tab-1"));
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let context = runtime.test_context();
    reset_local_scheduler_remote_scan_count();
    runtime.local_scheduler_events_for(&context, Some("client-1"), |_| {});
    runtime.local_scheduler_events_for(&context, Some("client-1"), |_| {});
    assert_eq!(
        local_scheduler_remote_scan_count(),
        0,
        "settings refresh must not reclaim panes without background child observations"
    );
    assert_eq!(
        tasks.lock().unwrap().len(),
        1,
        "the existing in-flight gate coalesces refreshes"
    );
    assert!(runtime
        .project_state_for_root(&repo)
        .unwrap()
        .scheduler_scheduled_scans_in_flight
        .contains(&gwt::scheduler_prefs_path_for_repo_path(&repo)));
    assert!(
        runtime
            .project_state_for_root(&other)
            .unwrap()
            .scheduler_scheduled_scans_in_flight
            .is_empty(),
        "settings refresh must not enqueue unrelated projects"
    );
}

#[test]
#[cfg(any(windows, unix))]
fn issue_3809_scheduled_scan_preserves_child_activity_after_disk_rebase() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _gh_lock = fake_gh_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let fake_gh = write_fake_gh_issue_list(temp.path());
    let _path = prepend_fake_gh_to_path(&fake_gh);
    let _gh = ScopedEnvOverride::set("GWT_TEST_GH", &fake_gh);
    let _mode = ScopedEnvOverride::set("GWT_FAKE_GH_MODE", "ok");
    let (repo, prefs_path) = seed_scheduled_scan_claim_fixture(&temp, None);
    let sessions_dir = gwt_core::paths::gwt_sessions_dir();
    let session_id = "issue-3809-gui-holder";
    let owner = gwt::cli::execution_state::ExecutionOwnerKey {
        kind: gwt::cli::execution_state::ExecutionOwnerKind::Issue,
        number: 43,
    };
    let branch = gwt_git::Repository::open(&repo)
        .unwrap()
        .current_branch()
        .unwrap()
        .unwrap();
    seed_defunct_active_owner(
        &sessions_dir,
        &repo,
        &repo,
        &branch,
        owner,
        session_id,
        gwt_agent::AgentStatus::Running,
    );
    let session =
        gwt_agent::Session::load(&sessions_dir.join(format!("{session_id}.toml"))).unwrap();
    let identity = gwt_agent::SessionExecutionIdentity::from_session(&session)
        .unwrap()
        .unwrap();
    let started = gwt::process::host_process_start_time(std::process::id()).unwrap();
    gwt_agent::SessionRuntimeState::for_execution_process(
        gwt_agent::AgentStatus::Running,
        &identity,
        1,
        started,
        std::process::id(),
        started,
    )
    .save(&gwt_agent::runtime_state_path(&sessions_dir, session_id))
    .unwrap();

    struct OwnedChild(std::process::Child);
    impl Drop for OwnedChild {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    #[cfg(windows)]
    let mut command = gwt_core::process::hidden_command("powershell.exe");
    #[cfg(windows)]
    command.args([
        "-NoLogo",
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        "$value = 0; while ($true) { $value = ($value + 1) % 1000000 }",
    ]);
    #[cfg(unix)]
    let mut command = gwt_core::process::hidden_command("sh");
    #[cfg(unix)]
    command.args(["-c", "while :; do :; done"]);
    let _child = OwnedChild(
        command
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap(),
    );

    let before_scan = gwt_core::timestamp::UtcTimestamp::now();
    let now = before_scan.to_rfc3339();
    let old = (before_scan - time::Duration::hours(2)).to_rfc3339();
    let window_id = "tab-1::agent-43";
    let mut seeded = test_monitor_with_prefs(
        gwt::SchedulerConfig::default(),
        gwt::load_scheduler_prefs(&prefs_path).unwrap(),
    );
    seeded.complete_active_launch_at(43, window_id, &old);
    seeded.set_autonomous_phase(43, gwt::AutonomousPhase::Implementing);
    seeded.record_autonomous_heartbeat(43, &old);
    gwt::save_scheduler_prefs(&prefs_path, &seeded.prefs()).unwrap();
    let snapshot = gwt::SchedulerWindowSnapshot {
        project_tab_id: "tab-1".into(),
        observed_at: now.clone(),
        windows: vec![gwt::SchedulerWindowObservation {
            monitor_owned: true,
            window_id: window_id.into(),
            issue_number: Some(43),
            status: gwt::WindowState::Running,
            review_dispatch: false,
            hold_reason: None,
            last_output_at: Some(old),
            session_id: Some(session_id.into()),
            task_agent: None,
        }],
    };
    let live_windows = std::collections::BTreeSet::from([window_id.to_string()]);
    let outcome = super::super::run_scheduled_scheduler_scan_with_budgets(
        &repo,
        Some("tab-1"),
        Some(&live_windows),
        Some(&snapshot),
        None,
        &now,
        &super::super::default_issue_client_factory(),
        std::time::Duration::from_secs(60),
        std::time::Duration::from_secs(30),
        &HashSet::new(),
        &Arc::new(gwt::daemon_supervisor::DaemonSupervisor::disabled()),
    )
    .expect("scheduled scan");
    super::super::wait_scan_generation_reaper(&prefs_path);
    let ScheduledSchedulerScanOutcome::Applied(mut applied) = outcome else {
        panic!("the local scheduled scan must commit");
    };
    let persisted = gwt::load_scheduler_prefs(&prefs_path).unwrap();
    let heartbeat = persisted
        .autonomous_records
        .iter()
        .find(|record| record.issue_number == 43)
        .and_then(|record| record.last_heartbeat.as_deref())
        .expect("the owned child observation must survive the disk rebase");
    assert!(
        gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(heartbeat).unwrap()
            >= gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(&now).unwrap(),
        "the actual scheduled scan must persist its child activity: {heartbeat} < {now}"
    );
    assert!(persisted
        .launched_issues
        .iter()
        .any(|launch| launch.issue_number == 43 && launch.window_id == window_id));
    assert_eq!(applied.active_issue_numbers(), vec![43]);
    assert_eq!(
        applied.inbox_item(43).unwrap().state,
        gwt::MonitorInboxState::Launched,
        "active child work must never become queued during the scan"
    );
    assert!(applied.take_pending_idle_pane_closes().is_empty());
}

#[test]
fn app_runtime_fallible_control_fallback_error_preserves_project_snapshot() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    gwt::save_scheduler_prefs(
        &prefs_path,
        &gwt::SchedulerPrefs {
            max_active_agents: 7,
            ..Default::default()
        },
    )
    .expect("seed Auto continuity");
    let before = fs::read(&prefs_path).expect("read seeded prefs");

    let result = AppRuntime::try_commit_local_scheduler_control_with_timeout(
        &repo,
        Duration::from_secs(5),
        |monitor| {
            monitor.set_max_active_agents_override_with_source(
                Some(3),
                gwt::scheduler::SchedulerMaxActiveChangeSource::Gui,
                "2026-10-22T00:00:00Z",
            );
            Err::<(), _>(std::io::Error::other("machine policy save failed"))
        },
    );

    assert_eq!(
        fs::read(&prefs_path).expect("read prefs after rejected mutation"),
        before,
        "a failed mutation must preserve project bytes and Auto continuity"
    );
    assert!(
        result.is_err(),
        "the failed mutation must reject the transaction"
    );
}

#[test]
fn app_runtime_launch_failed_fallback_lock_timeout_has_zero_commit() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    gwt::save_scheduler_prefs(
        &prefs_path,
        &gwt::SchedulerPrefs {
            enabled: true,
            launching_issues: vec![gwt::SchedulerLaunchingIssue {
                issue_number: 42,
                claimed_at: None,
            }],
            ..gwt::SchedulerPrefs::default()
        },
    )
    .expect("seed lifecycle prefs");
    let before = fs::read(&prefs_path).expect("read seeded prefs");
    let lock = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(prefs_path.with_extension("lock"))
        .expect("open prefs lock");
    lock.lock_exclusive().expect("hold prefs lock");
    let tab = sample_project_tab("tab-1", "Repo", repo, ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    runtime.scheduler_fallback_commit_timeout = super::super::SCHEDULER_FALLBACK_COMMIT_TIMEOUT;
    super::super::reset_local_scheduler_fallback_commit_count();

    // The prefs lock is held for the whole synchronous call, so the call can
    // only return by giving up on the lock at the fallback commit deadline.
    // Assert that outcome directly instead of timing the call: a wall-clock
    // bound here also measured the fallback projection (Git/cache reads, its
    // own 1 s budget) that runs before the 250 ms commit deadline starts, and
    // failed on a loaded Windows host (SPEC #4740).
    let events = runtime.scheduler_launch_failed_result_events(
        42,
        "launch failed",
        Err(
            gwt::runtime_daemon_events::SchedulerControlPublishError::TransportUnavailable(
                "daemon not running".to_string(),
            ),
        ),
    );
    FileExt::unlock(&lock).expect("release prefs lock");

    assert_eq!(
        super::super::local_scheduler_fallback_commit_count(),
        0,
        "a lock-timed-out fallback must not commit"
    );
    assert!(
        events.iter().any(|event| matches!(
            &event.event,
            BackendEvent::SchedulerToast { message, .. }
                if message.contains(gwt_core::operation_deadline::DEADLINE_EXPIRED_MARKER)
                    && message.contains("file lock")
                    && message.contains("operation=issue_monitor_prefs")
        )),
        "the fallback must fail on the prefs lock deadline, not another error: {:?}",
        events
            .iter()
            .filter_map(|event| match &event.event {
                BackendEvent::SchedulerToast { message, .. } => Some(message.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
    );
    assert_eq!(fs::read(&prefs_path).expect("reload prefs"), before);
    assert!(fs::read_dir(prefs_path.parent().expect("prefs parent"))
        .expect("read prefs parent")
        .flatten()
        .all(|entry| !entry
            .file_name()
            .to_string_lossy()
            .starts_with("issue-monitor.json.corrupt-")));
    assert!(events
        .iter()
        .all(|event| !matches!(event.event, BackendEvent::SchedulerLaunchFailed { .. })));
    assert!(events.iter().any(|event| matches!(
        &event.event,
        BackendEvent::SchedulerToast { level, message, issue_number, .. }
            if level == "error"
                && message.contains("local fallback control commit failed")
                && *issue_number == Some(42)
    )));
}

#[test]
fn app_runtime_spawn_fallback_rechecks_new_daemon_fence_before_commit() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    gwt::save_scheduler_prefs(
        &prefs_path,
        &gwt::SchedulerPrefs {
            enabled: true,
            launching_issues: vec![gwt::SchedulerLaunchingIssue {
                issue_number: 42,
                claimed_at: None,
            }],
            effect_authority_epoch: 7,
            ..gwt::SchedulerPrefs::default()
        },
    )
    .expect("seed prefs");
    let before = fs::read(&prefs_path).expect("read seeded prefs");
    let fence = gwt::SchedulerAuthorityFence::current_process();
    gwt::persist_scheduler_authority_fence(&prefs_path, &fence)
        .expect("daemon establishes fence after publisher Spawn classification");
    let tab = sample_project_tab("tab-1", "Repo", repo, ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));

    let events = runtime.scheduler_launch_failed_result_events(
        42,
        "launch failed",
        Err(
            gwt::runtime_daemon_events::SchedulerControlPublishError::TransportUnavailable(
                "publisher observed missing endpoint".to_string(),
            ),
        ),
    );

    assert_eq!(fs::read(&prefs_path).expect("reload prefs"), before);
    assert!(events
        .iter()
        .all(|event| !matches!(event.event, BackendEvent::SchedulerLaunchFailed { .. })));
    assert!(events.iter().any(|event| matches!(
        &event.event,
        BackendEvent::SchedulerToast { level, message, .. }
            if level == "error" && message.contains("authority fence appeared")
    )));
}

#[test]
fn app_runtime_lifecycle_recovery_blocked_preserves_corrupt_prefs() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    fs::create_dir_all(prefs_path.parent().expect("prefs parent")).expect("create prefs parent");
    let corrupt = b"{\"enabled\":true";
    fs::write(&prefs_path, corrupt).expect("seed corrupt prefs");
    let quarantine_count = || {
        fs::read_dir(prefs_path.parent().expect("prefs parent"))
            .expect("read prefs directory")
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("issue-monitor.json.corrupt-")
            })
            .count()
    };
    let before_quarantines = quarantine_count();
    let tab = sample_project_tab("tab-1", "Repo", repo, ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let blocked = Err(gwt::runtime_daemon_events::SchedulerControlPublishError::RecoveryBlocked);

    let mut events = runtime.scheduler_agent_failed_result_events(
        "tab-1::agent-1",
        "agent failed",
        Some(42),
        blocked.clone(),
    );
    events.extend(runtime.scheduler_window_closed_result_events("tab-1::agent-1", blocked));

    assert_eq!(fs::read(&prefs_path).expect("read corrupt prefs"), corrupt);
    assert_eq!(quarantine_count(), before_quarantines);
    assert!(!events.iter().any(|event| matches!(
        &event.event,
        BackendEvent::SchedulerStatus { .. } | BackendEvent::SchedulerInbox { .. }
    )));
    assert!(events.iter().any(|event| matches!(
        &event.event,
        BackendEvent::SchedulerToast { level, message, .. }
            if level == "error" && message.contains(
                "Issues control rejected: authority recovery is blocked"
            )
    )));
}

#[test]
fn app_runtime_routine_control_fallback_preserves_effect_authority_and_journal() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    gwt::machine_agent_settings::set(
        Some(6),
        gwt::scheduler::SchedulerMaxActiveChangeSource::JsonOperation,
        "2026-10-22T00:00:00Z",
    )
    .expect("seed machine Manual capacity");
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let journal = vec![gwt::PendingSchedulerEffect::prepared(
        "release:claim:42:7",
        7,
        gwt::SchedulerEffectPayload::ReleaseClaim {
            issue_number: 42,
            claim_id: "stable-claim-42".to_string(),
            owner: "host/session".to_string(),
        },
    )];
    gwt::save_scheduler_prefs(
        &prefs_path,
        &gwt::SchedulerPrefs {
            max_active_agents_mode: gwt::scheduler::SchedulerMaxActiveMode::Manual,
            effect_authority_epoch: 7,
            pending_effects: journal.clone(),
            max_active_agents: 6,
            priority_order: vec![42],
            ..gwt::SchedulerPrefs::default()
        },
    )
    .expect("seed prefs");
    let tab = sample_project_tab("tab-1", "Repo", repo, ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));

    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let (proxy, recorded) = AppEventProxy::stub();
    runtime.proxy = proxy;
    let max_events = runtime.handle_frontend_event(
        "client-1".to_string(),
        FrontendEvent::SetSchedulerMaxActiveAgents {
            max_active_agents: Some(3),
        },
    );
    assert!(
        max_events.is_empty(),
        "durable control must leave the GUI thread"
    );
    assert_eq!(tasks.lock().unwrap().len(), 1);
    assert_eq!(
        gwt::load_scheduler_prefs(&prefs_path)
            .unwrap()
            .max_active_agents,
        6
    );
    assert!(runtime
        .handle_frontend_event(
            "client-1".to_string(),
            FrontendEvent::SetSchedulerMaxActiveAgents {
                max_active_agents: None
            },
        )
        .is_empty());
    assert_eq!(
        tasks.lock().unwrap().len(),
        1,
        "Auto waits for the preceding Manual save"
    );
    let profile_edit = serde_json::from_value(serde_json::json!({
        "kind": "issue_monitor_profiles_set",
        "profiles": [{"agent_id": "codex", "reasoning": "high"}],
        "request_id": 5026,
    }))
    .expect("profile edit");
    assert!(runtime
        .handle_frontend_event("client-1".to_string(), profile_edit)
        .is_empty());
    assert_eq!(
        tasks.lock().unwrap().len(),
        1,
        "profile save must wait for every preceding Max active request"
    );
    tasks.lock().unwrap().pop().unwrap()();
    let completion = recorded.lock().unwrap().pop().unwrap();
    let UserEvent::SchedulerLaneControlPrepared(prepared) = completion else {
        panic!("Max active completion expected");
    };
    let max_events = runtime.scheduler_lane_control_prepared_events(*prepared);
    assert!(max_events.iter().any(|event| matches!(
        &event.event, BackendEvent::SchedulerStatus { status }
            if status.max_active_agents_override == Some(3)
    )));
    assert_eq!(
        tasks.lock().unwrap().len(),
        1,
        "completion starts the next save"
    );
    let reorder_events = runtime.handle_frontend_event(
        "client-1".to_string(),
        FrontendEvent::ReorderSchedulerIssues {
            issue_numbers: vec![99, 42],
        },
    );

    assert!(
        !reorder_events.is_empty(),
        "missing daemon forces the atomic GUI fallback writer"
    );
    let persisted = gwt::load_scheduler_prefs(&prefs_path).expect("reload prefs");
    assert_eq!(persisted.max_active_agents, 3);
    let change =
        serde_json::to_value(&persisted).expect("prefs json")["max_active_last_change"].clone();
    assert_eq!(change["source"], "gui");
    assert_eq!(change["max_active_agents_override"], 3);
    gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(
        change["changed_at"].as_str().expect("change time"),
    )
    .expect("RFC3339 change time");
    assert_eq!(persisted.priority_order, vec![99, 42]);
    assert_eq!(persisted.effect_authority_epoch, 7);
    assert_eq!(persisted.pending_effects, journal);

    tasks.lock().unwrap().pop().unwrap()();
    let completion = recorded.lock().unwrap().pop().unwrap();
    let UserEvent::SchedulerLaneControlPrepared(prepared) = completion else {
        panic!("Auto completion expected");
    };
    runtime.scheduler_lane_control_prepared_events(*prepared);
    let persisted = gwt::load_scheduler_prefs(&prefs_path).unwrap();
    assert_eq!(
        persisted.max_active_agents_mode,
        gwt::scheduler::SchedulerMaxActiveMode::Auto
    );
    let change = persisted.max_active_last_change.unwrap();
    assert_eq!(
        change.source,
        gwt::scheduler::SchedulerMaxActiveChangeSource::Gui
    );
    assert_eq!(change.max_active_agents_override, None);
    assert_eq!(persisted.priority_order, vec![99, 42]);
    assert_eq!(persisted.pending_effects, journal);
    assert!(runtime.scheduler_control_lanes.is_empty());
    assert!(tasks.lock().unwrap().is_empty());

    let deferred = recorded
        .lock()
        .unwrap()
        .pop()
        .expect("deferred profile edit");
    assert!(matches!(&deferred, UserEvent::ProjectCompletion { .. }));
    let Some(UserEvent::Frontend {
        client_id,
        client_scope: Some(scope),
        event,
        ..
    }) = runtime.accept_project_completion(deferred)
    else {
        panic!("profile edit must retain its project generation and scope");
    };
    assert!(runtime
        .handle_frontend_event_in_scope(client_id, event, &scope)
        .is_empty());
    assert_eq!(tasks.lock().unwrap().len(), 1);
    {
        let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(Instant::now());
        drain_queued_blocking_tasks(&tasks);
    }
    let UserEvent::SchedulerProfilesSaved(completion) = recorded
        .lock()
        .unwrap()
        .pop()
        .expect("profile save completion")
    else {
        panic!("profile save completion expected");
    };
    let profile_events = runtime.handle_scheduler_profiles_saved(*completion);
    let status = profile_events
        .iter()
        .rev()
        .find_map(|event| match &event.event {
            BackendEvent::SchedulerStatus { status } => Some(status),
            _ => None,
        })
        .expect("profile completion publishes the current Monitor settings");
    let persisted = gwt::load_scheduler_prefs(&prefs_path).expect("profile save prefs");
    assert_eq!(persisted.max_active_agents, 3);
    assert_eq!(status.max_active_agents, persisted.max_active_agents);
    assert_eq!(status.max_active_agents_override, None);
    assert_eq!(
        status.max_active_last_change,
        persisted.max_active_last_change
    );
    let change = persisted.max_active_last_change.as_ref().unwrap();
    assert_eq!(
        change.source,
        gwt::scheduler::SchedulerMaxActiveChangeSource::Gui
    );
    assert_eq!(change.max_active_agents_override, None);
    assert_eq!(
        persisted.launch_profile_pool()[0].reasoning.as_deref(),
        Some("high")
    );
    assert!(runtime.scheduler_profile_saves.is_empty());

    runtime.blocking_tasks = BlockingTaskSpawner::failing("worker unavailable");
    let failed = runtime.handle_frontend_event(
        "client-1".to_string(),
        FrontendEvent::SetSchedulerMaxActiveAgents {
            max_active_agents: Some(9),
        },
    );
    assert!(failed.iter().any(|event| matches!(
        &event.event, BackendEvent::SchedulerToast { level, message, .. }
            if level == "error" && message.contains("worker unavailable")
    )));
    assert!(runtime.scheduler_control_lanes.is_empty());
    assert_eq!(
        gwt::load_scheduler_prefs(&prefs_path)
            .unwrap()
            .max_active_last_change
            .unwrap()
            .max_active_agents_override,
        None
    );
}

#[test]
fn app_runtime_max_active_save_orders_reopened_profile_after_old_worker() {
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo_with_initial_commit(&repo);
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let mut seeded = gwt::SchedulerPrefs {
        max_active_agents_mode: gwt::scheduler::SchedulerMaxActiveMode::Manual,
        max_active_agents: 6,
        ..Default::default()
    };
    seeded.set_launch_profile_pool(vec![pool_profile("codex")]);
    gwt::save_scheduler_prefs(&prefs_path, &seeded).unwrap();
    let tab = sample_project_tab("tab-1", "Repo", repo, ProjectKind::Git, &[]);
    let (mut runtime, recorded) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    runtime.handle_frontend_event(
        "old-client".into(),
        FrontendEvent::SetSchedulerMaxActiveAgents {
            max_active_agents: Some(3),
        },
    );
    let old_context = runtime.test_context();
    runtime
        .project_tab_incarnations
        .get_mut("tab-1")
        .unwrap()
        .generation += 1;
    runtime.refresh_project_state("tab-1");
    assert!(!runtime.project_context_is_current(&old_context));
    let profile_edit = serde_json::from_value(serde_json::json!({
        "kind": "issue_monitor_profiles_set",
        "profiles": [{"agent_id": "codex", "reasoning": "high"}],
        "request_id": 5026,
    }))
    .unwrap();
    runtime.handle_frontend_event("new-client".into(), profile_edit);
    assert_eq!(
        tasks.lock().unwrap().len(),
        1,
        "reopening must not let a profile worker overtake the old Max active save"
    );

    tasks.lock().unwrap().pop().unwrap()();
    let UserEvent::SchedulerLaneControlPrepared(prepared) = recorded.lock().unwrap().pop().unwrap()
    else {
        panic!("the runtime must receive the old completion to release its lane");
    };
    assert!(runtime
        .scheduler_lane_control_prepared_events(*prepared)
        .is_empty());
    assert_eq!(
        gwt::load_scheduler_prefs(&prefs_path)
            .unwrap()
            .max_active_agents,
        3
    );
    assert!(tasks.lock().unwrap().is_empty());

    let deferred = recorded
        .lock()
        .unwrap()
        .pop()
        .expect("new generation profile edit");
    assert!(matches!(&deferred, UserEvent::ProjectCompletion { .. }));
    let Some(UserEvent::Frontend {
        client_id,
        client_scope: Some(scope),
        event,
        ..
    }) = runtime.accept_project_completion(deferred)
    else {
        panic!("the new generation profile request must retain its scope");
    };
    assert_eq!(client_id, "new-client");
    assert!(runtime
        .handle_frontend_event_in_scope(client_id, event, &scope)
        .is_empty());
    assert_eq!(tasks.lock().unwrap().len(), 1);
    {
        let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(Instant::now());
        drain_queued_blocking_tasks(&tasks);
    }
    let UserEvent::SchedulerProfilesSaved(completion) = recorded.lock().unwrap().pop().unwrap()
    else {
        panic!("profile save completion expected");
    };
    let events = runtime.handle_scheduler_profiles_saved(*completion);
    let status = events
        .iter()
        .rev()
        .find_map(|event| match &event.event {
            BackendEvent::SchedulerStatus { status } => Some(status),
            _ => None,
        })
        .expect("current profile snapshot");
    let saved = gwt::load_scheduler_prefs(&prefs_path).unwrap();
    assert_eq!(saved.max_active_agents, 3);
    assert_eq!(status.max_active_agents, saved.max_active_agents);
    assert_eq!(status.max_active_agents_override, Some(3));
    assert_eq!(status.max_active_last_change, saved.max_active_last_change);
    let change = saved.max_active_last_change.as_ref().unwrap();
    assert_eq!(
        change.source,
        gwt::scheduler::SchedulerMaxActiveChangeSource::Gui
    );
    assert_eq!(change.max_active_agents_override, Some(3));
    assert_eq!(
        saved.launch_profile_pool()[0].reasoning.as_deref(),
        Some("high")
    );
    assert!(runtime.scheduler_profile_saves.is_empty());
    assert!(tasks.lock().unwrap().is_empty());
}

/// Issue #7758 AC-2: a queue push waits for the daemon's durable commit under
/// the durable budget. The GUI hot-path budget is spent here, so a push that
/// still depended on it would report an error instead of the commit.
#[test]
fn app_runtime_scheduler_queue_push_does_not_use_the_gui_hot_path_budget() {
    let temp = tempdir().expect("tempdir");
    let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    gwt::save_scheduler_prefs(&prefs_path, &gwt::SchedulerPrefs::default()).expect("seed prefs");
    let owner = owner_fixture_block_on(
        gwt::project_runtime::test_support::ProjectOwnerHarness::start_with_monitor(&repo),
    )
    .expect("owner daemon");
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let (proxy, recorded) = AppEventProxy::stub();
    runtime.proxy = proxy;
    let _hot_path = gwt_core::deadline_budget::ScopedDeadlineBudget::pin(
        &gwt::daemon_publisher::SCHEDULER_CONTROL_BUDGET,
        std::time::Duration::ZERO,
    );
    let _durable = gwt_core::deadline_budget::ScopedDeadlineBudget::hang_guard(
        &gwt::daemon_publisher::DURABLE_SCHEDULER_CONTROL_BUDGET,
    );

    assert!(runtime
        .handle_frontend_event(
            "client-1".to_string(),
            FrontendEvent::SchedulerQueuePush {
                issue_numbers: vec![43],
                force: false,
            },
        )
        .is_empty());
    tasks.lock().unwrap().pop().expect("lane worker")();
    let UserEvent::SchedulerLaneControlPrepared(prepared) = recorded.lock().unwrap().pop().unwrap()
    else {
        panic!("queue push completion expected");
    };
    let events = runtime.scheduler_lane_control_prepared_events(*prepared);

    assert!(
        events.iter().any(|event| {
            serde_json::to_value(&event.event).expect("queue result wire shape")
                == serde_json::json!({
                    "kind": "issue_monitor_queue_result", "operation": "push",
                    "issue_numbers": [43], "error": null,
                })
        }),
        "the daemon commit is reported, not a deadline: {events:?}"
    );
    let persisted = gwt::load_scheduler_prefs(&prefs_path).expect("reload prefs");
    assert!(persisted
        .terminal_queues
        .values()
        .flat_map(|queue| &queue.entries)
        .any(|entry| entry.number == 43));
    owner_fixture_block_on(owner.shutdown());
}

/// Issue #7758 AC-3: an uncertain outcome is reported once. The lane neither
/// sends the command again nor writes it locally.
#[test]
fn app_runtime_scheduler_queue_push_unknown_outcome_is_not_sent_again() {
    let temp = tempdir().expect("tempdir");
    let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    gwt::save_scheduler_prefs(&prefs_path, &gwt::SchedulerPrefs::default()).expect("seed prefs");
    let tab = sample_project_tab("tab-1", "Repo", repo, ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let (proxy, recorded) = AppEventProxy::stub();
    runtime.proxy = proxy;
    assert!(runtime
        .handle_frontend_event(
            "client-1".to_string(),
            FrontendEvent::SchedulerQueuePush {
                issue_numbers: vec![43],
                force: false,
            },
        )
        .is_empty());
    // The worker's own result is replaced by the deadline it could have met.
    tasks.lock().unwrap().pop().expect("lane worker")();
    let UserEvent::SchedulerLaneControlPrepared(mut prepared) =
        recorded.lock().unwrap().pop().unwrap()
    else {
        panic!("queue push completion expected");
    };
    let before = fs::read(&prefs_path).expect("prefs bytes");
    prepared.result = Err(
        gwt::runtime_daemon_events::SchedulerControlPublishError::OutcomeUnknown(
            "publish ack timeout after 5000ms".to_string(),
        ),
    );

    let events = runtime.scheduler_lane_control_prepared_events(*prepared);

    assert!(
        events.iter().any(|event| {
            serde_json::to_value(&event.event).expect("queue result wire shape")
                == serde_json::json!({
                    "kind": "issue_monitor_queue_result", "operation": "push",
                    "issue_numbers": [43], "error": "publish ack timeout after 5000ms",
                })
        }),
        "the origin client learns the outcome is unknown: {events:?}"
    );
    assert!(
        tasks.lock().unwrap().is_empty(),
        "the command is not sent again"
    );
    assert!(recorded.lock().unwrap().is_empty());
    assert_eq!(fs::read(&prefs_path).expect("prefs bytes"), before);
}

// SPEC #3165 TQ-9: the row's "Add to queue" action is the user's way to put an
// Issue into this terminal's implementation queue. It is the requested feature's
// main direction — "remove" is only its counterpart — so the GUI must reach
// `terminal_queue_push` the same way it reaches the removal, and it must not
// touch another terminal's queue.
#[test]
fn app_runtime_scheduler_queue_push_adds_only_to_the_local_terminal_queue() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let queue = |numbers: &[u64]| gwt::scheduler::SchedulerTerminalQueue {
        entries: numbers
            .iter()
            .map(|number| gwt::scheduler::SchedulerTerminalQueueEntry {
                number: *number,
                queued_at: "2026-09-10T00:00:00Z".to_string(),
                queued_by: "operator".to_string(),
                ..Default::default()
            })
            .collect(),
        last_seen_at: None,
    };
    let host = gwt::process::current_hostname();
    let mut seeded = gwt::SchedulerPrefs {
        max_active_agents_mode: gwt::scheduler::SchedulerMaxActiveMode::Manual,
        max_active_agents: 1,
        ..gwt::SchedulerPrefs::default()
    };
    seeded.terminal_queues.insert(host.clone(), queue(&[42]));
    seeded
        .terminal_queues
        .insert(format!("{host}-other"), queue(&[42]));
    gwt::save_scheduler_prefs(&prefs_path, &seeded).expect("seed prefs");
    let tab = sample_project_tab("tab-1", "Repo", repo, ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let (proxy, recorded) = AppEventProxy::stub();
    runtime.proxy = proxy;

    let events = runtime.handle_frontend_event(
        "client-1".to_string(),
        FrontendEvent::SchedulerQueuePush {
            issue_numbers: vec![43],
            force: false,
        },
    );

    // Issue #7758 AC-2: the durable commit is awaited off the event loop.
    assert!(events.is_empty(), "queue push must leave the GUI thread");
    assert_eq!(tasks.lock().unwrap().len(), 1);
    assert!(
        gwt::load_scheduler_prefs(&prefs_path)
            .unwrap()
            .terminal_queues[&host]
            .entries
            .iter()
            .all(|entry| entry.number != 43),
        "nothing is written on the GUI thread"
    );
    tasks.lock().unwrap().pop().unwrap()();
    let UserEvent::SchedulerLaneControlPrepared(prepared) = recorded.lock().unwrap().pop().unwrap()
    else {
        panic!("queue push completion expected");
    };
    let events = runtime.scheduler_lane_control_prepared_events(*prepared);
    assert!(tasks.lock().unwrap().is_empty());

    assert!(!events.is_empty(), "push answers with a refreshed snapshot");
    assert!(
        events.iter().any(|event| {
            event.target == DispatchTarget::Client("client-1".to_string())
                && serde_json::to_value(&event.event).expect("queue result wire shape")
                    == serde_json::json!({
                        "kind": "issue_monitor_queue_result", "operation": "push",
                        "issue_numbers": [43], "error": null,
                    })
        }),
        "queue push must return its committed result to the origin client"
    );
    let persisted = gwt::load_scheduler_prefs(&prefs_path).expect("reload prefs");
    let numbers = |terminal: &str| {
        persisted.terminal_queues[terminal]
            .entries
            .iter()
            .map(|entry| entry.number)
            .collect::<Vec<_>>()
    };
    assert_eq!(numbers(&host), vec![42, 43]);
    assert_eq!(numbers(&format!("{host}-other")), vec![42]);
    let queued_by = persisted.terminal_queues[&host]
        .entries
        .iter()
        .find(|entry| entry.number == 43)
        .map(|entry| entry.queued_by.clone());
    assert_eq!(
        queued_by.as_deref(),
        Some("operator"),
        "a queue push from the row is the operator's own act"
    );
}

// SPEC #3165 TQ-9 / AC-4: the row's "Remove from queue" action removes the
// Issue from this terminal's queue and leaves other terminals' queues alone.
#[test]
fn app_runtime_scheduler_queue_remove_drops_only_the_local_terminal_entry() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let queue = |numbers: &[u64]| gwt::scheduler::SchedulerTerminalQueue {
        entries: numbers
            .iter()
            .map(|number| gwt::scheduler::SchedulerTerminalQueueEntry {
                number: *number,
                queued_at: "2026-09-10T00:00:00Z".to_string(),
                queued_by: "operator".to_string(),
                ..Default::default()
            })
            .collect(),
        last_seen_at: None,
    };
    let host = gwt::process::current_hostname();
    let mut seeded = gwt::SchedulerPrefs {
        max_active_agents_mode: gwt::scheduler::SchedulerMaxActiveMode::Manual,
        max_active_agents: 1,
        ..gwt::SchedulerPrefs::default()
    };
    seeded
        .terminal_queues
        .insert(host.clone(), queue(&[42, 43]));
    seeded
        .terminal_queues
        .insert(format!("{host}-other"), queue(&[42]));
    gwt::save_scheduler_prefs(&prefs_path, &seeded).expect("seed prefs");
    let tab = sample_project_tab("tab-1", "Repo", repo, ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let (proxy, recorded) = AppEventProxy::stub();
    runtime.proxy = proxy;

    assert!(runtime
        .handle_frontend_event(
            "client-1".to_string(),
            FrontendEvent::SchedulerQueueRemove {
                issue_numbers: vec![42],
            },
        )
        .is_empty());
    tasks.lock().unwrap().pop().expect("lane worker")();
    let UserEvent::SchedulerLaneControlPrepared(prepared) = recorded.lock().unwrap().pop().unwrap()
    else {
        panic!("queue removal completion expected");
    };
    let events = runtime.scheduler_lane_control_prepared_events(*prepared);

    assert!(
        !events.is_empty(),
        "removal answers with a refreshed snapshot"
    );
    assert!(
        events.iter().any(|event| {
            event.target == DispatchTarget::Client("client-1".to_string())
                && serde_json::to_value(&event.event).expect("queue result wire shape")
                    == serde_json::json!({
                        "kind": "issue_monitor_queue_result", "operation": "remove",
                        "issue_numbers": [42], "error": null,
                    })
        }),
        "queue removal must return its committed result to the origin client"
    );
    let persisted = gwt::load_scheduler_prefs(&prefs_path).expect("reload prefs");
    let numbers = |terminal: &str| {
        persisted.terminal_queues[terminal]
            .entries
            .iter()
            .map(|entry| entry.number)
            .collect::<Vec<_>>()
    };
    assert_eq!(numbers(&host), vec![43]);
    assert_eq!(numbers(&format!("{host}-other")), vec![42]);
}

#[test]
fn app_runtime_scheduler_queue_result_reports_daemon_and_local_commit_outcomes() {
    use gwt::runtime_daemon_events::SchedulerControlPublishError;
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    let tab = sample_project_tab("tab-1", "Repo", repo, ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let (proxy, recorded) = AppEventProxy::stub();
    runtime.proxy = proxy;
    // The lane worker's completion, as the event loop receives it.
    let completion = |runtime: &mut AppRuntime, event: FrontendEvent| {
        assert!(runtime
            .handle_frontend_event("client-1".to_string(), event)
            .is_empty());
        tasks.lock().unwrap().pop().expect("lane worker")();
        let UserEvent::SchedulerLaneControlPrepared(prepared) =
            recorded.lock().unwrap().pop().unwrap()
        else {
            panic!("queue completion expected");
        };
        prepared
    };
    for (result, expected_error) in [
        (Ok(None), None),
        (
            Err(SchedulerControlPublishError::Rejected(
                "control rejected".into(),
            )),
            Some("control rejected"),
        ),
        (
            Err(SchedulerControlPublishError::OutcomeUnknown(
                "ack timed out".into(),
            )),
            Some("ack timed out"),
        ),
    ] {
        let mut prepared = completion(
            &mut runtime,
            FrontendEvent::SchedulerQueueMove {
                issue_number: 42,
                position: 0,
            },
        );
        // A daemon ACK or an uncertain/rejected control applies no local fallback.
        prepared.result = result;
        let events = runtime.scheduler_lane_control_prepared_events(*prepared);
        assert!(events
            .iter()
            .all(|event| event.target == DispatchTarget::Client("client-1".into())));
        assert!(events.iter().any(|event| matches!(&event.event,
            BackendEvent::SchedulerQueueResult { operation, issue_numbers, error, .. }
                if operation == "move" && issue_numbers == &[42] && error.as_deref() == expected_error)));
        assert!(events.iter().all(|event| !matches!(
            event.event,
            BackendEvent::SchedulerStatus { .. } | BackendEvent::SchedulerInbox { .. }
        )));
    }

    // FR-256: an Issue another machine has is refused by name, and the rest is
    // still reported as added.
    let mut prepared = completion(
        &mut runtime,
        FrontendEvent::SchedulerQueuePush {
            issue_numbers: vec![42, 43],
            force: false,
        },
    );
    prepared.result = Ok(None);
    prepared.held = vec![gwt::scheduler::queue_places::QueuedElsewhere {
        issue_number: 43,
        machine: "studio".into(),
        until: "2026-12-26T15:00:00Z".into(),
        working: false,
    }];
    let replies: Vec<_> = runtime
        .scheduler_lane_control_prepared_events(*prepared)
        .into_iter()
        .filter_map(|event| match event.event {
            BackendEvent::SchedulerQueueResult {
                issue_numbers,
                error,
                held,
                ..
            } => Some((issue_numbers, error, held.len())),
            _ => None,
        })
        .collect();
    assert_eq!(
        replies,
        [
            (vec![42], None, 0),
            (
                vec![43],
                Some("not added. Issue #43 is in the queue of studio.".to_string()),
                1
            ),
        ]
    );

    // No daemon is running, so the worker reaches the local fallback itself.
    runtime.scheduler_fallback_commit_timeout = Duration::ZERO;
    let prepared = completion(
        &mut runtime,
        FrontendEvent::SchedulerQueuePush {
            issue_numbers: vec![42],
            force: false,
        },
    );
    let events = runtime.scheduler_lane_control_prepared_events(*prepared);
    let error = events
        .iter()
        .find_map(|event| match &event.event {
            BackendEvent::SchedulerQueueResult {
                error: Some(error), ..
            } => Some(error),
            _ => None,
        })
        .expect("failed local commit must return its actual error");
    assert!(error.contains("local fallback control commit failed"));
    assert!(error.contains(gwt_core::operation_deadline::DEADLINE_EXPIRED_MARKER));
    assert!(events.iter().any(|event| matches!(&event.event,
        BackendEvent::SchedulerToast { message, .. } if message == error)));
}

/// issue-monitor-autonomous-mode FR-177.
#[test]
fn a_person_changes_the_merge_wait_and_a_value_out_of_range_is_refused() {
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let tab = sample_project_tab("tab-1", "Repo", repo, ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let (proxy, recorded) = AppEventProxy::stub();
    runtime.proxy = proxy;
    let set = |minutes| FrontendEvent::SetSchedulerDeliveryLimits {
        change: gwt::scheduler::DeliveryLimitsChange {
            merge_wait_minutes: Some(minutes),
            fix_rounds: None,
        },
    };

    let refused = runtime.handle_frontend_event("client-1".into(), set(1));
    assert!(refused.iter().any(|event| matches!(&event.event,
        BackendEvent::SchedulerToast { level, message, .. }
            if level == "error" && message.contains("5 minutes to 7 days"))));
    assert!(tasks.lock().unwrap().is_empty());

    assert!(runtime
        .handle_frontend_event("client-1".into(), set(180))
        .is_empty());
    let worker = tasks.lock().unwrap().pop().expect("lane worker");
    worker();
    let Some(UserEvent::SchedulerLaneControlPrepared(prepared)) = recorded.lock().unwrap().pop()
    else {
        panic!("the change must complete");
    };
    let events = runtime.scheduler_lane_control_prepared_events(*prepared);
    assert!(events.iter().any(|event| matches!(&event.event,
        BackendEvent::SchedulerStatus { status }
            if status.delivery_limits.is_some_and(|view| view.limits.merge_wait_minutes == 180))));
    let saved = gwt::load_scheduler_prefs(&prefs_path).expect("saved settings");
    assert_eq!(saved.autonomous_tuning.merge_watch_timeout_secs, 180 * 60);
    assert_eq!(saved.autonomous_tuning.deliver_fix_loop_cap, 5);
}

#[test]
fn app_runtime_local_driver_locked_latest_state_preserves_proposal_fence_result_and_delivery() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // This asserts durable claim results, not filesystem speed under load.
    let operation_now = gwt_core::operation_deadline::now();
    let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(operation_now);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let preserved = gwt::PendingSchedulerEffect::prepared(
        "disarm:99:7",
        7,
        gwt::SchedulerEffectPayload::DisarmAutoMerge {
            issue_number: 99,
            pr_number: 199,
            compensates_effect_id: "arm:99:7".to_string(),
        },
    );
    gwt::save_scheduler_prefs(
        &prefs_path,
        &gwt::SchedulerPrefs {
            enabled: true,
            effect_authority_epoch: 7,
            launch_profile: Some(sample_scheduler_launch_profile()),
            pending_effects: vec![preserved.clone()],
            ..queued_scheduler_prefs(&[42])
        },
    )
    .expect("seed latest disk authority");
    let loaded = gwt::scheduler_worker::LoadedSchedulerCandidates {
        linked_prs: Default::default(),
        open_pr_observations: std::collections::BTreeMap::new(),
        open_pr_observed_at: None,
        issues: vec![gwt::SchedulerIssue {
            author_login: None,
            number: 42,
            title: "Issues local proposal".to_string(),
            labels: vec!["bug".to_string()],
            state: gwt::SchedulerIssueState::Open,
            body: None,
            url: None,
            readiness: gwt::SchedulerReadiness::NotApplicable,
            updated_at: None,
        }],
        source: gwt::SchedulerCandidateSource::Live,
        live_error: None,
        readiness_failures: Vec::new(),
        urgent_assignments: Default::default(),
        issue_parents: Default::default(),
    };
    let now = "2026-07-28T00:00:00Z";
    let mut stale = test_monitor(gwt::SchedulerConfig::default());
    // Issue #4045 AC-2: the transaction's outcome is the subject, so pin its
    // budget instead of inheriting the production 250 ms wall-clock bound.
    let _budget = super::super::ScopedLocalSchedulerPrefsTimeout::set(
        super::super::TEST_SCHEDULER_FALLBACK_COMMIT_TIMEOUT,
    );

    rebase_mutate_and_persist_scheduler_state(&prefs_path, &mut stale, |latest| {
        gwt::scheduler_worker::scan_loaded_scheduler_candidates(latest, &loaded, &repo, now);
        latest.set_gui_connected(true);
        // Issue #3528: an outcome is bound to the Issue it was observed for,
        // and a candidate without one is deferred — so the fixture states that
        // #42 was probed this tick and is still open.
        prepare_local_scheduler_claim_proposals(
            latest,
            &loaded,
            "windows-host/session",
            now,
            &std::collections::BTreeMap::from([(42, false)]),
        );
    })
    .expect("latest-state transaction commits the prepared claim proposal");

    let prepared = stale
        .pending_effects()
        .iter()
        .find(|effect| {
            matches!(
                effect.payload,
                gwt::SchedulerEffectPayload::AcquireClaim {
                    issue_number: 42,
                    ..
                }
            )
        })
        .cloned()
        .expect("latest-state transaction preserves prepared claim proposal");
    assert_eq!(prepared.state, gwt::SchedulerEffectState::Prepared);
    assert!(stale
        .pending_effects()
        .iter()
        .any(|effect| effect.effect_id == preserved.effect_id));

    let mut bounded_remote_calls = 0;
    let mut attempting_effect_id = None;
    let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
        operation_now + Duration::from_secs(5),
    );
    drive_local_scheduler_claim_effects_with(
        &prefs_path,
        &mut stale,
        |effect, authority_current, _call_now, call_now_text| {
            assert_eq!(effect.state, gwt::SchedulerEffectState::Attempting);
            assert!(authority_current);
            assert!(
                gwt_core::operation_deadline::ensure_remaining("test bounded call")
                    .expect("deadline probe")
                    .is_some()
            );
            bounded_remote_calls += 1;
            attempting_effect_id = Some(effect.effect_id.clone());
            let claim = match &effect.payload {
                gwt::SchedulerEffectPayload::AcquireClaim {
                    issue_number,
                    claim_id,
                    owner,
                    expires_at,
                    launched_work_id,
                    ..
                } => gwt_github::issue_auto_claim::ClaimComment {
                    comment_id: Some(gwt_github::CommentId(42)),
                    claim_id: claim_id.clone(),
                    owner: owner.clone(),
                    issue_number: *issue_number,
                    status: gwt_github::issue_auto_claim::ClaimStatus::Active,
                    heartbeat_at: call_now_text.to_string(),
                    expires_at: expires_at.clone(),
                    launched_work_id: launched_work_id.clone(),
                },
                other => panic!("unexpected local effect: {other:?}"),
            };
            Ok(LocalSchedulerEffectOutcome::Claim(Ok(
                gwt_github::issue_auto_claim::ClaimAcquireOutcome::Acquired(claim),
            )))
        },
    )
    .expect("local driver completes exact claim result");
    assert_eq!(bounded_remote_calls, 1);
    let attempting_effect_id = attempting_effect_id.expect("attempting effect id");
    let persisted = gwt::load_scheduler_prefs(&prefs_path).expect("reload exact result");
    assert!(persisted
        .pending_effects
        .iter()
        .any(|effect| effect.effect_id == preserved.effect_id));
    assert!(!persisted
        .pending_effects
        .iter()
        .any(|effect| effect.effect_id == attempting_effect_id));
    assert_eq!(persisted.pending_launch_deliveries.len(), 1);
    assert_eq!(
        persisted.pending_launch_deliveries[0].delivery_id,
        format!("launch:{attempting_effect_id}")
    );
}

/// Issue #4045 AC-3: a persist that outlives the GUI-local prefs budget must
/// not silently keep an in-memory `Prepared` proposal that disk never saw.
/// The delay lands between the mutation and the durable rename — the exact
/// point where a saturated Windows runner's fsync expired the 250 ms budget in
/// run 34047529539 — so the next attempt rebases from disk, finds nothing, and
/// `bounded_remote_calls` stays 0 instead of reaching 1.
#[test]
fn app_runtime_local_driver_slow_persist_does_not_silently_drop_prepared_proposal() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    gwt::save_scheduler_prefs(
        &prefs_path,
        &gwt::SchedulerPrefs {
            enabled: true,
            effect_authority_epoch: 7,
            launch_profile: Some(sample_scheduler_launch_profile()),
            ..queued_scheduler_prefs(&[42])
        },
    )
    .expect("seed disk authority");
    let loaded = gwt::scheduler_worker::LoadedSchedulerCandidates {
        linked_prs: Default::default(),
        open_pr_observations: std::collections::BTreeMap::new(),
        open_pr_observed_at: None,
        issues: vec![gwt::SchedulerIssue {
            author_login: None,
            number: 42,
            title: "Issues slow persist".to_string(),
            labels: vec!["bug".to_string()],
            state: gwt::SchedulerIssueState::Open,
            body: None,
            url: None,
            readiness: gwt::SchedulerReadiness::NotApplicable,
            updated_at: None,
        }],
        source: gwt::SchedulerCandidateSource::Live,
        live_error: None,
        readiness_failures: Vec::new(),
        urgent_assignments: Default::default(),
        issue_parents: Default::default(),
    };
    let now = "2026-07-28T00:00:00Z";
    let mut stale = test_monitor(gwt::SchedulerConfig::default());
    // Longer than the production budget, well inside the pinned one.
    let persist_delay =
        super::super::SCHEDULER_FALLBACK_COMMIT_TIMEOUT + Duration::from_millis(150);
    let _budget = super::super::ScopedLocalSchedulerPrefsTimeout::set(
        super::super::TEST_SCHEDULER_FALLBACK_COMMIT_TIMEOUT,
    );

    rebase_mutate_and_persist_scheduler_state(&prefs_path, &mut stale, |latest| {
        gwt::scheduler_worker::scan_loaded_scheduler_candidates(latest, &loaded, &repo, now);
        latest.set_gui_connected(true);
        // Issue #3528: an outcome is bound to the Issue it was observed for,
        // and a candidate without one is deferred — so the fixture states that
        // #42 was probed this tick and is still open.
        prepare_local_scheduler_claim_proposals(
            latest,
            &loaded,
            "windows-host/session",
            now,
            &std::collections::BTreeMap::from([(42, false)]),
        );
        // The proposal exists in memory; the durable rename is what comes next.
        thread::sleep(persist_delay);
    })
    .expect("a persist inside the pinned budget commits the prepared proposal");

    let mut bounded_remote_calls = 0;
    let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
        gwt_core::test_support::hang_deadline(),
    );
    drive_local_scheduler_claim_effects_with(
        &prefs_path,
        &mut stale,
        |effect, _authority_current, _call_now, call_now_text| {
            bounded_remote_calls += 1;
            let claim = match &effect.payload {
                gwt::SchedulerEffectPayload::AcquireClaim {
                    issue_number,
                    claim_id,
                    owner,
                    expires_at,
                    launched_work_id,
                    ..
                } => gwt_github::issue_auto_claim::ClaimComment {
                    comment_id: Some(gwt_github::CommentId(42)),
                    claim_id: claim_id.clone(),
                    owner: owner.clone(),
                    issue_number: *issue_number,
                    status: gwt_github::issue_auto_claim::ClaimStatus::Active,
                    heartbeat_at: call_now_text.to_string(),
                    expires_at: expires_at.clone(),
                    launched_work_id: launched_work_id.clone(),
                },
                other => panic!("unexpected local effect: {other:?}"),
            };
            Ok(LocalSchedulerEffectOutcome::Claim(Ok(
                gwt_github::issue_auto_claim::ClaimAcquireOutcome::Acquired(claim),
            )))
        },
    )
    .expect("local driver completes the claim");

    assert_eq!(
        bounded_remote_calls, 1,
        "a slow persist must not silently lose the prepared proposal"
    );
    let persisted = gwt::load_scheduler_prefs(&prefs_path).expect("reload prefs");
    assert_eq!(persisted.pending_launch_deliveries.len(), 1);
}

/// Issue #4045 AC-1: when the durable write expires the budget after the
/// mutation already ran, the helper must report the failure and restore the
/// in-memory state from canonical disk instead of returning the unapplied
/// mutation as if it had won.
#[test]
fn app_runtime_gui_rebase_persist_deadline_expiry_fails_closed_and_restores_disk_state() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let prefs_path = temp.path().join("issue-monitor.json");
    let disk = gwt::SchedulerPrefs {
        max_active_agents_mode: gwt::scheduler::SchedulerMaxActiveMode::Manual,
        enabled: true,
        max_active_agents: 2,
        ..gwt::SchedulerPrefs::default()
    };
    gwt::save_scheduler_prefs(&prefs_path, &disk).expect("seed prefs");
    let before = fs::read(&prefs_path).expect("read seeded prefs");
    let mut monitor = test_monitor_with_prefs(gwt::SchedulerConfig::default(), disk.clone());
    let budget = Duration::from_millis(100);
    let _budget = super::super::ScopedLocalSchedulerPrefsTimeout::set(budget);
    let persist_delay = budget + Duration::from_millis(150);

    let mutated = super::super::rebase_mutate_and_persist_scheduler_state(
        &prefs_path,
        &mut monitor,
        |latest| {
            latest.set_max_active_agents(4);
            thread::sleep(persist_delay);
            true
        },
    );

    let error = mutated.expect_err("an expired persist must fail closed");
    assert_eq!(error.kind(), std::io::ErrorKind::TimedOut, "{error}");
    assert_eq!(
        fs::read(&prefs_path).expect("reload prefs"),
        before,
        "an expired persist must be zero-write"
    );
    assert_eq!(
        monitor.prefs().max_active_agents,
        disk.max_active_agents,
        "in-memory state must be restored from canonical disk state"
    );
}

#[test]
fn app_runtime_local_driver_surfaces_remote_claim_failures_in_the_monitor_snapshot() {
    use gwt_github::client::{ApiError, OwnerMutationError};

    for outcome_unknown in [false, true] {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let prefs_path = temp.path().join("issue-monitor.json");
        let prefs = gwt::SchedulerPrefs {
            enabled: true,
            ..gwt::SchedulerPrefs::default()
        };
        let mut monitor = test_monitor_with_prefs(gwt::SchedulerConfig::default(), prefs);
        monitor.terminal_queue_push(&[42], "operator", "2026-07-28T00:00:00Z");
        monitor.record_candidate(owner_monitor_issue(42));
        monitor
            .prepare_pending_effect(
                "claim-effect-42",
                gwt::SchedulerEffectPayload::AcquireClaim {
                    issue_number: 42,
                    claim_id: "claim-42".to_string(),
                    owner: "host/session".to_string(),
                    heartbeat_at: "2026-08-10T01:00:00Z".to_string(),
                    expires_at: "2026-08-10T01:30:00Z".to_string(),
                    launched_work_id: Some("work/issue-42".to_string()),
                    bundle: Vec::new(),
                },
            )
            .expect("prepare claim");
        gwt::save_scheduler_prefs(&prefs_path, &monitor.prefs()).expect("persist claim");

        drive_local_scheduler_claim_effects_with(
            &prefs_path,
            &mut monitor,
            |_effect, _authority_current, _now, _now_text| {
                let source = ApiError::Unexpected(
                    if outcome_unknown {
                        "injected unknown outcome"
                    } else {
                        "injected pre-submit failure"
                    }
                    .to_string(),
                );
                let error = if outcome_unknown {
                    OwnerMutationError::RemoteOutcomeUnknown(source)
                } else {
                    OwnerMutationError::PreSubmit(source)
                };
                Ok(LocalSchedulerEffectOutcome::Claim(Err(error)))
            },
        )
        .expect("the journal retains retry/unknown state");

        let error = monitor
            .status_view()
            .last_error
            .expect("remote failure must be operator-visible");
        assert!(
            error.contains(if outcome_unknown {
                "injected unknown outcome"
            } else {
                "injected pre-submit failure"
            }),
            "the exact owner mutation failure remains visible: {error}"
        );
    }
}

#[test]
fn app_runtime_compatibility_claim_driver_defers_while_scheduled_lease_is_held() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let temp = tempdir().expect("tempdir");
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    // Issue #3601: `scheduler_prefs_path_for_repo_path` resolves the
    // process-global `HOME`, and a parallel test that points `HOME` at its own
    // tempdir moves this fixture into that tempdir. Once that test drops its
    // `TempDir`, the fixture is removed and the reload below silently returns
    // `SchedulerPrefs::default()` instead of the persisted Prepared fence.
    // Pinning the thread-local home keeps the fixture owned by this test.
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    assert!(
        prefs_path.starts_with(temp.path()),
        "the durable fence fixture must be owned by this test, not by the process-global \
         home a parallel test may replace and delete: {}",
        prefs_path.display()
    );
    let mut monitor = test_monitor_with_prefs(
        gwt::SchedulerConfig::default(),
        gwt::SchedulerPrefs {
            enabled: true,
            ..gwt::SchedulerPrefs::default()
        },
    );
    monitor.terminal_queue_push(&[42], "operator", "2026-07-28T00:00:00Z");
    monitor
        .prepare_pending_effect(
            "claim-effect-42",
            gwt::SchedulerEffectPayload::AcquireClaim {
                issue_number: 42,
                claim_id: "claim-42".to_string(),
                owner: "host/session".to_string(),
                heartbeat_at: "2026-08-11T00:00:00Z".to_string(),
                expires_at: "2026-08-11T00:30:00Z".to_string(),
                launched_work_id: Some("work/issue-42".to_string()),
                bundle: Vec::new(),
            },
        )
        .expect("prepare claim");
    gwt::save_scheduler_prefs(&prefs_path, &monitor.prefs()).expect("persist claim");
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let remote_calls = Arc::new(AtomicUsize::new(0));
    runtime.issue_client_factory = Arc::new({
        let remote_calls = Arc::clone(&remote_calls);
        move |_owner, _repo| {
            remote_calls.fetch_add(1, Ordering::SeqCst);
            Err(ApiError::Unexpected(
                "compatibility driver crossed the scheduled lease".to_string(),
            ))
        }
    });
    let scheduled_lease = gwt::try_acquire_scheduler_local_fallback_lease(&prefs_path)
        .expect("scheduled worker lease");

    let events = runtime.drive_local_scheduler_claim_effects(
        &prefs_path,
        "owner",
        "repo",
        &repo,
        &mut monitor,
    );

    assert!(
        events.is_empty(),
        "the contending driver must defer cleanly"
    );
    assert_eq!(
        remote_calls.load(Ordering::SeqCst),
        0,
        "only the scheduled lease owner may cross the remote mutation boundary"
    );
    assert_eq!(
        gwt::load_scheduler_prefs(&prefs_path)
            .expect("reload deferred effect")
            .pending_effects[0]
            .state,
        gwt::SchedulerEffectState::Prepared,
        "deferral must not claim the durable Attempting fence"
    );
    drop(scheduled_lease);
}

#[test]
fn app_runtime_local_claim_result_cannot_revive_candidate_excluded_after_attempt_fence() {
    // Assert the durable claim result, independently of filesystem speed.
    let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(Instant::now());
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let prefs_path = temp.path().join("issue-monitor.json");
    let mut monitor = test_monitor(gwt::SchedulerConfig {
        enabled: true,
        ..gwt::SchedulerConfig::default()
    });
    let mut issue = gwt::SchedulerIssue {
        author_login: None,
        number: 42,
        title: "Issue 42".to_string(),
        labels: vec!["bug".to_string()],
        state: gwt::SchedulerIssueState::Open,
        body: None,
        url: None,
        readiness: gwt::SchedulerReadiness::NotApplicable,
        updated_at: None,
    };
    monitor.terminal_queue_push(&[42], "operator", "2026-07-28T00:00:00Z");
    monitor.record_candidate(issue.clone());
    let key = monitor
        .prepare_pending_effect(
            "claim-effect-42",
            gwt::SchedulerEffectPayload::AcquireClaim {
                issue_number: 42,
                claim_id: "claim-42".to_string(),
                owner: "host/session".to_string(),
                heartbeat_at: "2026-08-05T10:00:00Z".to_string(),
                expires_at: "2026-08-05T10:30:00Z".to_string(),
                launched_work_id: Some("work/issue-42".to_string()),
                bundle: Vec::new(),
            },
        )
        .expect("prepare claim effect");
    assert!(monitor.mark_pending_effect_attempting(&key));
    let attempting = monitor.pending_effects()[0].clone();

    issue.body = Some(format!(
        "<!-- gwt-spec id={} version=1 -->\n{}",
        issue.number,
        issue.body.as_deref().unwrap_or_default()
    ));
    issue.readiness = gwt::SchedulerReadiness::NotReady;
    monitor.record_candidate(issue);
    gwt::save_scheduler_prefs(&prefs_path, &monitor.prefs()).expect("persist excluded state");

    // Assert fenced state transitions independently of host fsync latency.
    let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(Instant::now());
    assert_eq!(
        super::super::commit_local_scheduler_effect_result(
            &prefs_path,
            &mut monitor,
            attempting,
            LocalSchedulerEffectOutcome::Claim(Ok(
                gwt_github::issue_auto_claim::ClaimAcquireOutcome::Acquired(
                    gwt_github::issue_auto_claim::ClaimComment {
                        comment_id: Some(gwt_github::CommentId(99)),
                        claim_id: "claim-42".to_string(),
                        owner: "host/session".to_string(),
                        issue_number: 42,
                        status: gwt_github::issue_auto_claim::ClaimStatus::Active,
                        heartbeat_at: "2026-08-05T10:00:00Z".to_string(),
                        expires_at: "2026-08-05T10:30:00Z".to_string(),
                        launched_work_id: Some("work/issue-42".to_string()),
                    },
                ),
            )),
            "2026-08-05T10:01:00Z",
        )
        .expect("commit exact local effect result"),
        1
    );

    let persisted = gwt::load_scheduler_prefs(&prefs_path).expect("reload prefs");
    assert!(persisted.launching_issues.is_empty());
    assert!(persisted.pending_launch_deliveries.is_empty());
    assert!(persisted.pending_effects.iter().any(|effect| matches!(
        &effect.payload,
        gwt::SchedulerEffectPayload::ReleaseClaim {
            issue_number: 42,
            claim_id,
            owner,
        } if claim_id == "claim-42" && owner == "host/session"
    )));
}

#[test]
fn app_runtime_local_driver_rejects_stale_process_attempting_without_disk_fence() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let prefs_path = temp.path().join("issue-monitor.json");
    let mut stale_effect = gwt::PendingSchedulerEffect::prepared(
        "claim:42:stale",
        7,
        gwt::SchedulerEffectPayload::AcquireClaim {
            issue_number: 42,
            claim_id: "claim-42-stale".to_string(),
            owner: "stale/session".to_string(),
            heartbeat_at: "2026-07-28T00:00:00Z".to_string(),
            expires_at: "2026-07-28T00:30:00Z".to_string(),
            launched_work_id: Some("work/issue-42".to_string()),
            bundle: Vec::new(),
        },
    );
    stale_effect.state = gwt::SchedulerEffectState::Attempting;
    let mut stale = test_monitor_with_prefs(
        gwt::SchedulerConfig::default(),
        gwt::SchedulerPrefs {
            enabled: true,
            effect_authority_epoch: 7,
            pending_effects: vec![stale_effect],
            ..gwt::SchedulerPrefs::default()
        },
    );
    gwt::save_scheduler_prefs(
        &prefs_path,
        &gwt::SchedulerPrefs {
            enabled: false,
            effect_authority_epoch: 8,
            ..gwt::SchedulerPrefs::default()
        },
    )
    .expect("seed revoked latest disk authority");
    let mut remote_calls = 0;

    drive_local_scheduler_claim_effects_with(
        &prefs_path,
        &mut stale,
        |_effect, _authority_current, _now, _now_text| {
            remote_calls += 1;
            unreachable!("stale process-local Attempting must not cross the remote boundary")
        },
    )
    .expect("revoked disk state is a clean no-op");

    assert_eq!(remote_calls, 0);
    assert!(!stale.config.enabled);
    assert_eq!(stale.effect_authority_epoch(), 8);
    assert!(stale.pending_effects().is_empty());
}

#[test]
fn app_runtime_lifecycle_publish_failure_uses_latest_state_fallback_with_outbox_invariants() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let journal = gwt::PendingSchedulerEffect::prepared(
        "release:claim:99:7",
        7,
        gwt::SchedulerEffectPayload::ReleaseClaim {
            issue_number: 99,
            claim_id: "claim-99".to_string(),
            owner: "other/session".to_string(),
        },
    );
    let mut monitor = test_monitor_with_prefs(
        gwt::SchedulerConfig::default(),
        gwt::SchedulerPrefs {
            max_active_agents_mode: gwt::scheduler::SchedulerMaxActiveMode::Manual,
            enabled: true,
            effect_authority_epoch: 7,
            pending_effects: vec![journal.clone()],
            ..gwt::SchedulerPrefs::default()
        },
    );
    monitor.terminal_queue_push(&[42], "operator", "2026-07-28T00:00:00Z");
    monitor.record_candidate(gwt::SchedulerIssue {
        author_login: None,
        number: 42,
        title: "Issues lifecycle fallback".to_string(),
        labels: vec!["bug".to_string()],
        state: gwt::SchedulerIssueState::Open,
        body: None,
        url: None,
        readiness: gwt::SchedulerReadiness::NotApplicable,
        updated_at: None,
    });
    assert!(monitor.apply_confirmed_claim(
        42,
        "claim-42",
        "host/session",
        "effect-42",
        "2026-07-28T00:00:00Z",
    ));
    assert!(monitor.claim_launch_delivery(
        42,
        "launch:effect-42",
        "gui-a",
        std::process::id(),
        "tab-1::agent-1",
        |_| false,
    ));
    gwt::save_scheduler_prefs(&prefs_path, &monitor.prefs()).expect("seed lifecycle prefs");
    let before = fs::read(&prefs_path).expect("read lifecycle prefs");
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    runtime.scheduler_materializer_id = "gui-a".to_string();
    reset_local_scheduler_fallback_commit_count();

    let published = runtime.scheduler_launch_failed_result_events_with_delivery(
        Some(&repo),
        42,
        "launch failed",
        Some("launch:effect-42"),
        gwt_agent::SessionMode::Normal,
        Ok(()),
    );
    assert!(published.is_empty());
    assert_eq!(local_scheduler_fallback_commit_count(), 0);
    assert_eq!(
        fs::read(&prefs_path).expect("reload published prefs"),
        before
    );

    let fallback = runtime.scheduler_launch_failed_result_events_with_delivery(
        Some(&repo),
        42,
        "launch failed",
        Some("launch:effect-42"),
        gwt_agent::SessionMode::Normal,
        Err(
            gwt::runtime_daemon_events::SchedulerControlPublishError::TransportUnavailable(
                "daemon not running".to_string(),
            ),
        ),
    );
    assert!(fallback.iter().any(|event| matches!(
        event.event,
        BackendEvent::SchedulerLaunchFailed {
            issue_number: 42,
            ..
        }
    )));
    assert_eq!(
        local_scheduler_fallback_commit_count(),
        1,
        "publish failure performs exactly one latest-state fallback transaction",
    );
    let persisted = gwt::load_scheduler_prefs(&prefs_path).expect("reload fallback prefs");
    assert_eq!(persisted.effect_authority_epoch, 7);
    assert!(persisted
        .pending_effects
        .iter()
        .any(|effect| effect.effect_id == journal.effect_id));
    assert!(persisted.pending_launch_deliveries.is_empty());
    assert!(persisted
        .failed_issues
        .iter()
        .any(|failed| failed.issue_number == 42 && failed.message == "launch failed"));
}

#[test]
fn app_runtime_recovery_blocked_control_never_recovers_or_mutates_corrupt_prefs() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    fs::create_dir_all(prefs_path.parent().expect("prefs parent")).expect("create prefs parent");
    let corrupt = b"{\"enabled\":true";
    fs::write(&prefs_path, corrupt).expect("seed corrupt prefs");
    let quarantine_count = || {
        fs::read_dir(prefs_path.parent().expect("prefs parent"))
            .expect("read prefs directory")
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("issue-monitor.json.corrupt-")
            })
            .count()
    };
    let before_quarantines = quarantine_count();
    let tab = sample_project_tab("tab-1", "Repo", repo, ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let events = runtime.scheduler_control_result_events(
        &runtime.test_context(),
        "client-1",
        Err(gwt::runtime_daemon_events::SchedulerControlPublishError::RecoveryBlocked),
        "enabled",
        |monitor| {
            let _ = monitor.set_enabled_with_effect_revocation(false);
        },
    );

    assert_eq!(fs::read(&prefs_path).expect("read corrupt prefs"), corrupt);
    assert_eq!(quarantine_count(), before_quarantines);
    assert!(!events.iter().any(|event| matches!(
        &event.event,
        BackendEvent::SchedulerStatus { .. } | BackendEvent::SchedulerInbox { .. }
    )));
    assert!(events.iter().any(|event| matches!(
        &event.event,
        BackendEvent::SchedulerToast { level, message, .. }
            if level == "error"
                && message.contains(
                    "Issues control rejected: authority recovery is blocked"
                )
    )));
}

#[cfg(unix)]
#[test]
fn app_runtime_scheduler_cache_only_control_bounds_origin_probe() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // Issue #4045: this test bounds the origin probe, so pin the independent
    // prefs commit budget instead of depending on CI fsync completing in 250 ms.
    let _prefs_budget = super::super::ScopedLocalSchedulerPrefsTimeout::set(
        super::super::TEST_SCHEDULER_FALLBACK_COMMIT_TIMEOUT,
    );
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    gwt::save_scheduler_prefs(
        &gwt::scheduler_prefs_path_for_repo_path(&repo),
        &gwt::SchedulerPrefs {
            launch_profile: Some(sample_scheduler_launch_profile()),
            ..gwt::SchedulerPrefs::default()
        },
    )
    .expect("seed prefs");

    let fake_bin = temp.path().join("fake-bin");
    fs::create_dir_all(&fake_bin).expect("create fake bin");
    let fake_git = fake_bin.join("git");
    // Issue #3521: written by a child shell so no fork in a sibling test can
    // inherit a writable descriptor and turn the exec into ETXTBSY.
    gwt_core::test_support::write_executable_script(
        &fake_git,
        r#"#!/bin/sh
if [ "$1" = "rev-parse" ] && [ "$2" = "--path-format=absolute" ]; then
  printf '%s/.git\n' "$PWD"
  exit 0
fi
if [ "$1" = "remote" ] && [ "$2" = "get-url" ] && [ "$3" = "origin" ]; then
  while :; do sleep 1; done
fi
exit 1
"#,
    )
    .expect("write fake git");
    let _path = prepend_tool_parent_to_path(&fake_git);

    let tab = sample_project_tab("tab-1", "Repo", repo, ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));

    let events = runtime.local_scheduler_events_with_policy(
        &runtime.test_context(),
        Some("client-1"),
        super::super::SchedulerScanPolicy::CacheOnly,
        |monitor| {
            let _ = monitor.set_enabled_with_effect_revocation(true);
        },
    );

    // Issue #5299: the probe never completes on its own, so the deadline error
    // proves the budget was enforced without timing prefs persistence or
    // scheduler delays after the probe was stopped.
    let error = events
        .iter()
        .find_map(|event| match &event.event {
            BackendEvent::SchedulerStatus { status } => status.last_error.as_deref(),
            _ => None,
        })
        .expect("deadline error is operator-visible");
    assert!(
        error.contains(gwt_core::operation_deadline::DEADLINE_EXPIRED_MARKER),
        "unexpected error: {error}"
    );
}

#[test]
fn daemon_monitor_frames_update_each_owner_project() {
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let active_root = temp.path().join("active");
    let other_root = temp.path().join("other");
    fs::create_dir_all(&active_root).expect("active project");
    fs::create_dir_all(&other_root).expect("other project");
    let tabs = vec![
        sample_project_tab(
            "active",
            "Active",
            active_root.clone(),
            ProjectKind::Git,
            &[],
        ),
        sample_project_tab("other", "Other", other_root.clone(), ProjectKind::Git, &[]),
    ];
    let mut runtime = sample_runtime(temp.path(), tabs, Some("active"));
    let mut active = test_monitor(gwt::SchedulerConfig::default());
    active.set_max_active_agents(4);
    let status = active.status_view();
    let events = runtime.scheduler_daemon_status_events(&active_root, Box::new(status.clone()));
    assert!(matches!(
        &events[0].event,
        BackendEvent::SchedulerStatus { status: actual } if **actual == status
    ));
    let other = test_monitor(gwt::SchedulerConfig::default());
    let other_key = runtime
        .project_context("other")
        .expect("other context")
        .project_key;
    let other_events =
        runtime.scheduler_daemon_status_events(&other_root, Box::new(other.status_view()));
    assert!(!other_events.is_empty());
    assert!(other_events
        .iter()
        .all(|event| matches!(&event.target, DispatchTarget::Project(key) if key == &other_key)));
    assert!(runtime
        .scheduler_daemon_inbox_events(&other_root, Vec::new())
        .iter()
        .any(
            |event| matches!(event.event, BackendEvent::SchedulerInbox { .. })
                && matches!(&event.target, DispatchTarget::Project(key) if key == &other_key)
        ));
    assert!(runtime
        .scheduler_daemon_inbox_events(&active_root, Vec::new())
        .iter()
        .any(|event| matches!(event.event, BackendEvent::SchedulerInbox { .. })));
    let has_inbox = |events: Vec<OutboundEvent>| {
        events
            .iter()
            .any(|event| matches!(event.event, BackendEvent::SchedulerInbox { .. }))
    };
    assert!(!has_inbox(
        runtime.scheduler_daemon_inbox_events(&active_root, Vec::new())
    ));
    active.record_candidate(owner_monitor_issue(42));
    assert!(has_inbox(runtime.scheduler_daemon_inbox_events(
        &active_root,
        active.inbox.clone()
    )));
    assert!(!has_inbox(runtime.scheduler_daemon_inbox_events(
        &active_root,
        active.inbox.clone()
    )));
    let context = runtime.project_context("active").expect("active context");
    let _ = runtime.frontend_project_sync_events("new-client", &context);
    assert!(has_inbox(runtime.scheduler_daemon_inbox_events(
        &active_root,
        active.inbox.clone()
    )));
    // A client-specific list updates the shared cache without broadcasting.
    active.inbox[0].error_message = Some("launch is pending".into());
    runtime.remember_scheduler_inbox(&active_root, &active.inbox);
    assert!(has_inbox(
        runtime.scheduler_daemon_inbox_events(&active_root, active.inbox)
    ));
}

#[test]
fn issue_5062_daemon_drain_status_includes_other_project_window() {
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let active_root = temp.path().join("gwt");
    let other_root = temp.path().join("llmlb");
    fs::create_dir_all(&active_root).expect("active project");
    fs::create_dir_all(&other_root).expect("other project");
    init_repo_with_initial_commit(&active_root);
    init_repo_with_initial_commit(&other_root);
    let mut other = sample_project_tab_with_window_at(
        "other",
        "agent-14",
        other_root,
        WindowPreset::Agent,
        WindowProcessStatus::Running,
    );
    other.title = "llmlb".to_string();
    assert!(other
        .workspace
        .set_purpose_title("agent-14", Some("SPEC #821 T012c".to_string())));
    let active = sample_project_tab("active", "gwt", active_root.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![active, other], Some("active"));
    runtime.rebuild_window_lookup();
    insert_test_pane_runtime(&mut runtime, "other::agent-14");
    let mut monitor = test_monitor(gwt::SchedulerConfig::default());
    monitor.set_update_drain(
        gwt::SchedulerUpdateDrainReason::Auto,
        "9.110.0",
        "2026-10-10T08:21:17Z",
    );

    let events =
        runtime.scheduler_daemon_status_events(&active_root, Box::new(monitor.status_view()));
    let BackendEvent::SchedulerStatus { status } = &events[0].event else {
        panic!("status event")
    };
    let blockers = &status.update_drain.as_ref().expect("drain").blocking;
    assert_eq!(blockers, &runtime.update_drain_blockers(&monitor));
    assert_eq!(
        blockers.len(),
        1,
        "another project's lone blocker must not become zero"
    );
    let gwt::update_drain::UpdateBlocker::ActivePane { label, .. } = &blockers[0] else {
        panic!("pane blocker")
    };
    assert!(
        label.contains("llmlb") && label.contains("SPEC #821 T012c"),
        "{label}"
    );
    close_test_owner_runtime(&mut runtime, "other::agent-14");
}

#[test]
fn issue_5062_deferred_update_releases_drain_on_the_next_observation() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo_with_initial_commit(&repo);
    let payload = temp.path().join("staged-gwt");
    fs::write(&payload, b"staged payload").unwrap();
    let pending_dir = gwt_core::update::pending_update_dir();
    fs::create_dir_all(&pending_dir).unwrap();
    fs::write(
        pending_dir.join("manifest.json"),
        serde_json::to_vec(&serde_json::json!({
            "version": "99.0.0", "asset_url": "https://example.invalid/update",
            "payload": { "PortableBinary": { "path": payload } },
            "downloaded_at": "2026-10-10T00:00:00Z", "auto_apply_deferred": true,
        }))
        .unwrap(),
    )
    .unwrap();
    let tab = sample_project_tab("active", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut tabs = vec![tab];
    let mut retained_drains = Vec::new();
    for (id, enabled, automatic) in [("inactive", false, true), ("manual", true, false)] {
        let retained_repo = temp.path().join(id);
        fs::create_dir_all(&retained_repo).unwrap();
        init_repo_with_initial_commit(&retained_repo);
        let drain = gwt::SchedulerUpdateDrain {
            version: "99.0.0".into(),
            since: "2026-10-10T00:00:00Z".into(),
            reason: gwt::SchedulerUpdateDrainReason::Auto,
            automatic: Some(automatic),
            blocking: Vec::new(),
        };
        let path = gwt::scheduler_prefs_path_for_repo_path(&retained_repo);
        gwt::save_scheduler_prefs(
            &path,
            &gwt::SchedulerPrefs {
                enabled,
                autonomous_mode: true,
                update_drain: Some(drain.clone()),
                ..Default::default()
            },
        )
        .unwrap();
        retained_drains.push((path, drain));
        tabs.push(sample_project_tab(
            id,
            "Repo",
            retained_repo,
            ProjectKind::Git,
            &[],
        ));
    }
    let mut runtime = sample_runtime(temp.path(), tabs, Some("active"));
    let mut monitor = test_monitor(gwt::SchedulerConfig {
        enabled: true,
        ..Default::default()
    });
    monitor.set_update_drain_with_origin(
        gwt::SchedulerUpdateDrainReason::Auto,
        "99.0.0",
        "2026-10-10T00:00:00Z",
        Some(true),
    );
    gwt::save_scheduler_prefs(
        &gwt::scheduler_prefs_path_for_repo_path(&repo),
        &monitor.prefs(),
    )
    .unwrap();
    let context = runtime.project_context("active").unwrap();
    let snapshot = runtime.update_quiescence_snapshot(&monitor);
    let events = runtime.update_drain_observed_events(
        gwt_core::timestamp::UtcTimestamp::now(),
        vec![UpdateDrainObservation {
            context,
            drain: Some((monitor.prefs(), monitor.prefs().update_drain.unwrap())),
            snapshot,
            host_read: true,
        }],
    );
    let prefs = gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&repo)).unwrap();
    assert!(
        prefs.update_drain.is_none(),
        "defer must release admission on the next evaluation"
    );
    for (path, expected) in retained_drains {
        assert_eq!(
            gwt::load_scheduler_prefs(&path).unwrap().update_drain,
            Some(expected),
            "deferred cleanup must preserve inactive and manual-origin raw drains"
        );
    }
    assert!(payload.exists() && gwt_core::update::load_pending_update_manifest().is_some());
    assert!(events.iter().any(|event| matches!(
        &event.event,
        BackendEvent::UpdateAutoApply {
            version,
            phase: gwt::protocol::UpdateAutoApplyPhase::Cancelled,
            ..
        } if version == "99.0.0"
    )));
    assert!(!events.iter().any(|event| matches!(
        event.event,
        BackendEvent::UpdateAutoApply {
            phase: gwt::protocol::UpdateAutoApplyPhase::Applying,
            ..
        }
    )));
    assert!(
        runtime
            .update_drain_observed_events(
                gwt_core::timestamp::UtcTimestamp::now() + time::Duration::seconds(15),
                Vec::new(),
            )
            .is_empty(),
        "a deferred manifest with no matching drain must not emit another cancellation"
    );
}

#[test]
fn app_runtime_inactive_automatic_drain_does_not_schedule_or_apply() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    gwt::update_settings::set(Some(true)).unwrap();
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo_with_initial_commit(&repo);
    let since =
        gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339("2026-09-07T00:00:00Z").unwrap();
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let drain = gwt::SchedulerUpdateDrain {
        version: "99.0.0".into(),
        since: since.to_rfc3339(),
        reason: gwt::SchedulerUpdateDrainReason::Auto,
        automatic: Some(true),
        blocking: Vec::new(),
    };
    gwt::save_scheduler_prefs(
        &prefs_path,
        &gwt::SchedulerPrefs {
            enabled: false,
            autonomous_mode: true,
            update_drain: Some(drain.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    let tab = sample_project_tab("active", "Repo", repo, ProjectKind::Git, &[]);
    let (mut runtime, user_events) =
        sample_runtime_with_events(temp.path(), vec![tab], Some("active"));
    for secs in [15, 30, 90] {
        let events =
            runtime.update_drain_tick_events_and_drain_at(since + time::Duration::seconds(secs));
        assert!(
            !events.iter().any(|event| matches!(
                event.event,
                BackendEvent::UpdateAutoApply {
                    phase: gwt::protocol::UpdateAutoApplyPhase::Scheduled
                        | gwt::protocol::UpdateAutoApplyPhase::Applying,
                    ..
                }
            )),
            "an inactive automatic drain cannot schedule or apply: {events:?}"
        );
    }
    assert!(user_events.lock().unwrap().is_empty());
    assert_eq!(
        gwt::load_scheduler_prefs(&prefs_path).unwrap().update_drain,
        Some(drain.clone())
    );
    let mut prefs = gwt::load_scheduler_prefs(&prefs_path).unwrap();
    prefs.enabled = true;
    gwt::save_scheduler_prefs(&prefs_path, &prefs).unwrap();
    runtime.update_drain_tick_events_and_drain_at(since + time::Duration::seconds(105));
    let scheduled =
        runtime.update_drain_tick_events_and_drain_at(since + time::Duration::seconds(120));
    assert!(scheduled.iter().any(|event| matches!(
        event.event,
        BackendEvent::UpdateAutoApply {
            phase: gwt::protocol::UpdateAutoApplyPhase::Scheduled,
            ..
        }
    )));
    prefs.enabled = false;
    gwt::save_scheduler_prefs(&prefs_path, &prefs).unwrap();
    let cancelled =
        runtime.update_drain_tick_events_and_drain_at(since + time::Duration::seconds(135));
    assert_eq!(
        cancelled
            .iter()
            .filter(|event| matches!(
                &event.event,
                BackendEvent::UpdateAutoApply {
                    version,
                    phase: gwt::protocol::UpdateAutoApplyPhase::Cancelled,
                    ..
                } if version == "99.0.0"
            ))
            .count(),
        1,
        "disabling the last scheduled project withdraws the CTA once"
    );
    for secs in [150, 210] {
        assert!(runtime
            .update_drain_tick_events_and_drain_at(since + time::Duration::seconds(secs))
            .is_empty());
    }
    assert!(user_events.lock().unwrap().is_empty());
    assert_eq!(
        gwt::load_scheduler_prefs(&prefs_path).unwrap().update_drain,
        Some(drain)
    );
}

#[test]
fn app_runtime_update_drain_clear_rejects_a_replaced_config_snapshot() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    gwt::update_settings::set(Some(false)).unwrap();
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo_with_initial_commit(&repo);
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let drain = gwt::SchedulerUpdateDrain {
        version: "99.0.0".into(),
        since: "2026-09-07T00:00:00Z".into(),
        reason: gwt::SchedulerUpdateDrainReason::Auto,
        automatic: Some(true),
        blocking: Vec::new(),
    };
    let captured = gwt::SchedulerPrefs {
        enabled: true,
        autonomous_mode: true,
        update_drain: Some(drain.clone()),
        ..Default::default()
    };
    gwt::save_scheduler_prefs(&prefs_path, &captured).unwrap();
    let tab = sample_project_tab("active", "Repo", repo, ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("active"));
    let context = runtime.project_context("active").unwrap();
    let mut replacement = captured.clone();
    replacement.update_drain.as_mut().unwrap().automatic = Some(false);
    gwt::save_scheduler_prefs(&prefs_path, &replacement).unwrap();

    runtime.update_drain_tick_events_for_project(
        UpdateDrainObservation {
            context: context.clone(),
            drain: Some((captured, drain)),
            snapshot: Default::default(),
            host_read: true,
        },
        gwt_core::timestamp::UtcTimestamp::now(),
    );
    assert_eq!(
        gwt::load_scheduler_prefs(&prefs_path).unwrap().update_drain,
        replacement.update_drain,
        "a captured automatic clear cannot remove a newer manual-origin drain"
    );
    assert!(!runtime
        .project_state(&context)
        .unwrap()
        .update_auto_apply
        .is_cancelled("99.0.0"));
}

#[test]
fn deferred_update_cancels_a_scheduled_apply_after_its_raw_drain_was_cleared() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let since =
        gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339("2026-09-07T00:00:00Z").unwrap();
    let repos = [temp.path().join("repo-a"), temp.path().join("repo-b")];
    let tabs = repos
        .iter()
        .zip(["99.0.0", "100.0.0"])
        .enumerate()
        .map(|(index, (repo, version))| {
            fs::create_dir_all(repo).unwrap();
            init_repo_with_initial_commit(repo);
            gwt::save_scheduler_prefs(
                &gwt::scheduler_prefs_path_for_repo_path(repo),
                &gwt::SchedulerPrefs {
                    enabled: true,
                    autonomous_mode: true,
                    update_drain: Some(gwt::SchedulerUpdateDrain {
                        version: version.into(),
                        since: since.to_rfc3339(),
                        reason: gwt::SchedulerUpdateDrainReason::Auto,
                        automatic: Some(true),
                        blocking: Vec::new(),
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
            sample_project_tab(
                &format!("tab-{index}"),
                "Repo",
                repo.clone(),
                ProjectKind::Git,
                &[],
            )
        })
        .collect();
    let payload = temp.path().join("staged-gwt");
    fs::write(&payload, b"staged payload").unwrap();
    gwt_core::update::persist_pending_update_manifest(&gwt_core::update::PendingUpdateManifest {
        version: "99.0.0".into(),
        asset_url: "https://example.invalid/update".into(),
        payload: gwt_core::update::PreparedPayload::PortableBinary {
            path: payload.clone(),
        },
        downloaded_at: since.to_rfc3339(),
        origin: gwt_core::update::PendingUpdateOrigin::Automatic,
        auto_apply_deferred: false,
        target_exe: None,
    })
    .unwrap();
    let (mut runtime, user_events) = sample_runtime_with_events(temp.path(), tabs, Some("tab-0"));
    let at = |secs| since + time::Duration::seconds(secs);
    runtime.update_drain_tick_events_and_drain_at(at(15));
    let scheduled = runtime.update_drain_tick_events_and_drain_at(at(30));
    for expected_version in ["99.0.0", "100.0.0"] {
        assert!(scheduled.iter().any(|event| matches!(
            &event.event,
            BackendEvent::UpdateAutoApply {
                version,
                phase: gwt::protocol::UpdateAutoApplyPhase::Scheduled,
                ..
            } if version == expected_version
        )));
    }
    let context = runtime.project_context("tab-0").unwrap();
    let foreign_context = runtime.project_context("tab-1").unwrap();
    let foreign_planner = runtime
        .project_state(&foreign_context)
        .unwrap()
        .update_auto_apply
        .clone();
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repos[0]);
    let mut prefs = gwt::load_scheduler_prefs(&prefs_path).unwrap();
    prefs.update_drain = None;
    gwt::save_scheduler_prefs(&prefs_path, &prefs).unwrap();
    gwt_core::update::defer_pending_update("99.0.0").unwrap();

    let cancelled = runtime.update_drain_tick_events_and_drain_at(at(45));
    assert_eq!(
        cancelled
            .iter()
            .filter(|event| matches!(
                &event.event,
                BackendEvent::UpdateAutoApply {
                    version,
                    phase: gwt::protocol::UpdateAutoApplyPhase::Cancelled,
                    ..
                } if version == "99.0.0"
            ))
            .count(),
        1,
        "the scheduled CTA must receive cancellation after the last raw drain is cleared"
    );
    assert!(runtime
        .project_state(&context)
        .unwrap()
        .update_auto_apply
        .is_cancelled("99.0.0"));
    assert_eq!(
        runtime
            .project_state(&foreign_context)
            .unwrap()
            .update_auto_apply,
        foreign_planner,
        "a different version's planner stays untouched"
    );
    assert_eq!(
        gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&repos[1]))
            .unwrap()
            .update_drain
            .unwrap()
            .version,
        "100.0.0"
    );
    assert!(payload.exists());
    assert!(
        gwt_core::update::load_pending_update_manifest()
            .unwrap()
            .auto_apply_deferred
    );
    let foreign_prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repos[1]);
    let mut foreign_prefs = gwt::load_scheduler_prefs(&foreign_prefs_path).unwrap();
    foreign_prefs.update_drain = None;
    gwt::save_scheduler_prefs(&foreign_prefs_path, &foreign_prefs).unwrap();
    assert!(runtime
        .update_drain_tick_events_and_drain_at(at(120))
        .is_empty());
    assert_eq!(
        runtime.project_state(&foreign_context).unwrap().update_auto_apply,
        foreign_planner,
        "clearing a foreign version's drain must not associate its planner with the deferred version"
    );
    assert!(
        user_events.lock().unwrap().is_empty(),
        "no apply after defer"
    );
}

#[test]
fn list_scheduler_slow_reader_runs_outside_the_dispatch() {
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let root = temp.path().join("project");
    fs::create_dir_all(&root).unwrap();
    let tab = sample_project_tab("active", "Project", root, ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("active"));
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let worker_reads = reads.clone();
    let mut watchdog = crate::dispatch_watchdog::DispatchWatchdog::start();
    let started = std::time::Instant::now();
    let guard = watchdog.enter("ListScheduler");
    let events =
        runtime.list_scheduler_events_with_reader(&runtime.test_context(), "client-1", move |_| {
            worker_reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            std::thread::sleep(std::time::Duration::from_secs(6));
            Ok(None)
        });
    drop(guard);
    eprintln!(
        "Issue #5537 slow-reader dispatch_ms={:.3}",
        started.elapsed().as_secs_f64() * 1000.0
    );
    assert_eq!(
        reads.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "dispatch must enqueue without entering the reader"
    );
    assert!(events.is_empty());
    assert_eq!(tasks.lock().unwrap().len(), 1);
    // The worker can remain blocked beyond the watchdog threshold after dispatch returns.
    let task = tasks.lock().unwrap().pop().unwrap();
    task();
    drop(watchdog);
    let ledger = temp.path().join(".gwt/logs/errors");
    if ledger.exists() {
        for entry in fs::read_dir(ledger).unwrap() {
            let content = fs::read_to_string(entry.unwrap().path()).unwrap();
            assert!(!content.contains("gui_event_loop_stall"), "{content}");
        }
    }
}

#[test]
fn list_scheduler_discards_old_requests_and_hydrates_parallel_clients() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let root = temp.path().join("project");
    fs::create_dir_all(&root).unwrap();
    let tab = sample_project_tab("active", "Project", root, ProjectKind::Git, &[]);
    let (mut runtime, events) = sample_runtime_with_events(temp.path(), vec![tab], Some("active"));
    runtime.persist().unwrap();
    assert!(runtime.persist_dispatcher.wait_idle());
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let context = runtime.test_context();
    let read = |limit| {
        move |_: &Path| {
            let mut monitor = test_monitor(gwt::SchedulerConfig::default());
            monitor.set_max_active_agents(limit);
            Ok(Some(serde_json::to_value(monitor.agent_status()).unwrap()))
        }
    };
    runtime.list_scheduler_events_with_reader(&context, "client-a", read(1));
    runtime.list_scheduler_events_with_reader(&context, "client-a", read(5));
    runtime.list_scheduler_events_with_reader(&context, "client-b", read(2));
    let latest = tasks.lock().unwrap().remove(1);
    latest();
    let latest_events = finish_list_read(&mut runtime, &events);
    assert!(matches!(&latest_events[0].event,
        BackendEvent::SchedulerStatus { status } if status.max_active_agents == 5));
    let old = tasks.lock().unwrap().remove(0);
    old();
    assert!(finish_list_read(&mut runtime, &events).is_empty());
    let parallel = tasks.lock().unwrap().remove(0);
    parallel();
    let reply = finish_list_read(&mut runtime, &events);
    assert!(reply.iter().any(|event| matches!(&event.target,
        DispatchTarget::Client(id) if id == "client-b")
        && matches!(&event.event, BackendEvent::SchedulerStatus { status } if status.max_active_agents == 5)));
    assert!(
        tasks.lock().unwrap().is_empty(),
        "display updates must not trigger retry starvation"
    );
}

#[test]
fn list_scheduler_does_not_overwrite_a_newer_daemon_projection() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let root = temp.path().join("project");
    fs::create_dir_all(&root).unwrap();
    let tab = sample_project_tab("active", "Project", root.clone(), ProjectKind::Git, &[]);
    let (mut runtime, events) = sample_runtime_with_events(temp.path(), vec![tab], Some("active"));
    runtime.persist().unwrap();
    assert!(runtime.persist_dispatcher.wait_idle());
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let monitor = test_monitor(gwt::SchedulerConfig::default());
    let old_status = serde_json::to_value(monitor.agent_status()).unwrap();
    runtime.list_scheduler_events_with_reader(&runtime.test_context(), "client-1", move |_| {
        Ok(Some(old_status))
    });
    let mut newer = monitor.status_view();
    newer.max_active_agents = 7;
    runtime.scheduler_daemon_status_events(&root, Box::new(newer));
    runtime.scheduler_daemon_inbox_events(&root, Vec::new());
    let task = tasks.lock().unwrap().remove(0);
    task();
    let reply = finish_list_read(&mut runtime, &events);
    assert!(
        matches!(&reply[0].event, BackendEvent::SchedulerStatus { status } if status.max_active_agents == 7)
    );
    assert_eq!(
        runtime
            .project_state(&runtime.test_context())
            .unwrap()
            .scheduler_status_cache
            .borrow()
            .as_ref()
            .unwrap()
            .max_active_agents,
        7
    );
    assert!(
        tasks.lock().unwrap().is_empty(),
        "a newer display must hydrate without another read"
    );
    assert!(reply.iter().any(
        |event| matches!(&event.event, BackendEvent::SchedulerInbox { items } if items.is_empty())
    ));
    // An acknowledged control can change prefs before any new display arrives.
    runtime.list_scheduler_events_with_reader(&runtime.test_context(), "client-1", |_| Ok(None));
    runtime.invalidate_scheduler_list(&root);
    let task = tasks.lock().unwrap().remove(0);
    task();
    assert!(finish_list_read(&mut runtime, &events).is_empty());
    let retry = tasks.lock().unwrap().remove(0);
    retry();
    assert!(finish_list_read(&mut runtime, &events)
        .iter()
        .any(|event| matches!(event.event, BackendEvent::SchedulerStatus { .. })));
}

fn finish_list_read(
    runtime: &mut AppRuntime,
    events: &Arc<Mutex<Vec<UserEvent>>>,
) -> Vec<OutboundEvent> {
    let event = events.lock().unwrap().remove(0);
    let Some(UserEvent::SchedulerListPrepared(prepared)) = runtime.accept_project_completion(event)
    else {
        panic!("List completion expected");
    };
    runtime.scheduler_list_prepared_events(*prepared)
}

#[test]
fn list_scheduler_uses_the_daemon_gui_projection_without_local_scan() {
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let mut settings = gwt_config::Settings::default();
    settings.verification.slots = std::num::NonZeroU16::new(2);
    settings
        .save_global()
        .expect("verification capacity fixture");
    // No Git remote: even the old local scan cannot access the network.
    let root = temp.path().join("project");
    fs::create_dir_all(&root).expect("project");
    let tab = sample_project_tab("active", "Project", root.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("active"));
    let mut monitor = test_monitor(gwt::SchedulerConfig::default());
    monitor.set_max_active_agents(5);
    monitor.record_scan_error("2026-09-12T00:00:00Z", "daemon scan failed");
    let agent = serde_json::to_value(monitor.agent_status()).expect("agent status");
    let mut expected = agent["gui_status"].clone();
    expected["verification_capacity"] =
        serde_json::json!({"capacity": 2, "running": 0, "available": 2});
    reset_local_scheduler_remote_scan_count();

    let events = runtime.completed_scheduler_list_for_test("client-1", move |project_root| {
        assert_eq!(project_root, root);
        Ok(Some(agent))
    });

    assert_eq!(local_scheduler_remote_scan_count(), 0);
    assert_eq!(events.len(), 1);
    assert!(matches!(&events[0].target, DispatchTarget::Client(id) if id == "client-1"));
    let BackendEvent::SchedulerStatus { status } = &events[0].event else {
        panic!("daemon status reply expected");
    };
    assert_eq!(serde_json::to_value(status).expect("GUI status"), expected);
}

#[test]
fn list_scheduler_uncertain_and_legacy_daemon_reads_preserve_display() {
    use gwt::runtime_daemon_events::SchedulerControlPublishError;

    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let root = temp.path().join("project");
    fs::create_dir_all(&root).expect("project");
    let tab = sample_project_tab("active", "Project", root, ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("active"));
    let mut legacy =
        serde_json::to_value(test_monitor(gwt::SchedulerConfig::default()).agent_status())
            .expect("legacy status");
    legacy
        .as_object_mut()
        .expect("status object")
        .remove("gui_status");
    reset_local_scheduler_remote_scan_count();

    for (result, expects_toast) in [
        (
            Err(SchedulerControlPublishError::OutcomeUnknown(
                "status timed out".into(),
            )),
            true,
        ),
        (Ok(Some(serde_json::json!({"gui_status": "invalid"}))), true),
        (Ok(Some(legacy)), false),
    ] {
        let events = runtime.completed_scheduler_list_for_test("client-1", move |_| result);
        assert!(events
            .iter()
            .all(|event| matches!(event.event, BackendEvent::SchedulerToast { .. })));
        assert_eq!(events.len(), usize::from(expects_toast));
    }
    assert_eq!(local_scheduler_remote_scan_count(), 0);
}

#[test]
fn list_scheduler_without_daemon_never_scans_remote_for_cold_or_stale_cache() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _gh_lock = fake_gh_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let fake_gh = write_fake_gh_issue_list(temp.path());
    let _gh = ScopedEnvOverride::set("GWT_TEST_GH", &fake_gh);
    let _path = prepend_fake_gh_to_path(&fake_gh);
    let _mode = ScopedEnvOverride::set("GWT_FAKE_GH_MODE", "fail");
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("repo");
    init_repo_with_initial_commit(&repo);
    gwt::save_scheduler_prefs(
        &gwt::scheduler_prefs_path_for_repo_path(&repo),
        &gwt::SchedulerPrefs {
            terminal_queues: BTreeMap::from([(
                gwt::process::current_hostname(),
                serde_json::from_value(serde_json::json!({
                    "entries": [{
                        "number": 43,
                        "queued_at": "2026-07-21T00:00:00Z",
                        "queued_by": "operator",
                    }],
                }))
                .expect("terminal queue"),
            )]),
            ..Default::default()
        },
    )
    .expect("enable cached candidate admission");
    let tab = sample_project_tab("active", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("active"));
    for stale in [false, true] {
        if stale {
            Cache::new(issue_cache_root(&repo))
                .write_snapshot(&sample_issue_snapshot(
                    43,
                    "Cached issue",
                    &["bug"],
                    "Body",
                    "2026-07-21T00:00:00Z",
                ))
                .expect("stale cache");
        }
        reset_local_scheduler_remote_scan_count();
        let events = runtime.completed_scheduler_list_for_test("client-1", |_| Ok(None));
        assert_eq!(
            local_scheduler_remote_scan_count(),
            0,
            "List must remain local even when stale={stale}"
        );
        assert!(events
            .iter()
            .any(|event| matches!(event.event, BackendEvent::SchedulerStatus { .. })));
        let items = events
            .iter()
            .find_map(|event| match &event.event {
                BackendEvent::SchedulerInbox { items } => Some(items),
                _ => None,
            })
            .expect("local inbox");
        assert_eq!(items.len(), usize::from(stale));
    }
}

#[test]
fn scheduler_control_error_targets_its_owner_and_drops_ownerless_notifications() {
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo_a = temp.path().join("a");
    let repo_b = temp.path().join("b");
    fs::create_dir_all(&repo_a).unwrap();
    fs::create_dir_all(&repo_b).unwrap();
    let runtime = sample_runtime(
        temp.path(),
        vec![
            sample_project_tab("a", "A", repo_a, ProjectKind::Git, &[]),
            sample_project_tab("b", "B", repo_b.clone(), ProjectKind::Git, &[]),
        ],
        Some("a"),
    );
    let error = || {
        gwt::runtime_daemon_events::SchedulerControlPublishError::OutcomeUnknown("timed out".into())
    };
    let events =
        runtime.scheduler_control_error_events(Some(&repo_b), None, error(), "launch", Some(42));
    assert!(matches!(&events[..], [OutboundEvent {
        target: DispatchTarget::Project(key),
        event: BackendEvent::SchedulerToast { issue_number: Some(42), .. },
        ..
    }] if Some(key) == runtime.project_key_for_tab("b")));
    assert!(runtime
        .scheduler_control_error_events(None, None, error(), "launch", None)
        .is_empty());
}

#[test]
fn scheduler_control_error_preserves_the_authoritative_display() {
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let runtime = sample_runtime(temp.path(), Vec::new(), None);
    let events = runtime.scheduler_control_error_events(
        None,
        Some("client-1"),
        gwt::runtime_daemon_events::SchedulerControlPublishError::OutcomeUnknown(
            "control timed out".to_string(),
        ),
        "max-active",
        None,
    );
    assert!(
        events.iter().all(|event| !matches!(
            event.event,
            BackendEvent::SchedulerStatus { .. } | BackendEvent::SchedulerInbox { .. }
        )),
        "a control error must not replace live counters with an empty monitor"
    );
    assert!(events.iter().any(|event| matches!(
        &event.event,
        BackendEvent::SchedulerToast { level, message, .. }
            if level == "error" && message.contains("control timed out")
    )));
}

#[test]
fn app_runtime_failed_control_commit_never_renders_volatile_kill_switch_state() {
    let temp = tempdir().expect("tempdir");
    let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    gwt::save_scheduler_prefs(
        &prefs_path,
        &gwt::SchedulerPrefs {
            enabled: true,
            autonomous_mode: true,
            effect_authority_epoch: 7,
            launch_profile: Some(sample_scheduler_launch_profile()),
            ..gwt::SchedulerPrefs::default()
        },
    )
    .expect("seed prefs");
    let lock = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(prefs_path.with_extension("lock"))
        .expect("open prefs lock");
    lock.lock_exclusive().expect("hold prefs lock");
    let tab = sample_project_tab("tab-1", "Repo", repo, ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    runtime.scheduler_fallback_commit_timeout = super::super::SCHEDULER_FALLBACK_COMMIT_TIMEOUT;

    // This thread holds the lock, so the call returns only because it gave up.
    let events = runtime.handle_frontend_event(
        "client-1".to_string(),
        FrontendEvent::SetSchedulerAutonomousMode { enabled: false },
    );
    FileExt::unlock(&lock).expect("release prefs lock");

    assert!(
        events
            .iter()
            .all(|event| !matches!(event.event, BackendEvent::SchedulerStatus { .. })),
        "failed transaction must preserve the last authoritative display"
    );
    let persisted = gwt::load_scheduler_prefs(&prefs_path).expect("reload prefs");
    assert!(persisted.autonomous_mode);
    assert_eq!(persisted.effect_authority_epoch, 7);
}

/// Issue #3906 AC-3: a staged update raises the `Auto` drain for the staged
/// version when the monitor is unattended and auto-apply is on (the default
/// while autonomous); an explicit `auto_apply_updates:false` keeps the manual
/// button path and raises nothing. Launch ledgers are untouched (#4037).
#[test]
fn app_runtime_staged_update_respects_global_off_over_legacy_project_on() {
    let temp = tempdir().unwrap();
    let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo_with_initial_commit(&repo);
    gwt::save_scheduler_prefs(
        &gwt::scheduler_prefs_path_for_repo_path(&repo),
        &gwt::SchedulerPrefs {
            autonomous_mode: true,
            ..Default::default()
        },
    )
    .unwrap();
    let legacy_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let mut legacy: serde_json::Value =
        serde_json::from_slice(&fs::read(&legacy_path).unwrap()).unwrap();
    legacy["auto_apply_updates"] = serde_json::json!(true);
    fs::write(&legacy_path, serde_json::to_vec(&legacy).unwrap()).unwrap();
    let config = gwt_core::paths::gwt_config_path();
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    fs::write(config, "auto_apply_updates = false\n").unwrap();
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    runtime.update_download_in_flight =
        Some(crate::app_runtime::UPDATE_AUTO_APPLY_CLIENT_ID.to_string());
    runtime.update_staged_events_with("9.999.0", None);
    let prefs = gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&repo)).unwrap();
    assert!(
        prefs.update_drain.is_none(),
        "global OFF wins over legacy project ON"
    );
}

#[test]
fn app_runtime_staged_update_raises_auto_drain_only_when_auto_apply_is_effective() {
    let temp = tempdir().expect("tempdir");
    let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let seed = || {
        gwt::save_scheduler_prefs(
            &prefs_path,
            &gwt::SchedulerPrefs {
                enabled: true,
                autonomous_mode: true,
                effect_authority_epoch: 7,
                launched_issues: vec![gwt::SchedulerLaunchedIssue {
                    issue_number: 42,
                    window_id: "tab-1::agent-1".to_string(),
                }],
                ..gwt::SchedulerPrefs::default()
            },
        )
        .expect("seed prefs");
    };

    seed();
    gwt::update_settings::set(Some(false)).unwrap();
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    assert!(runtime.update_staged_events("99.0.0").is_empty());
    assert!(gwt::load_scheduler_prefs(&prefs_path)
        .expect("reload")
        .update_drain
        .is_none());

    seed();
    gwt::update_settings::set(Some(true)).unwrap();
    let events = runtime.update_staged_events("99.0.0");
    let status = events
        .iter()
        .find_map(|event| match &event.event {
            BackendEvent::SchedulerStatus { status } => Some(status),
            _ => None,
        })
        .expect("drain status broadcast");
    let drain = status.update_drain.as_ref().expect("drain raised");
    assert_eq!(drain.reason, gwt::SchedulerUpdateDrainReason::Auto);
    assert_eq!(drain.version, "99.0.0");
    assert!(
        drain.blocking.is_empty(),
        "no agent pane, claim, execution or lease"
    );
    let persisted = gwt::load_scheduler_prefs(&prefs_path).expect("reload prefs");
    let persisted_drain = persisted.update_drain.expect("drain persisted");
    assert_eq!(persisted_drain.version, "99.0.0");
    assert!(persisted.autonomous_mode);
    assert_eq!(
        persisted.effect_authority_epoch, 7,
        "the drain revokes nothing"
    );
    assert_eq!(
        persisted.launched_issues.len(),
        1,
        "launch ledger untouched"
    );
}

/// Issue #3906 AC-8 / AC-12: the status view names the blockers this
/// process observes — a Running agent pane and a pending `AcquireClaim` —
/// and an Idle pane is not one of them.
#[test]
fn app_runtime_update_drain_blocking_lists_running_agent_panes_and_pending_claims() {
    let temp = tempdir().expect("tempdir");
    let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "agent-1",
        repo.clone(),
        WindowPreset::Agent,
        WindowProcessStatus::Running,
    );
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    runtime.rebuild_window_lookup();
    insert_test_pane_runtime(&mut runtime, "tab-1::agent-1");
    runtime.runtimes.get_mut("tab-1::agent-1").unwrap().status = WindowProcessStatus::Starting;

    let mut monitor = test_monitor(gwt::SchedulerConfig::default());
    monitor.terminal_queue_push(&[42], "operator", "2026-07-28T00:00:00Z");
    monitor
        .prepare_pending_effect(
            "claim-effect-42",
            gwt::SchedulerEffectPayload::AcquireClaim {
                issue_number: 42,
                claim_id: "claim-42".to_string(),
                owner: "host/session".to_string(),
                heartbeat_at: "2026-09-06T01:00:00Z".to_string(),
                expires_at: "2026-09-06T01:30:00Z".to_string(),
                launched_work_id: Some("work/issue-42".to_string()),
                bundle: Vec::new(),
            },
        )
        .expect("prepare claim");
    monitor.set_update_drain(
        gwt::SchedulerUpdateDrainReason::Auto,
        "99.0.0",
        "2026-09-06T01:00:00Z",
    );

    // An owner-backed pane awaiting its first hook blocks just like Running.
    let blocking = runtime.update_drain_blockers(&monitor);
    assert_eq!(
        blocking,
        vec![
            gwt::update_drain::UpdateBlocker::ActivePane {
                window_id: "tab-1::agent-1".to_string(),
                label: "Repo: Sample".to_string(),
                state: WindowProcessStatus::Starting,
                work: runtime.work_in_window("tab-1::agent-1"),
            },
            gwt::update_drain::UpdateBlocker::PendingAcquireClaim { issue_number: 42 },
        ]
    );

    // A hook-reported Idle pane no longer blocks; the claim still does.
    runtime
        .window_hook_states
        .insert("tab-1::agent-1".to_string(), WindowProcessStatus::Idle);
    runtime.runtimes.get_mut("tab-1::agent-1").unwrap().status = WindowProcessStatus::Idle;
    assert_eq!(
        runtime.update_drain_blockers(&monitor),
        vec![gwt::update_drain::UpdateBlocker::PendingAcquireClaim { issue_number: 42 }]
    );
    close_test_owner_runtime(&mut runtime, "tab-1::agent-1");
}

/// Issue #4076 AC-2 (the 2026-09-07 01:52Z incident): staging an update in
/// autonomous mode raises the drain and records it, and sends nothing that
/// could restart gwt — no `ApplyUpdateRestartNow`, no `ApplyUpdateGraceful`,
/// no `ApplyUpdateDrained`. The only automatic route to a restart is the
/// drain tick below.
#[test]
fn app_runtime_staged_update_never_requests_a_restart_by_itself() {
    let temp = tempdir().expect("tempdir");
    let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    gwt::save_scheduler_prefs(
        &prefs_path,
        &gwt::SchedulerPrefs {
            enabled: true,
            autonomous_mode: true,
            ..gwt::SchedulerPrefs::default()
        },
    )
    .expect("seed prefs");
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "agent-1",
        repo.clone(),
        WindowPreset::Agent,
        WindowProcessStatus::Running,
    );
    let (mut runtime, user_events) =
        sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    runtime.rebuild_window_lookup();
    let _control_budget = insert_monitored_update_pane(&mut runtime, "tab-1::agent-1");

    let mut events = runtime.update_staged_events_with("99.0.0", None);
    events.extend(committed_update_status_events(&mut runtime, &repo));
    let log = fs::read_to_string(gwt_core::update::update_log_path()).unwrap_or_default();
    assert!(
        log.lines().any(|line| {
            let entry: serde_json::Value = serde_json::from_str(line).expect("update log JSON");
            entry["stage"] == "drain_started"
                && entry["version"] == "99.0.0"
                && serde_json::from_str::<serde_json::Value>(
                    entry["blockers"].as_str().unwrap_or("null"),
                )
                .expect("blocker JSON")[0]["window_id"]
                    == "tab-1::agent-1"
        }),
        "the update log records the staged version entering drain: {log}"
    );
    assert!(
        events.iter().any(|event| matches!(
            &event.event,
            BackendEvent::SchedulerStatus { status } if status.update_drain.is_some()
        )),
        "the drain is raised"
    );
    let toasts = update_resume_toasts(&events);
    assert_eq!(toasts.len(), 1, "drain start is recorded once: {toasts:?}");
    assert!(
        toasts[0].1.contains("99.0.0") && toasts[0].1.contains("draining"),
        "notice names the version and the drain: {}",
        toasts[0].1
    );
    assert!(
        user_events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty(),
        "staging sends no event-loop request that could restart gwt"
    );
    close_test_owner_runtime(&mut runtime, "tab-1::agent-1");
}

/// Issue #5062 AC-2: once a staged update raised the drain, every drain tick
/// past `next_evaluation_at` re-evaluates it and moves the persisted
/// observation forward, even when the blockers are unchanged.
#[test]
fn app_runtime_drain_tick_reevaluates_after_the_staged_update_raised_the_drain() {
    let temp = tempdir().expect("tempdir");
    let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    gwt::save_scheduler_prefs(
        &gwt::scheduler_prefs_path_for_repo_path(&repo),
        &gwt::SchedulerPrefs {
            enabled: true,
            autonomous_mode: true,
            ..gwt::SchedulerPrefs::default()
        },
    )
    .expect("seed prefs");
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "agent-1",
        repo.clone(),
        WindowPreset::Agent,
        WindowProcessStatus::Running,
    );
    let (mut runtime, user_events) =
        sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    runtime.rebuild_window_lookup();
    let _control_budget = insert_monitored_update_pane(&mut runtime, "tab-1::agent-1");
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    runtime.rebuild_window_lookup();
    runtime.update_staged_events_with("99.0.0", None);
    let raised = gwt_core::update::load_update_wait_observation(&repo).expect("observation");
    assert_eq!(raised.reason, "waiting for drain evaluation");
    let next = gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(
        raised
            .next_evaluation_at
            .as_deref()
            .expect("next evaluation"),
    )
    .expect("next evaluation time");

    for tick in [next, next + time::Duration::seconds(15)] {
        runtime.update_drain_tick_events_at(tick);
        drain_queued_blocking_tasks(&tasks);
        let queued = std::mem::take(&mut *user_events.lock().unwrap());
        for event in queued {
            if let UserEvent::UpdateDrainObserved { now, observations } = event {
                runtime.update_drain_observed_events(now, observations);
            }
        }
        drain_queued_blocking_tasks(&tasks);
        let wait = gwt_core::update::load_update_wait_observation(&repo).expect("observation");
        assert_eq!(wait.stage, "pending_waiting");
        assert_eq!(wait.observed_at, tick.to_rfc3339(), "{wait:?}");
        assert!(wait.reason.contains("tab-1::agent-1"), "{wait:?}");
        assert_eq!(
            wait.next_evaluation_at,
            Some((tick + time::Duration::seconds(15)).to_rfc3339())
        );
    }
    close_test_owner_runtime(&mut runtime, "tab-1::agent-1");
}

/// Issue #4376 AC-1 / AC-2 / AC-7: a manual Update click (attended monitor,
/// no auto-apply) whose download lands while an agent pane is Running joins
/// the `Auto` drain instead of offering an immediate restart: the hold is
/// raised through the same control (#4037, launches held, ledgers and the
/// monitor settings untouched), nothing is sent that could restart gwt, and
/// the drain start is recorded with the auto path's notice. A quiet host
/// keeps the ready modal's Restart now, exactly as before.
#[test]
fn app_runtime_manual_update_click_with_running_agent_enters_drain_instead_of_applying() {
    let temp = tempdir().expect("tempdir");
    let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "agent-1",
        repo.clone(),
        WindowPreset::Agent,
        WindowProcessStatus::Running,
    );
    let (mut runtime, user_events) =
        sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    runtime.rebuild_window_lookup();
    let _control_budget = insert_monitored_update_pane(&mut runtime, "tab-1::agent-1");
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let seed = || {
        gwt::save_scheduler_prefs(
            &prefs_path,
            &gwt::SchedulerPrefs {
                enabled: true,
                autonomous_mode: false,
                effect_authority_epoch: 7,
                launched_issues: vec![gwt::SchedulerLaunchedIssue {
                    issue_number: 42,
                    window_id: "tab-1::agent-1".to_string(),
                }],
                ..gwt::SchedulerPrefs::default()
            },
        )
        .expect("seed prefs");
    };

    // Running agent pane: the click waits.
    seed();
    let payload = temp.path().join("manual-update");
    fs::write(&payload, "payload").unwrap();
    gwt_core::update::persist_pending_update_manifest(&gwt_core::update::PendingUpdateManifest {
        version: "9.99.0".into(),
        asset_url: "https://example.invalid/update".into(),
        payload: gwt_core::update::PreparedPayload::PortableBinary { path: payload },
        downloaded_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
        origin: gwt_core::update::PendingUpdateOrigin::ManualLater,
        auto_apply_deferred: false,
        target_exe: None,
    })
    .unwrap();
    gwt::update_settings::set(Some(false)).unwrap();
    assert!(
        !gwt_core::update::load_pending_update_manifest()
            .unwrap()
            .auto_apply_deferred,
        "global OFF preserves the operator defer flag"
    );
    runtime.update_download_in_flight = Some("manual-client".into());
    let mut events = runtime.update_staged_events_with("99.0.0", None);
    events.extend(committed_update_status_events(&mut runtime, &repo));
    let status = events
        .iter()
        .find_map(|event| match &event.event {
            BackendEvent::SchedulerStatus { status } => Some(status),
            _ => None,
        })
        .expect("drain status broadcast: {events:?}");
    let drain = status.update_drain.as_ref().expect("drain raised");
    assert_eq!(drain.reason, gwt::SchedulerUpdateDrainReason::Auto);
    assert_eq!(drain.automatic, Some(false));
    assert_eq!(drain.version, "99.0.0");
    assert_eq!(
        drain.blocking,
        vec![gwt::update_drain::UpdateBlocker::ActivePane {
            window_id: "tab-1::agent-1".to_string(),
            label: "Repo: Sample".to_string(),
            state: WindowProcessStatus::Starting,
            work: runtime.work_in_window("tab-1::agent-1"),
        }],
        "the status names what the click is waiting for"
    );
    let toasts = update_resume_toasts(&events);
    assert_eq!(toasts.len(), 1, "drain start recorded once: {toasts:?}");
    assert!(
        toasts[0].1.contains("99.0.0") && toasts[0].1.contains("draining"),
        "the auto path's notice is reused: {}",
        toasts[0].1
    );
    assert!(
        user_events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty(),
        "a manual click with a running agent never requests a restart"
    );
    let persisted = gwt::load_scheduler_prefs(&prefs_path).expect("reload prefs");
    assert_eq!(
        persisted
            .update_drain
            .as_ref()
            .map(|drain| drain.version.as_str()),
        Some("99.0.0"),
        "the hold is persisted for Issues"
    );
    assert!(persisted.enabled, "the drain is a hold, not enabled:false");
    assert!(
        !persisted.autonomous_mode,
        "the attended setting is left alone"
    );
    assert_eq!(
        persisted.effect_authority_epoch, 7,
        "the drain revokes nothing"
    );
    assert_eq!(
        persisted.launched_issues.len(),
        1,
        "launch ledger untouched"
    );

    close_test_owner_runtime(&mut runtime, "tab-1::agent-1");
    // Quiet host: no drain, the ready modal's Restart now applies as before.
    seed();
    let quiet_tab = sample_project_tab("tab-2", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut quiet = sample_runtime(temp.path(), vec![quiet_tab], Some("tab-2"));
    assert!(
        quiet.update_staged_events_with("99.0.0", None).is_empty(),
        "a quiet host keeps the manual Restart now path"
    );
    assert!(
        gwt::load_scheduler_prefs(&prefs_path)
            .expect("reload prefs")
            .update_drain
            .is_none(),
        "no hold is raised when nothing is running"
    );
}

/// Issue #4376 AC-3 / AC-7: the manual-click drain is applied by the same
/// tick as the auto path — a legacy manual-click drain with an autonomous
/// monitor and explicit project auto-apply OFF, the
/// Running pane blocks, the pane going Idle settles over two ticks, the grace
/// is announced, and the apply goes through `ApplyUpdateDrained`, never
/// `ApplyUpdateRestartNow`. Agents are never stopped.
#[test]
fn app_runtime_manual_drain_applies_gracefully_once_quiescent() {
    let temp = tempdir().expect("tempdir");
    let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let since = gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339("2026-09-15T00:00:00Z")
        .expect("since");
    gwt::save_scheduler_prefs(
        &prefs_path,
        &gwt::SchedulerPrefs {
            enabled: false,
            autonomous_mode: true,
            update_drain: Some(gwt::SchedulerUpdateDrain {
                version: "99.0.0".to_string(),
                since: since.to_rfc3339_seconds(),
                reason: gwt::SchedulerUpdateDrainReason::Auto,
                automatic: None,
                blocking: Vec::new(),
            }),
            ..gwt::SchedulerPrefs::default()
        },
    )
    .expect("seed prefs");
    let mut legacy: serde_json::Value =
        serde_json::from_slice(&fs::read(&prefs_path).unwrap()).unwrap();
    legacy["auto_apply_updates"] = serde_json::json!(false);
    fs::write(&prefs_path, serde_json::to_vec(&legacy).unwrap()).unwrap();
    let payload = temp.path().join("manual-update");
    fs::write(&payload, "payload").unwrap();
    gwt_core::update::persist_pending_update_manifest(&gwt_core::update::PendingUpdateManifest {
        version: "99.0.0".into(),
        asset_url: "https://example.invalid/update".into(),
        payload: gwt_core::update::PreparedPayload::PortableBinary { path: payload },
        downloaded_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
        origin: gwt_core::update::PendingUpdateOrigin::ManualLater,
        auto_apply_deferred: false,
        target_exe: None,
    })
    .unwrap();
    gwt::update_settings::set(Some(false)).unwrap();
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "agent-1",
        repo.clone(),
        WindowPreset::Agent,
        WindowProcessStatus::Running,
    );
    let (mut runtime, user_events) =
        sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    runtime.rebuild_window_lookup();
    let _control_budget = insert_monitored_update_pane(&mut runtime, "tab-1::agent-1");
    let drained_events = |user_events: &Arc<Mutex<Vec<UserEvent>>>| {
        user_events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|event| {
                matches!(
                    recorded_project_payload(event),
                    UserEvent::ApplyUpdateDrained {
                        automatic: false,
                        ..
                    }
                )
            })
            .count()
    };
    let at = |secs: i64| since + time::Duration::seconds(secs);

    assert!(runtime
        .update_drain_tick_events_and_drain_at(at(15))
        .is_empty());
    let early_log = fs::read_to_string(gwt_core::update::update_log_path()).unwrap_or_default();
    assert!(
        early_log.lines().any(|line| {
            let entry: serde_json::Value = serde_json::from_str(line).unwrap();
            entry["stage"] == "pending_waiting"
                && entry["reason"]
                    .as_str()
                    .is_some_and(|reason| reason.contains("agent-1"))
                && entry["next_evaluation_at"] == at(30).to_rfc3339()
        }),
        "waiting must be observable before the warning cadence: {early_log}"
    );
    assert!(runtime
        .update_drain_tick_events_and_drain_at(at(30))
        .is_empty());
    assert_eq!(drained_events(&user_events), 0, "a Running pane blocks");
    assert_eq!(
        runtime
            .window_status("tab-1::agent-1")
            .unwrap_or(WindowProcessStatus::Idle),
        WindowProcessStatus::Starting,
        "the agent pane is never stopped by the drain"
    );

    runtime
        .window_hook_states
        .insert("tab-1::agent-1".to_string(), WindowProcessStatus::Idle);
    runtime.runtimes.get_mut("tab-1::agent-1").unwrap().status = WindowProcessStatus::Idle;
    assert!(runtime
        .update_drain_tick_events_and_drain_at(at(45))
        .is_empty());
    let scheduled = runtime.update_drain_tick_events_and_drain_at(at(60));
    assert!(
        scheduled.iter().any(|event| matches!(
            &event.event,
            BackendEvent::UpdateAutoApply {
                version,
                phase: gwt::protocol::UpdateAutoApplyPhase::Scheduled,
                grace_secs: Some(60),
            } if version == "99.0.0"
        )),
        "the grace is announced to the CTA: {scheduled:?}"
    );
    assert_eq!(
        drained_events(&user_events),
        0,
        "nothing applies inside the grace"
    );
    let held = gwt::load_scheduler_prefs(&prefs_path).unwrap().update_drain;
    gwt_core::update::defer_pending_update("99.0.0").unwrap();
    let cancelled = runtime.update_drain_tick_events_and_drain_at(at(75));
    assert_eq!(
        cancelled
            .iter()
            .filter(|event| matches!(
                &event.event,
                BackendEvent::UpdateAutoApply {
                    version,
                    phase: gwt::protocol::UpdateAutoApplyPhase::Cancelled,
                    ..
                } if version == "99.0.0"
            ))
            .count(),
        1,
        "defer withdraws an announced manual schedule once"
    );
    assert_eq!(
        gwt::load_scheduler_prefs(&prefs_path).unwrap().update_drain,
        held
    );
    assert!(runtime
        .update_drain_tick_events_and_drain_at(at(90))
        .is_empty());
    assert_eq!(drained_events(&user_events), 0);
    runtime.apply_update_when_idle_events("manual-client");
    assert!(
        !gwt_core::update::load_pending_update_manifest()
            .unwrap()
            .auto_apply_deferred
    );
    assert!(runtime
        .update_drain_tick_events_and_drain_at(at(105))
        .is_empty());
    let rearmed = runtime.update_drain_tick_events_and_drain_at(at(120));
    assert!(
        rearmed.iter().any(|event| matches!(
            &event.event,
            BackendEvent::UpdateAutoApply {
                version,
                phase: gwt::protocol::UpdateAutoApplyPhase::Scheduled,
                grace_secs: Some(60),
            } if version == "99.0.0"
        )),
        "a later explicit wait can rearm the same version: {rearmed:?}"
    );
    let applying = runtime.update_drain_tick_events_and_drain_at(at(180));
    assert!(
        applying.iter().any(|event| matches!(
            &event.event,
            BackendEvent::UpdateAutoApply {
                phase: gwt::protocol::UpdateAutoApplyPhase::Applying,
                ..
            }
        )),
        "the apply is announced: {applying:?}"
    );
    assert_eq!(
        drained_events(&user_events),
        1,
        "exactly one graceful apply"
    );
    assert!(
        user_events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .all(|event| !matches!(
                recorded_project_payload(event),
                UserEvent::ApplyUpdateRestartNow { .. }
            )),
        "the drained manual click never uses the Restart-now route"
    );
    close_test_owner_runtime(&mut runtime, "tab-1::agent-1");
}

/// Issue #4376 AC-4 / AC-7: after the restart that applied a manually
/// requested update, Issues setting from before the drain is in
/// effect again. The drain is a #4037 admission hold layered over the
/// setting — `enabled` is never flipped — so the resume marker records the
/// raised hold per project and the settling bootstrap releases exactly that:
/// a monitor that was enabled comes back enabled, one that was disabled stays
/// disabled, and the drained launches stay attributable.
#[test]
fn app_runtime_restart_after_manual_drain_restores_pre_drain_monitor_setting() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for enabled_before_drain in [true, false] {
        let temp = tempdir().expect("tempdir");
        let _home = ScopedGwtHome::set(temp.path());
        gwt::machine_agent_settings::set(
            Some(2),
            gwt::scheduler::SchedulerMaxActiveChangeSource::JsonOperation,
            "2026-10-22T00:00:00Z",
        )
        .expect("seed machine Manual capacity");
        let repo = temp.path().join("repo");
        fs::create_dir_all(&repo).expect("create repo");
        init_repo_with_initial_commit(&repo);
        let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
        gwt::save_scheduler_prefs(
            &prefs_path,
            &gwt::SchedulerPrefs {
                max_active_agents_mode: gwt::scheduler::SchedulerMaxActiveMode::Manual,
                enabled: enabled_before_drain,
                autonomous_mode: false,
                max_active_agents: 2,
                update_drain: Some(gwt::SchedulerUpdateDrain {
                    version: env!("CARGO_PKG_VERSION").to_string(),
                    since: "2026-09-15T00:00:00Z".to_string(),
                    reason: gwt::SchedulerUpdateDrainReason::Auto,
                    automatic: None,
                    blocking: Vec::new(),
                }),
                launched_issues: vec![gwt::SchedulerLaunchedIssue {
                    issue_number: 4376,
                    window_id: "tab-1::agent-4376".to_string(),
                }],
                ..gwt::SchedulerPrefs::default()
            },
        )
        .expect("seed prefs");
        let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
        let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
        let marker = update_resume_marker_for(&repo, env!("CARGO_PKG_VERSION"));
        assert_eq!(
            runtime.update_resume_projects(),
            marker.projects,
            "the marker written at apply time records the raised hold"
        );
        gwt_core::update::persist_update_resume_marker(&marker).expect("persist marker");

        runtime.bootstrap();

        let restored = gwt::load_scheduler_prefs(&prefs_path).expect("prefs after restart");
        assert!(
            restored.update_drain.is_none(),
            "the hold raised by the manual click is released"
        );
        assert_eq!(
            restored.enabled, enabled_before_drain,
            "the pre-drain setting is in effect again (enabled_before_drain={enabled_before_drain})"
        );
        assert!(!restored.autonomous_mode, "attended mode is not promoted");
        assert_eq!(restored.max_active_agents, 2);
        assert_eq!(
            restored
                .launched_issues
                .iter()
                .map(|launch| launch.issue_number)
                .collect::<Vec<_>>(),
            vec![4376],
            "the drained launch stays attributable"
        );
        assert!(
            gwt_core::update::load_update_resume_marker().is_none(),
            "the marker is consumed"
        );
    }
}

/// Issue #4076 AC-2 / AC-5 (#3906 AC-2 / AC-7 / AC-8): the drain tick applies
/// only after two consecutive quiet ticks plus the 60 s cancel grace, through
/// `ApplyUpdateDrained` (which main.rs routes into `ApplyUpdateGraceful`); a
/// Running agent pane keeps it from firing and a long drain is recorded with
/// its blockers without stopping anything.
#[test]
fn update_auto_apply_keeps_project_planners_and_releases_all_matching_drains() {
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let since =
        gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339("2026-09-07T00:00:00Z").unwrap();
    let repos = [temp.path().join("repo-a"), temp.path().join("repo-b")];
    let tabs = repos
        .iter()
        .enumerate()
        .map(|(index, repo)| {
            fs::create_dir_all(repo).unwrap();
            init_repo_with_initial_commit(repo);
            gwt::save_scheduler_prefs(
                &gwt::scheduler_prefs_path_for_repo_path(repo),
                &gwt::SchedulerPrefs {
                    enabled: true,
                    autonomous_mode: true,
                    update_drain: Some(gwt::SchedulerUpdateDrain {
                        version: "99.0.0".into(),
                        since: since.to_rfc3339(),
                        reason: gwt::SchedulerUpdateDrainReason::Auto,
                        automatic: None,
                        blocking: Vec::new(),
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
            sample_project_tab(
                &format!("tab-{index}"),
                "Repo",
                repo.clone(),
                ProjectKind::Git,
                &[],
            )
        })
        .collect();
    let (mut runtime, user_events) = sample_runtime_with_events(temp.path(), tabs, Some("tab-0"));
    let at = |secs| since + time::Duration::seconds(secs);
    assert!(runtime
        .update_drain_tick_events_and_drain_at(at(15))
        .is_empty());
    runtime.active_tab_id = Some("tab-1".into());
    let scheduled = runtime.update_drain_tick_events_and_drain_at(at(30));
    assert_eq!(
        scheduled
            .iter()
            .filter(|event| matches!(
                event.event,
                BackendEvent::UpdateAutoApply {
                    phase: gwt::protocol::UpdateAutoApplyPhase::Scheduled,
                    ..
                }
            ))
            .count(),
        1,
        "one host announcement for both project planners"
    );
    let context_a = runtime.project_context("tab-0").unwrap();
    let context_b = runtime.project_context("tab-1").unwrap();
    assert_eq!(
        runtime.project_state(&context_a).unwrap().update_auto_apply,
        runtime.project_state(&context_b).unwrap().update_auto_apply,
    );
    assert_ne!(
        runtime.project_state(&context_a).unwrap().update_auto_apply,
        gwt::update_drain::UpdateAutoApplyPlanner::default(),
        "both project planners must retain the quiescence streak",
    );
    let prefs_path_a = gwt::scheduler_prefs_path_for_repo_path(&repos[0]);
    let mut disabled = gwt::load_scheduler_prefs(&prefs_path_a).unwrap();
    disabled.enabled = false;
    gwt::save_scheduler_prefs(&prefs_path_a, &disabled).unwrap();
    let still_scheduled = runtime.update_drain_tick_events_and_drain_at(at(45));
    assert!(
        !still_scheduled.iter().any(|event| matches!(
            event.event,
            BackendEvent::UpdateAutoApply {
                phase: gwt::protocol::UpdateAutoApplyPhase::Cancelled,
                ..
            }
        )),
        "another active schedule keeps the host CTA scheduled"
    );
    assert!(runtime
        .project_state(&context_b)
        .unwrap()
        .update_auto_apply
        .is_scheduled_for("99.0.0"));
    assert_eq!(
        gwt::load_scheduler_prefs(&prefs_path_a)
            .unwrap()
            .update_drain,
        disabled.update_drain
    );
    runtime.update_drain_tick_events_and_drain_at(at(90));
    assert_eq!(
        user_events
            .lock()
            .unwrap()
            .iter()
            .filter(|event| matches!(
                recorded_project_payload(event),
                UserEvent::ApplyUpdateDrained { .. }
            ))
            .count(),
        1,
        "one host apply for the staged version"
    );
    runtime.cancel_update_auto_apply_events();
    for repo in repos {
        assert!(
            gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&repo),)
                .unwrap()
                .update_drain
                .is_none(),
            "cancel must release every matching project"
        );
    }
}

/// installer-and-update FR-RC6: outside its hours an automatic update holds
/// nothing, and the hours that begin next raise the hold again.
#[test]
fn an_automatic_update_waits_for_the_next_update_hours() {
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let _tz = gwt_core::test_support::ScopedEnvOverride::set("TZ", "UTC0");
    let at = |text| gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(text).unwrap();
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo_with_initial_commit(&repo);
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let since = at("2026-09-07T05:58:00Z");
    gwt::save_scheduler_prefs(
        &prefs_path,
        &gwt::SchedulerPrefs {
            enabled: true,
            autonomous_mode: true,
            update_drain: Some(gwt::SchedulerUpdateDrain {
                version: "99.0.0".into(),
                since: since.to_rfc3339(),
                reason: gwt::SchedulerUpdateDrainReason::Auto,
                automatic: Some(true),
                blocking: Vec::new(),
            }),
            ..Default::default()
        },
    )
    .unwrap();
    let payload = temp.path().join("gwt");
    fs::write(&payload, "payload").unwrap();
    gwt_core::update::persist_pending_update_manifest(&gwt_core::update::PendingUpdateManifest {
        version: "99.0.0".into(),
        asset_url: "https://example.invalid/gwt.tar.gz".into(),
        payload: gwt_core::update::PreparedPayload::PortableBinary { path: payload },
        downloaded_at: since.to_rfc3339(),
        origin: gwt_core::update::PendingUpdateOrigin::Automatic,
        auto_apply_deferred: false,
        target_exe: None,
    })
    .unwrap();
    gwt::update_settings::set(Some(true)).unwrap();
    let tab = sample_project_tab("tab-0", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (mut runtime, sent) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-0"));
    runtime.set_update_hours_events("client", gwt::update_settings::UpdateHours::Night);
    let held = || {
        gwt::load_scheduler_prefs(&prefs_path)
            .unwrap()
            .update_drain
            .is_some()
    };
    let withdrawn = |events: &[OutboundEvent]| {
        events.iter().any(|event| {
            matches!(
                event.event,
                BackendEvent::UpdateAutoApply {
                    phase: gwt::protocol::UpdateAutoApplyPhase::Cancelled,
                    ..
                }
            )
        })
    };

    runtime.update_drain_tick_events_and_drain_at(at("2026-09-07T05:59:15Z"));
    runtime.update_drain_tick_events_and_drain_at(at("2026-09-07T05:59:30Z"));
    assert!(held(), "the update is still inside its hours");
    let ended = runtime.update_drain_tick_events_and_drain_at(at("2026-09-07T06:00:00Z"));
    assert!(withdrawn(&ended), "the announced apply is withdrawn");
    assert!(!held(), "tasks start again during the day");
    runtime.update_drain_tick_events_and_drain_at(at("2026-09-07T12:00:00Z"));
    assert!(!held());

    runtime.update_drain_tick_events_and_drain_at(at("2026-09-07T23:00:00Z"));
    assert!(held(), "the staged update waits for its tasks again");
    let context = runtime.project_context("tab-0").unwrap();
    assert!(!runtime
        .project_state(&context)
        .unwrap()
        .update_auto_apply
        .is_cancelled("99.0.0"));

    // A release found during the day is announced only once, so the hours
    // that begin start its download.
    gwt_core::update::clear_pending_update_manifest().unwrap();
    let downloads = || {
        sent.lock()
            .unwrap()
            .iter()
            .filter(|event| {
                matches!(
                    recorded_project_payload(event),
                    UserEvent::ApplyUpdateStart { .. }
                )
            })
            .count()
    };
    runtime.pending_update = Some(gwt_core::update::UpdateState::Available {
        current: "9.0.0".into(),
        latest: "99.1.0".into(),
        release_url: "https://example.invalid/release".into(),
        asset_url: Some("https://example.invalid/gwt.tar.gz".into()),
        checked_at: since,
    });
    runtime.start_automatic_update_download_at(at("2026-09-08T12:00:00Z"));
    runtime.update_drain_tick_events_and_drain_at(at("2026-09-08T12:00:15Z"));
    assert_eq!(downloads(), 0);
    runtime.update_drain_tick_events_and_drain_at(at("2026-09-08T23:00:00Z"));
    assert_eq!(downloads(), 1);
}

/// installer-and-update FR-125: a release is announced once, and then automatic
/// updates are switched on: on a screen, by the PM from a process of its own, or
/// by letting a project work without asking.
#[test]
fn a_known_release_is_downloaded_once_automatic_updates_are_switched_on() {
    for by in ["screen", "pm", "pm, then screen", "project"] {
        let temp = tempdir().expect("tempdir");
        let _home = ScopedGwtHome::set(temp.path());
        let now = gwt_core::timestamp::UtcTimestamp::now();
        let repo = temp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo_with_initial_commit(&repo);
        let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
        let asks_first = |asks_first: bool| {
            let prefs = gwt::SchedulerPrefs {
                enabled: true,
                autonomous_mode: !asks_first,
                ..Default::default()
            };
            gwt::save_scheduler_prefs(&prefs_path, &prefs).unwrap();
        };
        asks_first(by == "project");
        gwt::update_settings::set(Some(by == "project")).unwrap();
        let tab = sample_project_tab("tab-0", "Repo", repo.clone(), ProjectKind::Git, &[]);
        let (mut runtime, sent) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-0"));
        let downloads = || {
            let sent = sent.lock().unwrap();
            let asks = sent.iter().map(recorded_project_payload);
            asks.filter(|event| matches!(event, UserEvent::ApplyUpdateStart { .. }))
                .count()
        };
        let switch = |runtime: &mut AppRuntime, on: bool| {
            match by {
                "screen" => {
                    runtime.set_global_auto_apply_updates_events("client", on);
                }
                "pm" => {
                    gwt::update_settings::set(Some(on)).unwrap();
                }
                "project" => asks_first(!on),
                _ => {
                    gwt::update_settings::set(Some(on)).unwrap();
                    runtime.set_global_auto_apply_updates_events("client", on);
                }
            }
            // What gwt does by itself: a look every 15 seconds and the next poll.
            runtime.update_drain_tick_events_and_drain_at(now);
            if by == "project" {
                runtime.automatic_updates_switched_on_events(now);
            }
        };
        let known = |latest: &str| gwt_core::update::UpdateState::Available {
            current: "9.0.0".into(),
            latest: latest.into(),
            release_url: "https://example.invalid/release".into(),
            asset_url: Some("https://example.invalid/gwt.tar.gz".into()),
            checked_at: now,
        };
        // An older release that the person picked, and that failed, is theirs.
        runtime.pending_update = Some(known("8.0.0"));
        runtime.update_drain_tick_events_and_drain_at(now);
        switch(&mut runtime, true);
        assert_eq!(downloads(), 0, "{by}: gwt goes back to no older release");
        switch(&mut runtime, false);

        runtime.pending_update = Some(known("99.1.0"));
        runtime.start_automatic_update_download_at(now);
        runtime.update_drain_tick_events_and_drain_at(now);
        assert_eq!(downloads(), 0, "{by}: nothing begins while they are off");

        switch(&mut runtime, true);
        assert_eq!(downloads(), 1, "{by}: the known release is downloaded");
        runtime.update_drain_tick_events_and_drain_at(now);
        runtime.automatic_updates_switched_on_events(now);
        assert_eq!(downloads(), 1, "{by}: and only once");

        // What the person stopped stays off for this version.
        runtime.cancel_update_download(None);
        switch(&mut runtime, false);
        switch(&mut runtime, true);
        assert_eq!(downloads(), 1, "{by}: a download the person stopped");
    }
}

/// installer-and-update FR-125: a downloaded update that was waiting for the
/// tasks goes on waiting once automatic updates are switched off and on again.
/// One the person called off does not.
#[test]
fn a_downloaded_update_goes_on_once_automatic_updates_are_switched_on_again() {
    for by in ["screen", "pm", "project"] {
        let temp = tempdir().expect("tempdir");
        let _home = ScopedGwtHome::set(temp.path());
        let now = gwt_core::timestamp::UtcTimestamp::now();
        let repo = temp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo_with_initial_commit(&repo);
        let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
        gwt::save_scheduler_prefs(
            &prefs_path,
            &gwt::SchedulerPrefs {
                enabled: true,
                autonomous_mode: true,
                ..Default::default()
            },
        )
        .unwrap();
        let payload = temp.path().join("gwt");
        fs::write(&payload, "payload").unwrap();
        gwt_core::update::persist_pending_update_manifest(
            &gwt_core::update::PendingUpdateManifest {
                version: "99.0.0".into(),
                asset_url: "https://example.invalid/gwt.tar.gz".into(),
                payload: gwt_core::update::PreparedPayload::PortableBinary { path: payload },
                downloaded_at: "2026-09-06T23:30:00Z".into(),
                origin: gwt_core::update::PendingUpdateOrigin::Automatic,
                auto_apply_deferred: false,
                target_exe: None,
            },
        )
        .unwrap();
        gwt::update_settings::set(Some(true)).unwrap();
        // A task at work keeps the update waiting once it is held.
        let tab = sample_project_tab_with_window_at(
            "tab-0",
            "agent-1",
            repo.clone(),
            WindowPreset::Agent,
            WindowProcessStatus::Running,
        );
        let (mut runtime, _) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-0"));
        runtime.rebuild_window_lookup();
        let _control_budget = insert_monitored_update_pane(&mut runtime, "tab-0::agent-1");
        let held = || {
            gwt::load_scheduler_prefs(&prefs_path)
                .unwrap()
                .update_drain
                .is_some()
        };

        let switch = |runtime: &mut AppRuntime, on: bool| {
            match by {
                "screen" => {
                    runtime.set_global_auto_apply_updates_events("client", on);
                }
                "pm" => {
                    gwt::update_settings::set(Some(on)).unwrap();
                }
                _ => {
                    let mut prefs = gwt::load_scheduler_prefs(&prefs_path).unwrap();
                    prefs.autonomous_mode = on;
                    gwt::save_scheduler_prefs(&prefs_path, &prefs).unwrap();
                }
            }
            // What gwt does by itself: a look every 15 seconds and the next poll.
            runtime.update_drain_tick_events_and_drain_at(now);
            if by == "project" {
                runtime.update_drain_tick_events_and_drain_at(now);
                if on {
                    runtime.automatic_updates_switched_on_events(now);
                }
            }
        };
        switch(&mut runtime, false);
        assert!(!held(), "{by}");
        switch(&mut runtime, true);
        assert!(held(), "{by}: the update waits for the task at work");
        switch(&mut runtime, false);
        assert!(
            !held(),
            "{by}: nothing waits for an update that is switched off"
        );
        switch(&mut runtime, true);
        assert!(held(), "{by}: and it waits again");
        runtime.cancel_update_auto_apply_events();
        // Closing the project forgets what it knew, not what the person said.
        for state in runtime.project_states.values_mut() {
            state.update_auto_apply = Default::default();
        }
        switch(&mut runtime, false);
        switch(&mut runtime, true);
        assert!(!held(), "{by}: the person called this version off");
    }
}

/// installer-and-update FR-RC6: the hours that begin start nothing the person
/// switched off or called off for this version.
#[test]
fn the_update_hours_do_not_bring_back_an_update_the_person_called_off() {
    for switched_off in [true, false] {
        let temp = tempdir().expect("tempdir");
        let _home = ScopedGwtHome::set(temp.path());
        let _tz = gwt_core::test_support::ScopedEnvOverride::set("TZ", "UTC0");
        let at = |text| gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(text).unwrap();
        let repo = temp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo_with_initial_commit(&repo);
        let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
        gwt::save_scheduler_prefs(
            &prefs_path,
            &gwt::SchedulerPrefs {
                enabled: true,
                autonomous_mode: true,
                ..Default::default()
            },
        )
        .unwrap();
        let payload = temp.path().join("gwt");
        fs::write(&payload, "payload").unwrap();
        gwt_core::update::persist_pending_update_manifest(
            &gwt_core::update::PendingUpdateManifest {
                version: "99.0.0".into(),
                asset_url: "https://example.invalid/gwt.tar.gz".into(),
                payload: gwt_core::update::PreparedPayload::PortableBinary { path: payload },
                downloaded_at: "2026-09-06T23:30:00Z".into(),
                origin: gwt_core::update::PendingUpdateOrigin::Automatic,
                auto_apply_deferred: false,
                target_exe: None,
            },
        )
        .unwrap();
        gwt::update_settings::set(Some(true)).unwrap();
        // A task at work keeps the update waiting once it is held.
        let tab = sample_project_tab_with_window_at(
            "tab-0",
            "agent-1",
            repo.clone(),
            WindowPreset::Agent,
            WindowProcessStatus::Running,
        );
        let (mut runtime, _) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-0"));
        runtime.set_update_hours_events("client", gwt::update_settings::UpdateHours::Night);
        runtime.rebuild_window_lookup();
        let _control_budget = insert_monitored_update_pane(&mut runtime, "tab-0::agent-1");
        let held = || {
            gwt::load_scheduler_prefs(&prefs_path)
                .unwrap()
                .update_drain
                .is_some()
        };

        runtime.update_drain_tick_events_and_drain_at(at("2026-09-07T12:00:00Z"));
        runtime.update_drain_tick_events_and_drain_at(at("2026-09-07T23:00:00Z"));
        assert!(held(), "the update waits for the task at work");
        if switched_off {
            runtime.update_drain_tick_events_and_drain_at(at("2026-09-08T06:00:00Z"));
            gwt::update_settings::set(Some(false)).unwrap();
        } else {
            runtime.cancel_update_auto_apply_events();
        }
        runtime.update_drain_tick_events_and_drain_at(at("2026-09-08T12:00:00Z"));
        assert!(!held());
        runtime.update_drain_tick_events_and_drain_at(at("2026-09-08T23:00:00Z"));
        assert!(!held(), "switched off: {switched_off}");
    }
}

#[test]
fn issue_7072_update_drain_reaps_stopped_holder_without_monitor_scan() {
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let worktree = temp.path().join("stopped-owner");
    run_git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "work/stopped-owner",
            worktree.to_str().unwrap(),
        ],
    );
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "agent-1",
        repo.clone(),
        WindowPreset::Agent,
        WindowProcessStatus::Error,
    );
    let (mut runtime, events) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let owner = gwt::cli::execution_state::ExecutionOwnerKey {
        kind: gwt::cli::execution_state::ExecutionOwnerKind::Issue,
        number: 7072,
    };
    let session_id = "update-stopped-holder";
    seed_defunct_active_owner(
        &runtime.sessions_dir,
        &repo,
        &worktree,
        "work/stopped-owner",
        owner,
        session_id,
        gwt_agent::AgentStatus::Stopped,
    );
    let mut active = sample_active_agent_session("tab-1", "tab-1::agent-1");
    active.session_id = session_id.into();
    active.worktree_path = worktree.clone();
    runtime
        .active_agent_sessions
        .insert(active.window_id.clone(), active);
    let since =
        gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339("2026-11-11T00:00:00Z").unwrap();
    gwt::save_scheduler_prefs(
        &gwt::scheduler_prefs_path_for_repo_path(&repo),
        &gwt::SchedulerPrefs {
            enabled: false,
            update_drain: Some(gwt::SchedulerUpdateDrain {
                version: "99.0.0".into(),
                since: since.to_rfc3339(),
                reason: gwt::SchedulerUpdateDrainReason::Auto,
                automatic: Some(false),
                blocking: Vec::new(),
            }),
            ..Default::default()
        },
    )
    .unwrap();
    // An admitted restore has no live runtime yet and must remain protected.
    runtime
        .restore_launch_windows
        .insert("tab-1::agent-1".into(), Some(session_id.into()));
    runtime.update_drain_tick_events_and_drain_at(since + time::Duration::seconds(15));
    assert_eq!(
        gwt::cli::execution_state::load(&worktree)
            .unwrap()
            .unwrap()
            .status,
        gwt::cli::execution_state::ExecutionControlStatus::Active
    );
    runtime.restore_launch_windows.clear();
    runtime.update_drain_tick_events_and_drain_at(since + time::Duration::seconds(30));
    assert_eq!(
        gwt::cli::execution_state::load(&worktree)
            .unwrap()
            .unwrap()
            .status,
        gwt::cli::execution_state::ExecutionControlStatus::Blocked,
        "the drain worker must reclaim its stopped holder even with Monitor disabled"
    );
    runtime.update_drain_tick_events_and_drain_at(since + time::Duration::seconds(45));
    runtime.update_drain_tick_events_and_drain_at(since + time::Duration::seconds(105));
    assert!(
        events.lock().unwrap().iter().any(|event| matches!(
            recorded_project_payload(event),
            UserEvent::ApplyUpdateDrained { .. }
        )),
        "stopped execution and error window must allow graceful update apply"
    );
}

#[test]
fn issue_9992_restart_now_preserves_three_owners_for_restore() {
    issue_9992_run_queued_drain(false);
}

#[test]
fn issue_9992_failed_apply_resumes_drain_recovery() {
    issue_9992_run_queued_drain(true);
}

fn issue_9992_run_queued_drain(apply_failed: bool) {
    use gwt::cli::execution_state::{
        self, ExecutionControlStatus, ExecutionOwnerKey, ExecutionOwnerKind,
    };

    let _lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    run_git(&repo, &["commit", "--allow-empty", "-m", "unlanded work"]);
    let tab = || sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (mut runtime, events) = sample_runtime_with_events(temp.path(), vec![tab()], Some("tab-1"));
    runtime.sessions_dir = gwt_core::paths::gwt_sessions_dir();
    let mut holders = Vec::new();
    for number in 2..=4 {
        let id = format!("restart-{number}");
        let worktree = temp.path().join("worktrees").join(&id);
        let branch = format!("work/{id}");
        run_git(
            &repo,
            &["worktree", "add", "-b", &branch, worktree.to_str().unwrap()],
        );
        let owner = ExecutionOwnerKey {
            kind: ExecutionOwnerKind::Issue,
            number,
        };
        seed_defunct_active_owner(
            &runtime.sessions_dir,
            &repo,
            &worktree,
            &branch,
            owner,
            &id,
            gwt_agent::AgentStatus::Running,
        );
        let mut session =
            gwt_agent::Session::load(&runtime.sessions_dir.join(format!("{id}.toml"))).unwrap();
        session.restore_window_on_startup = true;
        session.record_completed_stop();
        session.save(&runtime.sessions_dir).unwrap();
        let identity = gwt_agent::SessionExecutionIdentity::from_session(&session)
            .unwrap()
            .unwrap();
        assert!(gwt_agent::persist_session_running_state_if_execution_identity_matches(
            &runtime.sessions_dir, &identity, 29, 103, std::process::id(), 2,
        )
        .unwrap());
        let mut active = sample_active_agent_session("tab-1", &format!("tab-1::{id}"));
        active.session_id = id;
        active.worktree_path = worktree.clone();
        runtime
            .active_agent_sessions
            .insert(active.window_id.clone(), active);
        holders.push((worktree, identity));
    }
    let now = gwt_core::timestamp::UtcTimestamp::now();
    gwt::save_scheduler_prefs(
        &gwt::scheduler_prefs_path_for_repo_path(&repo),
        &gwt::SchedulerPrefs {
            enabled: false,
            update_drain: Some(gwt::SchedulerUpdateDrain {
                version: "99.0.0".into(),
                since: now.to_rfc3339(),
                reason: gwt::SchedulerUpdateDrainReason::Auto,
                automatic: Some(false),
                blocking: Vec::new(),
            }),
            ..Default::default()
        },
    )
    .unwrap();

    // Queue the scan before Restart now. Its worker sees the exact terminal
    // records only after the old app has stopped all three processes.
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    runtime.update_drain_tick_events_at(now);
    assert!(runtime.update_drain_scan_in_flight);
    runtime.daemon_supervisor.set_update_in_progress(true);
    for (_, identity) in &holders {
        assert!(gwt_agent::persist_session_terminal_status_if_execution_identity_matches(
            &runtime.sessions_dir, identity, 29, gwt_agent::AgentStatus::Interrupted,
        )
        .unwrap());
    }
    drain_queued_blocking_tasks(&tasks);
    let assert_status = |expected| {
        for (path, _) in &holders {
            assert_eq!(
                execution_state::load(path).unwrap().unwrap().status,
                expected,
                "{path:?}"
            );
        }
    };
    assert_status(ExecutionControlStatus::Active);
    if apply_failed {
        for event in std::mem::take(&mut *events.lock().unwrap()) {
            if let UserEvent::UpdateDrainObserved { now, observations } = event {
                runtime.update_drain_observed_events(now, observations);
            }
        }
        runtime.daemon_supervisor.set_update_in_progress(false);
        runtime.update_drain_tick_events_and_drain_at(now + time::Duration::seconds(15));
        assert_status(ExecutionControlStatus::Blocked);
        return;
    }

    let mut restarted = sample_runtime(temp.path(), vec![tab()], Some("tab-1"));
    restarted.sessions_dir = runtime.sessions_dir.clone();
    restarted.queue_startup_auto_resume_sessions(&HashSet::new());
    let worktrees: Vec<_> = holders.iter().map(|(path, _)| path.clone()).collect();
    let summary = restarted.reap_startup_defunct_active_generations(&worktrees);
    assert_eq!(summary.protected, 3);
    handle_startup_auto_resume_ready(&mut restarted, "client");
    assert_eq!(restarted.tabs[0].workspace.persisted().windows.len(), 3);
    assert_status(ExecutionControlStatus::Active);
}

/// installer-and-update FR-126: an agent that waits keeps its task, and may do
/// so for days. Only one that works, or left work going, keeps an update
/// waiting.
#[test]
fn an_update_does_not_wait_for_an_agent_that_does_not_work() {
    let id = "tab-1::agent-1";
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Agent {
        AtALimit,
        AtALimitWithItsProcess,
        WaitsForAReview,
        LeftACommandRunning,
        AsksThePerson,
        Works,
    }
    use Agent::*;
    for agent in [
        AtALimit,
        AtALimitWithItsProcess,
        WaitsForAReview,
        LeftACommandRunning,
        AsksThePerson,
        Works,
    ] {
        // A shell of the agent stands for the command.
        if agent == LeftACommandRunning && cfg!(windows) {
            continue;
        }
        let temp = tempdir().expect("tempdir");
        let _home = ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        init_git_clone_with_origin(&repo);
        let worktree = temp.path().join("owner");
        let path = worktree.to_str().unwrap();
        run_git(&repo, &["worktree", "add", "-b", "work/owner", path]);
        let tab = sample_project_tab_with_window_at(
            "tab-1",
            "agent-1",
            repo.clone(),
            WindowPreset::Agent,
            WindowProcessStatus::Waiting,
        );
        let (mut runtime, events) =
            sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
        runtime.rebuild_window_lookup();
        let session_id = "waiting-holder";
        seed_defunct_active_owner(
            &runtime.sessions_dir,
            &repo,
            &worktree,
            "work/owner",
            gwt::cli::execution_state::ExecutionOwnerKey {
                kind: gwt::cli::execution_state::ExecutionOwnerKind::Issue,
                number: 7072,
            },
            session_id,
            gwt_agent::AgentStatus::Idle,
        );
        let with_process = agent != AtALimit;
        if with_process {
            if agent == LeftACommandRunning {
                let script = "sh -c 'sleep 600; :' & wait";
                insert_test_pane_runtime_with_command(
                    &mut runtime,
                    id,
                    "sh".into(),
                    vec!["-c".into(), script.into()],
                    80,
                    24,
                );
            } else {
                insert_test_pane_runtime(&mut runtime, id);
            }
            let status = match agent {
                Works => WindowProcessStatus::Running,
                AsksThePerson | AtALimitWithItsProcess => WindowProcessStatus::Waiting,
                _ => WindowProcessStatus::Idle,
            };
            runtime.window_hook_states.insert(id.into(), status);
            runtime.runtimes.get_mut(id).unwrap().status = status;
            let session =
                gwt_agent::Session::load(&runtime.sessions_dir.join(format!("{session_id}.toml")))
                    .unwrap();
            let identity = gwt_agent::SessionExecutionIdentity::from_session(&session)
                .unwrap()
                .unwrap();
            let pid = std::process::id();
            let started_at = gwt::process::host_process_start_time(pid).unwrap();
            let mut state = gwt_agent::SessionRuntimeState::for_execution_process(
                gwt_agent::AgentStatus::Idle,
                &identity,
                pid.into(),
                started_at,
                pid,
                started_at,
            );
            state.active_tool_calls = Some(Default::default());
            state
                .save(&gwt_agent::runtime_state_path(
                    &runtime.sessions_dir,
                    session_id,
                ))
                .unwrap();
        }
        if matches!(agent, AtALimit | AtALimitWithItsProcess) {
            let saved = serde_json::from_value(serde_json::json!({
                "windows": [{
                    "id": "agent-1", "title": "Codex", "preset": "agent",
                    "geometry": {"x": 0.0, "y": 0.0, "width": 600.0, "height": 400.0},
                    "z_index": 1, "status": "waiting", "session_id": session_id,
                    "at_limit": true,
                }],
                "next_z_index": 2,
            }))
            .unwrap();
            gwt::save_workspace_state(&gwt::persistence::workspace_state_path(&worktree), &saved)
                .unwrap();
        }
        let mut active = sample_active_agent_session("tab-1", id);
        active.session_id = session_id.into();
        active.worktree_path = worktree.clone();
        runtime.active_agent_sessions.insert(id.into(), active);
        let since = gwt_core::timestamp::UtcTimestamp::now();
        gwt::save_scheduler_prefs(
            &gwt::scheduler_prefs_path_for_repo_path(&repo),
            &gwt::SchedulerPrefs {
                enabled: true,
                autonomous_mode: true,
                update_drain: Some(gwt::SchedulerUpdateDrain {
                    version: "99.0.0".into(),
                    since: since.to_rfc3339(),
                    reason: gwt::SchedulerUpdateDrainReason::Auto,
                    automatic: Some(false),
                    blocking: Vec::new(),
                }),
                ..Default::default()
            },
        )
        .unwrap();
        let mut applied_by = |secs: i64| {
            runtime.update_drain_tick_events_and_drain_at(since + time::Duration::seconds(secs));
            let events = events.lock().unwrap();
            let applied = events.iter().any(|event| {
                matches!(
                    recorded_project_payload(event),
                    UserEvent::ApplyUpdateDrained { .. }
                )
            });
            applied
        };
        for minute in 0..10 {
            assert!(!applied_by(minute * 60), "{agent:?} may go on any moment");
        }
        applied_by(600);
        applied_by(615);
        assert_eq!(
            applied_by(675),
            matches!(agent, AtALimit | AtALimitWithItsProcess | WaitsForAReview),
            "{agent:?}"
        );
        if matches!(agent, LeftACommandRunning | AsksThePerson) {
            for minute in 12..=121 {
                assert!(!applied_by(minute * 60), "{agent:?} has something open");
            }
            assert!(applied_by(7_335), "{agent:?} holds no update for ever");
        }
        assert_eq!(
            gwt::cli::execution_state::load(&worktree)
                .unwrap()
                .unwrap()
                .status,
            gwt::cli::execution_state::ExecutionControlStatus::Active,
            "{agent:?} keeps its task for the time after the restart"
        );
        if with_process {
            close_test_owner_runtime(&mut runtime, id);
        }
    }
}

#[test]
fn app_runtime_update_drain_tick_applies_after_quiescence_and_grace() {
    let temp = tempdir().expect("tempdir");
    let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let since = gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339("2026-09-07T00:00:00Z")
        .expect("since");
    gwt::save_scheduler_prefs(
        &prefs_path,
        &gwt::SchedulerPrefs {
            enabled: true,
            autonomous_mode: true,
            update_drain: Some(gwt::SchedulerUpdateDrain {
                version: "99.0.0".to_string(),
                since: since.to_rfc3339_seconds(),
                reason: gwt::SchedulerUpdateDrainReason::Auto,
                automatic: None,
                blocking: Vec::new(),
            }),
            ..gwt::SchedulerPrefs::default()
        },
    )
    .expect("seed prefs");
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "agent-1",
        repo.clone(),
        WindowPreset::Agent,
        WindowProcessStatus::Running,
    );
    let (mut runtime, user_events) =
        sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    runtime.rebuild_window_lookup();
    insert_test_pane_runtime(&mut runtime, "tab-1::agent-1");
    let drained_events = |user_events: &Arc<Mutex<Vec<UserEvent>>>| {
        user_events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|event| {
                matches!(
                    recorded_project_payload(event),
                    UserEvent::ApplyUpdateDrained { .. }
                )
            })
            .count()
    };
    let at = |secs: i64| since + time::Duration::seconds(secs);

    // Blocked by the Running pane: quiet ticks, nothing sent, until the
    // AC-9 notice cadence (1800 s) is reached — then the blockers are named.
    assert!(runtime
        .update_drain_tick_events_and_drain_at(at(15))
        .is_empty());
    assert!(runtime
        .update_drain_tick_events_and_drain_at(at(30))
        .is_empty());
    let notice = runtime.update_drain_tick_events_and_drain_at(at(1800));
    let toasts = update_resume_toasts(&notice);
    assert_eq!(toasts.len(), 1, "long-drain notice: {toasts:?}");
    assert_eq!(toasts[0].0, "warn");
    assert!(
        toasts[0].1.contains("tab-1::agent-1")
            && toasts[0].1.contains("new launches are held")
            && toasts[0].1.contains("finish"),
        "the bounded notice identifies the blocker, launch hold, and safe next action: {}",
        toasts[0].1
    );
    let log_path = gwt_core::update::update_log_path();
    let log = fs::read_to_string(&log_path).unwrap_or_default();
    let entry = log
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("update log JSON"))
        .find(|entry| entry["stage"] == "drain_blocked")
        .expect("the bounded warning records drain blockers in the update log");
    assert_eq!(entry["version"], "99.0.0");
    let blockers: serde_json::Value =
        serde_json::from_str(entry["blockers"].as_str().expect("serialized blockers"))
            .expect("blocker JSON");
    assert_eq!(blockers[0]["window_id"], "tab-1::agent-1");
    assert!(runtime
        .update_drain_tick_events_and_drain_at(at(1801))
        .is_empty());
    assert_eq!(
        fs::read_to_string(&log_path).expect("update log"),
        log,
        "unchanged blockers must not emit a log on every tick"
    );
    assert!(
        toasts[0].1.contains("99.0.0") && toasts[0].1.contains("Sample"),
        "the notice names the blocking pane: {}",
        toasts[0].1
    );
    assert_eq!(drained_events(&user_events), 0);

    // The pane goes Idle: the first quiet tick settles, the second schedules
    // the apply with the cancel grace, and the apply fires once it elapsed.
    runtime
        .window_hook_states
        .insert("tab-1::agent-1".to_string(), WindowProcessStatus::Idle);
    runtime.runtimes.get_mut("tab-1::agent-1").unwrap().status = WindowProcessStatus::Idle;
    assert!(runtime
        .update_drain_tick_events_and_drain_at(at(1815))
        .is_empty());
    let scheduled = runtime.update_drain_tick_events_and_drain_at(at(1830));
    assert!(
        scheduled.iter().any(|event| matches!(
            &event.event,
            BackendEvent::UpdateAutoApply {
                version,
                phase: gwt::protocol::UpdateAutoApplyPhase::Scheduled,
                grace_secs: Some(60),
            } if version == "99.0.0"
        )),
        "the grace is announced to the CTA: {scheduled:?}"
    );
    assert_eq!(
        update_resume_toasts(&scheduled).len(),
        1,
        "the grace is recorded"
    );
    assert_eq!(
        drained_events(&user_events),
        0,
        "nothing applies inside the grace"
    );
    assert!(runtime
        .update_drain_tick_events_and_drain_at(at(1845))
        .is_empty());
    assert_eq!(drained_events(&user_events), 0);
    let applying = runtime.update_drain_tick_events_and_drain_at(at(1890));
    assert!(
        applying.iter().any(|event| matches!(
            &event.event,
            BackendEvent::UpdateAutoApply {
                phase: gwt::protocol::UpdateAutoApplyPhase::Applying,
                ..
            }
        )),
        "the apply is announced: {applying:?}"
    );
    assert_eq!(
        drained_events(&user_events),
        1,
        "exactly one graceful apply request"
    );
    assert!(
        user_events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .all(|event| !matches!(
                recorded_project_payload(event),
                UserEvent::ApplyUpdateRestartNow { .. }
            )),
        "the automatic path never uses the Restart-now route"
    );
    close_test_owner_runtime(&mut runtime, "tab-1::agent-1");
}

/// Issue #4076 AC-2 / AC-5 (#3906 AC-7 / AC-13): cancelling inside the grace
/// releases the drain (the update stays staged for the manual button) and the
/// tick never reschedules that version.
#[test]
fn app_runtime_cancel_update_auto_apply_releases_the_drain_and_stops_the_tick() {
    let temp = tempdir().expect("tempdir");
    let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let since = gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339("2026-09-07T00:00:00Z")
        .expect("since");
    gwt::save_scheduler_prefs(
        &prefs_path,
        &gwt::SchedulerPrefs {
            enabled: true,
            autonomous_mode: true,
            update_drain: Some(gwt::SchedulerUpdateDrain {
                version: "99.0.0".to_string(),
                since: since.to_rfc3339_seconds(),
                reason: gwt::SchedulerUpdateDrainReason::Auto,
                automatic: None,
                blocking: Vec::new(),
            }),
            ..gwt::SchedulerPrefs::default()
        },
    )
    .expect("seed prefs");
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (mut runtime, user_events) =
        sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let at = |secs: i64| since + time::Duration::seconds(secs);
    runtime.update_drain_tick_events_and_drain_at(at(15));
    let scheduled = runtime.update_drain_tick_events_and_drain_at(at(30));
    assert!(scheduled.iter().any(|event| matches!(
        &event.event,
        BackendEvent::UpdateAutoApply {
            phase: gwt::protocol::UpdateAutoApplyPhase::Scheduled,
            ..
        }
    )));

    let events =
        runtime.handle_frontend_event("client-1".to_string(), FrontendEvent::CancelUpdateAutoApply);
    assert!(
        events.iter().any(|event| matches!(
            &event.event,
            BackendEvent::UpdateAutoApply {
                version,
                phase: gwt::protocol::UpdateAutoApplyPhase::Cancelled,
                ..
            } if version == "99.0.0"
        )),
        "the CTA learns about the cancellation: {events:?}"
    );
    assert!(
        gwt::load_scheduler_prefs(&prefs_path)
            .expect("reload")
            .update_drain
            .is_none(),
        "the hold is released so launches resume"
    );
    let toasts = update_resume_toasts(&events);
    assert_eq!(toasts.len(), 1, "the cancellation is recorded: {toasts:?}");
    assert!(toasts[0].1.contains("cancel"), "{}", toasts[0].1);
    for secs in [45, 60, 120, 600] {
        assert!(runtime
            .update_drain_tick_events_and_drain_at(at(secs))
            .is_empty());
    }
    assert!(
        user_events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty(),
        "no apply request after a cancel"
    );
}

/// Issue #4076 AC-4 (#3906 AC-5 / AC-6): an install that needs elevation, or
/// a version whose apply already failed, is never applied unattended — no
/// drain is raised, the manual button path stays, and the notification
/// center says why.
#[test]
fn app_runtime_staged_update_falls_back_to_manual_when_auto_apply_is_refused() {
    let temp = tempdir().expect("tempdir");
    let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    gwt::save_scheduler_prefs(
        &prefs_path,
        &gwt::SchedulerPrefs {
            enabled: true,
            autonomous_mode: true,
            ..gwt::SchedulerPrefs::default()
        },
    )
    .expect("seed prefs");
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));

    for refusal in [
        gwt::update_drain::UpdateAutoApplyRefusal::RequiresElevation,
        gwt::update_drain::UpdateAutoApplyRefusal::PreviousFailure {
            version: "99.0.0".to_string(),
        },
    ] {
        let events = runtime.update_staged_events_with("99.0.0", Some(refusal.clone()));
        let log = fs::read_to_string(gwt_core::update::update_log_path()).unwrap_or_default();
        assert!(
            log.lines().any(|line| {
                let entry: serde_json::Value = serde_json::from_str(line).unwrap();
                entry["stage"] == "pending_refused" && entry["reason"] == refusal.notice("99.0.0")
            }),
            "automatic apply refusal must be in the update log: {log}"
        );
        assert!(
            gwt::load_scheduler_prefs(&prefs_path)
                .expect("reload")
                .update_drain
                .is_none(),
            "no drain for {refusal:?}"
        );
        let toasts = update_resume_toasts(&events);
        assert_eq!(
            toasts.len(),
            1,
            "one fallback notice for {refusal:?}: {toasts:?}"
        );
        assert_eq!(toasts[0].0, "warn");
        assert!(
            toasts[0].1.contains("99.0.0") && toasts[0].1.contains("manually"),
            "the notice names the manual fallback: {}",
            toasts[0].1
        );
    }
}

#[test]
fn issue_5343_reconnect_restores_staged_cta_and_elevation_notice() {
    let temp = tempdir().unwrap();
    let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let payload = temp.path().join("update.pkg");
    fs::write(&payload, "prepared installer").unwrap();
    gwt_core::update::persist_pending_update_manifest(&gwt_core::update::PendingUpdateManifest {
        version: "999.0.0".into(),
        asset_url: "https://example.invalid/update.pkg".into(),
        payload: gwt_core::update::PreparedPayload::Installer {
            path: payload,
            kind: gwt_core::update::InstallerKind::MacPkg,
        },
        downloaded_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
        origin: gwt_core::update::PendingUpdateOrigin::Automatic,
        auto_apply_deferred: false,
        target_exe: None,
    })
    .unwrap();
    let mut runtime = sample_runtime(temp.path(), Vec::new(), None);
    let events = runtime.frontend_sync_events("browser");
    assert!(
        events.iter().any(|event| matches!(
            event.event,
            BackendEvent::UpdateApplyPendingPersisted { .. }
        )),
        "disk-staged update must restore the manual CTA"
    );
    assert!(
        events.iter().any(|event| matches!(
            event.event,
            BackendEvent::UpdateAutoApply {
                phase: gwt::protocol::UpdateAutoApplyPhase::ElevationRequired,
                ..
            }
        )),
        "CTA must name the elevation requirement"
    );
    assert!(update_resume_toasts(&events)
        .iter()
        .any(|(level, message)| {
            *level == "warn" && message.contains("Administrator privileges required")
        }));
    assert!(gwt_core::update::load_pending_update_manifest().is_some());
}

#[test]
fn issue_3807_reconnect_hides_staged_cta_when_installed_bundle_is_already_newer() {
    let temp = tempdir().unwrap();
    let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let payload = temp.path().join("update.pkg");
    fs::write(&payload, "prepared installer").unwrap();
    gwt_core::update::persist_pending_update_manifest(&gwt_core::update::PendingUpdateManifest {
        version: "999.0.0".into(),
        asset_url: "https://example.invalid/update.pkg".into(),
        payload: gwt_core::update::PreparedPayload::Installer {
            path: payload,
            kind: gwt_core::update::InstallerKind::MacPkg,
        },
        downloaded_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
        origin: gwt_core::update::PendingUpdateOrigin::ManualLater,
        auto_apply_deferred: false,
        target_exe: None,
    })
    .unwrap();
    // The running process is older, but /Applications already holds v999.0.0.
    let contents = temp.path().join("GWT.app").join("Contents");
    fs::create_dir_all(contents.join("MacOS")).unwrap();
    fs::write(
        contents.join("Info.plist"),
        "<plist><dict><key>CFBundleShortVersionString</key><string>999.0.0</string></dict></plist>",
    )
    .unwrap();
    let installed_exe = contents.join("MacOS").join("gwt");
    let mut runtime = sample_runtime(temp.path(), Vec::new(), None);

    let events = runtime.staged_update_sync_events_for_exe("browser", Some(&installed_exe));
    assert!(
        events.is_empty(),
        "an already-installed staged release must not restore the CTA: {events:?}"
    );

    let not_installed = temp.path().join("bin").join("gwt");
    let events = runtime.staged_update_sync_events_for_exe("browser", Some(&not_installed));
    assert!(events.iter().any(|event| matches!(
        event.event,
        BackendEvent::UpdateApplyPendingPersisted { .. }
    )));
}

#[test]
fn issue_5343_unknown_msi_scope_reconnect_names_reason_and_preserves_staged_payload() {
    let temp = tempdir().unwrap();
    let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let payload = temp.path().join("update.msi");
    fs::write(&payload, "invalid MSI fixture").unwrap();
    gwt_core::update::persist_pending_update_manifest(&gwt_core::update::PendingUpdateManifest {
        version: "999.0.0".into(),
        asset_url: "https://example.invalid/update.msi".into(),
        payload: gwt_core::update::PreparedPayload::Installer {
            path: payload.clone(),
            kind: gwt_core::update::InstallerKind::WindowsMsi,
        },
        downloaded_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
        origin: gwt_core::update::PendingUpdateOrigin::Automatic,
        auto_apply_deferred: false,
        target_exe: None,
    })
    .unwrap();
    let mut runtime = sample_runtime(temp.path(), Vec::new(), None);
    let events = runtime.frontend_sync_events("browser");
    assert!(events.iter().any(|event| matches!(
        event.event,
        BackendEvent::UpdateApplyPendingPersisted { .. }
    )));
    assert!(update_resume_toasts(&events)
        .iter()
        .any(|(level, message)| {
            *level == "warn" && message.contains("Windows MSI") && message.contains("manually")
        }));
    assert!(gwt_core::update::load_pending_update_manifest().is_some());
    assert!(payload.exists());
}

#[test]
fn app_runtime_enabled_fallback_epoch_overflow_is_zero_write_error() {
    let temp = tempdir().expect("tempdir");
    let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    gwt::save_scheduler_prefs(
        &prefs_path,
        &gwt::SchedulerPrefs {
            enabled: true,
            effect_authority_epoch: u64::MAX,
            launch_profile: Some(sample_scheduler_launch_profile()),
            ..gwt::SchedulerPrefs::default()
        },
    )
    .expect("seed exhausted prefs");
    let before = fs::read(&prefs_path).expect("read seeded prefs");
    let tab = sample_project_tab("tab-1", "Repo", repo, ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));

    let events = runtime.handle_frontend_event(
        "client-1".to_string(),
        FrontendEvent::SetSchedulerEnabled { enabled: false },
    );

    assert_eq!(fs::read(&prefs_path).expect("reload prefs"), before);
    assert!(events.iter().any(|event| matches!(
        &event.event,
        BackendEvent::SchedulerToast { level, message, .. }
            if level == "error" && message.contains("authority epoch exhausted")
    )));
    assert!(!events.iter().any(|event| matches!(
        &event.event,
        BackendEvent::SchedulerStatus { .. } | BackendEvent::SchedulerInbox { .. }
    )));
}

#[test]
fn app_runtime_autonomous_fallback_epoch_overflow_is_zero_write_error() {
    let temp = tempdir().expect("tempdir");
    let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    gwt::save_scheduler_prefs(
        &prefs_path,
        &gwt::SchedulerPrefs {
            enabled: true,
            autonomous_mode: true,
            effect_authority_epoch: u64::MAX,
            launch_profile: Some(sample_scheduler_launch_profile()),
            ..gwt::SchedulerPrefs::default()
        },
    )
    .expect("seed exhausted prefs");
    let before = fs::read(&prefs_path).expect("read seeded prefs");
    let tab = sample_project_tab("tab-1", "Repo", repo, ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));

    let events = runtime.handle_frontend_event(
        "client-1".to_string(),
        FrontendEvent::SetSchedulerAutonomousMode { enabled: false },
    );

    assert_eq!(fs::read(&prefs_path).expect("reload prefs"), before);
    assert!(events.iter().any(|event| matches!(
        &event.event,
        BackendEvent::SchedulerToast { level, message, .. }
            if level == "error" && message.contains("authority epoch exhausted")
    )));
    assert!(!events.iter().any(|event| matches!(
        &event.event,
        BackendEvent::SchedulerStatus { .. } | BackendEvent::SchedulerInbox { .. }
    )));
}

#[test]
fn app_runtime_full_scheduler_scan_migrates_legacy_git_failure_and_persists_marker() {
    // Verify migration and durable state, independently of host fsync latency.
    let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(Instant::now());
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _gh_lock = fake_gh_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // Assert migration and admission outcomes, rather than native Git latency.
    let _projection_timeout = ScopedEnvOverride::set(
        "GWT_TEST_ISSUE_MONITOR_FALLBACK_PROJECTION_TIMEOUT_MS",
        "10000",
    );
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let fake_gh = write_fake_gh_issue_list(temp.path());
    let _path = prepend_fake_gh_to_path(&fake_gh);
    let _gh = ScopedEnvOverride::set("GWT_TEST_GH", &fake_gh);
    let _mode = ScopedEnvOverride::set("GWT_FAKE_GH_MODE", "ok");

    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    gwt::save_scheduler_prefs(&prefs_path, &legacy_scheduler_failed_prefs(&repo, 43))
        .expect("seed legacy prefs");
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));

    reset_local_scheduler_remote_scan_count();
    let events = runtime.local_scheduler_events_with_policy(
        &runtime.test_context(),
        Some("client-1"),
        super::super::SchedulerScanPolicy::Scan,
        |_| {},
    );
    assert_eq!(
        local_scheduler_remote_scan_count(),
        1,
        "the full scan worker policy proves the remote-scan test probe is live"
    );

    let status = events
        .iter()
        .find_map(|event| match &event.event {
            BackendEvent::SchedulerStatus { status } => Some(status),
            _ => None,
        })
        .expect("Issues status");
    assert_eq!(
        status.last_error, None,
        "the stale failure banner is removed"
    );
    assert_eq!(
        status.queue_len, 1,
        "the live open issue returns to the queue"
    );
    let inbox = events
        .iter()
        .find_map(|event| match &event.event {
            BackendEvent::SchedulerInbox { items } => Some(items),
            _ => None,
        })
        .expect("Issues inbox");
    let item = inbox
        .iter()
        .find(|item| item.issue.number == 43)
        .expect("live issue row");
    assert_eq!(item.state, gwt::MonitorInboxState::Queued);
    assert_eq!(item.error_message, None);

    let persisted = gwt::load_scheduler_prefs(&prefs_path).expect("reload migrated prefs");
    assert_eq!(
        persisted.legacy_git_launch_failure_migration_version,
        gwt::scheduler::LEGACY_GIT_LAUNCH_FAILURE_MIGRATION_VERSION
    );
    assert!(
        persisted.failed_issues.is_empty(),
        "marker and cleanup are persisted by the final atomic save"
    );
    #[cfg(not(unix))]
    {
        let mut enabled = persisted;
        enabled.enabled = true;
        enabled.max_active_agents_mode = gwt::scheduler::SchedulerMaxActiveMode::Auto;
        enabled.launch_profile = Some(sample_scheduler_launch_profile());
        gwt::save_scheduler_prefs(&prefs_path, &enabled).expect("enable Auto scan");
        let observed_at = gwt_core::timestamp::UtcTimestamp::now().timestamp() as u64;
        let measured_root = dunce::canonicalize(&repo).expect("measured project");
        let machine_state = gwt_core::paths::gwt_home().join("machine-state");
        fs::create_dir_all(&machine_state).expect("machine state");
        fs::write(
            machine_state.join("agent-capacity.json"),
            serde_json::to_vec(&serde_json::json!({
                "observed_at": observed_at, "expires_at": observed_at + 30,
                "performance_cores": 8, "gui_cpu_millicores": 0,
                "available_ram_bytes": 80, "per_agent_ram_bytes": 10,
                "free_disk_bytes": 100,
                "targets": {measured_root.join("target").to_string_lossy(): {"bytes": 10, "observed_at": observed_at}},
                "disk_observations": {measured_root.to_string_lossy(): {"available_bytes": 100, "observed_at": observed_at}}
            }))
            .expect("capacity snapshot"),
        )
        .expect("fresh capacity snapshot");
        let capacity = gwt::agent_capacity::project_capacity(&repo, &Default::default(), 0);
        assert!(capacity.measurement_complete, "{}", capacity.reason);
        let probed = Arc::new(Mutex::new(Vec::new()));
        let _hook = super::super::set_local_completion_probe_test_hook({
            let probed = Arc::clone(&probed);
            move |issue_number| {
                probed.lock().expect("probe log").push(issue_number);
                Err(
                    gwt::scheduler_worker::SchedulerCompletionProbeFailure::Deadline(
                        gwt::scheduler_worker::SchedulerScanFailure::new(
                            gwt::scheduler_worker::SchedulerScanStage::ClaimCompletionReadback,
                            "test stops after reaching the Auto admission probe",
                        ),
                    ),
                )
            }
        });
        let _events = runtime.local_scheduler_events_with_policy(
            &runtime.test_context(),
            Some("client-1"),
            super::super::SchedulerScanPolicy::Scan,
            |_| {},
        );
        assert_eq!(
            probed.lock().expect("probe log").as_slice(),
            &[43],
            "Auto admission did not reach the completion probe: {_events:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn app_runtime_scheduler_reconciliation_error_survives_rebase_scan() {
    // Assert error provenance, independently of the nominal commit budget.
    let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(Instant::now());
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _gh_lock = fake_gh_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let fake_gh = write_fake_gh_issue_list(temp.path());
    let _path = prepend_fake_gh_to_path(&fake_gh);
    let _gh = ScopedEnvOverride::set("GWT_TEST_GH", &fake_gh);
    let _mode = ScopedEnvOverride::set("GWT_FAKE_GH_MODE", "merge_fail");

    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    gwt::save_scheduler_prefs(
        &gwt::scheduler_prefs_path_for_repo_path(&repo),
        &gwt::SchedulerPrefs {
            launched_issues: vec![gwt::SchedulerLaunchedIssue {
                issue_number: 43,
                window_id: "window-43".to_string(),
            }],
            ..queued_scheduler_prefs(&[43])
        },
    )
    .expect("seed launched issue");
    let tab = sample_project_tab("tab-1", "Repo", repo, ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));

    let events = runtime.local_scheduler_events_with_policy(
        &runtime.test_context(),
        Some("client-1"),
        super::super::SchedulerScanPolicy::Scan,
        |_| {},
    );
    let status = events
        .iter()
        .find_map(|event| match &event.event {
            BackendEvent::SchedulerStatus { status } => Some(status),
            _ => None,
        })
        .expect("Issues status");
    let error = status
        .last_error
        .as_deref()
        .expect("merge reconciliation error");
    assert!(error.contains("merge reconciliation failed"), "{error}");
    assert!(error.contains("gh merged query failed"), "{error}");
    assert_eq!(
        status.active_count, 1,
        "query failure keeps the active slot"
    );

    let inbox = events
        .iter()
        .find_map(|event| match &event.event {
            BackendEvent::SchedulerInbox { items } => Some(items),
            _ => None,
        })
        .expect("Issues inbox");
    assert_eq!(
        inbox
            .iter()
            .find(|item| item.issue.number == 43)
            .map(|item| item.state),
        Some(gwt::MonitorInboxState::Launched),
        "query failure must not fabricate a merged transition"
    );
}

#[test]
fn scheduler_scan_failures_prefer_launch_failure_over_merge_query_error() {
    let mut monitor = test_monitor(gwt::SchedulerConfig::default());

    record_scheduler_scan_failures(
        &mut monitor,
        "2026-07-27T00:00:00Z",
        Some("Issues merge reconciliation failed: gh unavailable".to_string()),
        vec![(43, "agent binary missing".to_string())],
    );

    assert_eq!(
        monitor.status_view().last_error.as_deref(),
        Some("issue #43: agent binary missing"),
        "the later, issue-specific launch failure must remain operator-visible"
    );
}

#[test]
fn app_runtime_full_scheduler_cache_fallback_does_not_migrate_legacy_failure() {
    // Verify cache provenance, independently of the prefs commit wall-clock budget.
    let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(Instant::now());
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _gh_lock = fake_gh_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let fake_gh = write_fake_gh_issue_list(temp.path());
    let _path = prepend_fake_gh_to_path(&fake_gh);
    let _gh = ScopedEnvOverride::set("GWT_TEST_GH", &fake_gh);
    let _mode = ScopedEnvOverride::set("GWT_FAKE_GH_MODE", "fail");

    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    Cache::new(issue_cache_root(&repo))
        .write_snapshot(&sample_issue_snapshot(
            43,
            "Cached issue",
            &["bug"],
            "Cached body",
            "2026-07-21T00:00:00Z",
        ))
        .expect("write cache fallback");
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    gwt::save_scheduler_prefs(&prefs_path, &legacy_scheduler_failed_prefs(&repo, 43))
        .expect("seed legacy prefs");
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));

    let events = runtime.local_scheduler_events_with_policy(
        &runtime.test_context(),
        Some("client-1"),
        super::super::SchedulerScanPolicy::Scan,
        |_| {},
    );

    let inbox = events
        .iter()
        .find_map(|event| match &event.event {
            BackendEvent::SchedulerInbox { items } => Some(items),
            _ => None,
        })
        .expect("Issues inbox");
    assert_eq!(
        inbox
            .iter()
            .find(|item| item.issue.number == 43)
            .map(|item| item.state),
        Some(gwt::MonitorInboxState::AgentFailed)
    );
    let persisted = gwt::load_scheduler_prefs(&prefs_path).expect("reload cached prefs");
    assert_eq!(persisted.legacy_git_launch_failure_migration_version, 0);
    assert_eq!(persisted.failed_issues.len(), 1);
}

#[test]
fn app_runtime_agent_failed_after_migration_keeps_new_same_failure() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _gh_lock = fake_gh_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let fake_gh = write_fake_gh_issue_list(temp.path());
    let _path = prepend_fake_gh_to_path(&fake_gh);
    let _gh = ScopedEnvOverride::set("GWT_TEST_GH", &fake_gh);
    let _mode = ScopedEnvOverride::set("GWT_FAKE_GH_MODE", "fail");

    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    Cache::new(issue_cache_root(&repo))
        .write_snapshot(&sample_issue_snapshot(
            43,
            "Cached issue",
            &["bug"],
            "Cached body",
            "2026-07-21T00:00:00Z",
        ))
        .expect("write cache fallback");
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    gwt::save_scheduler_prefs(
        &prefs_path,
        &gwt::SchedulerPrefs {
            enabled: false,
            legacy_git_launch_failure_migration_version:
                gwt::scheduler::LEGACY_GIT_LAUNCH_FAILURE_MIGRATION_VERSION,
            ..gwt::SchedulerPrefs::default()
        },
    )
    .expect("seed completed migration");
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let window_id = "tab-1::agent-43".to_string();
    runtime.pending_launch_feedback_contexts.insert(
        window_id.clone(),
        LaunchFeedbackContext {
            client_id: "__issue_monitor__".to_string(),
            title: "Issues".to_string(),
            scheduler_issue_number: Some(43),
            scheduler_delivery_id: None,
            scheduler_project_root: None,
            scheduler_session_mode: None,
            scheduler_autonomous_handoff: None,
            scheduler_autonomous_submit_started: false,
            scheduler_review_dispatch: false,
            pending_review_dispatch: None,
        },
    );
    let failure = legacy_scheduler_git_failure(&repo);

    let events = runtime.scheduler_agent_failed_result_events(
        &window_id,
        &failure,
        Some(43),
        Err(
            gwt::runtime_daemon_events::SchedulerControlPublishError::TransportUnavailable(
                "deterministic local fallback".to_string(),
            ),
        ),
    );
    let inbox = events
        .iter()
        .find_map(|event| match &event.event {
            BackendEvent::SchedulerInbox { items } => Some(items),
            _ => None,
        })
        .expect("Issues inbox");
    let item = inbox
        .iter()
        .find(|item| item.issue.number == 43)
        .expect("new failed row");
    assert_eq!(item.state, gwt::MonitorInboxState::AgentFailed);
    assert_eq!(item.error_message.as_deref(), Some(failure.as_str()));

    let persisted = gwt::load_scheduler_prefs(&prefs_path).expect("reload failed prefs");
    assert_eq!(
        persisted.legacy_git_launch_failure_migration_version,
        gwt::scheduler::LEGACY_GIT_LAUNCH_FAILURE_MIGRATION_VERSION
    );
    assert_eq!(persisted.failed_issues.len(), 1);
    assert_eq!(persisted.failed_issues[0].message, failure);
}

#[test]
fn app_runtime_agent_failed_rebases_concurrent_daemon_migration_before_fresh_failure() {
    struct PrefsLockContentionLayer {
        sender: Mutex<Option<mpsc::Sender<()>>>,
    }

    impl<S: Subscriber> Layer<S> for PrefsLockContentionLayer {
        fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
            let mut visitor = CaptureTracingVisitor::default();
            event.record(&mut visitor);
            if visitor.fields.get("operation").map(String::as_str) != Some("issue_monitor_prefs")
                || visitor.fields.get("error").map(String::as_str) != Some("file lock contended")
            {
                return;
            }
            if let Some(sender) = self.sender.lock().expect("contention sender").take() {
                let _ = sender.send(());
            }
        }
    }

    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _gh_lock = fake_gh_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let fake_gh = write_fake_gh_issue_list(temp.path());
    let _path = prepend_fake_gh_to_path(&fake_gh);
    let _gh = ScopedEnvOverride::set("GWT_TEST_GH", &fake_gh);
    let _mode = ScopedEnvOverride::set("GWT_FAKE_GH_MODE", "fail");

    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    Cache::new(issue_cache_root(&repo))
        .write_snapshot(&sample_issue_snapshot(
            43,
            "Cached issue",
            &["bug"],
            "Cached body",
            "2026-07-21T00:00:00Z",
        ))
        .expect("write cache fallback");
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    gwt::save_scheduler_prefs(&prefs_path, &legacy_scheduler_failed_prefs(&repo, 43))
        .expect("seed legacy prefs");
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let window_id = "tab-1::agent-43".to_string();
    runtime.pending_launch_feedback_contexts.insert(
        window_id.clone(),
        LaunchFeedbackContext {
            client_id: "__issue_monitor__".to_string(),
            title: "Issues".to_string(),
            scheduler_issue_number: Some(43),
            scheduler_delivery_id: None,
            scheduler_project_root: None,
            scheduler_session_mode: None,
            scheduler_autonomous_handoff: None,
            scheduler_autonomous_submit_started: false,
            scheduler_review_dispatch: false,
            pending_review_dispatch: None,
        },
    );
    let failure = legacy_scheduler_git_failure(&repo);

    let lock = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(prefs_path.with_extension("lock"))
        .expect("open Issues prefs lock");
    lock.lock_exclusive().expect("hold Issues prefs lock");
    let (contention_tx, contention_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let writer_window = window_id.clone();
    let writer_failure = failure.clone();
    let writer_repo = repo.clone();
    let writer_env = gwt_core::env::overrides();
    let writer = thread::spawn(move || {
        let _writer_env = writer_env.install();
        // Keep callsite interest dynamic if a subscriber-free sibling registers the WARN first.
        let _interest_guard = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
        let subscriber = tracing_subscriber::registry().with(PrefsLockContentionLayer {
            sender: Mutex::new(Some(contention_tx)),
        });
        let events = tracing::subscriber::with_default(subscriber, || {
            runtime.scheduler_agent_failed_result_events(
                &writer_window,
                &writer_failure,
                Some(43),
                Err(
                    gwt::runtime_daemon_events::SchedulerControlPublishError::TransportUnavailable(
                        format!("deterministic local fallback for {}", writer_repo.display()),
                    ),
                ),
            )
        });
        done_tx.send(events).expect("return GUI events");
    });

    let coordinated = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        gwt_core::test_support::recv_event(&contention_rx, "GUI writer contended on prefs lock");
        assert!(
            matches!(done_rx.try_recv(), Err(mpsc::TryRecvError::Empty)),
            "GUI writer must not complete while the transaction lock remains held"
        );

        let profile = sample_scheduler_launch_profile();
        let reviewing = scheduler_autonomous_record(42, gwt::AutonomousPhase::Reviewing, 2);
        let implementing = scheduler_autonomous_record(99, gwt::AutonomousPhase::Implementing, 1);
        let migrated = gwt::SchedulerPrefs {
            max_active_agents_mode: gwt::scheduler::SchedulerMaxActiveMode::Manual,
            enabled: true,
            max_active_agents: 4,
            priority_order: vec![99, 42],
            launch_profile: Some(profile.clone()),
            merged_issues: vec![88].into(),
            autonomous_mode: true,
            autonomous_tuning: gwt::scheduler::AutonomousTuning {
                max_attempts: 9,
                ..gwt::scheduler::AutonomousTuning::default()
            },
            autonomous_records: vec![reviewing.clone(), implementing.clone()],
            ..gwt::SchedulerPrefs::default()
        };
        fs::write(
            &prefs_path,
            serde_json::to_vec_pretty(&migrated).expect("serialize migrated prefs"),
        )
        .expect("commit daemon migration while GUI waits");
        (profile, reviewing, implementing)
    }));
    let unlocked = FileExt::unlock(&lock);
    drop(lock);
    let joined = writer.join();
    let (profile, reviewing, implementing) =
        coordinated.unwrap_or_else(|panic| std::panic::resume_unwind(panic));
    unlocked.expect("release Issues prefs lock");
    joined.expect("GUI writer thread");
    let events = done_rx
        .try_recv()
        .expect("joined GUI writer returned events after unlock");
    let inbox = events
        .iter()
        .find_map(|event| match &event.event {
            BackendEvent::SchedulerInbox { items } => Some(items),
            _ => None,
        })
        .expect("Issues inbox");
    let item = inbox
        .iter()
        .find(|item| item.issue.number == 43)
        .unwrap_or_else(|| panic!("fresh failed row; events={events:#?}"));
    assert_eq!(item.state, gwt::MonitorInboxState::AgentFailed);
    assert_eq!(item.error_message.as_deref(), Some(failure.as_str()));

    let persisted = gwt::load_scheduler_prefs(&prefs_path).expect("reload committed prefs");
    assert_eq!(
        persisted.legacy_git_launch_failure_migration_version,
        gwt::scheduler::LEGACY_GIT_LAUNCH_FAILURE_MIGRATION_VERSION,
        "the stale GUI cannot roll the daemon migration marker back"
    );
    assert_eq!(persisted.failed_issues.len(), 1);
    assert_eq!(persisted.failed_issues[0].message, failure);
    assert!(persisted.enabled, "latest daemon config is preserved");
    assert_eq!(persisted.max_active_agents, 4);
    assert_eq!(persisted.priority_order, vec![99, 42]);
    assert!(persisted.autonomous_mode);
    assert_eq!(persisted.launch_profile, Some(profile));
    assert_eq!(persisted.autonomous_tuning.max_attempts, 9);
    assert_eq!(persisted.merged_issues, vec![88]);
    assert_eq!(
        persisted.autonomous_records,
        vec![reviewing, implementing],
        "the actual GUI final writer must not roll back daemon lifecycle records"
    );
}

#[test]
fn app_runtime_rebase_keeps_equal_marker_disk_only_fresh_failures() {
    // Keep the persistence assertions independent of scheduler and filesystem delays.
    let operation_now = gwt_core::operation_deadline::now();
    let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(operation_now);
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let prefs_path = temp.path().join("issue-monitor.json");
    let fresh_failure = legacy_scheduler_git_failure(temp.path());
    let disk = gwt::SchedulerPrefs {
        failed_issues: vec![
            gwt::SchedulerFailedIssue {
                issue_number: 43,
                message: fresh_failure.clone(),
                window_id: None,
            },
            gwt::SchedulerFailedIssue {
                issue_number: 99,
                message: "unrelated failure".to_string(),
                window_id: Some("tab-1::agent-99".to_string()),
            },
        ],
        ..gwt::SchedulerPrefs::default()
    };
    gwt::save_scheduler_prefs(&prefs_path, &disk).expect("seed equal-marker disk failures");
    let mut stale = test_monitor_with_prefs(
        gwt::SchedulerConfig::default(),
        gwt::SchedulerPrefs::default(),
    );

    super::super::rebase_mutate_and_persist_scheduler_state(&prefs_path, &mut stale, |_| {})
        .expect("GUI rebase commits");

    let persisted = gwt::load_scheduler_prefs(&prefs_path).expect("reload committed prefs");
    for prefs in [&persisted, &stale.prefs()] {
        assert_eq!(
            prefs.legacy_git_launch_failure_migration_version,
            gwt::scheduler::LEGACY_GIT_LAUNCH_FAILURE_MIGRATION_VERSION
        );
        assert_eq!(prefs.failed_issues, disk.failed_issues);
    }
}

#[test]
fn app_runtime_rebase_recovers_malformed_prefs_from_current_state() {
    // This asserts durable recovery, not filesystem speed under load.
    let operation_now = gwt_core::operation_deadline::now();
    let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(operation_now);
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let prefs_path = temp.path().join("issue-monitor.json");
    fs::write(&prefs_path, b"{").expect("seed malformed prefs");
    let mut current = test_monitor_with_prefs(
        gwt::SchedulerConfig::default(),
        gwt::SchedulerPrefs {
            enabled: true,
            merged_issues: vec![88].into(),
            ..gwt::SchedulerPrefs::default()
        },
    );

    super::super::rebase_mutate_and_persist_scheduler_state(&prefs_path, &mut current, |monitor| {
        monitor.set_max_active_agents(4)
    })
    .expect("GUI rebase recovers malformed prefs and commits");

    let persisted = gwt::load_scheduler_prefs(&prefs_path).expect("recovered GUI prefs");
    assert!(persisted.enabled);
    assert_eq!(persisted.max_active_agents, 4);
    assert_eq!(persisted.merged_issues, vec![88]);
    let quarantines = fs::read_dir(temp.path())
        .expect("read prefs directory")
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("issue-monitor.json.corrupt-")
        })
        .map(|entry| entry.path())
        .collect::<Vec<_>>();
    assert_eq!(quarantines.len(), 1);
    assert_eq!(fs::read(&quarantines[0]).expect("read quarantine"), b"{");
}

#[test]
fn local_fallback_transaction_preserves_the_background_worker_deadline() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let prefs_path = temp.path().join("issue-monitor.json");
    let prefs = gwt::SchedulerPrefs {
        enabled: true,
        ..gwt::SchedulerPrefs::default()
    };
    gwt::save_scheduler_prefs(&prefs_path, &prefs).expect("seed prefs");
    let mut monitor = test_monitor_with_prefs(gwt::SchedulerConfig::default(), prefs);
    let background_deadline = gwt_core::test_support::hang_deadline();
    let _deadline =
        gwt_core::operation_deadline::ScopedOperationDeadline::enter(background_deadline);

    let observed =
        super::super::try_rebase_mutate_and_persist_scheduler_state_without_authority_fence(
            &prefs_path,
            &mut monitor,
            |_| gwt_core::operation_deadline::current(),
        )
        .expect("fallback transaction");

    assert_eq!(
        observed,
        Some(background_deadline),
        "the GUI-local 250 ms bound must not shorten a background worker deadline"
    );
}

#[test]
fn gui_scan_preparation_does_not_hold_the_prefs_lock() {
    let _subscriber =
        tracing::subscriber::set_default(tracing_subscriber::fmt().with_test_writer().finish());
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let _budget = super::super::ScopedLocalSchedulerPrefsTimeout::set(
        super::super::TEST_SCHEDULER_FALLBACK_COMMIT_TIMEOUT,
    );
    let prefs_path = temp.path().join("issue-monitor.json");
    let prefs = gwt::SchedulerPrefs::default();
    gwt::save_scheduler_prefs(&prefs_path, &prefs).unwrap();
    let mut monitor = test_monitor_with_prefs(gwt::SchedulerConfig::default(), prefs);

    let prepare = |proposal: &mut gwt::SchedulerState| {
        // Observe a deliberately slow read phase without asserting its
        // wall-clock duration. The lock assertion is independent of time.
        let preparing = Instant::now();
        thread::sleep(Duration::from_secs(1));
        tracing::info!(
            preparation_ms = preparing.elapsed().as_secs_f64() * 1000.0,
            "Issue #5447 controlled scan preparation"
        );
        let lock = gwt_core::operation_deadline::NamedFileLock::try_acquire(
            &prefs_path.with_extension("lock"),
            "gui_scan_test",
        );
        proposal.set_enabled(true);
        match lock {
            Ok(lock) => {
                lock.unlock().unwrap();
                true
            }
            Err(_) => false,
        }
    };
    assert!(
        super::super::rebase_mutate_and_persist_scheduler_state(
            &prefs_path,
            &mut monitor,
            prepare,
        )
        .unwrap(),
        "observer scan preparation must leave the writer lock available"
    );
    assert!(
        super::super::prepare_and_persist_scheduler_scan_without_authority_fence(
            &prefs_path,
            &mut monitor,
            prepare,
        )
        .unwrap(),
        "fallback scan preparation must leave the writer lock available"
    );
    assert!(gwt::load_scheduler_prefs(&prefs_path).unwrap().enabled);
}

#[test]
fn gui_scan_rejects_a_snapshot_changed_during_preparation() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let _budget = super::super::ScopedLocalSchedulerPrefsTimeout::set(
        super::super::TEST_SCHEDULER_FALLBACK_COMMIT_TIMEOUT,
    );
    let prefs_path = temp.path().join("issue-monitor.json");
    let prefs = gwt::SchedulerPrefs::default();
    gwt::save_scheduler_prefs(&prefs_path, &prefs).unwrap();
    let mut monitor = test_monitor_with_prefs(gwt::SchedulerConfig::default(), prefs);

    let error = super::super::rebase_mutate_and_persist_scheduler_state(
        &prefs_path,
        &mut monitor,
        |proposal| {
            gwt::try_mutate_scheduler_prefs(&prefs_path, |disk| {
                disk.priority_order = vec![5447];
                Ok(())
            })
            .expect("a daemon commit must be able to run during GUI preparation");
            proposal.set_enabled(true);
        },
    )
    .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock);
    let persisted = gwt::load_scheduler_prefs(&prefs_path).unwrap();
    assert!(!persisted.enabled);
    assert_eq!(persisted.priority_order, vec![5447]);
    assert_eq!(monitor.prefs(), persisted);
}

#[test]
fn gui_scan_rechecks_daemon_authority_after_preparation() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let _budget = super::super::ScopedLocalSchedulerPrefsTimeout::set(
        super::super::TEST_SCHEDULER_FALLBACK_COMMIT_TIMEOUT,
    );
    let prefs_path = temp.path().join("issue-monitor.json");
    let prefs = gwt::SchedulerPrefs::default();
    gwt::save_scheduler_prefs(&prefs_path, &prefs).unwrap();
    let before = fs::read(&prefs_path).unwrap();
    let mut monitor = test_monitor_with_prefs(gwt::SchedulerConfig::default(), prefs);

    let error = super::super::prepare_and_persist_scheduler_scan_without_authority_fence(
        &prefs_path,
        &mut monitor,
        |proposal| {
            gwt::persist_scheduler_authority_fence(
                &prefs_path,
                &gwt::SchedulerAuthorityFence::current_process(),
            )
            .unwrap();
            proposal.set_enabled(true);
        },
    )
    .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock);
    assert_eq!(fs::read(&prefs_path).unwrap(), before);
    assert!(!monitor.prefs().enabled);
}

#[test]
fn gui_scan_retries_a_concurrent_control_without_waiting_for_the_next_scan() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let _budget = super::super::ScopedLocalSchedulerPrefsTimeout::set(
        super::super::TEST_SCHEDULER_FALLBACK_COMMIT_TIMEOUT,
    );
    let prefs_path = temp.path().join("issue-monitor.json");
    let prefs = gwt::SchedulerPrefs {
        launched_issues: vec![gwt::SchedulerLaunchedIssue {
            issue_number: 42,
            window_id: "tab-1::agent-42".to_string(),
        }],
        ..gwt::SchedulerPrefs::default()
    };
    gwt::save_scheduler_prefs(&prefs_path, &prefs).unwrap();
    let mut monitor = test_monitor_with_prefs(gwt::SchedulerConfig::default(), prefs);
    let now = "2026-10-15T00:00:00Z";
    monitor.record_window_snapshot(gwt::SchedulerWindowSnapshot {
        project_tab_id: "tab-1".to_string(),
        observed_at: now.to_string(),
        windows: Vec::new(),
    });
    let mut attempts = 0;

    super::super::prepare_and_persist_scheduler_scan_without_authority_fence(
        &prefs_path,
        &mut monitor,
        |proposal| {
            attempts += 1;
            assert_eq!(
                proposal.classify_idle_windows(&BTreeMap::new(), now).len(),
                1,
                "each attempt must retain the observed canvas for slot recovery",
            );
            if attempts == 1 {
                gwt::try_mutate_scheduler_prefs(&prefs_path, |disk| {
                    disk.priority_order = vec![5447];
                    Ok(())
                })
                .unwrap();
            }
            proposal.set_enabled(true);
        },
    )
    .unwrap();

    assert_eq!(attempts, 2);
    let persisted = gwt::load_scheduler_prefs(&prefs_path).unwrap();
    assert_eq!(persisted.priority_order, vec![5447]);
    assert!(persisted.enabled);
    assert_eq!(monitor.prefs(), persisted);
}

#[test]
fn sibling_gui_fallback_transactions_keep_the_250ms_lock_budget_inside_a_longer_scan_deadline() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let prefs = gwt::SchedulerPrefs {
        enabled: true,
        ..gwt::SchedulerPrefs::default()
    };
    gwt::save_scheduler_prefs(&prefs_path, &prefs).expect("seed prefs");
    let before = fs::read(&prefs_path).expect("read seeded prefs");
    let lock = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(prefs_path.with_extension("lock"))
        .expect("open prefs lock");
    lock.lock_exclusive().expect("hold prefs lock");
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    runtime.scheduler_fallback_commit_timeout = super::super::SCHEDULER_FALLBACK_COMMIT_TIMEOUT;
    let mut monitor = test_monitor_with_prefs(gwt::SchedulerConfig::default(), prefs);
    let scan_deadline = gwt_core::test_support::hang_deadline();
    let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(scan_deadline);

    let started = Instant::now();
    let rebase_mutated =
        super::super::rebase_mutate_and_persist_scheduler_state(&prefs_path, &mut monitor, |_| {
            true
        });
    let control = runtime.commit_local_scheduler_control_for_project(&repo, |_| ());
    let authorizing = runtime
        .commit_local_scheduler_authorizing_control(&runtime.test_context(), |_| {
            Ok::<_, String>(())
        });
    let elapsed = started.elapsed();
    FileExt::unlock(&lock).expect("release prefs lock");

    assert!(
        // test-hygiene: allow-wall-clock-deadline The other bound is the hang guard itself, so any load leaves room between the two.
        elapsed < gwt_core::deadline_budget::HANG_GUARD / 2,
        "GUI fallback transactions outlived their cumulative short lock budget: {elapsed:?}"
    );
    assert!(
        rebase_mutated.is_err(),
        "timed-out rebase must fail closed without running its mutation"
    );
    assert!(
        control.is_err(),
        "timed-out control commit must fail closed"
    );
    assert!(
        authorizing.is_err(),
        "timed-out authorizing commit must fail closed"
    );
    assert_eq!(
        fs::read(&prefs_path).expect("reload prefs"),
        before,
        "timed-out GUI fallback transactions must be zero-write"
    );
}

#[test]
fn app_runtime_initial_recovery_keeps_legacy_failure_migration_unapplied() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    // Keep durable recovery assertions independent of CI fsync latency.
    let _budget = super::super::ScopedLocalSchedulerPrefsTimeout::set(
        super::super::TEST_SCHEDULER_FALLBACK_COMMIT_TIMEOUT,
    );
    let prefs_path = temp.path().join("issue-monitor.json");
    fs::write(&prefs_path, b"{").expect("seed malformed prefs");

    let (monitor, ()) =
        super::super::load_mutate_and_persist_scheduler_state(&prefs_path, |monitor| {
            monitor.set_enabled(true)
        });

    let persisted = gwt::load_scheduler_prefs(&prefs_path).expect("recovered GUI prefs");
    assert!(persisted.enabled);
    assert!(monitor.prefs().enabled);
    assert_eq!(
        persisted.legacy_git_launch_failure_migration_version, 0,
        "recovery without a valid in-memory snapshot must wait for a successful live scan"
    );
}

#[test]
fn app_runtime_gui_rebase_uses_latest_disk_config_and_autonomous_records() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    // Rebase assertions depend on a successful commit, not CI fsync latency.
    let _budget = super::super::ScopedLocalSchedulerPrefsTimeout::set(
        super::super::TEST_SCHEDULER_FALLBACK_COMMIT_TIMEOUT,
    );
    let prefs_path = temp.path().join("issue-monitor.json");
    let stale_record = scheduler_autonomous_record(42, gwt::AutonomousPhase::Implementing, 1);
    let reviewing = scheduler_autonomous_record(42, gwt::AutonomousPhase::Reviewing, 2);
    let disk_only = scheduler_autonomous_record(99, gwt::AutonomousPhase::Implementing, 3);
    let disk = gwt::SchedulerPrefs {
        max_active_agents_mode: gwt::scheduler::SchedulerMaxActiveMode::Manual,
        enabled: true,
        max_active_agents: 4,
        priority_order: vec![99, 42],
        merged_issues: vec![88].into(),
        autonomous_mode: true,
        autonomous_tuning: gwt::scheduler::AutonomousTuning {
            max_attempts: 9,
            ..gwt::scheduler::AutonomousTuning::default()
        },
        autonomous_records: vec![reviewing.clone(), disk_only.clone()],
        ..gwt::SchedulerPrefs::default()
    };
    gwt::save_scheduler_prefs(&prefs_path, &disk).expect("seed latest daemon state");
    let mut stale = test_monitor_with_prefs(
        gwt::SchedulerConfig::default(),
        gwt::SchedulerPrefs {
            max_active_agents_mode: gwt::scheduler::SchedulerMaxActiveMode::Manual,
            enabled: false,
            max_active_agents: 1,
            priority_order: vec![42],
            merged_issues: vec![77].into(),
            autonomous_mode: false,
            autonomous_records: vec![stale_record],
            ..gwt::SchedulerPrefs::default()
        },
    );

    super::super::rebase_mutate_and_persist_scheduler_state(&prefs_path, &mut stale, |_| {})
        .expect("GUI rebase commits");

    let persisted = gwt::load_scheduler_prefs(&prefs_path).expect("reload GUI rebase");
    for prefs in [&persisted, &stale.prefs()] {
        assert!(prefs.enabled, "latest disk enabled flag wins");
        assert_eq!(prefs.max_active_agents, 4);
        assert_eq!(prefs.priority_order, vec![99, 42]);
        assert!(prefs.autonomous_mode);
        assert_eq!(prefs.autonomous_tuning.max_attempts, 9);
        assert_eq!(prefs.merged_issues, vec![77, 88], "merged state is unioned");
        assert_eq!(
            prefs.autonomous_records,
            vec![reviewing.clone(), disk_only.clone()],
            "GUI observer takes the latest disk record for the same key"
        );
    }
}

#[test]
fn app_runtime_scheduler_reorder_persists_and_reorders_cached_inbox() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _gh_lock = fake_gh_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let fake_gh = write_fake_gh_issue_list(temp.path());
    let _path = prepend_fake_gh_to_path(&fake_gh);
    let _mode = ScopedEnvOverride::set("GWT_FAKE_GH_MODE", "fail");

    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let cache = Cache::new(issue_cache_root(&repo));
    for number in [3165, 3166, 3167] {
        cache
            .write_snapshot(&sample_issue_snapshot(
                number,
                &format!("Issue {number}"),
                &["bug"],
                "Issue body",
                "2026-06-23T00:00:00Z",
            ))
            .expect("write issue cache");
    }
    gwt::save_scheduler_prefs(
        &gwt::scheduler_prefs_path_for_repo_path(&repo),
        &queued_scheduler_prefs(&[3165, 3166, 3167]),
    )
    .expect("seed explicitly queued issues");
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let (proxy, recorded) = AppEventProxy::stub();
    runtime.proxy = proxy;

    // Issue #5083: both writers must preserve the most recently accepted order,
    // including when the GUI was initialized before the CLI changed it.
    let mut env = gwt::cli::TestEnv::new(repo.clone());
    let assert_saved_order = |env: &mut gwt::cli::TestEnv, expected: &[u64]| {
        env.stdout.clear();
        assert_eq!(
            gwt::cli::run(
                env,
                gwt::cli::CliCommand::Issue(gwt::cli::IssueCommand::MonitorStatus {
                    project_root: Some(repo.clone()),
                }),
            )
            .expect("read CLI monitor status"),
            0
        );
        let status: serde_json::Value = serde_json::from_slice(&env.stdout).unwrap();
        assert_eq!(status["priority_order"], serde_json::json!(expected));
        let prefs = gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&repo))
            .expect("load Issues prefs");
        assert_eq!(prefs.priority_order, expected);
        assert_eq!(
            prefs.terminal_queues[&gwt::process::current_hostname()]
                .entries
                .iter()
                .map(|entry| entry.number)
                .collect::<Vec<_>>(),
            expected
        );
    };
    assert_eq!(
        gwt::cli::run(
            &mut env,
            gwt::cli::CliCommand::Issue(gwt::cli::IssueCommand::MonitorPrioritySet {
                project_root: Some(repo.clone()),
                expected_priority_order: None,
                reason: None,
                issue_numbers: vec![3167, 3165, 3166],
            }),
        )
        .expect("CLI priority set"),
        0
    );
    assert_saved_order(&mut env, &[3167, 3165, 3166]);

    assert!(runtime
        .handle_frontend_event(
            "client-1".to_string(),
            FrontendEvent::SchedulerQueueMove {
                issue_number: 3166,
                position: 0,
            },
        )
        .is_empty());
    // Issue #7782: the move commits on the blocking lane, so the saved order is
    // readable only after that worker's completion reaches the runtime.
    assert_saved_order(&mut env, &[3167, 3165, 3166]);
    tasks.lock().unwrap().pop().expect("lane worker")();
    let UserEvent::SchedulerLaneControlPrepared(prepared) = recorded.lock().unwrap().pop().unwrap()
    else {
        panic!("queue move completion expected");
    };
    let move_events = runtime.scheduler_lane_control_prepared_events(*prepared);
    assert!(move_events.iter().any(|event| matches!(
        &event.event,
        BackendEvent::SchedulerQueueResult { error: None, .. }
    )));
    assert_saved_order(&mut env, &[3166, 3167, 3165]);

    // pm-agent FR-016: a person put #3166 there, so the command does not start
    // another task before it. What nobody moved is free.
    for (position, code, expected) in [
        (
            gwt::cli::SchedulerPriorityPosition::Head,
            1,
            [3166, 3167, 3165],
        ),
        (
            gwt::cli::SchedulerPriorityPosition::Index(1),
            0,
            [3166, 3165, 3167],
        ),
    ] {
        assert_eq!(
            gwt::cli::run(
                &mut env,
                gwt::cli::CliCommand::Issue(gwt::cli::IssueCommand::MonitorPriorityMove {
                    project_root: Some(repo.clone()),
                    expected_priority_order: None,
                    reason: None,
                    number: 3165,
                    position,
                }),
            )
            .expect("CLI priority move"),
            code
        );
        assert_saved_order(&mut env, &expected);
    }

    let events = runtime.handle_frontend_event(
        "client-1".to_string(),
        FrontendEvent::ReorderSchedulerIssues {
            issue_numbers: vec![3167, 3165, 3166],
        },
    );

    let inbox = events
        .iter()
        .find_map(|event| match &event.event {
            BackendEvent::SchedulerInbox { items } => Some(items),
            _ => None,
        })
        .expect("Issues inbox");
    let visible_numbers: Vec<u64> = inbox.iter().map(|item| item.issue.number).collect();
    assert_eq!(visible_numbers, vec![3167, 3165, 3166]);
    assert_saved_order(&mut env, &[3167, 3165, 3166]);
}

#[test]
fn app_runtime_scheduler_auto_launch_uses_start_with_last_settings() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());

    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    gwt::save_scheduler_prefs(
        &gwt::scheduler_prefs_path_for_repo_path(&repo),
        &gwt::SchedulerPrefs {
            max_active_agents_mode: gwt::scheduler::SchedulerMaxActiveMode::Manual,
            max_active_agents: 1,
            ..Default::default()
        },
    )
    .expect("seed positive Monitor pane capacity");
    let sessions_dir = temp.path().join("sessions");
    fs::create_dir_all(&sessions_dir).expect("create sessions dir");
    let mut previous = gwt_agent::Session::new(&repo, "develop", gwt_agent::AgentId::Codex);
    previous.model = Some("gpt-5.5".to_string());
    previous.reasoning_level = Some("high".to_string());
    previous.skip_permissions = true;
    previous.save(&sessions_dir).expect("save previous session");

    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (mut runtime, recorded_events) =
        sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));

    let (spawner, queued) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    runtime.auto_launch_scheduler_delivery_events_for_project(
        &repo,
        3165,
        LinkedIssueKind::Spec,
        None,
        gwt::SchedulerLaunchSessionStrategy::ResumeIfSafe,
    );
    let events = commit_issue4803_monitor_preparation(&mut runtime, &queued, &recorded_events);

    assert!(events.iter().any(|event| {
        matches!(
            &event.event,
            BackendEvent::SchedulerToast { message, issue_number, .. }
                if message == "Issues launch requested" && *issue_number == Some(3165)
        )
    }));
    assert!(
        runtime
            .project_state(&runtime.test_context())
            .expect("test project state")
            .launch_wizard
            .is_none(),
        "auto launch with last settings must not open the Launch Agent window"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event.event, BackendEvent::LaunchWizardState { .. })),
        "silent auto launch must not broadcast LaunchWizardState"
    );
    assert!(
        runtime
            .pending_launch_feedback_contexts
            .values()
            .any(|context| context.scheduler_issue_number == Some(3165)),
        "auto launch errors must be wired back to Issues"
    );
    let workspace = events
        .iter()
        .find_map(|event| match &event.event {
            BackendEvent::WorkspaceState { workspace } => Some(workspace),
            _ => None,
        })
        .expect("workspace broadcast");
    let agent_window = workspace.tabs[0]
        .workspace
        .windows
        .iter()
        .find(|window| window.preset == WindowPreset::Agent)
        .expect("silent auto launch agent window");
    assert_eq!(agent_window.agent_id.as_deref(), Some("codex"));
    assert!(
        runtime.has_pending_agent_launch_worker(&agent_window.id),
        "initial launch must remain registered until its worker completion is applied"
    );
}

#[test]
fn issue_5140_expired_fallback_delivery_does_not_authorize_a_window() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let mut monitor = test_monitor(gwt::SchedulerConfig {
        enabled: true,
        ..gwt::SchedulerConfig::default()
    });
    monitor.terminal_queue_push(&[42], "operator", "2000-01-01T00:00:00Z");
    monitor.record_candidate(gwt::SchedulerIssue {
        author_login: None,
        number: 42,
        title: "Expired windowless delivery".to_string(),
        labels: Vec::new(),
        state: gwt::SchedulerIssueState::Open,
        body: None,
        url: None,
        readiness: gwt::SchedulerReadiness::NotApplicable,
        updated_at: None,
    });
    assert!(monitor.apply_confirmed_claim(
        42,
        "claim-42",
        "host/session",
        "effect-42",
        "2000-01-01T00:00:00Z",
    ));
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    gwt::save_scheduler_prefs(&prefs_path, &monitor.prefs()).expect("seed expired delivery");
    let input = gwt::project_runtime::installation::SchedulerLaunchClaimInput {
        project_root: repo.clone(),
        issue_number: 42,
        delivery_id: "launch:effect-42".into(),
        materializer_window_id: "tab-1::agent-1".into(),
        materializer_id: "expired-transport-model".into(),
        materializer_pid: std::process::id(),
        fallback_timeout: gwt_core::deadline_budget::HANG_GUARD,
        snapshot: Some(gwt::SchedulerWindowSnapshot {
            project_tab_id: "tab-1".into(),
            observed_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
            windows: Vec::new(),
        }),
        snapshot_tabs: std::collections::BTreeSet::from(["tab-1".into()]),
    };
    assert!(!input.claim().expect("canonical fallback claim"));
    let prefs = gwt::load_scheduler_prefs(&prefs_path).expect("reload committed state");
    assert!(prefs.pending_launch_deliveries.is_empty());
    assert!(prefs.failed_issues.iter().any(|failure| {
        failure.issue_number == 42 && failure.message.contains("launch:effect-42")
    }));
}

#[test]
fn issue_7087_open_project_reconnects_after_daemon_restart_and_materializes_delivery() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = gwt_core::test_support::socket_tempdir().expect("fixture home");
    let _home = ScopedGwtHome::set(temp.path());
    // The subscribers resolve their endpoints on their own OS threads, which
    // inherit this thread's overrides when they start.
    let _codex_home = ScopedEnvOverride::set("CODEX_HOME", temp.path().join(".codex"));
    let _session = ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_ID_ENV);
    let _session_runtime = ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV);
    let _ready_nonce = ScopedEnvOverride::unset(gwt_agent::GWT_CONTINUE_WORK_READY_NONCE_ENV);
    let mut fixture = monitor_relaunch_fixture(
        temp.path(),
        "materializer-restart",
        MonitorProviderConversationFixture::Present,
        MonitorNativeHolderFixture::None,
        true,
    );
    let root = fixture.project_root.clone();
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&root);
    let mut prefs = gwt::load_scheduler_prefs(&prefs_path).unwrap();
    prefs.enabled = true;
    gwt::save_scheduler_prefs(&prefs_path, &prefs).unwrap();
    let original_owner = start_monitor_relaunch_owner(&mut fixture, false);
    let original_endpoint = gwt::daemon_publisher::resolve_project_daemon_endpoint(&root)
        .unwrap()
        .unwrap();
    let context = fixture.runtime.test_context();
    let recorded = fixture.recorded_events.clone();
    let status = |owner: &gwt::project_runtime::test_support::ProjectOwnerHarness| {
        owner
            .monitor_status()
            .expect("the actual daemon projection")
    };
    let scan_until = |owner: &gwt::project_runtime::test_support::ProjectOwnerHarness,
                      label: &str,
                      ready: &dyn Fn() -> bool| {
        // test-hygiene: allow-wall-clock-deadline Bounds actual socket/scan progress; observed state establishes ordering.
        let deadline = Instant::now() + Duration::from_secs(30);
        while !ready() {
            assert!(
                // test-hygiene: allow-wall-clock-deadline This hang guard cannot establish subscription readiness.
                Instant::now() < deadline,
                "timed out waiting for {label}"
            );
            // SPEC #4740: the test judges the committed control, not how fast it commits.
            let _control = gwt_core::deadline_budget::ScopedDeadlineBudget::hang_guard(
                &gwt::daemon_publisher::DURABLE_SCHEDULER_CONTROL_BUDGET,
            );
            gwt::daemon_publisher::publish_durable_scheduler_control(
                &root,
                gwt::runtime_daemon_events::scheduler_payload(
                    "control",
                    serde_json::json!({"scan_now": {}}),
                    std::process::id(),
                ),
            )
            .expect("request the actual Monitor scan");
            owner_fixture_block_on(owner.wait_monitor_idle()).unwrap();
            thread::yield_now();
        }
    };
    let has_delivery = || {
        recorded.lock().unwrap().iter().any(|event| {
            matches!(
                recorded_project_payload(event),
                UserEvent::SchedulerLaunchRequest {
                    issue_number: 3165,
                    ..
                }
            )
        })
    };
    fixture.runtime.deferred_scheduler_launches = Some(Vec::new());
    fixture.runtime.startup_generation_reaper_pending = false;
    fixture.runtime.pending_startup_restore_log = None;
    // Keep the fixture's already-running owner; do not execute the unrelated
    // background ensure intent while testing this GUI subscription boundary.
    fixture.runtime.blocking_tasks = BlockingTaskSpawner::queued().0;
    let mut subscribers = crate::BoardDaemonSubscriberRegistry::default();
    subscribers.sync(&fixture.runtime, fixture.runtime.proxy.clone());
    scan_until(&original_owner, "the original GUI observer", &|| {
        status(&original_owner).is_some_and(|status| {
            status["gui_action"] == gwt::scheduler::GUI_MATERIALIZER_RECONNECT_ACTION
        })
    });
    assert!(!fixture.runtime.scheduler_materializer_ready());
    assert!(subscribers.subscribers.values().all(|(_, ready, _)| !ready));
    assert!(fixture.runtime.runtimes.is_empty());
    fixture.runtime.test_project_owners.remove(&root);
    let Ok(original_owner) = Arc::try_unwrap(original_owner) else {
        panic!("the fixture must release its exact original owner");
    };
    owner_fixture_block_on(original_owner.shutdown());
    recorded.lock().unwrap().clear();

    // Preserve the GUI, its pending startup admission, and its registry while
    // the real daemon listener restarts and publishes a fresh credential.
    let restarted_owner = start_monitor_relaunch_owner(&mut fixture, false);
    let restarted_endpoint = gwt::daemon_publisher::resolve_project_daemon_endpoint(&root)
        .unwrap()
        .unwrap();
    assert_ne!(original_endpoint.auth_token, restarted_endpoint.auth_token);
    assert_eq!(fixture.runtime.test_context(), context);
    // No registry sync here: the same observer must rediscover the new daemon.
    scan_until(
        &restarted_owner,
        "the GUI observer after host restart",
        &|| {
            status(&restarted_owner).is_some_and(|status| {
                status["gui_action"] == gwt::scheduler::GUI_MATERIALIZER_RECONNECT_ACTION
            })
        },
    );
    assert_eq!(
        status(&restarted_owner).expect("reconnected observer status")["stall_reason"],
        "gui_disconnected"
    );
    assert!(fixture.runtime.runtimes.is_empty());
    assert!(!has_delivery(), "an observer cannot authorize a launch");

    let callback_context = context.clone();
    let proxy = fixture.runtime.proxy.clone();
    let resolver_root = root.clone();
    let observation = gwt::daemon_subscriber::DaemonSubscriber::spawn_with_resolver(
        move || {
            gwt::daemon_publisher::resolve_project_daemon_endpoint(&resolver_root)?
                .ok_or_else(|| "project daemon is unavailable".into())
        },
        crate::daemon_subscriber_channels(),
        move |channel, payload| {
            // The actual daemon shares this test PID. This observer uses a
            // distinct logical GUI PID only to avoid suppressing its echoes;
            // materialization authority belongs exclusively to the real registry.
            crate::dispatch_daemon_project_event(&proxy, &callback_context, &channel, payload, 0);
        },
    );
    scan_until(&restarted_owner, "the read-only callback observer", &|| {
        recorded.lock().unwrap().iter().any(|event| {
            matches!(
                recorded_project_payload(event),
                UserEvent::SchedulerDaemonStatus { .. }
            )
        })
    });
    assert!(
        !has_delivery(),
        "both observers still lack materializer authority"
    );
    let proxy = fixture.runtime.proxy.clone();
    let mut outbound = Vec::new();
    crate::dispatch_startup_auto_resume_admission_prepared(
        &mut fixture.runtime,
        super::super::StartupAutoResumeAdmissionPrepared {
            sessions: Vec::new(),
        },
        &mut subscribers,
        proxy,
        |events| outbound.extend(events),
    );
    assert!(fixture.runtime.scheduler_materializer_ready());
    assert!(
        subscribers.subscribers.values().all(|(_, ready, _)| *ready),
        "startup admission must promote the retained GUI observer to materializer"
    );
    scan_until(
        &restarted_owner,
        "the promoted materializer delivery",
        &has_delivery,
    );
    assert_ne!(
        status(&restarted_owner).expect("promoted materializer status")["stall_reason"],
        "gui_disconnected"
    );
    let launch = {
        let mut events = recorded.lock().unwrap();
        let index = events
            .iter()
            .position(|event| {
                matches!(
                    recorded_project_payload(event),
                    UserEvent::SchedulerLaunchRequest { .. }
                )
            })
            .unwrap();
        into_recorded_project_payload(events.remove(index))
    };
    let UserEvent::SchedulerLaunchRequest {
        project_root,
        issue_number,
        linked_issue_kind,
        delivery_id,
        launch_session_strategy,
        ..
    } = launch
    else {
        unreachable!("matched actual subscriber delivery")
    };
    assert_eq!(project_root, root);
    assert_eq!(delivery_id, fixture.delivery_id);
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    fixture.runtime.blocking_tasks = spawner;
    outbound.extend(
        fixture
            .runtime
            .auto_launch_scheduler_delivery_events_for_project(
                &project_root,
                issue_number,
                linked_issue_kind,
                delivery_id,
                launch_session_strategy,
            ),
    );
    outbound.extend(commit_scheduler_preparations(
        &mut fixture.runtime,
        &tasks,
        &recorded,
    ));
    assert!(outbound
        .iter()
        .any(|event| matches!(event.event, BackendEvent::WorkspaceState { .. })));
    assert_eq!(fixture.runtime.runtimes.len(), 1);
    let window_id = fixture.runtime.runtimes.keys().next().unwrap().clone();
    let pane = owner_runtime_probe(&fixture.runtime, &window_id);
    let child_pid = pane
        .pty
        .process_id()
        .expect("actual launched provider process");
    assert_ne!(child_pid, std::process::id());
    assert!(pane.pty.try_wait().unwrap().is_none());
    assert_eq!(
        fixture.runtime.runtimes[&window_id].child_pid,
        Some(child_pid)
    );
    assert_eq!(
        fixture.runtime.active_agent_sessions[&window_id].session_id,
        pane.session.as_ref().unwrap().id
    );
    close_test_owner_runtime(&mut fixture.runtime, &window_id);
    observation.stop();
    subscribers.shutdown();
    fixture.runtime.test_project_owners.remove(&root);
    let Ok(restarted_owner) = Arc::try_unwrap(restarted_owner) else {
        panic!("the fixture must release its exact restarted owner");
    };
    owner_fixture_block_on(restarted_owner.shutdown());
}

#[test]
fn durable_scheduler_delivery_materializes_one_window_and_replay_only_acks() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // Assert delivery admission and replay outcomes, rather than native Git latency.
    let _projection_timeout = ScopedEnvOverride::set(
        "GWT_TEST_ISSUE_MONITOR_FALLBACK_PROJECTION_TIMEOUT_MS",
        "10000",
    );
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let _codex_home = ScopedEnvOverride::set("CODEX_HOME", temp.path().join(".codex"));
    let _session = ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_ID_ENV);
    let _session_runtime = ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV);
    let _ready_nonce = ScopedEnvOverride::unset(gwt_agent::GWT_CONTINUE_WORK_READY_NONCE_ENV);
    let mut fixture = monitor_relaunch_fixture(
        temp.path(),
        "durable-delivery",
        MonitorProviderConversationFixture::Present,
        MonitorNativeHolderFixture::None,
        true,
    );
    let repo = fixture.project_root.clone();
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let delivery_id = fixture.delivery_id.clone().unwrap();
    let owner = start_monitor_relaunch_owner(&mut fixture, false);
    gwt::try_mutate_scheduler_prefs(&prefs_path, |prefs| {
        let base = prefs.launch_profile_pool()[0].clone();
        let profiles = prefs
            .agent_roster
            .as_ref()
            .unwrap()
            .members
            .iter()
            .filter(|member| member.agent_id.as_deref() == Some("codex"))
            .take(2)
            .map(|member| {
                let mut profile = base.clone();
                profile.agent_member_id = Some(member.agent_member_id.clone());
                profile
            })
            .collect::<Vec<_>>();
        assert_eq!(
            profiles.len(),
            2,
            "the Monitor and unrelated inspection each select a person"
        );
        prefs.set_launch_profile_pool(profiles);
        Ok(())
    })
    .expect("select the actual registered people before launch preparation");
    let runtime = &mut fixture.runtime;
    let recorded = &fixture.recorded_events;
    let (launch_spawner, launch_tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = launch_spawner;
    let mut first = runtime.auto_launch_scheduler_delivery_events_for_project(
        &repo,
        3165,
        LinkedIssueKind::Spec,
        Some(delivery_id.clone()),
        gwt::SchedulerLaunchSessionStrategy::FreshRequired,
    );
    first.extend(commit_scheduler_preparations(
        runtime,
        &launch_tasks,
        recorded,
    ));
    assert!(
        first
            .iter()
            .any(|event| matches!(event.event, BackendEvent::WorkspaceState { .. })),
        "launch must materialize a pane: {first:?}"
    );
    let replay = runtime.auto_launch_scheduler_delivery_events_for_project(
        &repo,
        3165,
        LinkedIssueKind::Spec,
        Some(delivery_id.clone()),
        gwt::SchedulerLaunchSessionStrategy::FreshRequired,
    );
    assert!(!replay
        .iter()
        .any(|event| matches!(event.event, BackendEvent::WorkspaceState { .. })));
    let agent_windows = runtime.tabs[0]
        .workspace
        .persisted()
        .windows
        .iter()
        .filter(|window| window.preset == WindowPreset::Agent)
        .count();
    assert_eq!(agent_windows, 1);
    let window_id = runtime.runtimes.keys().next().unwrap().clone();
    let pane = owner_runtime_probe(runtime, &window_id);
    let session_id = pane.session.as_ref().unwrap().id.clone();
    let child_pid = pane.pty.process_id().expect("actual native child");
    assert_ne!(child_pid, std::process::id());
    assert!(pane.pty.try_wait().unwrap().is_none());
    assert!(pane.pending_fresh_execution.is_some());
    assert_eq!(
        runtime.active_agent_sessions[&window_id].session_id,
        session_id
    );
    assert_eq!(runtime.runtimes[&window_id].child_pid, Some(child_pid));
    let inventory = owner_fixture_block_on(
        owner.command(gwt::project_runtime::events::OwnerCommand::ListPanes),
    )
    .unwrap();
    let live_panes = inventory["panes"].as_array().unwrap();
    assert_eq!(
        live_panes.len(),
        1,
        "delivery replay cannot spawn another child"
    );
    assert_eq!(live_panes[0]["session_id"], session_id);
    assert_eq!(live_panes[0]["child_pid"], child_pid);
    let before_ready = owner_fixture_block_on(owner.command(
        gwt::project_runtime::events::OwnerCommand::AcknowledgeMonitorLaunch {
            id: pane.id.clone(),
            incarnation: pane.incarnation,
            issue_number: 3165,
            delivery_id: Some(delivery_id.clone()),
        },
    ))
    .unwrap();
    assert_eq!(before_ready["acknowledged"], false);
    assert_eq!(before_ready["id"], pane.id);
    assert_eq!(before_ready["incarnation"], pane.incarnation);
    let other_project = temp.path().join("other-project");
    runtime
        .scheduler_launch_failure_causes
        .insert(repo.clone(), "owner endpoint unavailable".into());
    runtime
        .scheduler_launch_failure_causes
        .insert(other_project.clone(), "owner endpoint unavailable".into());
    // Accepted replay now observes readiness too. Consume its negative GUI
    // completion before asserting a separate ACK worker can be scheduled.
    runtime.finish_queued_delivery_acks(&launch_tasks);
    assert!(
        runtime.scheduler_launch_failure_causes.contains_key(&repo),
        "a negative ACK must retain the consecutive failure cause"
    );
    assert!(!runtime
        .pending_launch_delivery_acks
        .contains_key(&window_id));
    let (ack_spawner, ack_tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = ack_spawner;
    let census_host_pid = std::process::id();
    let census_host_started_at = gwt::process::host_process_start_time(census_host_pid)
        .expect("the actual census host process start time");
    let census_host_key = format!("{census_host_pid}:{census_host_started_at}");
    let census_window_id = pane.id.clone();
    owner_fixture_block_on(async {
        // test-hygiene: allow-wall-clock-deadline Join the actual pane1 census before complete prefs baselines; no scheduler delay or field exclusion authorizes the comparison.
        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                let prefs = gwt::load_scheduler_prefs(&prefs_path).unwrap();
                if prefs
                    .monitor_runtime_counts
                    .get(&census_host_key)
                    .is_some_and(|census| {
                        census.host_pid == census_host_pid
                            && census.host_started_at == census_host_started_at
                            && census.counts.len() == 1
                            && census.counts.get(&3165) == Some(&1)
                            && census.windows.len() == 1
                            && census.windows.get(&census_window_id) == Some(&3165)
                    })
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the actual exact-host pane1 census precedes prefs baselines");
    });
    let disk_before_ack = gwt::load_workspace_state(&gwt::workspace_state_path(&repo)).unwrap();
    let pending_before_ack = gwt::load_scheduler_prefs(&prefs_path).unwrap();
    let delivery = &pending_before_ack.pending_launch_deliveries[0];
    assert_eq!(delivery.delivery_id, delivery_id);
    assert_eq!(
        delivery.materializer_window_id.as_deref(),
        Some(pane.id.as_str())
    );
    assert_eq!(
        delivery.materialized_window_id.as_deref(),
        Some(pane.id.as_str())
    );
    assert_eq!(
        delivery.workspace_durable_window_id.as_deref(),
        Some(pane.id.as_str())
    );
    assert!(disk_before_ack.windows.iter().any(|row| {
        row.id == pane.id.split_once("::").unwrap().1
            && row.session_id.as_deref() == Some(session_id.as_str())
    }));
    assert!(!pending_before_ack.launch_confirmations.contains_key(&3165));
    assert!(!pending_before_ack
        .launch_bindings
        .values()
        .any(|issue| *issue == 3165));
    let _ = runtime.scheduler_launch_completed_delivery_events(
        &repo,
        3165,
        &window_id,
        Some(&delivery_id),
    );
    assert_eq!(
        ack_tasks.lock().unwrap().len(),
        1,
        "delivery ACK must be a worker transaction"
    );
    let delayed_ack = ack_tasks.lock().unwrap().pop().unwrap();
    assert_eq!(
        gwt::load_workspace_state(&gwt::workspace_state_path(&repo)).unwrap(),
        disk_before_ack
    );
    assert_eq!(
        gwt::load_scheduler_prefs(&prefs_path).unwrap(),
        pending_before_ack,
        "a queued GUI ACK cannot authorize an unready owner Session"
    );
    let newer_window = runtime
        .tab_mut("tab-1")
        .unwrap()
        .workspace
        .add_window(WindowPreset::Agent);
    runtime.register_window("tab-1", &newer_window.id);
    let newer_id = combined_window_id("tab-1", &newer_window.id);
    let inspection_config = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex)
        .working_dir(&repo)
        .branch("develop")
        .base_branch("develop")
        .build();
    let newer_owner_id = owner.pane_id(&newer_window.id);
    let monitor_member_id = pane
        .session
        .as_ref()
        .unwrap()
        .agent_member_id
        .as_deref()
        .expect("the Monitor's registered person");
    let inspection_member_id = pending_before_ack
        .launch_profile_pool()
        .into_iter()
        .find(|profile| {
            profile.agent_id == "codex"
                && profile.agent_member_id.as_deref() != Some(monitor_member_id)
                && pending_before_ack
                    .agent_roster
                    .as_ref()
                    .unwrap()
                    .members
                    .iter()
                    .any(|member| {
                        Some(&member.agent_member_id) == profile.agent_member_id.as_ref()
                            && member.assignment.is_none()
                    })
        })
        .and_then(|profile| profile.agent_member_id)
        .expect("a distinct registered idle inspection person");
    let newer_receipt = owner_fixture_block_on(owner.command(
        gwt::project_runtime::events::OwnerCommand::LaunchAgent {
            id: newer_owner_id.clone(),
            operation_id: "durable-delivery-newer-inspection".into(),
            tab_id: gwt_core::paths::project_scope_hash(&repo).to_string(),
            config: Box::new(inspection_config.clone()),
            metadata: Box::new(gwt::project_runtime::launch_payload::OwnerLaunchMetadata {
                selected_agent_member_id: Some(inspection_member_id),
                ..Default::default()
            }),
            cols: 80,
            rows: 24,
        },
    ))
    .unwrap();
    let newer_probe = owner_fixture_block_on(owner.probe(
        &newer_owner_id,
        newer_receipt["incarnation"].as_u64().unwrap(),
    ));
    if newer_probe.is_err() {
        close_test_owner_runtime(runtime, &window_id);
        runtime.test_project_owners.remove(&repo);
        owner_fixture_block_on(
            Arc::try_unwrap(owner)
                .ok()
                .expect("drained inspection diagnostic owner")
                .shutdown(),
        );
        panic!(
            "actual newer native inspection was not installed: {newer_receipt}; probe={}",
            newer_probe.err().unwrap()
        );
    }
    let newer = newer_probe.unwrap();
    assert_eq!(
        newer.session.as_ref().unwrap().id,
        newer_receipt["session_id"]
    );
    assert!(newer.session.as_ref().unwrap().execution_binding.is_none());
    assert!(newer.grant.is_some());
    let context = runtime.test_context();
    let snapshot = owner_fixture_block_on(owner.command(
        gwt::project_runtime::events::OwnerCommand::Snapshot {
            id: newer.id.clone(),
            incarnation: newer.incarnation,
        },
    ))
    .unwrap();
    runtime.install_remote_owner_projection(
        &context,
        &newer_id,
        owner.client(),
        serde_json::from_value(snapshot).unwrap(),
        newer.session.clone(),
    );
    owner_fixture_block_on(owner.command(
        gwt::project_runtime::events::OwnerCommand::UpdateLayout {
            layout: runtime.tab("tab-1").unwrap().workspace.persisted().clone(),
        },
    ))
    .unwrap();
    drain_queued_blocking_tasks(&ack_tasks);
    let prepared = gwt::load_scheduler_prefs(&prefs_path).unwrap();
    assert_eq!(
        prepared.pending_launch_deliveries,
        pending_before_ack.pending_launch_deliveries
    );
    assert!(!prepared.launch_confirmations.contains_key(&3165));
    assert!(!prepared
        .launch_bindings
        .values()
        .any(|issue| *issue == 3165));
    authenticate_monitor_owner_readiness(&owner, &pane);
    let ready = owner_fixture_block_on(owner.command(
        gwt::project_runtime::events::OwnerCommand::AcknowledgeMonitorLaunch {
            id: pane.id.clone(),
            incarnation: pane.incarnation,
            issue_number: 3165,
            delivery_id: Some(delivery_id.clone()),
        },
    ))
    .unwrap();
    assert_eq!(ready["acknowledged"], true);
    let disk_after_ready = gwt::load_workspace_state(&gwt::workspace_state_path(&repo)).unwrap();
    let acknowledged = gwt::load_scheduler_prefs(&prefs_path).unwrap();
    delayed_ack();
    assert!(
        gwt::load_workspace_state(&gwt::workspace_state_path(&repo))
            .unwrap()
            .windows
            .iter()
            .any(|window| window.id == newer_window.id),
        "a delayed ACK must preserve windows added after its snapshot was captured"
    );
    let take_ack = || {
        let mut events = recorded.lock().unwrap();
        let index = events
            .iter()
            .position(|event| {
                matches!(
                    recorded_project_payload(event),
                    UserEvent::SchedulerLaunchDeliveryAcknowledged(_)
                )
            })
            .unwrap();
        let UserEvent::SchedulerLaunchDeliveryAcknowledged(ack) =
            into_recorded_project_payload(events.remove(index))
        else {
            unreachable!()
        };
        *ack
    };
    runtime.handle_scheduler_launch_delivery_ack(take_ack());
    assert!(
        !runtime.scheduler_launch_failure_causes.contains_key(&repo),
        "a successful owner ACK starts a new failure episode for its project"
    );
    assert!(
        runtime
            .scheduler_launch_failure_causes
            .contains_key(&other_project),
        "an ACK must preserve another project's consecutive failure cause"
    );
    assert_eq!(
        gwt::load_workspace_state(&gwt::workspace_state_path(&repo)).unwrap(),
        disk_after_ready
    );
    assert_eq!(
        gwt::load_scheduler_prefs(&prefs_path).unwrap(),
        acknowledged
    );
    assert_eq!(
        acknowledged.launch_confirmations[&3165]
            .delivery_id
            .as_deref(),
        Some(delivery_id.as_str())
    );
    assert_eq!(acknowledged.launch_bindings.get(&pane.id), Some(&3165));
    let still_live = owner_fixture_block_on(owner.probe(&pane.id, pane.incarnation)).unwrap();
    assert_eq!(still_live.session.as_ref().unwrap().id, session_id);
    assert_eq!(still_live.pty.process_id(), Some(child_pid));
    assert!(
        gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&repo))
            .expect("reload prefs")
            .pending_launch_deliveries
            .is_empty()
    );

    // A real same-id replacement rejects the old physical incarnation as well
    // as invalidating the GUI's delayed observation.
    runtime.scheduler_launch_completed_delivery_events(&repo, 3165, &window_id, Some(&delivery_id));
    let stale_ack = ack_tasks.lock().unwrap().pop().unwrap();
    pane_control_tests::control_close(&owner, &pane);
    assert!(pane.pty.try_wait().unwrap().is_some());
    let raw_id = pane.id.split_once("::").unwrap().1;
    // A normal inspection intentionally reuses a live pane on its requested
    // branch/worktree. Reuse the now-drained predecessor worktree, leaving the
    // independently added develop pane live while this exact ID is replaced.
    let mut replacement_config = inspection_config;
    replacement_config.working_dir = Some(pane.session.as_ref().unwrap().worktree_path.clone());
    replacement_config.branch = Some(pane.session.as_ref().unwrap().branch.clone());
    let replacement_receipt = owner_fixture_block_on(owner.command(
        gwt::project_runtime::events::OwnerCommand::LaunchAgent {
            id: owner.pane_id(raw_id),
            operation_id: "durable-delivery-replacement-inspection".into(),
            tab_id: gwt_core::paths::project_scope_hash(&repo).to_string(),
            config: Box::new(replacement_config),
            metadata: Box::default(),
            cols: 80,
            rows: 24,
        },
    ))
    .unwrap();
    let replacement_probe = owner_fixture_block_on(owner.probe(
        &pane.id,
        replacement_receipt["incarnation"].as_u64().unwrap(),
    ));
    if replacement_probe.is_err() {
        close_test_owner_runtime(runtime, &newer_id);
        runtime.runtimes.remove(&window_id);
        runtime.test_project_owners.remove(&repo);
        owner_fixture_block_on(
            Arc::try_unwrap(owner)
                .ok()
                .expect("drained replacement diagnostic owner")
                .shutdown(),
        );
        panic!("actual replacement native inspection was not installed: {replacement_receipt}; probe={}", replacement_probe.err().unwrap());
    }
    let replacement = replacement_probe.unwrap();
    assert_eq!(
        replacement.session.as_ref().unwrap().id,
        replacement_receipt["session_id"]
    );
    assert!(replacement
        .session
        .as_ref()
        .unwrap()
        .execution_binding
        .is_none());
    assert!(replacement.grant.is_some());
    assert_ne!(replacement.incarnation, pane.incarnation);
    assert_ne!(replacement.session.as_ref().unwrap().id, session_id);
    let old_address = runtime.window_lookup[&window_id].clone();
    runtime.register_window(&old_address.tab_id, &old_address.raw_id);
    let snapshot = owner_fixture_block_on(owner.command(
        gwt::project_runtime::events::OwnerCommand::Snapshot {
            id: replacement.id.clone(),
            incarnation: replacement.incarnation,
        },
    ))
    .unwrap();
    runtime.install_remote_owner_projection(
        &context,
        &window_id,
        owner.client(),
        serde_json::from_value(snapshot).unwrap(),
        replacement.session.clone(),
    );
    drain_queued_blocking_tasks(&ack_tasks);
    let mut pending_after_replacement = pending_before_ack.clone();
    pending_after_replacement.agent_roster =
        gwt::load_scheduler_prefs(&prefs_path).unwrap().agent_roster;
    gwt::save_scheduler_prefs(&prefs_path, &pending_after_replacement).unwrap();
    pending_after_replacement = owner_fixture_block_on(async {
        // test-hygiene: allow-wall-clock-deadline Join the normal pane0 census after original clone/save and capture whole prefs before either stale ACK; no field is copied or excluded.
        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                let prefs = gwt::load_scheduler_prefs(&prefs_path).unwrap();
                if prefs
                    .monitor_runtime_counts
                    .get(&census_host_key)
                    .is_some_and(|census| {
                        census.host_pid == census_host_pid
                            && census.host_started_at == census_host_started_at
                            && census.counts.is_empty()
                            && census.windows.is_empty()
                    })
                {
                    break prefs;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the actual pane0 census precedes the stale ACK prefs baseline")
    });
    let disk_before_stale_ack =
        gwt::load_workspace_state(&gwt::workspace_state_path(&repo)).unwrap();
    let stale_owner_ack = owner_fixture_block_on(owner.command(
        gwt::project_runtime::events::OwnerCommand::AcknowledgeMonitorLaunch {
            id: pane.id.clone(),
            incarnation: pane.incarnation,
            issue_number: 3165,
            delivery_id: Some(delivery_id),
        },
    ));
    assert!(
        stale_owner_ack.is_err(),
        "the replaced owner incarnation cannot ACK"
    );
    runtime
        .scheduler_launch_failure_causes
        .insert(repo.clone(), "owner endpoint unavailable".into());
    stale_ack();
    assert!(runtime
        .handle_scheduler_launch_delivery_ack(take_ack())
        .is_empty());
    assert!(
        runtime.scheduler_launch_failure_causes.contains_key(&repo),
        "a stale ACK must retain the consecutive failure cause"
    );
    assert_eq!(
        gwt::load_workspace_state(&gwt::workspace_state_path(&repo)).unwrap(),
        disk_before_stale_ack
    );
    assert_eq!(
        gwt::load_scheduler_prefs(&prefs_path).unwrap(),
        pending_after_replacement,
        "a stale launch must leave the delivery unacknowledged"
    );
    assert_eq!(
        runtime.active_agent_sessions[&window_id].session_id,
        replacement.session.as_ref().unwrap().id
    );
    close_test_owner_runtime(runtime, &window_id);
    close_test_owner_runtime(runtime, &newer_id);
    assert!(replacement.pty.try_wait().unwrap().is_some());
    assert!(newer.pty.try_wait().unwrap().is_some());
    runtime.test_project_owners.remove(&repo);
    owner_fixture_block_on(
        Arc::try_unwrap(owner)
            .ok()
            .expect("drained delivery owner")
            .shutdown(),
    );
}

#[test]
fn scheduler_ack_preserves_reused_failed_window_id() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    assert_ack_preserves_failed_window_replacement(temp.path(), false);
}

#[test]
fn scheduler_ack_preserves_failed_window_runtime_installed_after_enqueue() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    assert_ack_preserves_failed_window_replacement(temp.path(), true);
}

fn assert_expired_launch_ack_cleanup(
    preserve_successor: bool,
    conflicting_owner: bool,
    startup_timeout: bool,
    disabled_monitor: bool,
) {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let run = || {
        run_expired_launch_ack_cleanup(
            preserve_successor,
            conflicting_owner,
            startup_timeout,
            disabled_monitor,
        )
    };
    if startup_timeout {
        assert_monitor_startup_timeout_log(run);
    } else {
        run();
    }
}

fn run_expired_launch_ack_cleanup(
    preserve_successor: bool,
    conflicting_owner: bool,
    startup_timeout: bool,
    disabled_monitor: bool,
) {
    use gwt::project_runtime::{
        events::{OwnerCommand, OwnerEvent},
        launch_payload::OwnerLaunchMetadata,
        test_support::OwnerLaunchStage,
    };
    // This verifies ownership across ACKs, not the daemon's wall-clock latency.
    let _control_budget = ScopedEnvOverride::set(
        "GWT_TEST_BUDGET_DURABLE_ISSUE_MONITOR_CONTROL_MS",
        gwt_core::deadline_budget::HANG_GUARD
            .as_millis()
            .to_string(),
    );
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (root, owner, delivery_id) =
        owner_monitor_fixture(temp.path(), 42, true, &["pane-contract-fixture"]);
    if preserve_successor {
        let old = owner_monitor_launch(&root, &owner, 42, "agent", delivery_id.clone());
        super::pane_control_tests::control_close(&owner, &old);
        let successor = super::pane_control_tests::control_owner_launch(
            &owner,
            "agent",
            super::pane_control_tests::control_launch_config(&root, 43),
        );
        assert_eq!(old.id, successor.id);
        assert_ne!(old.incarnation, successor.incarnation);
        assert_ne!(
            old.session.as_ref().unwrap().id,
            successor.session.as_ref().unwrap().id
        );
        let before =
            gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&root)).unwrap();
        assert!(
            owner_fixture_block_on(owner.command(OwnerCommand::AcknowledgeMonitorLaunch {
                id: old.id.clone(),
                incarnation: old.incarnation,
                issue_number: 42,
                delivery_id
            }))
            .is_err()
        );
        let current =
            owner_fixture_block_on(owner.probe(&successor.id, successor.incarnation)).unwrap();
        assert!(Arc::ptr_eq(&current.pty, &successor.pty));
        assert!(successor.pty.try_wait().unwrap().is_none());
        let after =
            gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&root)).unwrap();
        assert_eq!(after.failed_issues, before.failed_issues);
        assert_eq!(after.pending_effects, before.pending_effects);
        assert_eq!(after.requeue_audit, before.requeue_audit);
        super::pane_control_tests::control_close(&owner, &successor);
        owner_fixture_block_on(owner.shutdown());
        return;
    }
    if startup_timeout {
        let pane = owner_monitor_launch(&root, &owner, 42, "agent", delivery_id);
        let mut events = owner.subscribe();
        let due = pane
            .monitor_startup_at
            .expect("actual owner startup deadline");
        owner_fixture_block_on(owner.check_monitor_deadlines(due)).unwrap();
        let retired = owner_fixture_block_on(async {
            // test-hygiene: allow-wall-clock-deadline Bound the real owner startup-failure commit and exact physical retirement; the existing deadline is explicitly advanced above.
            tokio::time::timeout(gwt_core::deadline_budget::HANG_GUARD, async {
                loop {
                    if let OwnerEvent::WindowRemoved {
                        id, incarnation, ..
                    } = events.recv().await.unwrap()
                    {
                        if id == pane.id && incarnation == pane.incarnation {
                            break;
                        }
                    }
                }
            })
            .await
        });
        let remained = owner_fixture_block_on(owner.probe(&pane.id, pane.incarnation)).is_ok();
        let finalized = gwt_agent::Session::load(
            &gwt_core::paths::gwt_sessions_dir()
                .join(format!("{}.toml", pane.session.as_ref().unwrap().id)),
        )
        .unwrap();
        let monitor = owner_monitor_read(&root, 42);
        if remained {
            super::pane_control_tests::control_close(&owner, &pane);
        }
        owner_fixture_block_on(owner.shutdown());
        assert!(
            retired.is_ok() && !remained,
            "startup timeout must retire its exact actual window and child"
        );
        assert_eq!(finalized.status, gwt_agent::AgentStatus::Stopped);
        assert!(!finalized.restore_window_on_startup);
        assert_eq!(monitor.attempt_count(42), 0);
        assert_eq!(
            monitor.inbox_item(42).unwrap().state,
            gwt::MonitorInboxState::Queued
        );
        assert!(monitor
            .inbox_item(42)
            .unwrap()
            .error_message
            .as_ref()
            .unwrap()
            .contains("startup timed out after 180s"));
        assert_monitor_startup_failure_record(
            42,
            &finalized.id,
            &pane.id,
            "Issues startup timed out after 180s",
        );
        return;
    }
    let checkpoint = owner_fixture_block_on(
        owner.pause_next_agent_launch_at(OwnerLaunchStage::MaterializedBeforeInstall),
    )
    .unwrap();
    let id = owner.pane_id("agent");
    let mut feedback = scheduler_feedback(42);
    feedback.scheduler_project_root = Some(root.clone());
    feedback.scheduler_delivery_id = delivery_id.clone();
    let mut config = super::pane_control_tests::control_launch_config(&root, 42);
    config.launch_route = gwt_agent::LaunchRoute::Autonomous;
    let command = OwnerCommand::LaunchAgent {
        id: id.clone(),
        operation_id: "late-monitor-launch".into(),
        tab_id: id.split_once("::").unwrap().0.into(),
        config: Box::new(config),
        metadata: Box::new(OwnerLaunchMetadata {
            launch_feedback_context: Some(feedback),
            ..Default::default()
        }),
        cols: 80,
        rows: 24,
    };
    let client = owner.client();
    let home = temp.path().to_path_buf();
    let launch = thread::spawn(move || {
        let _home = ScopedGwtHome::set(home);
        owner_fixture_block_on(client.command(command))
    });
    let captured = owner_fixture_block_on(async {
        // test-hygiene: allow-wall-clock-deadline Bound the actual materialized Session checkpoint while the real actor launch worker is paused before PTY installation.
        tokio::time::timeout(gwt_core::deadline_budget::HANG_GUARD, checkpoint.wait())
            .await
            .unwrap()
    });
    assert!(
        captured.session.is_some(),
        "the paused launch must have materialized its Session before changing Monitor state"
    );
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&root);
    let expired = if disabled_monitor {
        let before = gwt::load_scheduler_prefs(&prefs_path).unwrap();
        assert!(before.enabled);
        let pending = before
            .pending_launch_deliveries
            .iter()
            .find(|pending| Some(&pending.delivery_id) == delivery_id.as_ref())
            .expect("the exact paused materializer delivery before Monitor OFF");
        assert_eq!(pending.issue_number, 42);
        assert_eq!(pending.materializer_window_id.as_deref(), Some(id.as_str()));
        assert_eq!(captured.id, id);
        let publication = gwt::daemon_publisher::publish_durable_scheduler_control(
            &root,
            gwt::runtime_daemon_events::scheduler_payload(
                "control",
                serde_json::json!({"config_set":{"enabled":false}}),
                std::process::id(),
            ),
        );
        assert!(
            matches!(
                &publication,
                Ok(())
                    | Err(
                        gwt::runtime_daemon_events::SchedulerControlPublishError::OutcomeUnknown(_)
                    )
            ),
            "Monitor OFF publication failed: {publication:?}"
        );
        // Receipt uncertainty may follow delivery. Require the canonical commit
        // before releasing the materializer; never replay or write a fallback.
        let disabled = gwt::load_scheduler_prefs(&prefs_path).unwrap();
        assert!(
            !disabled.enabled && disabled.pending_launch_deliveries.is_empty(),
            "Monitor OFF must be committed before the late ACK: {publication:?}"
        );
        Some(disabled)
    } else if conflicting_owner {
        gwt::daemon_publisher::publish_durable_scheduler_control(
            &root,
            gwt::runtime_daemon_events::scheduler_payload(
                "control",
                serde_json::json!({"launched":{"issue_number":43,"window_id":id}}),
                std::process::id(),
            ),
        )
        .unwrap();
        None
    } else {
        // This verifies cleanup after a committed expiry, not the deadline
        // predicate. A scan can observe the paused Session's provisional live
        // execution and correctly refuse to expire it (Issue #7098). Commit
        // the exact delivery's timeout before releasing its launch checkpoint.
        let delivery = gwt::load_scheduler_prefs(&prefs_path)
            .unwrap()
            .pending_launch_deliveries
            .into_iter()
            .find(|pending| Some(&pending.delivery_id) == delivery_id.as_ref())
            .expect("the exact paused materializer delivery");
        assert_eq!(delivery.issue_number, 42);
        assert_eq!(
            delivery.materializer_window_id.as_deref(),
            Some(id.as_str())
        );
        gwt::daemon_publisher::publish_durable_scheduler_control(
            &root,
            gwt::runtime_daemon_events::scheduler_payload(
                "control",
                serde_json::json!({"launch_failed": {
                    "issue_number": 42,
                    "message": "Launch timed out: no window was created within 120s",
                    "delivery_id": delivery.delivery_id,
                    "materializer_id": delivery.materializer_id,
                }}),
                std::process::id(),
            ),
        )
        .unwrap();
        let expired = gwt::load_scheduler_prefs(&prefs_path).unwrap();
        assert!(
            expired.pending_launch_deliveries.is_empty(),
            "the real daemon committed the exact delivery's timeout"
        );
        assert!(expired.launching_issues.is_empty());
        Some(expired)
    };
    let mut events = owner.subscribe();
    checkpoint.release();
    let receipt = launch.join().unwrap().unwrap();
    let incarnation = receipt["incarnation"].as_u64().unwrap();
    assert_eq!(incarnation, captured.incarnation);
    let acknowledgement =
        owner_fixture_block_on(owner.command(OwnerCommand::AcknowledgeMonitorLaunch {
            id: id.clone(),
            incarnation,
            issue_number: 42,
            delivery_id,
        }));
    if !disabled_monitor {
        assert!(acknowledgement.is_err());
    }
    if !conflicting_owner && !disabled_monitor {
        let _ = owner_fixture_block_on(async {
            // test-hygiene: allow-wall-clock-deadline Bound actual late-ACK physical cleanup after the canonical daemon has already committed delivery expiry.
            tokio::time::timeout(gwt_core::deadline_budget::HANG_GUARD, async {
                loop {
                    if let OwnerEvent::WindowRemoved {
                        id: closed,
                        incarnation: closed_incarnation,
                        ..
                    } = events.recv().await.unwrap()
                    {
                        if closed == id && closed_incarnation == incarnation {
                            break;
                        }
                    }
                }
            })
            .await
        });
    }
    let remaining = owner_fixture_block_on(owner.probe(&id, incarnation)).ok();
    let physical_alive = disabled_monitor
        && remaining
            .as_ref()
            .is_some_and(|pane| pane.pty.try_wait().unwrap().is_none());
    let finalized = gwt_agent::Session::load(
        &gwt_core::paths::gwt_sessions_dir()
            .join(format!("{}.toml", captured.session.as_ref().unwrap().id)),
    )
    .unwrap();
    let prefs = gwt::load_scheduler_prefs(&prefs_path).unwrap();
    if disabled_monitor {
        owner_fixture_block_on(owner.command(OwnerCommand::Close {
            id: id.clone(),
            incarnation,
        }))
        .expect("the exact materialized fixture is closed before its Monitor driver drains");
    } else if let Some(pane) = &remaining {
        super::pane_control_tests::control_close(&owner, pane);
    }
    owner_fixture_block_on(owner.shutdown());
    assert_eq!(
        remaining.is_some(),
        conflicting_owner || disabled_monitor,
        "expiry alone cleans the exact owner; Monitor OFF retains its physical pane: {acknowledgement:?}"
    );
    if disabled_monitor {
        assert!(acknowledgement.is_ok(), "{acknowledgement:?}");
        assert!(
            physical_alive,
            "Monitor OFF must not stop the materialized PTY"
        );
        assert_ne!(finalized.status, gwt_agent::AgentStatus::Stopped);
        assert!(!prefs.enabled);
        assert!(prefs.pending_launch_deliveries.is_empty());
        assert!(prefs.launched_issues.is_empty());
    } else if conflicting_owner {
        assert_eq!(
            prefs.pending_launch_deliveries.len(),
            1,
            "refusal keeps the unconsumed delivery"
        );
        assert!(prefs
            .launched_issues
            .iter()
            .any(|entry| entry.issue_number == 43 && entry.window_id == id));
    } else {
        assert_eq!(finalized.status, gwt_agent::AgentStatus::Stopped);
        assert!(!finalized.restore_window_on_startup);
        let expired = expired.unwrap();
        assert_eq!(prefs.failed_issues, expired.failed_issues);
        assert_eq!(prefs.pending_effects, expired.pending_effects);
        assert_eq!(prefs.requeue_audit, expired.requeue_audit);
        assert!(prefs.pending_launch_deliveries.is_empty());
        assert!(
            prefs.launching_issues.is_empty(),
            "late ACK changed expired launch rows: before={:?}, after={:?}",
            expired.launching_issues,
            prefs.launching_issues
        );
        assert!(prefs.launched_issues.is_empty());
    }
}

#[test]
fn issue_5289_expired_launch_ack_closes_late_window_and_session() {
    assert_expired_launch_ack_cleanup(false, false, false, false);
}

#[test]
fn issue_5289_expired_launch_ack_preserves_successor_runtime() {
    assert_expired_launch_ack_cleanup(true, false, false, false);
}

#[test]
fn issue_5415_refused_duplicate_ack_preserves_the_bound_window() {
    assert_expired_launch_ack_cleanup(false, true, false, false);
}

#[test]
fn issue_5415_post_ack_startup_timeout_requeues_the_exact_window_without_reusing_delivery_id() {
    assert_expired_launch_ack_cleanup(false, false, true, false);
}

#[test]
fn issue_4735_monitor_off_before_ack_preserves_the_materialized_owner() {
    assert_expired_launch_ack_cleanup(false, false, false, true);
}

#[test]
fn issue_7569_monitor_launch_refuses_a_live_close_after_the_cached_open_observation() {
    assert_monitor_launch_denied(MonitorDenial::Closed, "Issue #42 is closed on GitHub");
}

#[test]
fn issue_7569_monitor_defers_launch_without_a_fresh_open_state() {
    assert_monitor_launch_denied(
        MonitorDenial::Unavailable,
        gwt_agent::TRANSIENT_LAUNCH_RETRY_HINT,
    );
}

#[test]
fn issue_8855_unclaimed_monitor_admission_reports_the_failure_once() {
    assert_monitor_launch_denied(
        MonitorDenial::MissingProvenance,
        "has no project root provenance",
    );
}

#[test]
fn issue_8855_unclaimed_monitor_requeue_has_no_launch_diagnostic() {
    assert_monitor_launch_denied(MonitorDenial::Capacity, "Issues max_active reached");
}

#[derive(Clone, Copy)]
enum MonitorDenial {
    Closed,
    Unavailable,
    MissingProvenance,
    Capacity,
}

fn assert_monitor_launch_denied(reason: MonitorDenial, expected: &str) {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    // Capture before starting the owner so its worker inherits the subscriber.
    let mut denial = None;
    let events = capture_tracing_events(|| {
        denial = Some(run_monitor_launch_denied(temp.path(), reason, expected));
    });
    let (id, detail) = denial.unwrap();
    let sanitized = gwt::project_runtime::launch::sanitize_launch_log_error(&detail);
    let logs: Vec<_> = events
        .iter()
        .filter(|event| {
            event.level == Level::ERROR
                && event.target == "gwt::agent_launch"
                && event.fields.get("window_id") == Some(&id)
                && event.fields.get("stage").map(String::as_str) == Some("launch_complete")
                && event.fields.get("message").map(String::as_str) == Some("window launch failed")
        })
        .collect();
    let failures: Vec<_> = gwt_core::error_ledger::list_since(None)
        .unwrap()
        .into_iter()
        .filter(|row| row.kind == gwt_core::error_ledger::ErrorKind::LaunchFailure)
        .collect();
    if matches!(reason, MonitorDenial::Capacity) {
        assert_eq!((failures.len(), logs.len()), (0, 0));
        return;
    }
    assert_eq!(
        (failures.len(), logs.len()),
        (1, 1),
        "ledger rows and error logs for {id}"
    );
    assert_eq!(failures[0].target.issue, Some(42));
    assert_eq!(failures[0].target.window_id.as_deref(), Some(id.as_str()));
    assert_eq!(failures[0].message, sanitized);
    assert_eq!(logs[0].fields.get("error"), Some(&sanitized));
}

fn run_monitor_launch_denied(
    temp: &Path,
    reason: MonitorDenial,
    expected: &str,
) -> (String, String) {
    use gwt::project_runtime::{
        events::{OwnerCommand, OwnerEvent},
        launch_payload::OwnerLaunchMetadata,
    };

    let (root, owner, delivery_id) =
        owner_monitor_fixture(temp, 42, true, &["pane-contract-fixture"]);
    let mut observed = owner.subscribe();
    let observed_state = match reason {
        MonitorDenial::Closed => Some("CLOSED"),
        MonitorDenial::Unavailable => None,
        MonitorDenial::MissingProvenance | MonitorDenial::Capacity => Some("OPEN"),
    };
    let response = observed_state.map_or_else(
        || serde_json::json!({}),
        |state| {
            let updated_at = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
            serde_json::json!({"state": state, "updatedAt": updated_at})
        },
    );
    gwt::issue_cache::set_issue_launch_readback_fixture(&root, 42, &response.to_string());
    if matches!(reason, MonitorDenial::Capacity) {
        // Reserve the only available slot for an earlier delivery.
        let path = gwt::scheduler_prefs_path_for_repo_path(&root);
        let mut prefs = gwt::load_scheduler_prefs(&path).unwrap();
        let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
        let mut earlier = prefs.pending_launch_deliveries[0].clone();
        earlier.issue_number = 41;
        earlier.delivery_id = "launch:effect-41".into();
        earlier.claim_id = "claim-41".into();
        earlier.branch_name = "work/issue-41".into();
        prefs.pending_launch_deliveries.insert(0, earlier);
        prefs
            .launching_issues
            .push(gwt::scheduler::SchedulerLaunchingIssue {
                issue_number: 41,
                claimed_at: Some(now.clone()),
            });
        gwt::save_scheduler_prefs(&path, &prefs).unwrap();
        gwt::machine_agent_settings::set(
            Some(1),
            gwt::scheduler::SchedulerMaxActiveChangeSource::JsonOperation,
            &now,
        )
        .unwrap();
    }
    let id = owner.pane_id("denied-issue");
    let mut config = super::pane_control_tests::control_launch_config(&root, 42);
    config.launch_route = gwt_agent::LaunchRoute::Autonomous;
    let mut feedback = scheduler_feedback(42);
    feedback.scheduler_delivery_id = delivery_id;
    if matches!(reason, MonitorDenial::MissingProvenance) {
        // Codex checks provenance before claiming the delivery. The live
        // Issue readback used by #7569 happens after the claim.
        config.agent_id = gwt_agent::AgentId::Codex;
        feedback.scheduler_project_root = None;
    } else {
        feedback.scheduler_project_root = Some(root.clone());
    }

    let result = owner_fixture_block_on(owner.command(OwnerCommand::LaunchAgent {
        id: id.clone(),
        operation_id: "denied-issue-launch".into(),
        tab_id: id.split_once("::").unwrap().0.into(),
        config: Box::new(config),
        metadata: Box::new(OwnerLaunchMetadata {
            launch_feedback_context: Some(feedback),
            ..Default::default()
        }),
        cols: 80,
        rows: 24,
    }));

    let closed = observed_state == Some("CLOSED");
    let detail = match (closed, result) {
        (true, Err(error)) => error,
        (false, Ok(receipt)) => receipt["monitor_failure_closed"]["detail"]
            .as_str()
            .expect("Monitor failure receipt")
            .to_string(),
        (_, outcome) => panic!("unexpected Monitor launch outcome: {outcome:?}"),
    };
    assert!(detail.contains(expected), "{detail}");
    let prefs = gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&root)).unwrap();
    assert_eq!(
        prefs.closure_records.iter().any(|record| {
            record.issue_number == 42 && record.state == gwt::scheduler::IssueClosureState::Closed
        }),
        closed
    );
    if matches!(reason, MonitorDenial::Capacity) {
        assert_eq!(prefs.pending_launch_deliveries.len(), 1);
        assert_eq!(prefs.pending_launch_deliveries[0].issue_number, 41);
    } else {
        assert!(prefs.pending_launch_deliveries.is_empty());
    }
    if !closed {
        let mut failures = 0;
        while let Ok(event) = observed.try_recv() {
            if matches!(event, OwnerEvent::LaunchFailed { id: ref failed, .. } if failed == &id) {
                failures += 1;
            }
        }
        assert_eq!(failures, 1);
    }
    if matches!(reason, MonitorDenial::Unavailable | MonitorDenial::Capacity) {
        assert!(prefs
            .autonomous_records
            .iter()
            .any(|record| { record.issue_number == 42 && record.retry_not_before.is_some() }));
    }
    let inventory = owner_fixture_block_on(owner.command(OwnerCommand::ListPanes)).unwrap();
    assert_eq!(inventory["panes"], serde_json::json!([]));
    owner_fixture_block_on(owner.shutdown());
    (id, detail)
}

#[test]
fn issue_5642_consumed_delivery_ack_replay_preserves_the_exact_live_pane() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (root, owner, delivery_id) =
        owner_monitor_fixture(temp.path(), 42, true, &["pane-contract-fixture"]);
    let pane = owner_monitor_launch(&root, &owner, 42, "agent", delivery_id.clone());
    let session_id = pane.session.as_ref().unwrap().id.clone();
    let session_path = gwt_core::paths::gwt_sessions_dir().join(format!("{session_id}.toml"));
    let status_before_ack = gwt_agent::Session::load(&session_path).unwrap().status;
    let acknowledged =
        gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&root)).unwrap();
    assert!(acknowledged.pending_launch_deliveries.is_empty());
    assert_eq!(
        acknowledged.launch_confirmations[&42].delivery_id,
        delivery_id
    );
    // The first real daemon ACK committed but the caller lost its reply.
    owner_fixture_block_on(owner.command(
        gwt::project_runtime::events::OwnerCommand::AcknowledgeMonitorLaunch {
            id: pane.id.clone(),
            incarnation: pane.incarnation,
            issue_number: 42,
            delivery_id,
        },
    ))
    .unwrap();
    let current = owner_fixture_block_on(owner.probe(&pane.id, pane.incarnation)).unwrap();
    let session_after_ack = gwt_agent::Session::load(&session_path).unwrap();
    let prefs_after_ack =
        gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&root)).unwrap();
    assert!(
        Arc::ptr_eq(&current.pane, &pane.pane),
        "the exact physical parser remains installed"
    );
    assert!(
        Arc::ptr_eq(&current.pty, &pane.pty),
        "the exact physical PTY remains installed"
    );
    assert_eq!(current.session.as_ref().unwrap().id, session_id);
    assert_eq!(session_after_ack.status, status_before_ack);
    assert_eq!(
        prefs_after_ack.launch_confirmations,
        acknowledged.launch_confirmations
    );
    assert_eq!(
        prefs_after_ack.launched_issues,
        acknowledged.launched_issues
    );
    assert_eq!(
        prefs_after_ack.launch_bindings,
        acknowledged.launch_bindings
    );
    assert_eq!(prefs_after_ack.requeue_audit, acknowledged.requeue_audit);
    assert!(prefs_after_ack.pending_launch_deliveries.is_empty());
    super::pane_control_tests::control_close(&owner, &pane);
    owner_fixture_block_on(owner.shutdown());
}

#[test]
fn issue_5289_launch_worker_finishes_while_pm_prefs_lock_is_held() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let root = temp.path().join("project");
    fs::create_dir_all(&root).unwrap();
    init_repo_with_initial_commit(&root);
    seed_owner_fixture_roster(&root, 8);
    configure_owner_fixture_tools(&root, &["pane-contract-fixture"]);
    let owner = owner_fixture_block_on(
        gwt::project_runtime::test_support::ProjectOwnerHarness::start(&root),
    )
    .unwrap();
    configure_owner_fixture_start_gate(&owner);
    let config = super::pane_control_tests::control_launch_config(&root, 42);
    let prefs_path = gwt::pm_registry::pm_prefs_path_for_repo_path(&root);
    gwt::pm_registry::save_pm_prefs(&prefs_path, &Default::default()).unwrap();
    // agents.lock also serializes the launch assignment. Hold only the PM
    // authorization lock, just as with_pm_prefs_lock does for agents.json.
    let lock = gwt_core::operation_deadline::NamedFileLock::acquire(
        &prefs_path.with_file_name("pm.lock"),
        "pm_prefs",
    )
    .unwrap();
    let (completed, completion) = mpsc::channel();
    let client = owner.client();
    let id = owner.pane_id("agent");
    let command = gwt::project_runtime::events::OwnerCommand::LaunchAgent {
        id: id.clone(),
        operation_id: "pm-prefs-independent".into(),
        tab_id: id.split_once("::").unwrap().0.into(),
        config: Box::new(config),
        metadata: Box::default(),
        cols: 80,
        rows: 24,
    };
    let home = temp.path().to_path_buf();
    let worker = thread::spawn(move || {
        let _home = ScopedGwtHome::set(home);
        completed
            .send(owner_fixture_block_on(client.command(command)))
            .unwrap();
    });
    // test-hygiene: allow-wall-clock-deadline Bound the actual owner launch IPC while the PM preference file lock is deliberately held.
    let completed_while_locked = completion.recv_timeout(gwt_core::deadline_budget::HANG_GUARD);
    lock.unlock().unwrap();
    worker.join().unwrap();
    let receipt = completed_while_locked
        .expect("pm_prefs must not pin actual launch preparation")
        .unwrap();
    let pane =
        owner_fixture_block_on(owner.probe(&id, receipt["incarnation"].as_u64().unwrap())).unwrap();
    assert!(
        pane.pty.try_wait().unwrap().is_none(),
        "the actual launch installs its live child within the budget"
    );
    super::pane_control_tests::control_close(&owner, &pane);
    owner_fixture_block_on(owner.shutdown());
}

/// Issue #4802 AC-2: a launch into a worktree that already has a live agent
/// pane is refused. The Monitor delivery is acknowledged onto the running pane
/// instead, so the Issue ends up bound to one pane rather than accumulating a
/// fresh one per relaunch (#4758 collected sixteen). A finished pane does not
/// block a launch.
#[test]
fn scheduler_delivery_into_a_worktree_with_a_live_agent_pane_adopts_it() {
    use gwt::project_runtime::{
        events::{OwnerCommand, OwnerEvent},
        launch_payload::OwnerLaunchMetadata,
    };
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // Assert delivery admission and replay outcomes, rather than native Git latency.
    let _projection_timeout = ScopedEnvOverride::set(
        "GWT_TEST_ISSUE_MONITOR_FALLBACK_PROJECTION_TIMEOUT_MS",
        "10000",
    );
    for (case, label, pane_status, expect_adoption, pending_identity) in [
        (
            "running",
            "running pane",
            WindowProcessStatus::Running,
            true,
            false,
        ),
        ("idle", "idle pane", WindowProcessStatus::Idle, true, false),
        (
            "stopped",
            "stopped pane",
            WindowProcessStatus::Stopped,
            false,
            false,
        ),
        (
            "pre-session",
            "pre-session Monitor pane",
            WindowProcessStatus::Starting,
            true,
            true,
        ),
    ] {
        let temp = tempdir().expect("tempdir");
        let _home = ScopedGwtHome::set(temp.path());
        let _codex_home = ScopedEnvOverride::set("CODEX_HOME", temp.path().join(".codex"));
        let _session_id = ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_ID_ENV);
        let _session_runtime = ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV);
        let _ready_nonce = ScopedEnvOverride::unset(gwt_agent::GWT_CONTINUE_WORK_READY_NONCE_ENV);
        let mut fixture = monitor_relaunch_fixture(
            temp.path(),
            case,
            MonitorProviderConversationFixture::Present,
            MonitorNativeHolderFixture::None,
            true,
        );
        let owner = start_monitor_relaunch_owner(&mut fixture, false);
        let verified = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let repo = fixture.project_root.clone();
            let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
            let delivery_id = fixture.delivery_id.clone().unwrap();
            let mut config = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex)
                .working_dir(&fixture.worktree)
                .branch(git_stdout(&fixture.worktree, &["branch", "--show-current"]))
                .base_branch(git_stdout(&repo, &["branch", "--show-current"]))
                .model("gpt-5.5")
                .reasoning_level("high")
                .skip_permissions(true)
                .build();
            config.linked_issue_number = Some(3165);
            config.explicit_follow_up = true;
            config.launch_route = if pending_identity {
                gwt_agent::LaunchRoute::Autonomous
            } else {
                gwt_agent::LaunchRoute::Manual
            };
            if !expect_adoption {
                // Keep the installed native command and its health probes intact;
                // only this fixture provider's input loop reaches a real exit.
                let (environment, _) = gwt_agent::LaunchEnvironment::from_active_profile(
                    fixture.runtime.profile_config_path.as_ref().unwrap(),
                    gwt_agent::LaunchRuntimeTarget::Host,
                )
                .unwrap()
                .into_parts();
                let bin =
                    std::env::split_paths(std::ffi::OsStr::new(environment.get("PATH").unwrap()))
                        .next()
                        .unwrap();
                assert!(bin.ends_with("fixture-runner-bin"));
                let runner = bin.join(if cfg!(windows) { "codex.cmd" } else { "codex" });
                let original = fs::read_to_string(&runner).unwrap();
                let (input_loop, exit_gate) = if cfg!(windows) {
                    ("[Console]::TreatControlCAsInput = $true; while ($null -ne [Console]::ReadLine()) {}",
                    "[Console]::WriteLine('GWT_ADOPT_EXIT_READY'); $null = [Console]::ReadLine(); exit 1")
                } else {
                    (
                        "while IFS= read -r line; do :; done",
                        "stty -echo; printf 'GWT_ADOPT_EXIT_READY\\n'; IFS= read -r line; exit 1",
                    )
                };
                assert_eq!(original.matches(input_loop).count(), 1);
                fs::write(&runner, original.replacen(input_loop, exit_gate, 1)).unwrap();
            }
            let mut metadata = OwnerLaunchMetadata::default();
            if pending_identity {
                let mut feedback = scheduler_feedback(3165);
                feedback.scheduler_project_root = Some(repo.clone());
                feedback.scheduler_delivery_id = Some(delivery_id.clone());
                feedback.scheduler_session_mode = Some(config.session_mode);
                metadata.launch_feedback_context = Some(feedback);
            }
            let owner_id = owner.pane_id("native-holder");
            let receipt = owner_fixture_block_on(owner.command(OwnerCommand::LaunchAgent {
                id: owner_id.clone(),
                operation_id: format!("native-adoption-holder-{case}"),
                tab_id: owner_id.split_once("::").unwrap().0.into(),
                config: Box::new(config),
                metadata: Box::new(metadata),
                cols: 80,
                rows: 24,
            }))
            .unwrap_or_else(|error| {
                let cached = gwt::scheduler_worker::load_cached_scheduler_candidate(
                    &issue_cache_root(&repo),
                    3165,
                );
                let prefs = gwt::load_scheduler_prefs(&prefs_path).unwrap();
                panic!(
                    "the actual native holder is admitted before its delivery replay: {error}; cached={cached:?}; pending={:?}",
                    prefs.pending_launch_deliveries
                );
            });
            let pane = owner_fixture_block_on(
                owner.probe(&owner_id, receipt["incarnation"].as_u64().unwrap()),
            )
            .unwrap();
            assert_eq!(receipt["session_id"], pane.session.as_ref().unwrap().id);
            assert_eq!(
                pane.session.as_ref().unwrap().agent_id,
                gwt_agent::AgentId::Codex
            );
            assert!(pane.pending_fresh_execution.is_some());
            let holder_sid = pane.session.as_ref().unwrap().id.clone();
            let holder_pid = pane.pty.process_id();
            assert!(holder_pid.is_some());
            if !pending_identity {
                authenticate_monitor_owner_readiness(&owner, &pane);
            }
            if expect_adoption && !pending_identity {
                // Live hooks deliberately retain a recoverable native exit. The
                // finished-holder variant instead follows its real DiagnosticExit.
                let mut hook = runtime_hook_state_for_event(
                    if pane_status == WindowProcessStatus::Idle {
                        "idle"
                    } else {
                        "running"
                    },
                    "PostToolUse",
                    &holder_sid,
                );
                hook.project_root = Some(repo.display().to_string());
                hook.branch = Some(pane.session.as_ref().unwrap().branch.clone());
                hook.agent_session_id
                    .clone_from(&pane.session.as_ref().unwrap().agent_session_id);
                hook.occurred_at = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
                assert!(owner_fixture_block_on(pane.runtime_hook(&hook))
                    .unwrap()
                    .is_success());
            }
            let pane = owner_fixture_block_on(owner.probe(&owner_id, pane.incarnation)).unwrap();
            fixture.runtime.tab_mut("tab-1").unwrap().workspace = WindowRegistry::from_persisted(
                gwt::persistence::load_workspace_state(&gwt::persistence::workspace_state_path(
                    &repo,
                ))
                .unwrap(),
            );
            let raw = owner_id.split_once("::").unwrap().1;
            fixture.runtime.register_window("tab-1", raw);
            let live_window_id = combined_window_id("tab-1", raw);
            let context = fixture.runtime.test_context();
            let owner_identity = owner.client().identity().unwrap().clone();
            let state = fixture.runtime.project_state_mut(&context).unwrap();
            state.project_owner_connection_id = 1;
            state.project_owner_identity = Some(owner_identity.clone());
            let snapshot = owner_fixture_block_on(owner.command(OwnerCommand::Snapshot {
                id: owner_id.clone(),
                incarnation: pane.incarnation,
            }))
            .unwrap();
            fixture.runtime.install_remote_owner_projection(
                &context,
                &live_window_id,
                owner.client(),
                serde_json::from_value(snapshot).unwrap(),
                (!pending_identity).then(|| pane.session.as_ref().unwrap().clone()),
            );
            if !pending_identity {
                fixture
                    .runtime
                    .launch_wizard_cache
                    .record_session(pane.session.as_ref().unwrap().clone());
            } else {
                assert!(
                    fixture
                        .runtime
                        .launch_wizard_cache
                        .session_by_id(&holder_sid)
                        .is_none(),
                    "the GUI has not read the Prepared Session ledger yet"
                );
                assert_eq!(
                    fixture.runtime.active_agent_sessions[&live_window_id].session_id, holder_sid,
                    "the owner snapshot still supplies its exact pending Session identity"
                );
                let prefs = gwt::load_scheduler_prefs(&prefs_path).unwrap();
                assert!(!prefs.launch_confirmations.contains_key(&3165),
                "a real Prepared Monitor pane cannot acknowledge before authenticated readiness");
            }
            let mut observed = owner.subscribe();
            if !expect_adoption {
                owner_fixture_block_on(async {
                    // test-hygiene: allow-wall-clock-deadline Actual provider output establishes the exit gate; no scheduler delay is asserted.
                    tokio::time::timeout(gwt_core::deadline_budget::HANG_GUARD, async {
                        loop {
                            let snapshot = owner
                                .command(OwnerCommand::Snapshot {
                                    id: owner_id.clone(),
                                    incarnation: pane.incarnation,
                                })
                                .await
                                .unwrap();
                            if snapshot["screen"]
                                .as_str()
                                .is_some_and(|screen| screen.contains("GWT_ADOPT_EXIT_READY"))
                            {
                                break;
                            }
                            tokio::task::yield_now().await;
                        }
                    })
                    .await
                    .unwrap();
                    owner
                        .command(OwnerCommand::Input {
                            id: owner_id.clone(),
                            incarnation: pane.incarnation,
                            data: if cfg!(windows) { b"exit\r" } else { b"exit\n" }.to_vec(),
                        })
                        .await
                        .unwrap();
                    // test-hygiene: allow-wall-clock-deadline Exact Closed follows the owner's exit-confirmed status and completed process-tree reap; the status alone can precede teardown.
                    tokio::time::timeout(gwt_core::deadline_budget::HANG_GUARD, async {
                    let mut exit_confirmed = false;
                    loop {
                        let event = observed.recv().await.unwrap();
                        exit_confirmed |= matches!(&event, OwnerEvent::Status { id, incarnation, exit_confirmed: true, .. }
                            if id == &owner_id && *incarnation == pane.incarnation);
                        let closed = matches!(&event, OwnerEvent::Closed { id, incarnation, error: None, .. }
                            if id == &owner_id && *incarnation == pane.incarnation);
                        fixture.runtime.handle_project_owner_event(&context, 1, &owner_identity, event);
                        if closed { break; }
                    }
                    assert!(exit_confirmed, "the exact native provider exit precedes its Closed acknowledgement");
                }).await.unwrap();
                });
                assert!(pane.pty.tree_exit_confirmed());
                assert!(pane.pty.try_wait().unwrap().is_some());
                assert!(!fixture.runtime.scheduler_window_is_live(&live_window_id));
                assert!(fixture.runtime.tabs[0]
                    .workspace
                    .persisted()
                    .windows
                    .iter()
                    .any(|window| window.id == raw
                        && window.session_id.as_deref() == Some(holder_sid.as_str())));
            } else if !pending_identity {
                assert_eq!(
                    fixture.runtime.window_status(&live_window_id),
                    Some(pane_status)
                );
            }
            let runtime = &mut fixture.runtime;
            assert!(
                runtime
                    .scheduler_window_snapshot_for_tab(
                        "tab-1",
                        &gwt_core::timestamp::UtcTimestamp::now().to_rfc3339()
                    )
                    .is_none(),
                "the GUI cannot republish the native owner's panes under tab aliases"
            );
            let issued_session = pane.session.as_ref().unwrap();
            assert_eq!(
                gwt::cli::execution_state::session_launch_route_from_session(issued_session)
                    == gwt_agent::LaunchRoute::Autonomous,
                pending_identity,
                "{label}: only the actual Monitor launch route owns this observation"
            );
            assert_eq!(
                issued_session.linked_issue_number,
                Some(3165),
                "{label}: actual Issue identity is observable"
            );
            let inventory = owner_fixture_block_on(owner.command(OwnerCommand::ListPanes)).unwrap();
            let physical = inventory["panes"]
                .as_array()
                .unwrap()
                .iter()
                .find(|current| current["id"] == owner_id);
            if expect_adoption {
                let physical = physical.expect("the native owner observes the exact live holder");
                assert_eq!(physical["session_id"], holder_sid);
                assert_eq!(physical["incarnation"], pane.incarnation);
                assert_eq!(physical["child_pid"], holder_pid.unwrap());
            } else {
                assert!(
                    physical.is_none(),
                    "the finished diagnostic row is not a live holder"
                );
            }

            let (ack_spawner, ack_tasks) = BlockingTaskSpawner::queued();
            runtime.blocking_tasks = ack_spawner;
            let mut events = runtime.auto_launch_scheduler_delivery_events_for_project(
                &repo,
                3165,
                LinkedIssueKind::Spec,
                Some(delivery_id.clone()),
                gwt::SchedulerLaunchSessionStrategy::ResumeIfSafe,
            );
            // The facts completion queues the separate adoption RPC. Keep it queued
            // while proving a genuine pre-readiness holder has not acknowledged.
            drain_queued_blocking_tasks(&ack_tasks);
            events.extend(runtime.handle_scheduler_launch_prepared(
                take_issue4803_monitor_preparation(&fixture.recorded_events),
            ));
            if pending_identity {
                let prefs = gwt::load_scheduler_prefs(&prefs_path).unwrap();
                assert!(!prefs.launch_confirmations.contains_key(&3165));
                let inventory =
                    owner_fixture_block_on(owner.command(OwnerCommand::ListPanes)).unwrap();
                assert_eq!(
                    inventory["panes"].as_array().unwrap().len(),
                    1,
                    "the pre-Session replay does not install a second physical pane"
                );
                authenticate_monitor_owner_readiness(&owner, &pane);
            }
            events.extend(commit_scheduler_preparations(
                runtime,
                &ack_tasks,
                &fixture.recorded_events,
            ));
            if !expect_adoption {
                let new_id = runtime
                    .runtimes
                    .iter()
                    .find(|(_, projection)| projection.owner_pane_id != owner_id)
                    .map(|(_, projection)| {
                        (projection.owner_pane_id.clone(), projection.incarnation)
                    })
                    .unwrap();
                let new_pane = owner_fixture_block_on(owner.probe(&new_id.0, new_id.1)).unwrap();
                if new_pane.pending_fresh_execution.is_some() {
                    authenticate_monitor_owner_readiness(&owner, &new_pane);
                }
            }
            events.extend(runtime.finish_queued_delivery_acks(&ack_tasks));
            let agent_windows = runtime.tabs[0]
                .workspace
                .persisted()
                .windows
                .iter()
                .filter(|window| window.preset == WindowPreset::Agent)
                .count();
            let prefs = gwt::load_scheduler_prefs(&prefs_path).expect("reload prefs");
            let reloaded = test_monitor_with_prefs(gwt::SchedulerConfig::default(), prefs.clone());
            if expect_adoption {
                assert_eq!(agent_windows, 1, "{label}: no second pane is opened");
                assert!(
                    events.iter().any(|event| matches!(
                        &event.event,
                        BackendEvent::SchedulerToast { message, .. }
                            if message.contains("did not open a second pane")
                    )),
                    "{label}: the refusal is reported: {events:?}; prefs={prefs:?}"
                );
                assert!(
                    prefs.pending_launch_deliveries.is_empty(),
                    "{label}: the delivery is acknowledged onto the live pane"
                );
                assert_eq!(
                    reloaded.launched_window_issue(&owner_id),
                    Some(3165),
                    "{label}: the Issue is bound to the pane already working it"
                );
                let retained =
                    owner_fixture_block_on(owner.probe(&owner_id, pane.incarnation)).unwrap();
                assert_eq!(retained.session.as_ref().unwrap().id, holder_sid);
                assert_eq!(retained.pty.process_id(), holder_pid);
                assert!(retained.pty.try_wait().unwrap().is_none());
                let inventory =
                    owner_fixture_block_on(owner.command(OwnerCommand::ListPanes)).unwrap();
                assert_eq!(
                    inventory["panes"].as_array().unwrap().len(),
                    1,
                    "{label}: no second actual PTY"
                );
                assert!(inventory["pending"].as_array().unwrap().is_empty());
            } else {
                assert_eq!(
                    agent_windows, 2,
                    "{label}: a finished pane does not block a launch"
                );
                assert!(
                    runtime.tabs[0]
                        .workspace
                        .persisted()
                        .windows
                        .iter()
                        .any(|window| window.id == raw
                            && window.session_id.as_deref() == Some(holder_sid.as_str())),
                    "the finished native holder's diagnostic row survives the new launch"
                );
                assert!(pane.pty.tree_exit_confirmed());
            }
        }));
        let inventory = owner_fixture_block_on(owner.command(OwnerCommand::ListPanes)).unwrap();
        let panes = inventory["panes"].as_array().unwrap().clone();
        for pane in panes {
            owner_fixture_block_on(owner.command(OwnerCommand::Close {
                id: pane["id"].as_str().unwrap().into(),
                incarnation: pane["incarnation"].as_u64().unwrap(),
            }))
            .unwrap();
        }
        fixture.runtime.test_project_owners.clear();
        let owner = Arc::try_unwrap(owner)
            .ok()
            .expect("the actual fixture releases its owner handles");
        owner_fixture_block_on(owner.shutdown());
        if let Err(error) = verified {
            std::panic::resume_unwind(error);
        }
    }
}

#[test]
fn durable_delivery_fallback_commit_budget_is_an_explicit_runtime_dependency() {
    use gwt::project_runtime::{events::OwnerCommand, installation::SchedulerLaunchClaimInput};
    use gwt::runtime_daemon_events::SchedulerControlPublishError;
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let _codex_home = ScopedEnvOverride::set("CODEX_HOME", temp.path().join(".codex"));
    let _session_id = ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_ID_ENV);
    let _session_runtime = ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV);
    let _ready_nonce = ScopedEnvOverride::unset(gwt_agent::GWT_CONTINUE_WORK_READY_NONCE_ENV);
    let mut fixture = monitor_relaunch_fixture(
        temp.path(),
        "budgeted-durable-delivery",
        MonitorProviderConversationFixture::Present,
        MonitorNativeHolderFixture::None,
        true,
    );
    let owner = start_monitor_relaunch_owner_with_monitor(&mut fixture, false, false);
    eprintln!("budget fallback: actual private owner started");
    let repo = fixture.project_root.clone();
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let delivery_id = fixture.delivery_id.clone().unwrap();
    let issue = fixture.execution_owner.number;
    let identity = owner.client().identity().unwrap().clone();
    let operation_id = format!("monitor-delivery:{delivery_id}");
    let owner_pane_id = owner.pane_id(
        &gwt::project_runtime::continuation::manual_successor_stable_component(
            "project-pane",
            &operation_id,
        ),
    );
    let recorded_events = fixture.recorded_events.clone();
    let execution_owner = fixture.execution_owner;
    let source_session_id = fixture.source_session_id.clone();
    let native_conversation_id = fixture.native_conversation_id.clone();
    let runtime = &mut fixture.runtime;
    let context = runtime.test_context();
    assert_eq!(
        runtime.scheduler_fallback_commit_timeout,
        super::super::TEST_SCHEDULER_FALLBACK_COMMIT_TIMEOUT,
        "the test fixture must pin its own fallback commit budget",
    );
    assert!(
        super::super::TEST_SCHEDULER_FALLBACK_COMMIT_TIMEOUT
            > super::super::SCHEDULER_FALLBACK_COMMIT_TIMEOUT,
        "the test budget must not inherit the production GUI-thread budget",
    );
    assert!(matches!(
        gwt::load_scheduler_authority_fence(&prefs_path).unwrap(),
        gwt::SchedulerAuthorityFenceState::Missing
    ));
    let original = fs::read(&prefs_path).unwrap();
    // Keep the real runtime field connected to its production commit helper.
    // The owner has its own budget; GUI canvas events cannot prove a claim.
    runtime.scheduler_fallback_commit_timeout = Duration::ZERO;
    let error = runtime
        .commit_local_scheduler_control(&context, |monitor| {
            monitor.claim_launch_delivery(
                issue,
                &delivery_id,
                &identity.host_instance_id,
                identity.pid,
                &owner_pane_id,
                gwt::process::is_host_process_alive,
            )
        })
        .expect_err("the runtime's exhausted commit budget must reject its claim");
    assert!(
        error
            .to_string()
            .contains(gwt_core::operation_deadline::DEADLINE_EXPIRED_MARKER),
        "{error}"
    );
    assert_eq!(fs::read(&prefs_path).unwrap(), original);
    let mut claim = SchedulerLaunchClaimInput {
        project_root: repo.clone(),
        issue_number: issue,
        delivery_id: delivery_id.clone(),
        materializer_window_id: owner_pane_id.clone(),
        materializer_id: identity.host_instance_id.clone(),
        materializer_pid: identity.pid,
        fallback_timeout: Duration::ZERO,
        snapshot: runtime.scheduler_window_snapshot_for_tab(
            "tab-1",
            &gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
        ),
        snapshot_tabs: std::collections::BTreeSet::from(["tab-1".into()]),
    };
    let unavailable = || {
        SchedulerControlPublishError::TransportUnavailable(
            "this physical owner has no Monitor transport".into(),
        )
    };
    let error = claim
        .claim_with_publishers(|_, _| Err(unavailable()), |_| Err(unavailable()))
        .expect_err("an exhausted canonical fallback must reject the same claim");
    assert!(
        error
            .to_string()
            .contains(gwt_core::operation_deadline::DEADLINE_EXPIRED_MARKER),
        "{error}"
    );
    assert_eq!(fs::read(&prefs_path).unwrap(), original);
    assert!(
        gwt::load_scheduler_prefs(&prefs_path)
            .expect("reload prefs")
            .pending_launch_deliveries
            .iter()
            .any(|delivery| delivery.delivery_id == delivery_id
                && delivery.materializer_window_id.is_none()),
        "a starved claim must leave the delivery unbound and replayable",
    );
    let inventory = owner_fixture_block_on(owner.command(OwnerCommand::ListPanes)).unwrap();
    assert!(inventory["panes"].as_array().unwrap().is_empty());
    assert!(inventory["pending"].as_array().unwrap().is_empty());
    assert!(runtime.tabs[0].workspace.persisted().windows.is_empty());
    runtime.scheduler_fallback_commit_timeout =
        super::super::TEST_SCHEDULER_FALLBACK_COMMIT_TIMEOUT;
    let (_, accepted) = runtime
        .commit_local_scheduler_control(&context, |monitor| {
            monitor.claim_launch_delivery(
                issue,
                &delivery_id,
                &identity.host_instance_id,
                identity.pid,
                &owner_pane_id,
                gwt::process::is_host_process_alive,
            )
        })
        .expect("the explicit runtime budget must commit its exact claim");
    assert!(accepted);
    claim.fallback_timeout = runtime.scheduler_fallback_commit_timeout;
    assert!(claim
        .claim_with_publishers(|_, _| Err(unavailable()), |_| Err(unavailable()))
        .expect("the same tuple replays through the canonical explicit budget"));
    let claimed = gwt::load_scheduler_prefs(&prefs_path).unwrap();
    let delivery = claimed
        .pending_launch_deliveries
        .iter()
        .find(|delivery| delivery.delivery_id == delivery_id)
        .unwrap();
    assert_eq!(
        delivery.materializer_id.as_deref(),
        Some(identity.host_instance_id.as_str())
    );
    assert_eq!(delivery.materializer_pid, Some(identity.pid));
    assert_eq!(
        delivery.materializer_window_id.as_deref(),
        Some(owner_pane_id.as_str())
    );
    let scope = gwt_core::daemon::RuntimeScope::from_project_root(
        &repo,
        gwt_core::daemon::RuntimeTarget::Host,
    )
    .unwrap();
    let endpoint_path = scope.endpoint_path(&gwt_core::paths::gwt_home());
    let endpoint_bytes = fs::read(&endpoint_path).unwrap();
    eprintln!("budget fallback: positive canonical claim pane={owner_pane_id}");
    let verified = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let checkpoint = owner_fixture_block_on(owner.pause_next_agent_launch_at(
            gwt::project_runtime::test_support::OwnerLaunchStage::MaterializedBeforeInstall,
        ))
        .unwrap();
        let (spawner, tasks) = BlockingTaskSpawner::queued();
        runtime.blocking_tasks = spawner;
        let mut replay = runtime.auto_launch_scheduler_delivery_events_for_project(
            &repo,
            issue,
            LinkedIssueKind::Spec,
            Some(delivery_id.clone()),
            gwt::SchedulerLaunchSessionStrategy::ResumeIfSafe,
        );
        eprintln!("budget fallback: facts queued");
        drain_queued_blocking_tasks(&tasks);
        let prepared = take_issue4803_monitor_preparation(&recorded_events);
        replay.extend(runtime.handle_scheduler_launch_prepared(prepared));
        eprintln!("budget fallback: actual owner launch queued");
        let launch_tasks = tasks.clone();
        let home = temp.path().to_path_buf();
        let (finished, finish) = tokio::sync::oneshot::channel();
        let worker = thread::spawn(move || {
            let _home = ScopedGwtHome::set(home);
            drain_queued_blocking_tasks(&launch_tasks);
            let _ = finished.send(());
        });
        let captured = owner_fixture_block_on(async {
            // test-hygiene: allow-wall-clock-deadline The real launch checkpoint orders the discovery fault before its first Monitor marker publication.
            tokio::time::timeout(Duration::from_secs(30), async {
                tokio::select! {
                    evidence = checkpoint.wait() => Some(evidence),
                    _ = finish => None,
                }
            })
            .await
        });
        eprintln!(
            "budget fallback: checkpoint={:?}",
            captured.as_ref().map(|evidence| evidence
                .as_ref()
                .map(|evidence| (&evidence.id, evidence.incarnation)))
        );
        let corrupted = if matches!(&captured, Ok(Some(_))) {
            fs::write(&endpoint_path, b"{\"pid\":")
        } else {
            Ok(())
        };
        checkpoint.release();
        let joined = worker.join();
        for event in recorded_events.lock().unwrap().iter() {
            if let UserEvent::RemoteOwnerLaunchComplete(completion) =
                recorded_project_payload(event)
            {
                eprintln!(
                    "budget fallback: completion window={} result={:?}",
                    completion.window_id,
                    completion.result.as_ref().map(std::mem::discriminant)
                );
            }
        }
        captured
            .expect("the same preclaimed private owner must materialize its Session")
            .expect("the actual launch worker completed before its Session checkpoint");
        corrupted.expect("inject only the budget fixture's malformed discovery descriptor");
        joined.expect("actual budgeted owner launch worker");
        replay.extend(commit_scheduler_preparations(
            runtime,
            &tasks,
            &recorded_events,
        ));
        eprintln!("budget fallback: actual owner launch completion dispatched");
        assert!(replay.iter().any(|event| matches!(event.event, BackendEvent::WorkspaceState { .. })),
        "the same delivery replays into exactly one window once the budget is explicit: {replay:?}");
        assert_eq!(
            runtime.tabs[0]
                .workspace
                .persisted()
                .windows
                .iter()
                .filter(|window| window.preset == WindowPreset::Agent)
                .count(),
            1,
        );
        let alias = runtime
            .runtimes
            .iter()
            .find_map(|(alias, projection)| {
                (projection.owner_pane_id == owner_pane_id).then(|| alias.clone())
            })
            .unwrap_or_else(|| {
                panic!("the exact budgeted owner launch must project its runtime: {replay:?}")
            });
        let pane = owner_runtime_probe(runtime, &alias);
        assert_eq!(pane.id, owner_pane_id);
        let session_id = pane.session.as_ref().unwrap().id.clone();
        let child_pid = pane.pty.process_id().unwrap();
        let still_pending = gwt::load_scheduler_prefs(&prefs_path).unwrap();
        let exact_pending = still_pending
            .pending_launch_deliveries
            .iter()
            .any(|delivery| {
                delivery.delivery_id == delivery_id
                    && delivery.materializer_window_id.as_deref() == Some(owner_pane_id.as_str())
                    && delivery.materializer_id.as_deref()
                        == Some(identity.host_instance_id.as_str())
                    && delivery.materializer_pid == Some(identity.pid)
            });
        let exact_ack =
            still_pending
                .launch_confirmations
                .get(&issue)
                .is_some_and(|confirmation| {
                    confirmation.window_id == pane.id
                        && confirmation.delivery_id.as_deref() == Some(delivery_id.as_str())
                })
                && still_pending.launch_bindings.get(&pane.id) == Some(&issue);
        assert!(
            exact_pending || exact_ack,
            "the same actual owner tuple must remain pending or be exactly ACKed"
        );
        if pane.pending_fresh_execution.is_some() {
            assert!(exact_pending);
            assert!(!still_pending.launch_confirmations.contains_key(&issue));
            authenticate_monitor_owner_readiness(&owner, &pane);
        } else {
            let session = pane.session.as_ref().unwrap();
            assert_eq!(session.id, source_session_id);
            assert_eq!(session.session_mode, gwt_agent::SessionMode::Resume);
            assert_eq!(
                session.exact_resume_session_id(),
                Some(native_conversation_id.as_str())
            );
            let binding = session.execution_binding.as_ref().unwrap();
            let grant = pane.grant.as_ref().unwrap();
            assert_eq!(grant.principal().active_execution_binding(), Some(binding));
            assert!(pane.issuer.grant_is_current(grant));
            assert!(
                gwt::cli::execution_state::current_active_execution_binding_matches(
                    &session.worktree_path,
                    execution_owner,
                    &session.id,
                    &binding.identity,
                )
                .unwrap(),
                "the actual resumed Session must already hold Active authority"
            );
        }
        eprintln!("budget fallback: actual readiness or exact Active resume verified");
        let acknowledged =
            owner_fixture_block_on(owner.command(OwnerCommand::AcknowledgeMonitorLaunch {
                id: pane.id.clone(),
                incarnation: pane.incarnation,
                issue_number: issue,
                delivery_id: Some(delivery_id.clone()),
            }))
            .unwrap();
        assert_eq!(acknowledged["acknowledged"], true);
        let prefs = gwt::load_scheduler_prefs(&prefs_path).unwrap();
        assert!(prefs.pending_launch_deliveries.is_empty());
        assert_eq!(prefs.launch_bindings.get(&pane.id), Some(&issue));
        assert_eq!(
            prefs.launch_confirmations[&issue].delivery_id.as_deref(),
            Some(delivery_id.as_str())
        );
        let inventory = owner_fixture_block_on(owner.command(OwnerCommand::ListPanes)).unwrap();
        assert_eq!(inventory["panes"].as_array().unwrap().len(), 1);
        assert_eq!(inventory["panes"][0]["session_id"], session_id);
        assert_eq!(inventory["panes"][0]["child_pid"], child_pid);
        assert!(pane.pty.try_wait().unwrap().is_none());
    }));
    if let Err(panic) = &verified {
        eprintln!(
            "budget fallback: caught assertion={:?}",
            panic
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| panic.downcast_ref::<&str>().copied())
        );
    }
    eprintln!(
        "budget fallback: assertion_ok={}; discovery remains unavailable; reading cleanup inventory",
        verified.is_ok()
    );
    let inventory = owner_fixture_block_on(owner.command(OwnerCommand::ListPanes)).unwrap();
    for row in inventory["panes"].as_array().unwrap() {
        if row["id"] == owner_pane_id {
            eprintln!(
                "budget fallback: closing exact incarnation {}",
                row["incarnation"]
            );
            owner_fixture_block_on(owner.command(OwnerCommand::Close {
                id: owner_pane_id.clone(),
                incarnation: row["incarnation"].as_u64().unwrap(),
            }))
            .expect("drain only this exact budgeted owner incarnation");
        }
    }
    fs::write(endpoint_path, endpoint_bytes)
        .expect("restore only the budget fixture's endpoint fault");
    runtime.runtimes.clear();
    runtime.test_project_owners.remove(&repo);
    eprintln!("budget fallback: exact close settled; shutting down owner");
    owner_fixture_block_on(
        Arc::try_unwrap(owner)
            .ok()
            .expect("drained budgeted owner")
            .shutdown(),
    );
    verified.unwrap_or_else(|panic| std::panic::resume_unwind(panic));
}

#[test]
fn issue_5642_materializing_replay_preserves_the_unconsumed_initial_launch() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // This verifies replay ownership, not the daemon's wall-clock ACK latency.
    let _control_budget = ScopedEnvOverride::set(
        "GWT_TEST_BUDGET_DURABLE_ISSUE_MONITOR_CONTROL_MS",
        gwt_core::deadline_budget::HANG_GUARD
            .as_millis()
            .to_string(),
    );
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let _codex_home = ScopedEnvOverride::set("CODEX_HOME", temp.path().join(".codex"));
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let _session_id = ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_ID_ENV);
    let _session_runtime = ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV);
    let _ready_nonce = ScopedEnvOverride::unset(gwt_agent::GWT_CONTINUE_WORK_READY_NONCE_ENV);
    let _forward_url = ScopedEnvOverride::unset(gwt_agent::GWT_HOOK_FORWARD_URL_ENV);
    let _forward_token = ScopedEnvOverride::unset(gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV);
    let _pane_url = ScopedEnvOverride::unset(gwt_agent::GWT_PANE_WS_URL_ENV);
    let mut fixture = monitor_relaunch_fixture(
        temp.path(),
        "initial-worker-lifetime",
        MonitorProviderConversationFixture::Present,
        MonitorNativeHolderFixture::None,
        true,
    );
    let owner = start_monitor_relaunch_owner(&mut fixture, false);
    let delivery_id = fixture.delivery_id.clone().expect("durable delivery");
    prepare_monitor_relaunch(
        &mut fixture,
        gwt::SchedulerLaunchSessionStrategy::FreshRequired,
    );
    // Keep the genuine owner's successful reply queued. The GUI's immutable
    // pending operation still owns its placeholder until that reply is applied.
    let completion = take_remote_owner_launch_completion(&fixture.recorded_events);
    let (owner_id, incarnation, session_id, child_pid) = match &completion.result {
        Ok(super::super::RemoteOwnerLaunchOutcome::Runtime(snapshot, _)) => (
            snapshot.id.clone(),
            snapshot.incarnation,
            snapshot
                .session_id
                .clone()
                .expect("actual owner Session ID"),
            snapshot.child_pid.expect("actual native child"),
        ),
        Err(error) => panic!("initial actual owner launch refused: {error}"),
        Ok(super::super::RemoteOwnerLaunchOutcome::MonitorFailureClosed { detail }) => {
            panic!("initial actual Monitor launch closed: {detail}")
        }
        Ok(super::super::RemoteOwnerLaunchOutcome::Failed { failure, .. }) => {
            panic!("initial actual owner launch failed: {}", failure.detail)
        }
        _ => panic!("initial actual owner launch returned a terminal outcome"),
    };
    let pane = owner_fixture_block_on(owner.probe(&owner_id, incarnation)).unwrap();
    assert_eq!(pane.session.as_ref().unwrap().id, session_id);
    assert_eq!(pane.pty.process_id(), Some(child_pid));
    assert!(pane.pty.try_wait().unwrap().is_none());
    assert!(
        fixture.runtime.runtimes.is_empty(),
        "the GUI reply remains unconsumed"
    );
    let window_id = match fixture
        .runtime
        .scheduler_launch_deliveries
        .get_mut(&delivery_id)
        .expect("materializing delivery")
    {
        super::super::SchedulerLaunchDeliveryState::Materializing {
            window_id,
            started_at,
            ..
        } => {
            // test-hygiene: allow-wall-clock-deadline inject an elapsed TTL without sleeping; worker completion determines replay ordering.
            *started_at = Instant::now() - Duration::from_secs(61);
            window_id.clone()
        }
        state => panic!("expected materializing delivery, got {state:?}"),
    };
    let generation = fixture.runtime.window_lifecycle_generations.lock().unwrap()[&window_id];
    let pending = &fixture.runtime.pending_launch_completions[&window_id];
    let operation_id = pending.operation_id.clone();
    let current = pending.current.clone();
    let inflight = fixture.runtime.inflight_launches.clone();
    let feedback = fixture.runtime.pending_launch_feedback_contexts[&window_id]
        .scheduler_delivery_id
        .clone();
    fixture.runtime.auto_launch_scheduler_delivery_events(
        &fixture.runtime.test_context(),
        3165,
        LinkedIssueKind::Spec,
        Some(delivery_id),
        gwt::SchedulerLaunchSessionStrategy::FreshRequired,
    );
    let generation_after = fixture
        .runtime
        .window_lifecycle_generations
        .lock()
        .unwrap()
        .get(&window_id)
        .copied();
    let inflight_after = fixture.runtime.inflight_launches.clone();
    let feedback_after = fixture
        .runtime
        .pending_launch_feedback_contexts
        .get(&window_id)
        .and_then(|feedback| feedback.scheduler_delivery_id.clone());
    let agent_windows = fixture.runtime.tabs[0]
        .workspace
        .persisted()
        .windows
        .iter()
        .filter(|window| window.preset == WindowPreset::Agent)
        .count();
    let replay_operation = fixture
        .runtime
        .pending_launch_completions
        .get(&window_id)
        .map(|pending| pending.operation_id.clone());
    let current_before_refresh = current.load(std::sync::atomic::Ordering::Acquire);
    let inventory = owner_fixture_block_on(
        owner.command(gwt::project_runtime::events::OwnerCommand::ListPanes),
    )
    .unwrap();
    let initial_worker_before_refresh = fixture
        .runtime
        .pending_launch_completions
        .contains_key(&window_id);
    let tab_id = fixture.runtime.tabs[0].id.clone();
    fixture.runtime.refresh_project_tab_incarnation(&tab_id);
    let initial_worker_after_refresh = fixture
        .runtime
        .pending_launch_completions
        .contains_key(&window_id);
    let (spawner, cleanup_tasks) = BlockingTaskSpawner::queued();
    fixture.runtime.blocking_tasks = spawner;
    fixture
        .runtime
        .handle_remote_owner_launch_complete(completion);
    fixture
        .runtime
        .close_window_after_scheduler_finalize_events(&window_id);
    drain_queued_blocking_tasks(&cleanup_tasks);
    let surviving = owner_fixture_block_on(owner.probe(&owner_id, incarnation)).ok();
    if let Some(surviving) = &surviving {
        pane_control_tests::control_close(&owner, surviving);
    }
    fixture
        .runtime
        .test_project_owners
        .remove(&fixture.project_root);
    owner_fixture_block_on(
        Arc::try_unwrap(owner)
            .ok()
            .expect("drained pending owner")
            .shutdown(),
    );

    assert_eq!(
        generation_after,
        Some(generation),
        "a queued initial completion still owns its original window generation"
    );
    assert_eq!(
        inflight_after, inflight,
        "the original launch remains in flight"
    );
    assert_eq!(feedback_after, feedback);
    assert_eq!(agent_windows, 1);
    assert_eq!(replay_operation, Some(operation_id));
    assert!(current_before_refresh);
    assert!(!current.load(std::sync::atomic::Ordering::Acquire));
    assert_eq!(inventory["panes"].as_array().unwrap().len(), 1);
    assert_eq!(inventory["panes"][0]["session_id"], session_id);
    assert_eq!(inventory["panes"][0]["child_pid"], child_pid);
    assert!(initial_worker_before_refresh);
    assert!(
        !initial_worker_after_refresh,
        "project incarnation refresh must retire its initial launch worker tracking"
    );
    assert!(fixture.runtime.initial_launch_workers.is_empty());
    assert!(
        surviving.is_none(),
        "a stale GUI reply must cancel only its actual pending owner operation"
    );
    assert!(pane.pty.try_wait().unwrap().is_some());
}

#[test]
fn durable_scheduler_delivery_preserves_live_materializer_and_replays_after_it_stops() {
    use gwt::project_runtime::{
        client::ProjectRuntimeClient,
        events::{OwnerCommand, OwnerEvent},
    };
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(root) = std::env::var_os("GWT_TEST_LIVE_MATERIALIZER_ROOT") {
        // A different real Host must release its GUI lifetime and exit before
        // another materializer can acquire this durable delivery.
        let root = PathBuf::from(root);
        let _home = ScopedGwtHome::set(PathBuf::from(
            std::env::var_os("GWT_TEST_LIVE_MATERIALIZER_HOME").unwrap(),
        ));
        let owner = owner_fixture_block_on(
            gwt::project_runtime::test_support::ProjectOwnerHarness::start_with_monitor(&root),
        )
        .unwrap();
        configure_owner_fixture_start_gate(&owner);
        owner_fixture_block_on(owner.set_issue_client_factory(Arc::new(|_, _| {
            Ok(Arc::new(FakeIssueClient::new()) as Arc<dyn IssueClient>)
        })))
        .unwrap();
        owner_fixture_block_on(owner.wait_monitor_idle()).unwrap();
        let mut observed = owner.subscribe();
        fs::write(root.join("live-materializer-ready"), b"ready").unwrap();
        let mut stop = String::new();
        std::io::stdin().read_line(&mut stop).unwrap();
        let inventory = owner_fixture_block_on(owner.command(OwnerCommand::ListPanes)).unwrap();
        let panes = inventory["panes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                owner_fixture_block_on(owner.probe(
                    row["id"].as_str().unwrap(),
                    row["incarnation"].as_u64().unwrap(),
                ))
                .unwrap()
            })
            .collect::<Vec<_>>();
        let identities = panes.iter().map(|pane| serde_json::json!({
            "id": pane.id, "incarnation": pane.incarnation,
            "session_id": pane.session.as_ref().unwrap().id,
            "child_pid": pane.pty.process_id().unwrap(),
            "child_started_at": gwt::process::host_process_start_time(pane.pty.process_id().unwrap()).unwrap(),
        })).collect::<Vec<_>>();
        owner_fixture_block_on(owner.shutdown());
        for pane in &panes {
            assert!(
                pane.pty.tree_exit_confirmed(),
                "GuiLifetime must reap its captured tree"
            );
            assert!(pane.pty.try_wait().unwrap().is_some());
        }
        let mut closed = Vec::new();
        while let Ok(event) = observed.try_recv() {
            if matches!(
                &event,
                OwnerEvent::Status { .. } | OwnerEvent::Closed { .. }
            ) {
                closed.push(event);
            }
        }
        assert!(panes
            .iter()
            .all(|pane| closed.iter().any(|event| matches!(event,
            OwnerEvent::Closed { id, incarnation, error: None, .. }
                if id == &pane.id && *incarnation == pane.incarnation))));
        fs::write(
            root.join("live-materializer-drained.json"),
            serde_json::to_vec(&serde_json::json!({ "panes": identities, "events": closed }))
                .unwrap(),
        )
        .unwrap();
        return;
    }
    // Assert delivery admission and replay outcomes, rather than native Git latency.
    let _projection_timeout = ScopedEnvOverride::set(
        "GWT_TEST_ISSUE_MONITOR_FALLBACK_PROJECTION_TIMEOUT_MS",
        "10000",
    );
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let _codex_home = ScopedEnvOverride::set("CODEX_HOME", temp.path().join(".codex"));
    let _session_id = ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_ID_ENV);
    let _session_runtime = ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV);
    let _ready_nonce = ScopedEnvOverride::unset(gwt_agent::GWT_CONTINUE_WORK_READY_NONCE_ENV);
    let mut fixture = monitor_relaunch_fixture(
        temp.path(),
        "live-materializer",
        MonitorProviderConversationFixture::Missing,
        MonitorNativeHolderFixture::None,
        true,
    );
    // Reuse the installed-provider/profile setup before any physical launch.
    // The empty private owner relinquishes discovery before the real child binds.
    let bootstrap = start_monitor_relaunch_owner_with_monitor(&mut fixture, false, false);
    fixture.runtime.test_project_owners.clear();
    owner_fixture_block_on(Arc::try_unwrap(bootstrap).ok().unwrap().shutdown());
    let repo = fixture.project_root.clone();
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let delivery_id = fixture.delivery_id.clone().unwrap();
    let mut child = gwt_core::process::hidden_command(std::env::current_exe().unwrap())
        .args([
            "app_runtime::tests::scheduler_claim_tests::durable_scheduler_delivery_preserves_live_materializer_and_replays_after_it_stops",
            "--exact", "--nocapture",
        ])
        .env("GWT_TEST_LIVE_MATERIALIZER_ROOT", &repo)
        .env("GWT_TEST_LIVE_MATERIALIZER_HOME", temp.path())
        .env("HOME", temp.path()).env("USERPROFILE", temp.path())
        .stdin(std::process::Stdio::piped())
        .spawn().unwrap();
    let host_pid = child.id();
    let live = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let waiting_since = Instant::now();
        while !repo.join("live-materializer-ready").exists() {
            assert!(
                child.try_wait().unwrap().is_none(),
                "the actual materializer failed to bind"
            );
            // test-hygiene: allow-wall-clock-deadline The real child publishes readiness after binding its authenticated transport.
            assert!(waiting_since.elapsed() < gwt_core::deadline_budget::HANG_GUARD);
            thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(
            gwt::project_execution_policy::observation(&repo)
                .unwrap()
                .unwrap()
                .host_pid,
            std::process::id(),
            "the physical materializer preserves its controller's actual Project view"
        );
        let client = owner_fixture_block_on(ProjectRuntimeClient::from_current_project(
            &repo,
            &gwt_core::paths::gwt_home(),
        ))
        .unwrap();
        let identity = client.identity().unwrap().clone();
        assert_eq!(identity.pid, host_pid);
        assert_ne!(identity.pid, std::process::id());
        let context = fixture.runtime.test_context();
        let state = fixture.runtime.project_state_mut(&context).unwrap();
        state.project_owner_connection_id = 1;
        state.project_owner_identity = Some(identity.clone());
        fixture.runtime.scheduler_launch_deliveries.insert(
            delivery_id.clone(),
            super::super::SchedulerLaunchDeliveryState::Materializing {
                window_id: "tab-1::missing-materializer".into(),
                started_at: Instant::now(),
                accepted_owner: None,
                observation_error_reported: false,
            },
        );
        let mut replay = prepare_monitor_relaunch(
            &mut fixture,
            gwt::SchedulerLaunchSessionStrategy::ResumeIfSafe,
        );
        let completion = take_remote_owner_launch_completion(&fixture.recorded_events);
        assert!(
            matches!(
                &completion.result,
                Ok(super::super::RemoteOwnerLaunchOutcome::Runtime(..))
            ),
            "the real native materializer must be accepted: {:?}",
            completion.result.as_ref().map(std::mem::discriminant)
        );
        let window_id = completion.window_id.clone();
        if let Ok(super::super::RemoteOwnerLaunchOutcome::Runtime(snapshot, session)) =
            &completion.result
        {
            replay.extend(fixture.runtime.install_remote_owner_projection(
                &context,
                &window_id,
                client.clone(),
                snapshot.as_ref().clone(),
                session.clone(),
            ));
        }
        replay.extend(
            fixture
                .runtime
                .handle_remote_owner_launch_complete(completion),
        );
        assert!(
            replay
                .iter()
                .any(|event| matches!(event.event, BackendEvent::WorkspaceState { .. })),
            "a vanished materializing window must not suppress exact delivery replay"
        );
        assert_eq!(
            fixture.runtime.tabs[0]
                .workspace
                .persisted()
                .windows
                .iter()
                .filter(|window| window.preset == WindowPreset::Agent)
                .count(),
            1
        );
        assert!(
            !fixture
                .runtime
                .initial_launch_workers
                .contains_key(&window_id),
            "the actual completion retires its exact initial worker"
        );
        let projection = &fixture.runtime.runtimes[&window_id];
        let owner_id = projection.owner_pane_id.clone();
        let incarnation = projection.incarnation;
        let snapshot = owner_fixture_block_on(client.command(OwnerCommand::Snapshot {
            id: owner_id.clone(),
            incarnation,
        }))
        .unwrap();
        let session_id = snapshot["session_id"].as_str().unwrap().to_string();
        let child_pid = u32::try_from(snapshot["child_pid"].as_u64().unwrap()).unwrap();
        let child_started_at = gwt::process::host_process_start_time(child_pid).unwrap();
        assert!(!snapshot["exit_confirmed"].as_bool().unwrap());
        let claimed = owner_fixture_block_on(async {
            // test-hygiene: allow-wall-clock-deadline The owner commits its canonical layout marker after the launch reply; compare replay at that durable phase.
            tokio::time::timeout(gwt_core::deadline_budget::HANG_GUARD, async {
                loop {
                    let prefs = gwt::load_scheduler_prefs(&prefs_path).unwrap();
                    if prefs.pending_launch_deliveries.iter().any(|delivery| {
                        delivery.delivery_id == delivery_id
                            && delivery.workspace_durable_window_id.as_deref()
                                == Some(owner_id.as_str())
                    }) {
                        break prefs;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("the actual materializer must commit its exact durable layout marker")
        });
        let delivery = claimed
            .pending_launch_deliveries
            .iter()
            .find(|delivery| delivery.delivery_id == delivery_id)
            .unwrap();
        assert_eq!(
            delivery.materializer_id.as_deref(),
            Some(identity.host_instance_id.as_str())
        );
        assert_eq!(delivery.materializer_pid, Some(host_pid));
        assert_eq!(
            delivery.materializer_window_id.as_deref(),
            Some(owner_id.as_str())
        );
        assert_eq!(
            delivery.materialized_window_id.as_deref(),
            Some(owner_id.as_str())
        );
        assert_eq!(
            delivery.workspace_durable_window_id.as_deref(),
            Some(owner_id.as_str())
        );
        assert!(
            !claimed.launch_confirmations.contains_key(&3165),
            "the Prepared native child has not acknowledged readiness"
        );
        match fixture
            .runtime
            .scheduler_launch_deliveries
            .get_mut(&delivery_id)
            .unwrap()
        {
            super::super::SchedulerLaunchDeliveryState::Materializing {
                window_id: live_id,
                started_at,
                ..
            } => {
                assert_eq!(live_id, &window_id);
                // test-hygiene: allow-wall-clock-deadline Backdates the record; nothing waits for this time to pass.
                *started_at = Instant::now() - Duration::from_secs(61);
            }
            state => panic!("expected materializing delivery, got {state:?}"),
        }
        let waiting_replay = fixture.runtime.auto_launch_scheduler_delivery_events(
            &context,
            3165,
            LinkedIssueKind::Spec,
            Some(delivery_id.clone()),
            gwt::SchedulerLaunchSessionStrategy::ResumeIfSafe,
        );
        assert!(
            waiting_replay.is_empty(),
            "a materializer with a live PTY must keep its delivery slot while awaiting input"
        );
        assert!(fixture.runtime.runtimes.contains_key(&window_id));
        assert!(
            matches!(fixture.runtime.scheduler_launch_deliveries.get(&delivery_id),
            Some(super::super::SchedulerLaunchDeliveryState::Materializing { window_id: live_id, .. })
                if live_id == &window_id)
        );
        let inventory = owner_fixture_block_on(client.command(OwnerCommand::ListPanes)).unwrap();
        assert_eq!(inventory["panes"].as_array().unwrap().len(), 1);
        assert!(inventory["pending"].as_array().unwrap().is_empty());
        assert_eq!(inventory["panes"][0]["session_id"], session_id);
        assert_eq!(inventory["panes"][0]["child_pid"], child_pid);
        assert_eq!(inventory["panes"][0]["incarnation"], incarnation);
        assert_eq!(
            gwt::load_scheduler_prefs(&prefs_path)
                .unwrap()
                .pending_launch_deliveries,
            claimed.pending_launch_deliveries
        );
        (
            context,
            identity,
            window_id,
            owner_id,
            incarnation,
            session_id,
            child_pid,
            child_started_at,
        )
    }));
    // EOF requests normal GuiLifetime shutdown even if a phase assertion failed.
    drop(child.stdin.take());
    let status = child.wait().unwrap();
    let (
        context,
        identity,
        live_window_id,
        owner_id,
        incarnation,
        session_id,
        child_pid,
        child_started_at,
    ) = match live {
        Ok(live) => live,
        Err(error) => std::panic::resume_unwind(error),
    };
    assert!(
        status.success(),
        "the actual materializer must finish its GUI lifetime"
    );
    assert!(!gwt::process::is_host_process_alive(host_pid));
    assert!(!gwt::process::exact_pty_process_tree_is_alive(
        child_pid,
        child_started_at
    ));
    let drained: serde_json::Value =
        serde_json::from_slice(&fs::read(repo.join("live-materializer-drained.json")).unwrap())
            .unwrap();
    assert_eq!(drained["panes"].as_array().unwrap().len(), 1);
    assert_eq!(drained["panes"][0]["id"], owner_id);
    assert_eq!(drained["panes"][0]["incarnation"], incarnation);
    assert_eq!(drained["panes"][0]["session_id"], session_id);
    assert_eq!(drained["panes"][0]["child_pid"], child_pid);
    assert_eq!(drained["panes"][0]["child_started_at"], child_started_at);
    for event in serde_json::from_value::<Vec<OwnerEvent>>(drained["events"].clone()).unwrap() {
        fixture
            .runtime
            .handle_project_owner_event(&context, 1, &identity, event);
    }
    assert!(!fixture.runtime.scheduler_window_is_live(&live_window_id));
    assert!(
        gwt::load_scheduler_prefs(&prefs_path)
            .unwrap()
            .pending_launch_deliveries
            .iter()
            .any(|delivery| delivery.delivery_id == delivery_id
                && delivery.materializer_id.as_deref() == Some(identity.host_instance_id.as_str())),
        "GuiLifetime drain preserves the same unacknowledged durable delivery"
    );
    fixture
        .runtime
        .apply_owner_window_removed_projection(&context, &live_window_id);
    let mut delivery_before = fixture.runtime.scheduler_launch_deliveries[&delivery_id].clone();
    if let super::super::SchedulerLaunchDeliveryState::Materializing {
        observation_error_reported,
        ..
    } = &mut delivery_before
    {
        // Expired GUI observation may report once without changing owner authority.
        *observation_error_reported = true;
    }
    let rows_before: Vec<_> = fixture.runtime.tabs[0]
        .workspace
        .persisted()
        .windows
        .iter()
        .map(|row| row.id.clone())
        .collect();
    let previous_identity = fixture
        .runtime
        .project_state(&context)
        .unwrap()
        .project_owner_identity
        .clone();
    let previous_spawner = fixture.runtime.blocking_tasks.clone();
    let (spawner, queued) = BlockingTaskSpawner::queued();
    fixture.runtime.blocking_tasks = spawner;
    let no_rebuild: Result<(), &str> = (|| {
        for cached_identity in [Some(identity.clone()), None] {
            fixture
                .runtime
                .project_state_mut(&context)
                .unwrap()
                .project_owner_identity = cached_identity;
            fixture
                .runtime
                .auto_launch_scheduler_delivery_events_for_project(
                    &repo,
                    3165,
                    LinkedIssueKind::Spec,
                    Some(delivery_id.clone()),
                    gwt::SchedulerLaunchSessionStrategy::ResumeIfSafe,
                );
            if !queued.lock().unwrap().is_empty() {
                return Err(
                    "production admission queued fresh preparation for an accepted delivery",
                );
            }
            fixture.runtime.auto_launch_scheduler_delivery_events(
                &context,
                3165,
                LinkedIssueKind::Spec,
                Some(delivery_id.clone()),
                gwt::SchedulerLaunchSessionStrategy::ResumeIfSafe,
            );
            if !queued.lock().unwrap().is_empty() {
                return Err("apply admission queued a new owner launch for an accepted delivery");
            }
            let rows: Vec<_> = fixture.runtime.tabs[0]
                .workspace
                .persisted()
                .windows
                .iter()
                .map(|row| row.id.clone())
                .collect();
            if rows != rows_before {
                return Err("accepted delivery created or replaced a GUI row");
            }
            if fixture
                .runtime
                .scheduler_launch_deliveries
                .get(&delivery_id)
                != Some(&delivery_before)
            {
                return Err("accepted delivery replaced its original local state");
            }
        }
        Ok(())
    })();
    fixture.runtime.blocking_tasks = previous_spawner;
    fixture
        .runtime
        .project_state_mut(&context)
        .unwrap()
        .project_owner_identity = previous_identity;
    assert!(no_rebuild.is_ok(), "{}", no_rebuild.unwrap_err());
    let owner = start_monitor_relaunch_owner(&mut fixture, false);
    let replacement = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        assert_ne!(owner.client().identity().unwrap(), &identity);
        let state = fixture.runtime.project_state_mut(&context).unwrap();
        state.project_owner_connection_id = 2;
        state.project_owner_identity = owner.client().identity().cloned();
        let replay = prepare_monitor_relaunch(
            &mut fixture,
            gwt::SchedulerLaunchSessionStrategy::ResumeIfSafe,
        );
        let (_, successor, expired_replay) = finish_monitor_relaunch_owner(&mut fixture, replay);
        let successor = successor.expect("the reaped materializer permits exact delivery replay");
        assert!(
            expired_replay
                .iter()
                .any(|event| matches!(event.event, BackendEvent::WorkspaceState { .. })),
            "an expired materializing window must be replaced by exact delivery replay"
        );
        assert_eq!(
            fixture.runtime.tabs[0]
                .workspace
                .persisted()
                .windows
                .iter()
                .filter(|window| window.preset == WindowPreset::Agent)
                .count(),
            1
        );
        let inventory = owner_fixture_block_on(owner.command(OwnerCommand::ListPanes)).unwrap();
        assert_eq!(inventory["panes"].as_array().unwrap().len(), 1);
        assert_eq!(
            inventory["panes"][0]["session_id"],
            successor.session.as_ref().unwrap().id
        );
        assert_eq!(
            inventory["panes"][0]["child_pid"],
            successor.pty.process_id().unwrap()
        );
        let prefs = gwt::load_scheduler_prefs(&prefs_path).unwrap();
        assert!(prefs
            .pending_launch_deliveries
            .iter()
            .any(|delivery| delivery.delivery_id == delivery_id
                && delivery.materializer_id.as_deref()
                    == Some(owner.client().identity().unwrap().host_instance_id.as_str())
                && delivery.materializer_window_id.as_deref() == Some(successor.id.as_str())));
        if successor.pending_fresh_execution.is_some() {
            authenticate_monitor_owner_readiness(&owner, &successor);
        }
    }));
    let inventory = owner_fixture_block_on(owner.command(OwnerCommand::ListPanes)).unwrap();
    for pane in inventory["panes"].as_array().unwrap() {
        owner_fixture_block_on(owner.command(OwnerCommand::Close {
            id: pane["id"].as_str().unwrap().into(),
            incarnation: pane["incarnation"].as_u64().unwrap(),
        }))
        .unwrap();
    }
    fixture.runtime.runtimes.clear();
    fixture.runtime.test_project_owners.clear();
    owner_fixture_block_on(Arc::try_unwrap(owner).ok().unwrap().shutdown());
    if let Err(error) = replacement {
        std::panic::resume_unwind(error);
    }
}

#[test]
fn competing_scheduler_subscribers_materialize_one_durable_delivery() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let _codex_home = ScopedEnvOverride::set("CODEX_HOME", temp.path().join(".codex"));
    let _session_id = ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_ID_ENV);
    let _session_runtime = ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV);
    let _ready_nonce = ScopedEnvOverride::unset(gwt_agent::GWT_CONTINUE_WORK_READY_NONCE_ENV);
    let mut fixture = monitor_relaunch_fixture(
        temp.path(),
        "competing-subscribers",
        MonitorProviderConversationFixture::Present,
        MonitorNativeHolderFixture::None,
        true,
    );
    let repo = fixture.project_root.clone();
    let delivery_id = fixture.delivery_id.clone().unwrap();
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let owner = start_monitor_relaunch_owner(&mut fixture, false);
    let tab_b = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (mut runtime_b, events_b) =
        sample_runtime_with_events(&temp.path().join("gui-b"), vec![tab_b], Some("tab-1"));
    runtime_b.sessions_dir = fixture.sessions_dir.clone();
    runtime_b.profile_config_path = fixture.runtime.profile_config_path.clone();
    runtime_b.launch_wizard_cache = fixture.runtime.launch_wizard_cache.clone();
    runtime_b
        .test_project_owners
        .insert(repo.clone(), owner.clone());
    let runtime_a = &mut fixture.runtime;
    runtime_a.scheduler_materializer_id = "gui-a".to_string();
    runtime_b.scheduler_materializer_id = "gui-b".to_string();
    let (spawner_a, tasks_a) = BlockingTaskSpawner::queued();
    let (spawner_b, tasks_b) = BlockingTaskSpawner::queued();
    runtime_a.blocking_tasks = spawner_a;
    runtime_b.blocking_tasks = spawner_b;
    let mut first = runtime_a.auto_launch_scheduler_delivery_events(
        &runtime_a.test_context(),
        3165,
        LinkedIssueKind::Spec,
        Some(delivery_id.clone()),
        gwt::SchedulerLaunchSessionStrategy::ResumeIfSafe,
    );
    first.extend(commit_scheduler_preparations(
        runtime_a,
        &tasks_a,
        &fixture.recorded_events,
    ));
    let window_id = runtime_a
        .runtimes
        .keys()
        .next()
        .unwrap_or_else(|| {
            let failures = first.iter().filter_map(|event| {
                let (kind, detail) = match &event.event {
                    BackendEvent::TerminalStatus { detail, .. } => ("terminal_status", detail.as_deref().unwrap_or_default()),
                    BackendEvent::SchedulerLaunchFailed { message, .. } => ("monitor_launch_failed", message.as_str()),
                    BackendEvent::SchedulerToast { message, .. } => ("monitor_toast", message.as_str()),
                    BackendEvent::LaunchWizardOpenError { message, .. } => ("wizard_error", message.as_str()),
                    _ => return None,
                };
                let lower = detail.to_ascii_lowercase();
                Some(serde_json::json!({
                    "event": kind,
                    "failure_kind": gwt::scheduler::MonitorFailureKind::classify(detail).slug(),
                    "has_detail": !detail.is_empty(),
                    "admission_stale": detail.contains(gwt::project_runtime::installation::SCHEDULER_SPAWN_ADMISSION_STALE),
                    "codex_config_lock": lower.contains("codex") && lower.contains("config") && lower.contains("lock"),
                    "timeout": lower.contains("timeout") || lower.contains("timed out") || lower.contains("deadline"),
                    "cleanup_pending": lower.contains("cleanup") || lower.contains("reconciliation"),
                }))
            }).collect::<Vec<_>>();
            let rejection_count = fixture.recorded_events.lock().unwrap().iter().filter(|event| {
                matches!(recorded_project_payload(event), UserEvent::SchedulerPreflightRejected(_))
            }).count();
            panic!("first owner projection; safe_failures={failures:?}; preparation_count={} pending_count={} preflight_rejection_count={rejection_count}",
                runtime_a.scheduler_launch_preparations.len(), runtime_a.pending_launch_completions.len());
        })
        .clone();
    let pane = owner_runtime_probe(runtime_a, &window_id);
    let session = pane.session.as_ref().unwrap();
    let session_id = session.id.clone();
    let child_pid = pane.pty.process_id().unwrap();
    let pending_readiness = pane.pending_fresh_execution.is_some();
    if !pending_readiness {
        let binding = session
            .execution_binding
            .as_ref()
            .expect("actual producing Session");
        assert_eq!(binding.session_id, session_id);
        assert_eq!(
            gwt::cli::execution_state::current_execution_binding(
                &session.worktree_path,
                fixture.execution_owner,
            )
            .unwrap(),
            Some(binding.identity.clone())
        );
        assert_eq!(
            gwt::cli::execution_state::diagnose_owner(
                &session.worktree_path,
                fixture.execution_owner,
            )
            .ecr_status,
            Some(gwt::cli::execution_state::ExecutionControlStatus::Active)
        );
        assert!(pane
            .grant
            .as_ref()
            .unwrap()
            .principal()
            .authorizes_producing_mutation());
    }
    let before_ready = owner_fixture_block_on(owner.command(
        gwt::project_runtime::events::OwnerCommand::AcknowledgeMonitorLaunch {
            id: pane.id.clone(),
            incarnation: pane.incarnation,
            issue_number: 3165,
            delivery_id: Some(delivery_id.clone()),
        },
    ))
    .unwrap();
    assert_eq!(before_ready["acknowledged"], !pending_readiness);
    let first_claim = gwt::load_scheduler_prefs(&prefs_path).unwrap();
    let first_inventory = owner_fixture_block_on(
        owner.command(gwt::project_runtime::events::OwnerCommand::ListPanes),
    )
    .unwrap();
    let mut second = runtime_b.auto_launch_scheduler_delivery_events(
        &runtime_b.test_context(),
        3165,
        LinkedIssueKind::Spec,
        Some(delivery_id.clone()),
        gwt::SchedulerLaunchSessionStrategy::ResumeIfSafe,
    );
    second.extend(commit_scheduler_preparations(
        &mut runtime_b,
        &tasks_b,
        &events_b,
    ));
    let second_inventory = owner_fixture_block_on(
        owner.command(gwt::project_runtime::events::OwnerCommand::ListPanes),
    )
    .unwrap();
    let non_owner_failure = runtime_b.scheduler_launch_failed_delivery_events(
        Some(&repo),
        3165,
        "non-owner validation failed",
        Some(&delivery_id),
    );
    drain_queued_blocking_tasks(&tasks_a);
    drain_queued_blocking_tasks(&tasks_b);
    let persisted = gwt::load_scheduler_prefs(&prefs_path).expect("load claimed delivery");
    let inventory = owner_fixture_block_on(
        owner.command(gwt::project_runtime::events::OwnerCommand::ListPanes),
    )
    .unwrap();
    let second_is_same_owner = runtime_b.runtimes.values().all(|projection| {
        projection.owner_pane_id == pane.id
            && projection.incarnation == pane.incarnation
            && projection.child_pid == Some(child_pid)
            && owner.client().identity() == Some(&projection.owner_identity)
    }) && runtime_b
        .active_agent_sessions
        .values()
        .all(|active| active.session_id == session_id);
    let physical_windows = runtime_a
        .runtimes
        .values()
        .chain(runtime_b.runtimes.values())
        .map(|projection| (projection.owner_pane_id.clone(), projection.incarnation))
        .collect::<HashSet<_>>();
    if pending_readiness {
        authenticate_monitor_owner_readiness(&owner, &pane);
    }
    for physical in inventory["panes"].as_array().unwrap() {
        owner_fixture_block_on(
            owner.command(gwt::project_runtime::events::OwnerCommand::Close {
                id: physical["id"].as_str().unwrap().into(),
                incarnation: physical["incarnation"].as_u64().unwrap(),
            }),
        )
        .unwrap();
    }
    runtime_a.runtimes.clear();
    runtime_b.runtimes.clear();
    runtime_a.test_project_owners.remove(&repo);
    runtime_b.test_project_owners.remove(&repo);
    let materializer_id = owner.client().identity().unwrap().host_instance_id.clone();
    owner_fixture_block_on(
        Arc::try_unwrap(owner)
            .ok()
            .expect("drained shared owner")
            .shutdown(),
    );
    assert!(first
        .iter()
        .any(|event| matches!(event.event, BackendEvent::WorkspaceState { .. })));
    assert!(
        second_is_same_owner,
        "a competing GUI cannot install an independent runtime: {second:?}"
    );
    assert!(!non_owner_failure
        .iter()
        .any(|event| matches!(event.event, BackendEvent::SchedulerLaunchFailed { .. })));
    assert_eq!(physical_windows.len(), 1);
    assert_eq!(first_inventory["panes"].as_array().unwrap().len(), 1);
    assert_eq!(second_inventory["panes"].as_array().unwrap().len(), 1,
        "a second subscriber must preserve the accepted producer: events={second:?}; before={first_inventory:?}; after={second_inventory:?}");
    assert_eq!(inventory["panes"].as_array().unwrap().len(), 1);
    assert_eq!(inventory["panes"][0]["session_id"], session_id);
    assert_eq!(inventory["panes"][0]["child_pid"], child_pid);
    assert_eq!(
        persisted.pending_launch_deliveries,
        first_claim.pending_launch_deliveries
    );
    assert_eq!(
        persisted.launch_confirmations,
        first_claim.launch_confirmations
    );
    assert_eq!(persisted.launch_bindings, first_claim.launch_bindings);
    assert!(!persisted
        .failed_issues
        .iter()
        .any(|failed| failed.issue_number == 3165));
    if pending_readiness {
        assert_eq!(
            persisted.pending_launch_deliveries[0]
                .materializer_id
                .as_deref(),
            Some(materializer_id.as_str())
        );
        assert_eq!(
            persisted.pending_launch_deliveries[0]
                .materializer_window_id
                .as_deref(),
            Some(pane.id.as_str())
        );
        assert_eq!(
            persisted.pending_launch_deliveries[0].delivery_id,
            delivery_id
        );
    } else {
        assert!(persisted.pending_launch_deliveries.is_empty());
        assert_eq!(persisted.launch_confirmations[&3165].window_id, pane.id);
        assert_eq!(
            persisted.launch_confirmations[&3165].delivery_id.as_deref(),
            Some(delivery_id.as_str())
        );
        assert_eq!(persisted.launch_bindings.get(&pane.id), Some(&3165));
    }
    assert!(pane.pty.try_wait().unwrap().is_some());
}

#[test]
fn durable_scheduler_delivery_restart_recovers_only_exact_bound_window() {
    use gwt::project_runtime::events::OwnerCommand;
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let _codex_home = ScopedEnvOverride::set("CODEX_HOME", temp.path().join(".codex"));
    let _session_id = ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_ID_ENV);
    let _session_runtime = ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV);
    let _ready_nonce = ScopedEnvOverride::unset(gwt_agent::GWT_CONTINUE_WORK_READY_NONCE_ENV);
    let mut fixture = monitor_relaunch_fixture(
        temp.path(),
        "durable-delivery-restart",
        MonitorProviderConversationFixture::Present,
        MonitorNativeHolderFixture::None,
        true,
    );
    // This recovery models a lost GUI materializer without a live Monitor
    // authority. Keep a real physical owner and the original allowed fallback.
    let owner = start_monitor_relaunch_owner_with_monitor(&mut fixture, false, false);
    eprintln!("restart fallback: actual private owner started");
    let repo = fixture.project_root.clone();
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    assert!(matches!(
        gwt::load_scheduler_authority_fence(&prefs_path).unwrap(),
        gwt::SchedulerAuthorityFenceState::Missing
    ));
    let delivery_id = fixture.delivery_id.clone().unwrap();
    let issue = fixture.execution_owner.number;
    let identity = owner.client().identity().unwrap().clone();
    let operation_id = format!("monitor-delivery:{delivery_id}");
    let expected_id = owner.pane_id(
        &gwt::project_runtime::continuation::manual_successor_stable_component(
            "project-pane",
            &operation_id,
        ),
    );
    let claim = gwt::project_runtime::installation::SchedulerLaunchClaimInput {
        project_root: repo.clone(),
        issue_number: issue,
        delivery_id: delivery_id.clone(),
        materializer_window_id: expected_id.clone(),
        materializer_id: identity.host_instance_id,
        materializer_pid: identity.pid,
        fallback_timeout: fixture.runtime.scheduler_fallback_commit_timeout,
        snapshot: fixture.runtime.scheduler_window_snapshot_for_tab(
            "tab-1",
            &gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
        ),
        snapshot_tabs: std::collections::BTreeSet::from(["tab-1".into()]),
    };
    let unavailable = || {
        gwt::runtime_daemon_events::SchedulerControlPublishError::TransportUnavailable(
            "the original GUI claimed while no Monitor transport was available".into(),
        )
    };
    assert!(claim
        .claim_with_publishers(|_, _| Err(unavailable()), |_| Err(unavailable()))
        .unwrap());
    let scope = gwt_core::daemon::RuntimeScope::from_project_root(
        &repo,
        gwt_core::daemon::RuntimeTarget::Host,
    )
    .unwrap();
    let endpoint_path = scope.endpoint_path(&gwt_core::paths::gwt_home());
    let endpoint_bytes = fs::read(&endpoint_path).unwrap();
    let checkpoint = owner_fixture_block_on(owner.pause_next_agent_launch_at(
        gwt::project_runtime::test_support::OwnerLaunchStage::MaterializedBeforeInstall,
    ))
    .unwrap();
    let (spawner, launch_tasks) = BlockingTaskSpawner::queued();
    fixture.runtime.blocking_tasks = spawner;
    fixture
        .runtime
        .auto_launch_scheduler_delivery_events_for_project(
            &repo,
            issue,
            LinkedIssueKind::Spec,
            Some(delivery_id.clone()),
            gwt::SchedulerLaunchSessionStrategy::FreshRequired,
        );
    drain_queued_blocking_tasks(&launch_tasks);
    let prepared = take_issue4803_monitor_preparation(&fixture.recorded_events);
    let events = fixture.runtime.handle_scheduler_launch_prepared(prepared);
    eprintln!("restart fallback: exact preclaim pane={expected_id}; actual owner launch queued");
    let home = temp.path().to_path_buf();
    let (finished, finish) = tokio::sync::oneshot::channel();
    let worker = thread::spawn(move || {
        let _home = ScopedGwtHome::set(home);
        drain_queued_blocking_tasks(&launch_tasks);
        let _ = finished.send(());
    });
    let captured = owner_fixture_block_on(async {
        // test-hygiene: allow-wall-clock-deadline Bounds the actual admitted Session before its first physical/Monitor publication; the checkpoint establishes ordering.
        tokio::time::timeout(Duration::from_secs(30), async {
            tokio::select! {
                evidence = checkpoint.wait() => Some(evidence),
                _ = finish => None,
            }
        })
        .await
    });
    eprintln!(
        "restart fallback: checkpoint={:?}",
        captured.as_ref().map(|evidence| evidence
            .as_ref()
            .map(|evidence| (&evidence.id, evidence.incarnation)))
    );
    let corrupted = if matches!(&captured, Ok(Some(_))) {
        fs::write(&endpoint_path, b"{\"pid\":")
    } else {
        Ok(())
    };
    checkpoint.release();
    let joined = worker.join();
    for event in fixture.recorded_events.lock().unwrap().iter() {
        if let UserEvent::RemoteOwnerLaunchComplete(completion) = recorded_project_payload(event) {
            eprintln!(
                "restart fallback: completion window={} result={:?}",
                completion.window_id,
                completion.result.as_ref().map(std::mem::discriminant)
            );
        }
    }
    captured
        .expect("the exact preclaimed private owner must materialize its Session")
        .expect("the actual restart launch worker completed before its Session checkpoint");
    corrupted.expect("inject this fixture's malformed discovery descriptor");
    joined.expect("actual owner launch worker");
    let (_first_alias, pane, _) = finish_monitor_relaunch_owner(&mut fixture, events);
    let pane = match pane {
        Ok(pane) => pane,
        Err(error) => {
            fs::write(&endpoint_path, &endpoint_bytes)
                .expect("restore the discovery fault before draining a refused launch");
            let inventory = owner_fixture_block_on(owner.command(OwnerCommand::ListPanes)).unwrap();
            for row in inventory["panes"].as_array().unwrap() {
                if row["id"] == expected_id {
                    owner_fixture_block_on(owner.command(OwnerCommand::Close {
                        id: expected_id.clone(),
                        incarnation: row["incarnation"].as_u64().unwrap(),
                    }))
                    .expect("drain only this refused restart launch's exact incarnation");
                }
            }
            fixture.runtime.runtimes.clear();
            fixture.runtime.test_project_owners.remove(&repo);
            owner_fixture_block_on(
                Arc::try_unwrap(owner)
                    .ok()
                    .expect("drained refused restart owner")
                    .shutdown(),
            );
            panic!("actual private owner native Session refused: {error}");
        }
    };
    assert_eq!(pane.id, expected_id);
    let session_id = pane.session.as_ref().unwrap().id.clone();
    let child_pid = pane.pty.process_id().unwrap();
    let verified = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        eprintln!("restart fallback: actual Session/PID captured; beforeReady marker/ACK");
        let before_ready =
            owner_fixture_block_on(owner.command(OwnerCommand::AcknowledgeMonitorLaunch {
                id: pane.id.clone(),
                incarnation: pane.incarnation,
                issue_number: issue,
                delivery_id: Some(delivery_id.clone()),
            }))
            .unwrap();
        assert_eq!(before_ready["acknowledged"], false);
        eprintln!("restart fallback: beforeReady marker committed without ACK");
        let durable = gwt::load_workspace_state(&gwt::workspace_state_path(&repo)).unwrap();
        let raw = pane.id.split_once("::").unwrap().1;
        assert!(durable.windows.iter().any(|row| {
            row.id == raw && row.session_id.as_deref() == Some(session_id.as_str())
        }));
        // Reproduce only the interrupted durable-marker write. The real owner,
        // exact claim tuple, native Session and child all survive the GUI restart.
        gwt::try_mutate_scheduler_prefs(&prefs_path, |prefs| {
            let delivery = prefs
                .pending_launch_deliveries
                .iter_mut()
                .find(|delivery| delivery.delivery_id == delivery_id)
                .unwrap();
            assert_eq!(
                delivery.materializer_window_id.as_deref(),
                Some(pane.id.as_str())
            );
            assert_eq!(delivery.materializer_pid, Some(std::process::id()));
            delivery.workspace_durable_window_id = None;
            Ok(())
        })
        .unwrap();
        assert_eq!(
            gwt::load_scheduler_prefs(&prefs_path)
                .expect("load pre-ACK delivery")
                .pending_launch_deliveries[0]
                .workspace_durable_window_id,
            None,
            "simulate a crash after durable workspace save but before its prefs marker",
        );
        fixture.runtime.runtimes.clear();
        let restored_workspace =
            gwt::load_restored_workspace_state(&repo).expect("restore workspace");
        let restored_tab = ProjectTabRuntime {
            id: "tab-1".to_string(),
            title: "Repo".to_string(),
            project_root: repo.clone(),
            kind: ProjectKind::Git,
            workspace: WindowRegistry::from_persisted(restored_workspace),
            migration_pending: false,
            main_worktree_root_cache: std::sync::Arc::new(std::sync::OnceLock::new()),
        };
        let (mut restarted, recorded_events) =
            sample_runtime_with_events(temp.path(), vec![restored_tab], Some("tab-1"));
        restarted.sessions_dir = fixture.sessions_dir.clone();
        restarted.scheduler_materializer_id = "restarted-gui".to_string();
        let context = restarted.test_context();
        let identity = owner.client().identity().unwrap().clone();
        let state = restarted.project_state_mut(&context).unwrap();
        state.project_owner_connection_id = 1;
        state.project_owner_identity = Some(identity);
        let alias = combined_window_id("tab-1", raw);
        let snapshot = owner_fixture_block_on(owner.command(OwnerCommand::Snapshot {
            id: pane.id.clone(),
            incarnation: pane.incarnation,
        }))
        .unwrap();
        restarted.install_remote_owner_projection(
            &context,
            &alias,
            owner.client(),
            serde_json::from_value(snapshot).unwrap(),
            pane.session.clone(),
        );
        let (ack_spawner, ack_tasks) = BlockingTaskSpawner::queued();
        restarted.blocking_tasks = ack_spawner;

        // Issue #3642: replay must ACK the exact saved pane despite endpoint corruption.
        let mut events = restarted.auto_launch_scheduler_delivery_events(
            &restarted.test_context(),
            issue,
            LinkedIssueKind::Spec,
            Some(delivery_id.clone()),
            gwt::SchedulerLaunchSessionStrategy::ResumeIfSafe,
        );
        events.extend(commit_scheduler_preparations(
            &mut restarted,
            &ack_tasks,
            &recorded_events,
        ));
        assert!(!events
            .iter()
            .any(|event| matches!(event.event, BackendEvent::WorkspaceState { .. })));
        assert_eq!(
            restarted.tabs[0]
                .workspace
                .persisted()
                .windows
                .iter()
                .filter(|window| window.preset == WindowPreset::Agent)
                .count(),
            1
        );
        let mut ack_events = restarted.finish_queued_delivery_acks(&ack_tasks);
        let still_pending = gwt::load_scheduler_prefs(&prefs_path).unwrap();
        assert!(still_pending
            .pending_launch_deliveries
            .iter()
            .any(|delivery| {
                delivery.delivery_id == delivery_id
                    && delivery.materializer_window_id.as_deref() == Some(pane.id.as_str())
            }));
        assert!(!still_pending.launch_confirmations.contains_key(&issue));
        authenticate_monitor_owner_readiness(&owner, &pane);
        eprintln!("restart fallback: actual readiness authenticated");
        let ready = owner_fixture_block_on(owner.command(OwnerCommand::AcknowledgeMonitorLaunch {
            id: pane.id.clone(),
            incarnation: pane.incarnation,
            issue_number: issue,
            delivery_id: Some(delivery_id.clone()),
        }))
        .unwrap();
        assert_eq!(ready["acknowledged"], true);
        ack_events.extend(restarted.scheduler_launch_completed_delivery_events(
            &repo,
            issue,
            &alias,
            Some(&delivery_id),
        ));
        ack_events.extend(restarted.finish_queued_delivery_acks(&ack_tasks));
        assert!(
            !events.iter().chain(&ack_events).any(|event| matches!(
                &event.event,
                BackendEvent::SchedulerToast { level, .. } if level == "error"
            )),
            "error events cannot prove delivery ACK success: {events:?} {ack_events:?}"
        );
        let acknowledged = gwt::load_scheduler_prefs(&prefs_path).expect("reload ACKed prefs");
        assert!(
            acknowledged.pending_launch_deliveries.is_empty(),
            "restart must ACK the exact saved pane: window={:?}, deliveries={:?}",
            restarted.tabs[0].workspace.persisted().windows,
            acknowledged.pending_launch_deliveries
        );
        assert_eq!(acknowledged.launch_bindings.get(&pane.id), Some(&issue));
        assert_eq!(
            acknowledged.launch_confirmations[&issue]
                .delivery_id
                .as_deref(),
            Some(delivery_id.as_str())
        );
        let exact = owner_fixture_block_on(owner.probe(&pane.id, pane.incarnation)).unwrap();
        assert_eq!(exact.session.as_ref().unwrap().id, session_id);
        assert_eq!(exact.pty.process_id(), Some(child_pid));
        assert!(exact.pty.try_wait().unwrap().is_none());
        assert_eq!(restarted.runtimes[&alias].incarnation, pane.incarnation);
        let inventory = owner_fixture_block_on(owner.command(OwnerCommand::ListPanes)).unwrap();
        assert_eq!(
            inventory["panes"].as_array().unwrap().len(),
            1,
            "restart replay cannot create a second PTY"
        );
        assert_eq!(inventory["panes"][0]["session_id"], session_id);
        assert_eq!(inventory["panes"][0]["child_pid"], child_pid);
        restarted.runtimes.clear();
    }));
    if let Err(panic) = &verified {
        eprintln!(
            "restart fallback: caught assertion={:?}",
            panic
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| panic.downcast_ref::<&str>().copied())
        );
    }
    eprintln!(
        "restart fallback: discovery remains unavailable; closing exact incarnation {}",
        pane.incarnation
    );
    let closed = owner_fixture_block_on(owner.command(OwnerCommand::Close {
        id: pane.id.clone(),
        incarnation: pane.incarnation,
    }));
    fs::write(endpoint_path, endpoint_bytes).expect("restore only this fixture's endpoint fault");
    let reaped = pane.pty.try_wait();
    fixture.runtime.runtimes.clear();
    fixture.runtime.test_project_owners.remove(&repo);
    eprintln!("restart fallback: close_result={closed:?}; shutting down owner");
    owner_fixture_block_on(
        Arc::try_unwrap(owner)
            .ok()
            .expect("drained restarted delivery owner")
            .shutdown(),
    );
    verified.unwrap_or_else(|panic| std::panic::resume_unwind(panic));
    closed.expect("close the exact surviving native child");
    assert!(reaped.unwrap().is_some());
}

#[test]
fn issue_5642_delivery_replay_does_not_adopt_another_issue_reusing_its_window_id() {
    assert_delivery_replay_preserves_foreign_window(true);
}

#[test]
fn issue_5642_unmaterialized_delivery_replay_does_not_close_a_reused_window_id() {
    assert_delivery_replay_preserves_foreign_window(false);
}

fn assert_delivery_replay_preserves_foreign_window(materialized: bool) {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo_with_initial_commit(&repo);
    let mut tab = sample_project_tab(
        "tab-1",
        "Repo",
        repo.clone(),
        ProjectKind::Git,
        &[WindowPreset::Agent],
    );
    let raw_id = tab.workspace.persisted().windows[0].id.clone();
    tab.workspace.set_linked_issue_number(&raw_id, Some(43));
    let window_id = combined_window_id("tab-1", &raw_id);
    let (mut runtime, _) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let mut monitor = test_monitor(gwt::SchedulerConfig {
        enabled: true,
        max_active: 3,
        ..Default::default()
    });
    let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
    monitor.terminal_queue_push(&[42], "operator", &now);
    monitor.record_candidate(gwt::SchedulerIssue {
        author_login: None,
        number: 42,
        title: "Replayed launch reservation".into(),
        labels: Vec::new(),
        state: gwt::SchedulerIssueState::Open,
        body: None,
        url: None,
        readiness: gwt::SchedulerReadiness::NotApplicable,
        updated_at: None,
    });
    assert!(monitor.apply_confirmed_claim(42, "claim-42", "host/session", "effect-42", &now));
    let delivery_id = "launch:effect-42";
    assert!(monitor.claim_launch_delivery(
        42,
        delivery_id,
        &runtime.scheduler_materializer_id,
        std::process::id(),
        &window_id,
        |_| true,
    ));
    if materialized {
        assert!(monitor.mark_launch_delivery_materialized(
            42,
            delivery_id,
            &runtime.scheduler_materializer_id,
            &window_id,
        ));
    }
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    gwt::save_scheduler_prefs(&prefs_path, &monitor.prefs()).unwrap();
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;

    runtime.auto_launch_scheduler_delivery_events(
        &runtime.test_context(),
        42,
        LinkedIssueKind::Issue,
        Some(delivery_id.into()),
        gwt::SchedulerLaunchSessionStrategy::ResumeIfSafe,
    );
    runtime.finish_queued_delivery_acks(&tasks);

    assert!(
        runtime.tracked_window_exists(&window_id),
        "replaying an old reservation must preserve another Issue's replacement pane"
    );
    assert_eq!(
        runtime.tabs[0]
            .workspace
            .window(&raw_id)
            .unwrap()
            .linked_issue_number,
        Some(43),
    );
    let prefs = gwt::load_scheduler_prefs(&prefs_path).unwrap();
    let monitor = test_monitor_with_prefs(gwt::SchedulerConfig::default(), prefs);
    assert_ne!(
        monitor.launched_window_issue(&window_id),
        Some(42),
        "a reused ID does not prove that the pane belongs to the old launch"
    );
}

#[test]
fn app_runtime_scheduler_pending_launch_error_marks_issue_row_failed() {
    use gwt::project_runtime::events::OwnerCommand;
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let _codex_home = ScopedEnvOverride::set("CODEX_HOME", temp.path().join(".codex"));
    let _session_id = ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_ID_ENV);
    let _session_runtime = ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV);
    let _ready_nonce = ScopedEnvOverride::unset(gwt_agent::GWT_CONTINUE_WORK_READY_NONCE_ENV);
    let mut fixture = monitor_relaunch_fixture(
        temp.path(),
        "pending-launch-error",
        MonitorProviderConversationFixture::Present,
        MonitorNativeHolderFixture::None,
        true,
    );
    gwt::try_mutate_scheduler_prefs(
        &gwt::scheduler_prefs_path_for_repo_path(&fixture.project_root),
        |prefs| {
            prefs.enabled = true;
            Ok(())
        },
    )
    .unwrap();
    let (owner, window_id, pane, _) = materialize_monitor_relaunch_at_owner(
        &mut fixture,
        gwt::SchedulerLaunchSessionStrategy::FreshRequired,
    );
    let issue = fixture.execution_owner.number;
    let root = fixture.project_root.clone();
    let context = fixture.runtime.test_context();
    let identity = owner.client().identity().unwrap().clone();
    let state = fixture.runtime.project_state_mut(&context).unwrap();
    state.project_owner_connection_id = 1;
    state.project_owner_identity = Some(identity.clone());
    let mut source = owner.subscribe();
    let observed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        assert!(pane.pending_fresh_execution.is_some());
        assert!(pane.pty.try_wait().unwrap().is_none());
        let pending = owner_fixture_block_on(async {
            // test-hygiene: allow-wall-clock-deadline Bounds the actual physical census before the hook; a pending delivery alone does not prove process accounting.
            tokio::time::timeout(Duration::from_secs(30), async {
                loop {
                    let prefs = gwt::load_scheduler_prefs(
                        &gwt::scheduler_prefs_path_for_repo_path(&root),
                    ).unwrap();
                    if prefs.monitor_runtime_counts
                        .get(&format!("{}:{}", identity.pid, identity.host_started_at))
                        .is_some_and(|census| census.counts.get(&issue) == Some(&1)
                            && census.windows.get(&pane.id) == Some(&issue))
                    {
                        break prefs;
                    }
                    owner.command(OwnerCommand::Health).await.unwrap();
                    tokio::task::yield_now().await;
                }
            }).await.expect("the exact pending physical pane must enter the authoritative census before its hook error")
        });
        assert!(!pending.launch_confirmations.contains_key(&issue));
        assert!(pending.pending_launch_deliveries.iter().any(|delivery| {
            Some(&delivery.delivery_id) == fixture.delivery_id.as_ref()
                && delivery.materializer_window_id.as_deref() == Some(pane.id.as_str())
        }));
        owner_fixture_block_on(async {
            // test-hygiene: allow-wall-clock-deadline Bounds the real reconciler's census publication; exact pane membership, not elapsed time, establishes completion.
            tokio::time::timeout(Duration::from_secs(30), async {
                loop {
                    let prefs =
                        gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&root))
                            .unwrap();
                    if prefs.monitor_runtime_counts.values().any(|census| {
                        census.host_pid == std::process::id()
                            && census.windows.get(&pane.id) == Some(&issue)
                    }) {
                        break;
                    }
                    owner.command(OwnerCommand::Health).await.unwrap();
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("actual pending child must be counted before injecting its failure");
        });
        let session = pane.session.as_ref().unwrap();
        let mut hook = runtime_hook_state("error", &session.id);
        hook.project_root = Some(root.display().to_string());
        hook.branch = Some(session.branch.clone());
        hook.agent_session_id.clone_from(&session.agent_session_id);
        hook.message = Some("Stop-block hit an error".into());
        hook.occurred_at = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
        assert_eq!(
            owner_fixture_block_on(pane.runtime_hook(&hook)).unwrap(),
            reqwest::StatusCode::NO_CONTENT
        );
        owner_fixture_block_on(async {
            // test-hygiene: allow-wall-clock-deadline Bounds the actual owner's durable failure publication; exact Issue/message readback establishes completion.
            tokio::time::timeout(Duration::from_secs(30), async {
                loop {
                    let prefs =
                        gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&root))
                            .unwrap();
                    if prefs.failed_issues.iter().any(|failed| {
                        failed.issue_number == issue && failed.message == "Stop-block hit an error"
                    }) {
                        break;
                    }
                    owner.command(OwnerCommand::Health).await.unwrap();
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("actual pending launch failure must commit before GUI readback");
        });
        let live = owner_fixture_block_on(owner.probe(&pane.id, pane.incarnation)).unwrap();
        assert_eq!(live.session.as_ref().unwrap().id, session.id);
        assert!(Arc::ptr_eq(&live.pty, &pane.pty));
        assert!(
            live.pty.try_wait().unwrap().is_none(),
            "a pending launch hook error does not prove physical exit"
        );
        let monitor = owner_monitor_read(&root, issue);
        let live_status_events = fixture
            .runtime
            .scheduler_daemon_status_events(&root, Box::new(monitor.status_view()));
        let live_status = live_status_events
            .iter()
            .find_map(|event| match &event.event {
                BackendEvent::SchedulerStatus { status } => Some(status),
                _ => None,
            })
            .expect("pre-cleanup Issues status");
        assert_eq!(
            live_status.state, "active",
            "the pre-cleanup snapshot still accounts for the proven live physical pane"
        );
        assert_eq!(live_status.active_count, 1);
        fixture.runtime.scheduler_daemon_inbox_events(
            &root,
            monitor.inbox_view_at(&gwt_core::timestamp::UtcTimestamp::now().to_rfc3339()),
        )
    }));
    let closed = owner_fixture_block_on(owner.command(OwnerCommand::Close {
        id: pane.id.clone(),
        incarnation: pane.incarnation,
    }));
    let settled = owner_fixture_block_on(owner.settled_self_closes());
    let retired = owner_fixture_block_on(owner.command(OwnerCommand::ListPanes));
    let exact_runtime_absent =
        owner_fixture_block_on(owner.probe(&pane.id, pane.incarnation)).is_err();
    let session_absent = matches!(
        gwt_agent::inspect_session_path(
            &fixture
                .sessions_dir
                .join(format!("{}.toml", pane.session.as_ref().unwrap().id))
        ),
        gwt_agent::SessionPathState::Missing
    );
    let reaped = pane.pty.try_wait();
    let tree_reaped = pane.pty.tree_exit_confirmed();
    while let Ok(event) = source.try_recv() {
        fixture
            .runtime
            .handle_project_owner_event(&context, 1, &identity, event);
    }
    fixture.runtime.test_project_owners.remove(&root);
    owner_fixture_block_on(
        Arc::try_unwrap(owner)
            .ok()
            .expect("drained pending error owner")
            .shutdown(),
    );
    let mut events = observed.unwrap_or_else(|panic| std::panic::resume_unwind(panic));
    settled.expect("all exact pending-error retirements settled");
    let retired = retired.expect("actual owner retirement inventory");
    for phase in ["panes", "pending", "closing", "reconciliation"] {
        assert!(
            retired[phase]
                .as_array()
                .unwrap()
                .iter()
                .all(|row| { row["id"] != pane.id || row["incarnation"] != pane.incarnation }),
            "failed pending child still owns {phase}: {retired}; close={closed:?}"
        );
    }
    assert!(exact_runtime_absent && session_absent && tree_reaped,
        "an already retired child needs exact Session, owner and tree absence proof; close={closed:?}; inventory={retired}");
    assert!(reaped.unwrap().is_some());
    // Failure history precedes physical retirement. Owner shutdown drains the
    // runtime reconciler, so only this fresh snapshot can prove the slot is free.
    let monitor = owner_monitor_read(&root, issue);
    events.extend(
        fixture
            .runtime
            .scheduler_daemon_status_events(&root, Box::new(monitor.status_view())),
    );
    let status = events
        .iter()
        .find_map(|event| match &event.event {
            BackendEvent::SchedulerStatus { status } => Some(status),
            _ => None,
        })
        .expect("Issues status");
    assert_eq!(
        status.state, "idle",
        "the fresh post-retirement snapshot releases the proven absent physical pane"
    );
    assert_eq!(status.active_count, 0);
    assert_eq!(
        status.last_error.as_deref(),
        Some(format!("issue #{issue}: Stop-block hit an error").as_str())
    );
    let inbox = events
        .iter()
        .find_map(|event| match &event.event {
            BackendEvent::SchedulerInbox { items } => Some(items),
            _ => None,
        })
        .expect("Issues inbox");
    let item = inbox
        .iter()
        .find(|item| item.issue.number == issue)
        .expect("failed issue row");
    assert_eq!(item.state, gwt::MonitorInboxState::AgentFailed);
    assert_eq!(
        item.error_message.as_deref(),
        Some("Stop-block hit an error")
    );
    assert!(!fixture.runtime.runtimes.contains_key(&window_id));
    assert!(fixture.runtime.tabs[0]
        .workspace
        .persisted()
        .windows
        .is_empty());
}

#[test]
fn app_runtime_scheduler_auto_launch_uses_last_settings_runtime_target() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let codex_home = temp.path().join("codex-home");
    fs::create_dir_all(&codex_home).expect("create Codex home");
    let _codex_home = ScopedEnvOverride::set("CODEX_HOME", &codex_home);
    let _session_id = ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_ID_ENV);
    let _session_runtime = ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV);
    let _ready_nonce = ScopedEnvOverride::unset(gwt_agent::GWT_CONTINUE_WORK_READY_NONCE_ENV);
    let _forward_url = ScopedEnvOverride::unset(gwt_agent::GWT_HOOK_FORWARD_URL_ENV);
    let _forward_token = ScopedEnvOverride::unset(gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV);
    let _pane_url = ScopedEnvOverride::unset(gwt_agent::GWT_PANE_WS_URL_ENV);

    let mut fixture = monitor_relaunch_fixture(
        temp.path(),
        "last-settings-runtime",
        MonitorProviderConversationFixture::Missing,
        MonitorNativeHolderFixture::None,
        false,
    );
    let repo = fixture.project_root.clone();
    fs::write(
        repo.join("docker-compose.yml"),
        "services:\n  app:\n    image: alpine:3.20\n",
    )
    .expect("compose");
    // design-phase-agent AC-015: the agent starts with the design rules of the
    // project.
    fs::create_dir_all(repo.join("docs")).unwrap();
    fs::write(
        repo.join(gwt::design_catalog::CATALOG_PATH),
        "### UI-1: One state model\n\nA screen draws from one model.\n",
    )
    .expect("design catalog");
    run_git(&repo, &["add", "docker-compose.yml", "docs"]);
    run_git(&repo, &["commit", "-qm", "compose"]);
    run_git(&repo, &["push", "origin", "develop"]);

    run_git(&fixture.worktree, &["merge", "--ff-only", "develop"]);
    eprintln!("last-settings-runtime phase: worktree_ready");
    let mut previous = gwt_agent::Session::load(
        &fixture
            .sessions_dir
            .join(format!("{}.toml", fixture.source_session_id)),
    )
    .unwrap();
    previous.model = Some("gpt-5.5".to_string());
    previous.reasoning_level = Some("xhigh".to_string());
    previous.runtime_target = gwt_agent::LaunchRuntimeTarget::Host;
    previous.docker_service = None;
    // The original last-settings fixture supplied no resumable provider
    // conversation. Keep it a Fresh prompt acceptance rather than a Resume
    // input-delivery acceptance merely because the shared fixture has history.
    previous.agent_session_id = None;
    previous
        .save(&fixture.sessions_dir)
        .expect("save previous session");
    seed_owner_fixture_roster(&repo, 1);
    gwt::try_mutate_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&repo), |prefs| {
        // Declare the native member's tool without installing a Monitor
        // profile override: this acceptance must choose the saved Session.
        prefs.agent_roster.as_mut().unwrap().members[0].agent_id = Some("codex".into());
        prefs.launch_profile = None;
        prefs.launch_profiles.clear();
        Ok(())
    })
    .unwrap();
    fixture.runtime.launch_wizard_cache = LaunchWizardMemoryCache::load_with_agent_options(
        &fixture.sessions_dir,
        sample_agent_options(),
    );
    let capture_path = temp.path().join("last-settings-native.txt");
    pin_monitor_fixture_agents(
        &fixture,
        &temp.path().join("last-settings-runtime"),
        &[(
            "GWT_TEST_MONITOR_NATIVE_CAPTURE",
            capture_path.to_str().unwrap(),
        )],
    );
    eprintln!("last-settings-runtime phase: owner_start");
    let owner = start_monitor_relaunch_owner(&mut fixture, false);
    eprintln!("last-settings-runtime phase: owner_ready");
    let runtime = &mut fixture.runtime;
    let profiles = runtime.scheduler_previous_profiles(&runtime.tabs[0].project_root);
    let repo_profile = profiles.repo_local().expect("repo-local last settings");
    assert_eq!(
        repo_profile.runtime_target,
        gwt_agent::LaunchRuntimeTarget::Host
    );

    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let mut events = runtime.auto_launch_scheduler_request_events_for_project(
        &repo,
        3165,
        LinkedIssueKind::Spec,
    );
    eprintln!("last-settings-runtime phase: prepare");
    events.extend(commit_scheduler_preparations(
        runtime,
        &tasks,
        &fixture.recorded_events,
    ));
    eprintln!("last-settings-runtime phase: prepared");
    let window_id = runtime
        .runtimes
        .keys()
        .next()
        .unwrap_or_else(|| panic!("actual last-settings owner launch did not install: {events:?}"))
        .clone();
    let pane = owner_runtime_probe(runtime, &window_id);
    let session_id = pane.session.as_ref().unwrap().id.clone();
    let runtime_target = pane.session.as_ref().unwrap().runtime_target;
    let child_pid = pane
        .pty
        .process_id()
        .expect("actual last-settings native child");
    assert_ne!(child_pid, std::process::id());
    assert_eq!(runtime.runtimes[&window_id].child_pid, Some(child_pid));
    let captured = owner_fixture_block_on(async {
        // test-hygiene: allow-wall-clock-deadline Bound the real native provider's atomic argument readback; its SID establishes completion.
        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                match fs::read_to_string(&capture_path) {
                    Ok(record) => return Ok(record),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.to_string()),
                }
                if let Some(exit) = pane.pty.try_wait().map_err(|error| error.to_string())? {
                    return Err(format!("actual provider exited before readback: {exit:?}"));
                }
                owner
                    .command(gwt::project_runtime::events::OwnerCommand::Health)
                    .await?;
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap_or_else(|_| Err("actual provider readback timed out".into()))
    });
    let screen =
        gwt_core::process_console::redact_line(&pane.pane.lock().unwrap().screen().contents());
    eprintln!("last-settings-runtime phase: close");
    let close = owner_fixture_block_on(owner.command(
        gwt::project_runtime::events::OwnerCommand::Close {
            id: pane.id.clone(),
            incarnation: pane.incarnation,
        },
    ));
    eprintln!("last-settings-runtime phase: closed");
    runtime.runtimes.remove(&window_id);
    runtime.test_project_owners.remove(&repo);
    eprintln!("last-settings-runtime phase: shutdown");
    owner_fixture_block_on(
        Arc::try_unwrap(owner)
            .ok()
            .expect("drained last-settings owner")
            .shutdown(),
    );
    eprintln!("last-settings-runtime phase: stopped");
    let captured = captured
        .unwrap_or_else(|error| panic!("{error}; close={close:?}; provider screen={screen}"));
    close.unwrap();
    let (captured_sid, captured) = captured.split_once('\n').unwrap();
    let (_, captured) = captured.split_once('\n').unwrap();
    let (_, prompt) = captured
        .split_once("\n__GWT_MONITOR_PROMPT_CONTENT__\n")
        .unwrap();
    assert_eq!(captured_sid, session_id);
    assert!(pane.pty.try_wait().unwrap().is_some());
    assert_eq!(runtime_target, gwt_agent::LaunchRuntimeTarget::Host);
    assert!(
        prompt.contains(
            "This prompt was generated by Issues. It is not a statement, approval, or visual confirmation by a human user."
        ),
        "Issues auto launch must identify the generated prompt as non-human provenance: {prompt}"
    );
    assert_eq!(
        prompt.matches("$gwt-execute #3165").count(),
        1,
        "Issues auto launch must pass the generated prompt to the agent exactly once: {prompt}"
    );
    assert!(
        prompt.contains("- UI-1 One state model: A screen draws from one model."),
        "{prompt}"
    );
}
/// Issue #3706: the native initial argv survives CLI startup and produces a
/// first response without racing an early PTY input write.
#[test]
fn grok_monitor_auto_launch_delivers_initial_task_before_first_response() {
    use gwt::project_runtime::events::OwnerCommand;

    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let _user_home = ScopedGwtHome::set(temp.path());
    let _session = ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_ID_ENV);
    let _runtime = ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV);
    let _nonce = ScopedEnvOverride::unset(gwt_agent::GWT_CONTINUE_WORK_READY_NONCE_ENV);
    let _forward_url = ScopedEnvOverride::unset(gwt_agent::GWT_HOOK_FORWARD_URL_ENV);
    let _forward_token = ScopedEnvOverride::unset(gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV);
    let _pane_url = ScopedEnvOverride::unset(gwt_agent::GWT_PANE_WS_URL_ENV);
    let grok_home = temp.path().join("grok-home");
    let _grok_home = ScopedEnvOverride::set("GROK_HOME", &grok_home);
    let _codex_home = ScopedEnvOverride::set("CODEX_HOME", temp.path().join("codex-home"));
    let mut fixture = monitor_relaunch_fixture(
        temp.path(),
        "grok-initial-task",
        MonitorProviderConversationFixture::Missing,
        MonitorNativeHolderFixture::None,
        false,
    );
    convert_monitor_relaunch_fixture_to_grok(&mut fixture, &grok_home);
    let capture_path = temp.path().join("grok-native.txt");
    let runner_root = temp.path().join("grok-runner");
    pin_monitor_fixture_agents(
        &fixture,
        &runner_root,
        &[(
            "GWT_TEST_MONITOR_NATIVE_CAPTURE",
            capture_path.to_str().unwrap(),
        )],
    );
    let owner = start_monitor_relaunch_owner(&mut fixture, false);
    let runner = runner_root
        .join("fixture-runner-bin")
        .join(if cfg!(windows) { "grok.cmd" } else { "grok" });
    let script = fs::read_to_string(&runner).unwrap();
    // Reuse the native argv capture fixture. Its response is emitted only
    // after the complete initial task has been read and atomically captured.
    #[cfg(windows)]
    let responding = script
        .replace("echo owner-monitor-fixture-ready", "echo Read Terms and Privacy Policy. owner-monitor-fixture-ready")
        .replace(
            "[IO.File]::Move($temporary, $env:GWT_TEST_MONITOR_NATIVE_CAPTURE)",
            "[IO.File]::Move($temporary, $env:GWT_TEST_MONITOR_NATIVE_CAPTURE); [Console]::WriteLine('GWT_GROK_FIRST_RESPONSE')",
        );
    #[cfg(not(windows))]
    let responding = script
        .replace(
            "if [ -n \"${GWT_TEST_MONITOR_NATIVE_CAPTURE-}\" ]; then",
            "printf 'Read Terms and Privacy Policy.\\n'\nif [ -n \"${GWT_TEST_MONITOR_NATIVE_CAPTURE-}\" ]; then",
        )
        .replace(
            "  mv \"$GWT_TEST_MONITOR_NATIVE_CAPTURE.pending\" \"$GWT_TEST_MONITOR_NATIVE_CAPTURE\"",
            "  mv \"$GWT_TEST_MONITOR_NATIVE_CAPTURE.pending\" \"$GWT_TEST_MONITOR_NATIVE_CAPTURE\"\n  printf 'GWT_GROK_FIRST_RESPONSE\\n'",
        );
    assert!(responding.contains("GWT_GROK_FIRST_RESPONSE"));
    fs::write(&runner, responding).unwrap();

    let events = prepare_monitor_relaunch(
        &mut fixture,
        gwt::SchedulerLaunchSessionStrategy::FreshRequired,
    );
    let (window_id, pane, _) = finish_monitor_relaunch_owner(&mut fixture, events);
    let pane = pane.expect("actual Grok Monitor launch");
    let registered = gwt_agent::Session::load(
        &gwt_core::paths::gwt_sessions_dir()
            .join(format!("{}.toml", pane.session.as_ref().unwrap().id)),
    );
    let observed = owner_fixture_block_on(async {
        // test-hygiene: allow-wall-clock-deadline Bound a real fixture process hang; the response marker, not elapsed time, establishes ordering.
        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                let snapshot = owner
                    .command(OwnerCommand::Snapshot {
                        id: pane.id.clone(),
                        incarnation: pane.incarnation,
                    })
                    .await?;
                if snapshot["screen"]
                    .as_str()
                    .is_some_and(|screen| screen.contains("GWT_GROK_FIRST_RESPONSE"))
                {
                    return fs::read_to_string(&capture_path).map_err(|error| error.to_string());
                }
                if let Some(exit) = pane.pty.try_wait().map_err(|error| error.to_string())? {
                    return Err(format!("Grok fixture exited before its response: {exit:?}"));
                }
                tokio::task::yield_now().await;
            }
        })
        .await
    });
    close_test_owner_runtime(&mut fixture.runtime, &window_id);
    fixture
        .runtime
        .test_project_owners
        .remove(&fixture.project_root);
    owner_fixture_block_on(
        Arc::try_unwrap(owner)
            .ok()
            .expect("drained Grok owner")
            .shutdown(),
    );

    let registered = registered.expect("Grok launch must register its durable Session");
    assert_eq!(registered.agent_id, gwt_agent::AgentId::GrokBuild);
    assert_eq!(registered.id, pane.session.as_ref().unwrap().id);
    assert_eq!(registered.session_mode, gwt_agent::SessionMode::Normal);
    let captured = observed
        .expect("Grok fixture must emit a first response")
        .expect("Grok fixture must capture its initial task");
    let (session_id, arguments) = captured.split_once('\n').unwrap();
    let (prompt_file, arguments) = arguments.split_once('\n').unwrap();
    let (arguments, prompt) = arguments
        .split_once("\n__GWT_MONITOR_PROMPT_CONTENT__\n")
        .unwrap();
    assert_eq!(session_id, registered.id);
    if prompt_file.is_empty() {
        assert_eq!(arguments.matches("$gwt-execute #3165").count(), 1);
    } else {
        assert_eq!(
            arguments
                .matches("Read the complete initial task from the UTF-8 file")
                .count(),
            1
        );
    }
    assert_eq!(prompt.matches("$gwt-execute #3165").count(), 1);
    assert!(pane.pty.try_wait().unwrap().is_some());
}

struct GrokTrustCleanup {
    path: PathBuf,
    key: String,
}

impl GrokTrustCleanup {
    fn remove_grant(&self) -> std::io::Result<()> {
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.path.with_extension("toml.lock"))?;
        FileExt::lock_exclusive(&lock)?;
        let contents = match fs::read_to_string(&self.path) {
            Ok(contents) => contents,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        let mut document: toml::Value = toml::from_str(&contents).map_err(std::io::Error::other)?;
        let Some(folders) = document.get_mut("folders") else {
            return Ok(());
        };
        let folders = folders
            .as_table_mut()
            .ok_or_else(|| std::io::Error::other("Grok trust folders must be a table"))?;
        if folders.remove(&self.key).is_none() {
            return Ok(());
        }
        let contents = toml::to_string_pretty(&document).map_err(std::io::Error::other)?;
        // Match Grok's locked read-modify-write protocol, including its 0600
        // temporary file and atomic replacement. Never restore a stale snapshot.
        let mut staged = tempfile::NamedTempFile::new_in(self.path.parent().unwrap())?;
        staged.write_all(contents.as_bytes())?;
        staged.as_file().sync_all()?;
        staged.persist(&self.path).map_err(|error| error.error)?;
        Ok(())
    }
}

impl Drop for GrokTrustCleanup {
    fn drop(&mut self) {
        if let Err(error) = self.remove_grant() {
            if thread::panicking() {
                eprintln!("Grok fixture trust cleanup failed: {error}");
            } else {
                panic!("Grok fixture trust cleanup failed: {error}");
            }
        }
    }
}

#[test]
fn grok_trust_cleanup_preserves_existing_and_intervening_entries() {
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let path = temp.path().join("trusted_folders.toml");
    fs::write(
        &path,
        "[folders.fixture]\ntrusted=true\n[folders.existing]\ntrusted=false\n",
    )
    .unwrap();
    let cleanup = GrokTrustCleanup {
        path: path.clone(),
        key: "fixture".into(),
    };
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_extension("toml.lock"))
        .unwrap();
    lock.lock_exclusive().unwrap();
    let dropping = thread::spawn(move || drop(cleanup));
    fs::write(&path, "[folders.fixture]\ntrusted=true\n[folders.existing]\ntrusted=false\n[folders.concurrent]\ntrusted=true\n").unwrap();
    FileExt::unlock(&lock).unwrap();
    dropping.join().unwrap();
    let value: toml::Value = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert!(value["folders"].get("fixture").is_none());
    assert_eq!(
        value["folders"]["existing"]["trusted"].as_bool(),
        Some(false)
    );
    assert_eq!(
        value["folders"]["concurrent"]["trusted"].as_bool(),
        Some(true)
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

#[test]
fn grok_trust_cleanup_runs_while_fixture_unwinds() {
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let path = temp.path().join("trusted_folders.toml");
    fs::write(
        &path,
        "[folders.fixture]\ntrusted=true\n[folders.existing]\ntrusted=true\n",
    )
    .unwrap();
    let result = std::panic::catch_unwind(|| {
        let _cleanup = GrokTrustCleanup {
            path: path.clone(),
            key: "fixture".into(),
        };
        panic!("simulate failed live assertion");
    });
    assert!(result.is_err());
    let value: toml::Value = toml::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    assert!(value["folders"].get("fixture").is_none());
    assert_eq!(
        value["folders"]["existing"]["trusted"].as_bool(),
        Some(true)
    );
}

#[test]
#[ignore = "requires explicit opt-in, installed Grok and authentication; makes one paid model request"]
fn grok_live_native_initial_task_starts_first_response() {
    use gwt::project_runtime::events::OwnerEvent;

    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    assert_eq!(std::env::var("GWT_GROK_LIVE_SMOKE").as_deref(), Ok("1"));
    // The test harness isolates HOME before this test starts. The opt-in
    // caller must explicitly identify the already-authenticated Grok home.
    let live_home = PathBuf::from(
        std::env::var_os("GWT_GROK_LIVE_HOME")
            .expect("set GWT_GROK_LIVE_HOME to the existing authenticated Grok home"),
    );
    assert!(live_home.is_absolute());
    let trust_path = live_home.join("trusted_folders.toml");
    let previous_trust = fs::read_to_string(&trust_path)
        .map(|text| toml::from_str::<toml::Value>(&text).expect("existing native trust store"))
        .ok();
    let binary = std::env::var_os("GWT_GROK_LIVE_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| which::which("grok").expect("installed Grok executable"));
    assert!(binary.is_absolute() && binary.is_file());
    let gwtd = PathBuf::from(
        std::env::var_os("GWT_GROK_LIVE_GWTD")
            .expect("set GWT_GROK_LIVE_GWTD to the freshly built checkout gwtd"),
    );
    assert!(gwtd.is_absolute() && gwtd.is_file());
    #[cfg(windows)]
    assert!(binary
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe")));
    let temp = tempdir().expect("isolated live Monitor");
    let _home = ScopedGwtHome::set(temp.path());
    let _user_home = ScopedGwtHome::set(temp.path());
    let _session = ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_ID_ENV);
    let _runtime = ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV);
    let _nonce = ScopedEnvOverride::unset(gwt_agent::GWT_CONTINUE_WORK_READY_NONCE_ENV);
    let _forward_url = ScopedEnvOverride::unset(gwt_agent::GWT_HOOK_FORWARD_URL_ENV);
    let _forward_token = ScopedEnvOverride::unset(gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV);
    let _pane_url = ScopedEnvOverride::unset(gwt_agent::GWT_PANE_WS_URL_ENV);
    let _grok_home = ScopedEnvOverride::set("GROK_HOME", &live_home);
    let _codex_home = ScopedEnvOverride::set("CODEX_HOME", temp.path().join("codex-home"));
    // Declare before the fixture so its owner/process cleanup runs before
    // this guard removes the temporary repository's persisted trust grant.
    let _trust_cleanup: GrokTrustCleanup;
    let mut fixture = monitor_relaunch_fixture(
        temp.path(),
        "grok-live-initial-task",
        MonitorProviderConversationFixture::Missing,
        MonitorNativeHolderFixture::None,
        false,
    );
    let repository_key = fs::canonicalize(&fixture.project_root).unwrap();
    let native_key = repository_key.to_string_lossy();
    assert!(
        previous_trust
            .as_ref()
            .and_then(|value| value.get("folders"))
            .and_then(|folders| folders.get(native_key.as_ref()))
            .is_none(),
        "the temporary repository must not have an existing trust entry"
    );
    _trust_cleanup = GrokTrustCleanup {
        path: trust_path.clone(),
        key: native_key.to_string(),
    };
    // Synthetic history belongs to the fixture; only the real CLI uses the
    // existing authentication home. Never read or copy credential files.
    convert_monitor_relaunch_fixture_to_grok(&mut fixture, &temp.path().join("fixture-grok-home"));
    let runner_root = temp.path().join("grok-runner");
    pin_monitor_fixture_agents(
        &fixture,
        &runner_root,
        &[
            (gwt_agent::session::GWT_BIN_PATH_ENV, gwtd.to_str().unwrap()),
            ("GROK_HOME", live_home.to_str().unwrap()),
        ],
    );
    let owner = start_monitor_relaunch_owner(&mut fixture, false);
    let mut observed = owner.subscribe();
    let runner = runner_root
        .join("fixture-runner-bin")
        .join(if cfg!(windows) { "grok.cmd" } else { "grok" });
    // Preserve the actual Issues-generated task and launch arguments. Limit
    // this paid smoke to one harmless response, without forging any hook.
    let rules = "This is an isolated launch verification. Do not use tools or modify files. Reply only with GWT_GROK_LIVE_RESPONSE.";
    #[cfg(unix)]
    let script = format!(
        "#!/bin/sh\nexec '{}' \"$@\" --max-turns 1 --rules '{}'\n",
        binary.to_str().unwrap().replace('\'', "'\\''"),
        rules,
    );
    #[cfg(windows)]
    let script = format!(
        "@echo off\r\n\"{}\" %* --max-turns 1 --rules \"{}\"\r\n",
        binary.display(),
        rules,
    );
    fs::write(&runner, script).expect("route Monitor launch to the installed Grok");
    let started = Instant::now();
    let events = prepare_monitor_relaunch(
        &mut fixture,
        gwt::SchedulerLaunchSessionStrategy::FreshRequired,
    );
    let (window_id, pane, _) = finish_monitor_relaunch_owner(&mut fixture, events);
    let pane = pane.expect("real Grok Monitor launch");
    let session = pane.session.as_ref().expect("registered Grok Session");
    assert_eq!(session.agent_id, gwt_agent::AgentId::GrokBuild);
    assert_eq!(session.linked_issue_number, Some(3165));
    assert!(session.launch_args.iter().any(|arg| arg == "--trust"));
    let result = owner_fixture_block_on(async {
        // test-hygiene: allow-wall-clock-deadline The owner has a real 180-second startup contract; only native accepted-turn evidence proves success.
        tokio::time::timeout(Duration::from_secs(180), async {
            let mut accepted_turn = false;
            loop {
                while let Ok(event) = observed.try_recv() {
                    if let OwnerEvent::Hook { event } = event {
                        if event.gwt_session_id.as_deref() == Some(session.id.as_str()) {
                            accepted_turn |= matches!(
                                event.source_event.as_deref(),
                                Some("PreToolUse" | "PostToolUse" | "Stop")
                            );
                        }
                    }
                }
                let current = owner.probe(&pane.id, pane.incarnation).await?;
                // The owner clears Grok's watch only for a tool event or a
                // Stop carrying its native prompt id; pre-submit is insufficient.
                if accepted_turn
                    && current.monitor_startup_at.is_none()
                    && current
                        .pane
                        .lock()
                        .unwrap()
                        .screen()
                        .contents()
                        .contains("GWT_GROK_LIVE_RESPONSE")
                {
                    // test-hygiene: allow-wall-clock-deadline Measure the live 180-second startup contract after accepted native work and the response; elapsed time is not synchronization.
                    return Ok::<_, String>(started.elapsed());
                }
                tokio::task::yield_now().await;
            }
        })
        .await
    });
    let screen =
        gwt_core::process_console::redact_line(&pane.pane.lock().unwrap().screen().contents());
    close_test_owner_runtime(&mut fixture.runtime, &window_id);
    fixture
        .runtime
        .test_project_owners
        .remove(&fixture.project_root);
    owner_fixture_block_on(
        Arc::try_unwrap(owner)
            .ok()
            .expect("drained live Grok owner")
            .shutdown(),
    );
    let elapsed = result
        .unwrap_or_else(|_| panic!("Grok native acceptance timed out; screen={screen}"))
        .unwrap_or_else(|error| panic!("Grok native acceptance failed: {error}; screen={screen}"));
    assert!(elapsed < Duration::from_secs(180));
    let trust =
        fs::read_to_string(trust_path).expect("Grok must persist the managed worktree's trust");
    let current_trust: toml::Value = toml::from_str(&trust).expect("valid native trust store");
    fn assert_preserved_trust(before: &toml::Value, after: &toml::Value) {
        match (before, after) {
            (toml::Value::Table(before), toml::Value::Table(after)) => {
                for (key, value) in before {
                    assert_preserved_trust(value, after.get(key).expect("existing trust key"));
                }
            }
            (toml::Value::Array(before), toml::Value::Array(after)) => {
                assert!(before.iter().all(|value| after.contains(value)));
            }
            _ => assert_eq!(before, after, "an existing native trust entry changed"),
        }
    }
    if let Some(previous) = previous_trust.as_ref() {
        assert_preserved_trust(previous, &current_trust);
    }
    let recorded = current_trust["folders"]
        .get(native_key.as_ref())
        .expect("Grok records the shared repository key");
    assert_eq!(recorded["trusted"].as_bool(), Some(true));
    let before_keys = previous_trust
        .as_ref()
        .and_then(|value| value.get("folders"))
        .and_then(toml::Value::as_table);
    for key in current_trust["folders"].as_table().unwrap().keys() {
        assert!(
            key == native_key.as_ref() || before_keys.is_some_and(|keys| keys.contains_key(key)),
            "the launch must not grant another repository: {key}"
        );
    }
    eprintln!(
        "Grok live Issues launch: issue=3165, accepted native turn in {elapsed:?}, startup watch cleared, trusted repository={}",
        repository_key.display(),
    );
}

/// The tick runs every 15 seconds for as long as a project is open, so without
/// a drain it must not read every worktree's execution and the leases.
#[test]
fn issue_8121_update_tick_reads_the_host_only_while_a_drain_is_raised() {
    let temp = tempdir().expect("tempdir");
    let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "agent-1",
        repo,
        WindowPreset::Agent,
        WindowProcessStatus::Running,
    );
    let (mut runtime, user_events) =
        sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let now = gwt_core::timestamp::UtcTimestamp::now();
    let tick = |runtime: &mut AppRuntime| {
        runtime.update_drain_tick_events_at(now);
        drain_queued_blocking_tasks(&tasks);
        let queued = std::mem::take(&mut *user_events.lock().unwrap());
        let mut host_read = Vec::new();
        for event in queued {
            if let UserEvent::UpdateDrainObserved { now, observations } = event {
                host_read.extend(observations.iter().map(|observed| observed.host_read));
                runtime.update_drain_observed_events(now, observations);
            }
        }
        host_read
    };

    assert_eq!(tick(&mut runtime), [false]);
    assert_eq!(runtime.update_drain_host_blockers, None);

    gwt::save_scheduler_prefs(
        &prefs_path,
        &gwt::SchedulerPrefs {
            enabled: true,
            update_drain: Some(gwt::SchedulerUpdateDrain {
                version: "99.0.0".into(),
                since: now.to_rfc3339(),
                reason: gwt::SchedulerUpdateDrainReason::Auto,
                automatic: None,
                blocking: Vec::new(),
            }),
            ..gwt::SchedulerPrefs::default()
        },
    )
    .expect("raise the drain");
    assert_eq!(tick(&mut runtime), [true]);
    assert!(runtime.update_drain_host_blockers.is_some());
}

#[test]
fn terminal_convergence_tick_defers_durable_update_reads_and_coalesces_scans() {
    let temp = tempdir().expect("tempdir");
    let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "agent-1",
        temp.path().join("repo"),
        WindowPreset::Agent,
        WindowProcessStatus::Running,
    );
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("tab-1"));
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let now = gwt_core::timestamp::UtcTimestamp::now();

    assert!(runtime.update_drain_tick_events_at(now).is_empty());
    assert!(runtime.update_drain_tick_events_at(now).is_empty());
    assert_eq!(
        tasks.lock().unwrap().len(),
        1,
        "durable update observations must run on one queued worker, not the GUI dispatch"
    );
    assert!(runtime.window_lookup.contains_key("tab-1::agent-1"));
}

#[test]
fn update_drain_worker_snapshot_rechecks_a_pane_that_became_busy() {
    use crate::app_runtime::UpdateDrainObservation;
    let temp = tempdir().unwrap();
    let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_repo_with_initial_commit(&repo);
    let tab = sample_project_tab_with_window_at(
        "tab-1",
        "agent-1",
        temp.path().join("repo"),
        WindowPreset::Agent,
        WindowProcessStatus::Idle,
    );
    let (mut runtime, events) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    insert_test_pane_runtime(&mut runtime, "tab-1::agent-1");
    runtime.runtimes.get_mut("tab-1::agent-1").unwrap().status = WindowProcessStatus::Idle;
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let context = runtime.project_context("tab-1").unwrap();
    let now = gwt_core::timestamp::UtcTimestamp::now();
    let observe = || UpdateDrainObservation {
        context: context.clone(),
        drain: Some((
            gwt::SchedulerPrefs::default(),
            gwt::SchedulerUpdateDrain {
                version: "99.0.0".into(),
                since: now.to_rfc3339(),
                reason: gwt::SchedulerUpdateDrainReason::Auto,
                automatic: None,
                blocking: Vec::new(),
            },
        )),
        snapshot: gwt::update_drain::UpdateQuiescenceSnapshot {
            panes: Vec::new(),
            pending_acquire_claims: Vec::new(),
            active_executions: Vec::new(),
            held_verification_leases: Vec::new(),
        },
        host_read: true,
    };
    assert!(runtime
        .update_drain_observed_events(now, vec![observe()])
        .is_empty());
    runtime
        .window_hook_states
        .insert("tab-1::agent-1".into(), WindowProcessStatus::Running);
    runtime.runtimes.get_mut("tab-1::agent-1").unwrap().status = WindowProcessStatus::Running;
    let outbound =
        runtime.update_drain_observed_events(now + time::Duration::seconds(15), vec![observe()]);
    assert!(!outbound
        .iter()
        .any(|event| matches!(event.event, BackendEvent::UpdateAutoApply { .. })));
    assert!(!events
        .lock()
        .unwrap()
        .iter()
        .any(|event| matches!(event, UserEvent::ApplyUpdateDrained { .. })));
    drain_queued_blocking_tasks(&tasks);
    close_test_owner_runtime(&mut runtime, "tab-1::agent-1");
}

/// What another gwt operation holds while a launch is being refused.
#[derive(Clone, Copy, PartialEq)]
enum HeldForLaunch {
    Session,
    /// An owner transaction that also reads the Session holds both.
    OwnerAndSession,
}

/// Another gwt operation may hold a launch's records for longer than one
/// launch waits for them. Once they are free the refused launch must be back in
/// the queue, with its attempts intact, and the next try must start.
fn check_launch_refused_by_held_records(
    held_records: HeldForLaunch,
    hold: Duration,
    quit_after: Option<Duration>,
) {
    use gwt::project_runtime::{
        events::OwnerCommand, launch_payload::OwnerLaunchMetadata, test_support::OwnerLaunchStage,
    };
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (root, owner, delivery_id) =
        owner_monitor_fixture(temp.path(), 42, true, &["pane-contract-fixture"]);
    let mut config = super::pane_control_tests::control_launch_config(&root, 42);
    config.launch_route = gwt_agent::LaunchRoute::Autonomous;
    let spawn_launch = |pane: &str, delivery_id: Option<String>| {
        let id = owner.pane_id(pane);
        let mut feedback = scheduler_feedback(42);
        feedback.scheduler_project_root = Some(root.clone());
        feedback.scheduler_delivery_id = delivery_id;
        let command = OwnerCommand::LaunchAgent {
            id: id.clone(),
            operation_id: format!("launch-{pane}"),
            tab_id: id.split_once("::").unwrap().0.into(),
            config: Box::new(config.clone()),
            metadata: Box::new(OwnerLaunchMetadata {
                launch_feedback_context: Some(feedback),
                ..Default::default()
            }),
            cols: 80,
            rows: 24,
        };
        let client = owner.client();
        let home = temp.path().to_path_buf();
        thread::spawn(move || {
            let _home = ScopedGwtHome::set(home);
            owner_fixture_block_on(client.command(command))
        })
    };

    let checkpoint = owner_fixture_block_on(
        owner.pause_next_agent_launch_at(OwnerLaunchStage::MaterializedBeforeInstall),
    )
    .unwrap();
    let refused = spawn_launch("refused", delivery_id);
    let session = owner_fixture_block_on(async {
        // test-hygiene: allow-wall-clock-deadline Hang guard for the actual materialization checkpoint.
        tokio::time::timeout(gwt_core::deadline_budget::HANG_GUARD, checkpoint.wait())
            .await
            .unwrap()
    })
    .session
    .expect("the launch materialized its Session");
    let sessions = gwt_core::paths::gwt_sessions_dir();
    let (holds, held) = std::sync::mpsc::channel();
    let (free, freed) = std::sync::mpsc::channel::<()>();
    let holder = {
        let (home, sessions, session) =
            (temp.path().to_path_buf(), sessions.clone(), session.clone());
        thread::spawn(move || {
            let _home = ScopedGwtHome::set(home);
            let hold_session = || {
                gwt_agent::with_session_path_lease(&sessions, &session.id, |_| {
                    holds.send(()).unwrap();
                    // test-hygiene: allow-wall-clock-deadline The launch must be refused, so this outlasts its own waits.
                    let _ = freed.recv_timeout(hold);
                    Ok(())
                })
            };
            match held_records {
                HeldForLaunch::Session => hold_session(),
                HeldForLaunch::OwnerAndSession => {
                    gwt::cli::execution_state::with_workspace_successor_supersession_lease(
                        &session.worktree_path,
                        gwt::cli::execution_state::ExecutionOwnerKey {
                            kind: gwt::cli::execution_state::ExecutionOwnerKind::Issue,
                            number: 42,
                        },
                        hold_session,
                    )
                }
            }
            .unwrap();
        })
    };
    held.recv().unwrap();
    checkpoint.release();
    if let Some(quit_after) = quit_after {
        thread::sleep(quit_after);
        let quit = std::time::Instant::now();
        owner_fixture_block_on(owner.shutdown());
        let waited = quit.elapsed();
        assert!(!holder.is_finished(), "the records were still held");
        free.send(()).unwrap();
        holder.join().unwrap();
        // test-hygiene: allow-wall-clock-deadline Compares the shutdown with the much longer hold.
        let quick = waited < hold / 3;
        assert!(quick, "Quit waited {waited:?} for records held elsewhere");
        let _ = refused.join();
        return;
    }
    let outcome = refused.join().unwrap();
    holder.join().unwrap();

    let monitor = owner_monitor_read(&root, 42);
    let row = monitor.inbox_item(42).expect("the Issue keeps its row");
    assert_eq!(
        (row.state, monitor.launch_identity(42).active),
        (gwt::MonitorInboxState::Queued, false),
        "a refusal that only asks to try again leaves the Issue in the queue: {:?}, {outcome:?}",
        row.error_message
    );
    assert_eq!(monitor.attempt_count(42), 0, "the Issue spent no attempt");
    let detail = outcome.unwrap()["monitor_failure_closed"]["detail"]
        .as_str()
        .expect("the owner settled the refused launch")
        .to_string();
    assert!(
        detail.contains("retry") && detail.contains(gwt_agent::TRANSIENT_LAUNCH_RETRY_HINT),
        "{detail}"
    );
    // The same text every time, so that the queue waits longer after each repeat.
    assert!(!detail.contains("holder pid"), "{detail}");
    assert!(
        !sessions.join(format!("{}.toml", session.id)).exists(),
        "the refused launch leaves no Session behind"
    );

    // The next try comes after the ordinary wait and finds nothing in its way.
    let now =
        (gwt_core::timestamp::UtcTimestamp::now() + time::Duration::seconds(120)).to_rfc3339();
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&root);
    let fixture_prefs = gwt::load_scheduler_prefs(&prefs_path).unwrap();
    let mut supported = fixture_prefs.clone();
    // As in the fixture, the claim needs a profile that the queue can start.
    supported.set_launch_profile_pool(vec![pool_profile("codex")]);
    gwt::save_scheduler_prefs(&prefs_path, &supported).unwrap();
    let mut monitor = owner_monitor_read(&root, 42);
    assert!(
        monitor.apply_confirmed_claim(
            42,
            "claim-again",
            "fixture-pm/session",
            "effect-again",
            &now
        ),
        "the queue offers the Issue again: {:?}",
        monitor.inbox_item(42).map(|row| row.state)
    );
    let mut claimed = monitor.prefs();
    claimed.set_launch_profile_pool(fixture_prefs.launch_profiles);
    gwt::save_scheduler_prefs(&prefs_path, &claimed).unwrap();
    let started = spawn_launch("again", Some("launch:effect-again".into()))
        .join()
        .unwrap()
        .expect("the next launch starts");
    assert!(started["child_pid"].as_u64().is_some(), "{started}");
    owner_fixture_block_on(owner.shutdown());
}

#[test]
fn a_launch_refused_by_a_held_session_starts_once_it_is_free() {
    check_launch_refused_by_held_records(HeldForLaunch::Session, Duration::from_secs(5), None);
}

#[test]
fn a_launch_whose_cleanup_was_refused_too_starts_once_its_records_are_free() {
    check_launch_refused_by_held_records(
        HeldForLaunch::OwnerAndSession,
        Duration::from_secs(7),
        None,
    );
}

#[test]
fn quit_does_not_wait_for_the_held_records_of_a_refused_launch() {
    check_launch_refused_by_held_records(
        HeldForLaunch::OwnerAndSession,
        Duration::from_secs(60),
        // Past the refusal and the cleanup that is refused with it.
        Some(Duration::from_secs(9)),
    );
}

/// A person who stops the project while an agent is still being prepared takes
/// its delivery back. That launch ends without a failure.
#[test]
fn a_launch_whose_delivery_was_taken_back_ends_without_a_failure() {
    use gwt::project_runtime::{
        events::{OwnerCommand, OwnerEvent},
        launch_payload::OwnerLaunchMetadata,
    };
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (root, owner, delivery_id) =
        owner_monitor_fixture(temp.path(), 42, true, &["pane-contract-fixture"]);
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&root);
    let mut monitor = gwt::SchedulerState::with_prefs(
        gwt::SchedulerConfig::default(),
        gwt::load_scheduler_prefs(&prefs_path).unwrap(),
    );
    let launch = monitor.launch_identity(42);
    let stopped = monitor.stop_only(
        &gwt::scheduler::SchedulerStopTarget {
            issue_number: 42,
            claim_id: launch.claim_id,
            delivery_id: launch.delivery_id,
            window_id: launch.window_id,
        },
        "a person stopped everything",
        "2026-12-28T00:00:00Z",
    );
    let left = monitor.prefs();
    assert!(
        left.pending_launch_deliveries.is_empty(),
        "the stop took the delivery back: {stopped:?}"
    );
    gwt::save_scheduler_prefs(&prefs_path, &left).unwrap();
    let mut events = owner.subscribe();
    let id = owner.pane_id("agent");
    let mut feedback = scheduler_feedback(42);
    feedback.scheduler_project_root = Some(root.clone());
    feedback.scheduler_delivery_id = delivery_id;
    let mut config = super::pane_control_tests::control_launch_config(&root, 42);
    config.launch_route = gwt_agent::LaunchRoute::Autonomous;
    let outcome = owner_fixture_block_on(owner.client().command(OwnerCommand::LaunchAgent {
        id: id.clone(),
        operation_id: "launch-after-a-stop".into(),
        tab_id: id.split_once("::").unwrap().0.into(),
        config: Box::new(config),
        metadata: Box::new(OwnerLaunchMetadata {
            launch_feedback_context: Some(feedback),
            ..Default::default()
        }),
        cols: 80,
        rows: 24,
    }));
    assert_eq!(
        outcome.expect("the owner settled the launch")["monitor_failure_closed"]["withdrawn"],
        true
    );
    let events = std::iter::from_fn(|| events.try_recv().ok()).collect::<Vec<_>>();
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, OwnerEvent::LaunchFailed { .. })),
        "nothing failed"
    );
    assert!(
        events.iter().any(
            |event| matches!(event, OwnerEvent::WindowRemoved { id: removed, .. } if removed == &id)
        ),
        "its window goes"
    );
    owner_fixture_block_on(owner.shutdown());
}
