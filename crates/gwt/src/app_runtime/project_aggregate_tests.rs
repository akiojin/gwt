use super::ClientScope;
use crate::app_runtime::ProjectContext;

#[test]
fn owner_inventory_only_dispatches_changed_panes() {
    let _env = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, _, id) = owner_browser_input_fixture(temp.path());
    let context = runtime.test_context();

    runtime.queue_owner_inventory(&context, Some(1), None, None);
    let BlockingTaskSpawner::Queued(tasks) = &runtime.blocking_tasks else {
        panic!("queued fixture");
    };
    drain_queued_blocking_tasks(&Arc::clone(tasks));
    let AppEventProxy::Stub(recorded) = &runtime.proxy else {
        panic!("stub fixture");
    };
    let mut completion = recorded
        .lock()
        .unwrap()
        .drain(..)
        .find_map(|event| match event {
            UserEvent::RemoteOwnerInventoryComplete(completion) => Some(*completion),
            _ => None,
        })
        .expect("inventory completion");

    runtime.handle_remote_owner_inventory_complete(completion.clone());
    assert!(runtime
        .handle_remote_owner_inventory_complete(completion.clone())
        .is_empty());

    completion.result.as_mut().unwrap()[0].0.purpose_title = Some("Changed purpose".into());
    let events = runtime.handle_remote_owner_inventory_complete(completion.clone());
    assert!(events
        .iter()
        .any(|event| matches!(event.event, BackendEvent::WorkspaceState { .. })));
    assert_eq!(
        runtime
            .tab(&context.tab_id)
            .unwrap()
            .workspace
            .window("agent")
            .unwrap()
            .purpose_title
            .as_deref(),
        Some("Changed purpose")
    );
    assert!(!events.iter().any(|event| matches!(
        &event.event,
        BackendEvent::TerminalSnapshot { id: pane, .. } if pane == &id
    )));
    assert!(runtime
        .handle_remote_owner_inventory_complete(completion)
        .is_empty());
}

#[test]
fn a_pointer_over_an_ended_pane_is_not_an_input_failure() {
    let _env = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, _probe, id) = owner_browser_input_fixture(temp.path());
    runtime.runtimes.get_mut(&id).unwrap().exit_confirmed = true;
    let queued = |runtime: &AppRuntime| {
        let BlockingTaskSpawner::Queued(tasks) = &runtime.blocking_tasks else {
            panic!("queued fixture");
        };
        tasks.lock().unwrap().len()
    };
    let before = queued(&runtime);

    let passing = "\x1b[<35;10;4M";
    assert!(runtime.terminal_input_events(&id, passing).is_empty());
    assert_eq!(queued(&runtime), before, "nobody is there to be told");
    let _ = runtime.terminal_input_events(&id, "typed");
    assert!(queued(&runtime) > before, "typed text is still tried");
}

/// Issue #9048: a window that starts and one whose program is gone say
/// different things, and a key typed too early reaches nobody.
#[test]
fn input_to_a_starting_window_says_that_it_still_starts() {
    let _env = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, _probe, id) = owner_browser_input_fixture(temp.path());
    let started = runtime.runtimes.remove(&id).unwrap();
    let told = |runtime: &mut AppRuntime, data: &str| {
        runtime
            .terminal_input_events(&id, data)
            .into_iter()
            .map(|event| match event.event {
                BackendEvent::WindowCommandError { operation, .. } => operation,
                other => panic!("unexpected {other:?}"),
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(told(&mut runtime, "y"), ["input"], "nothing starts");

    runtime.pending_launch_completions.insert(
        id.clone(),
        super::launch::PendingLaunchCompletion {
            generation: 1,
            context: None,
            current: Default::default(),
            launch_in_flight: true,
            operation_id: "operation".into(),
            owner_pane_id: started.owner_pane_id.clone(),
            client_cell: Default::default(),
            cancel_ack: Default::default(),
            pm_restart_resume: false,
            manual_request: None,
            manual_wizard: None,
        },
    );
    assert_eq!(told(&mut runtime, "y"), ["input_while_starting"]);
    assert!(told(&mut runtime, "\x1b[<35;10;4M").is_empty());
    // A failed launch keeps its row, but nothing starts any more.
    let pending = runtime.pending_launch_completions.get_mut(&id).unwrap();
    pending.launch_in_flight = false;
    assert_eq!(told(&mut runtime, "y"), ["input"]);

    runtime.pending_launch_completions.remove(&id);
    runtime.runtimes.insert(id.clone(), started);
    assert!(told(&mut runtime, "y").is_empty(), "sent to the program");
}

#[test]
fn remote_operation_failure_preserves_lifecycle_and_recovers_after_reattach() {
    use super::{RemoteRuntimeCommandCompletion, RemoteRuntimeCommandKind};
    use gwt::project_runtime::events::{OwnerCommand, OwnerEvent};

    let _env = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, probe, id) = owner_browser_input_fixture(temp.path());
    let context = runtime.test_context();
    let identity = runtime.runtimes[&id].owner_identity.clone();
    let original_status = runtime.runtimes[&id].status;
    let completion = |kind| RemoteRuntimeCommandCompletion {
        context: context.clone(),
        connection_id: 1,
        identity: identity.clone(),
        id: id.clone(),
        incarnation: probe.incarnation,
        kind,
        approval_resolution_started: false,
        attachment_outcome: None,
        input_command_id: None,
        result: Err("project command timed out".into()),
    };
    let mut wire = Vec::new();
    for (kind, operation) in [
        (
            RemoteRuntimeCommandKind::Input {
                reply_client: None,
                request_id: None,
            },
            "input",
        ),
        (RemoteRuntimeCommandKind::Resize, "resize"),
        (RemoteRuntimeCommandKind::Stop, "stop"),
    ] {
        let events = runtime.handle_remote_runtime_command_complete(completion(kind));
        assert_eq!(events.len(), 1, "one operation error, no lifecycle frames");
        assert!(
            matches!(&events[0].target, DispatchTarget::Project(key) if key == &context.project_key)
        );
        let value = serde_json::to_value(&events[0].event).unwrap();
        assert_eq!(value["kind"], "window_command_error");
        assert_eq!(value["operation"], operation);
        assert_eq!(value["message"], "project command timed out");
        assert_eq!(
            events[0].event.delivery_policy().delivery,
            gwt::protocol::BackendEventDeliveryClass::Error
        );
        assert_eq!(runtime.runtimes[&id].status, original_status);
        assert!(!runtime.runtimes[&id].exit_confirmed);
        wire.push(value);
    }
    let ack = runtime.handle_remote_runtime_command_complete(completion(
        RemoteRuntimeCommandKind::Input {
            reply_client: Some("origin".into()),
            request_id: None,
        },
    ));
    assert!(matches!(&ack[0].target, DispatchTarget::Client(client) if client == "origin"));
    assert!(matches!(
        &ack[0].event,
        BackendEvent::PaneSendResult {
            ok: false,
            error: Some(_),
            ..
        }
    ));
    let mut stale = completion(RemoteRuntimeCommandKind::Resize);
    stale.incarnation += 1;
    assert!(runtime
        .handle_remote_runtime_command_complete(stale)
        .is_empty());

    // Both pre-send fences defer delivery; no worker may send to the old pane.
    let pane_id = runtime.runtimes[&id].owner_pane_id.clone();
    runtime
        .project_state_mut(&context)
        .unwrap()
        .project_owner_identity = None;
    for empty_pane in [false, true] {
        if empty_pane {
            runtime
                .project_state_mut(&context)
                .unwrap()
                .project_owner_identity = Some(identity.clone());
            runtime.runtimes.get_mut(&id).unwrap().owner_pane_id.clear();
        }
        let events = runtime.queue_remote_runtime_command(
            &id,
            OwnerCommand::Resize {
                id: pane_id.clone(),
                incarnation: probe.incarnation,
                cols: 90,
                rows: 30,
            },
            RemoteRuntimeCommandKind::Resize,
        );
        assert!(
            events.is_empty(),
            "transient owner drift must recover automatically"
        );
    }

    // Use normal health -> inventory -> attach, never repair the stale fields by hand.
    runtime.handle_project_owner_health(
        &context,
        2,
        Some(identity.clone()),
        gwt::protocol::ProjectOwnerHealthView {
            record_repair: None,
            recovery_id: None,
            project_key: context.project_key.to_string(),
            state: gwt::protocol::ProjectOwnerHealthState::Healthy,
            detail: None,
        },
    );
    let BlockingTaskSpawner::Queued(tasks) = &runtime.blocking_tasks else {
        unreachable!()
    };
    drain_queued_blocking_tasks(&Arc::clone(tasks));
    let AppEventProxy::Stub(recorded) = &runtime.proxy else {
        unreachable!()
    };
    let completed = std::mem::take(&mut *recorded.lock().unwrap());
    for event in completed {
        if let Some(UserEvent::RemoteOwnerInventoryComplete(completion)) =
            runtime.accept_project_completion(event)
        {
            runtime.handle_remote_owner_inventory_complete(*completion);
        }
    }
    assert_eq!(runtime.runtimes[&id].owner_pane_id, pane_id);
    assert_eq!(runtime.runtimes[&id].owner_identity, identity);
    assert!(runtime
        .pane_send_input_to_window_events("origin".into(), &id, "reattached\n", None)
        .is_empty());
    let ack = drain_browser_owner_input(&mut runtime);
    assert!(ack
        .iter()
        .any(|event| matches!(event.event, BackendEvent::PaneSendResult { ok: true, .. })));
    assert!(probe.pty.try_wait().unwrap().is_none());

    // A real owner/PTY error is authoritative even without confirmed process exit.
    let owner = project_owner_fixture(&mut runtime, &id);
    let mut source = owner.subscribe();
    owner_fixture_block_on(
        owner.pane_event(gwt::pane_runtime::PaneRuntimeEvent::Status {
            id: probe.id.clone(),
            incarnation: probe.incarnation,
            status: WindowProcessStatus::Error,
            detail: Some("actual PTY read failure".into()),
            exit_confirmed: false,
        }),
    )
    .unwrap();
    while let Ok(event) = source.try_recv() {
        if matches!(event, OwnerEvent::Status { .. }) {
            wire.extend(
                runtime
                    .handle_project_owner_event(&context, 2, &identity, event)
                    .into_iter()
                    .map(|event| serde_json::to_value(event.event).unwrap()),
            );
        }
    }
    assert_eq!(runtime.runtimes[&id].status, WindowProcessStatus::Error);
    assert!(runtime.runtimes[&id]
        .detail
        .as_deref()
        .unwrap()
        .starts_with("actual PTY read failure"));
    assert!(!runtime.runtimes[&id].exit_confirmed);
    println!("ISSUE3340_EVENTS={}", serde_json::to_string(&wire).unwrap());
}

#[test]
fn remote_command_recovers_after_owner_identity_switch_and_health_recovery() {
    use gwt::protocol::{ProjectOwnerHealthState, ProjectOwnerHealthView};
    let _env = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for identity_switch in [true, false] {
        let temp = tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let (mut runtime, probe, id) = owner_browser_input_fixture(temp.path());
        let context = runtime.test_context();
        let identity = runtime.runtimes[&id].owner_identity.clone();
        if identity_switch {
            // The authenticated fixture owner replaces the GUI's stale owner.
            runtime
                .runtimes
                .get_mut(&id)
                .unwrap()
                .owner_identity
                .host_instance_id = "previous-owner-instance".into();
        } else {
            runtime.handle_project_owner_health(
                &context,
                2,
                None,
                ProjectOwnerHealthView {
                    record_repair: None,
                    recovery_id: None,
                    project_key: context.project_key.to_string(),
                    state: ProjectOwnerHealthState::Degraded,
                    detail: Some("fixture reconnect".into()),
                },
            );
        }
        let events =
            runtime.pane_send_input_to_window_events("origin".into(), &id, "recover\n", Some(74));
        assert!(
            events.is_empty(),
            "owner drift must defer, not refuse: {events:?}"
        );
        runtime.handle_project_owner_health(
            &context,
            3,
            Some(identity),
            ProjectOwnerHealthView {
                record_repair: None,
                recovery_id: None,
                project_key: context.project_key.to_string(),
                state: ProjectOwnerHealthState::Healthy,
                detail: None,
            },
        );
        let events = finish_remote_command_recovery(&mut runtime);
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(
                    event.event,
                    BackendEvent::PaneSendResult {
                        ok: true,
                        request_id: Some(74),
                        ..
                    }
                ))
                .count(),
            1
        );
        assert!(!events
            .iter()
            .any(|event| matches!(event.event, BackendEvent::PaneSendResult { ok: false, .. })));
        assert!(probe.pty.try_wait().unwrap().is_none());
        assert!(
            finish_remote_command_recovery(&mut runtime).is_empty(),
            "never replay a completed command"
        );
    }
}

#[test]
fn remote_command_owner_recovery_expires_with_reason_and_attempts() {
    use super::RemoteRuntimeCommandKind;
    let _env = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, _probe, id) = owner_browser_input_fixture(temp.path());
    let context = runtime.test_context();
    runtime.runtimes.get_mut(&id).unwrap().owner_pane_id.clear();
    runtime.handle_project_owner_health(
        &context,
        2,
        None,
        gwt::protocol::ProjectOwnerHealthView {
            record_repair: None,
            recovery_id: None,
            project_key: context.project_key.to_string(),
            state: gwt::protocol::ProjectOwnerHealthState::Degraded,
            detail: None,
        },
    );
    assert!(runtime
        .pane_send_input_to_window_events("origin".into(), &id, "expire\n", None)
        .is_empty());
    assert!(runtime
        .queue_remote_runtime_command(
            &id,
            gwt::project_runtime::events::OwnerCommand::Resize {
                id: String::new(),
                incarnation: runtime.runtimes[&id].incarnation,
                cols: 90,
                rows: 30,
            },
            RemoteRuntimeCommandKind::Resize,
        )
        .is_empty());
    let start = Instant::now();
    // Commands are queued independently and need not have equal wait times.
    runtime
        .runtimes
        .get_mut(&id)
        .unwrap()
        .pending_owner_commands
        .front_mut()
        .unwrap()
        .queued_at -= Duration::from_secs(1);
    assert!(runtime.next_runtime_output_deadline().is_some());
    // Drive the existing event-loop clock directly; no wall-clock sleep.
    let events = runtime.flush_runtime_output_batches(start + Duration::from_secs(11));
    let error = events
        .iter()
        .find_map(|event| match &event.event {
            BackendEvent::PaneSendResult {
                ok: false, error, ..
            } => error.as_ref(),
            _ => None,
        })
        .expect("expired command outcome");
    let resize_error = events
        .iter()
        .find_map(|event| match &event.event {
            BackendEvent::WindowCommandError {
                operation, message, ..
            } if operation == "resize" => Some(message),
            _ => None,
        })
        .expect("expired resize outcome");
    for error in [error, resize_error] {
        assert!(
            error.contains("background process connection is interrupted"),
            "{error}"
        );
        assert!(
            error.contains("background process connection changed"),
            "{error}"
        );
        assert!(error.contains("target window is unavailable"), "{error}");
        assert!(
            !error.contains("Some(") && !error.contains("Degraded"),
            "{error}"
        );
        assert!(error.contains("not delivered to the window"), "{error}");
        assert!(
            error.contains("Reopen the window and check its state"),
            "{error}"
        );
        assert!(error.contains("Automatic recovery"), "{error}");
        assert!(error.contains("ms") && error.contains("attempt"), "{error}");
        assert!(
            !error.contains("Refresh") && !error.contains("try again"),
            "{error}"
        );
    }
    assert!(
        !runtime.pane_has_unsent_user_input(&id),
        "expired input must clear its speculative busy hint"
    );
    let wire = events
        .iter()
        .map(|event| serde_json::to_value(&event.event).unwrap())
        .collect::<Vec<_>>();
    println!("ISSUE7523_EVENTS={}", serde_json::to_string(&wire).unwrap());
}

/// agent-interruption-lifecycle FR-086: the answer to the last Backspace came
/// before the screen could tell that nothing is left.
#[cfg(unix)]
#[test]
fn a_draft_that_the_screen_shows_deleted_frees_a_held_wake() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, probe, id) = owner_browser_input_fixture(temp.path());
    let context = runtime.test_context();
    let identity = runtime.runtimes[&id].owner_identity.clone();
    let reservation = probe.pty.reserve_input_transaction().unwrap();
    reservation.write_input(b"go on").unwrap();
    drop(reservation);
    runtime.terminal_input_events(&id, "\x7f");
    drain_browser_owner_input(&mut runtime);
    assert!(runtime.pane_has_unsent_user_input(&id));
    runtime.retain_test_pm_wake(&id, "HELD-WAKE\r");
    let line = "\x1b[2J\x1b[H❯ \r\n────────────\r\n  ? for shortcuts";
    probe.pane.lock().unwrap().process_bytes(line.as_bytes());

    runtime.handle_project_owner_event(
        &context,
        1,
        &identity,
        gwt::project_runtime::events::OwnerEvent::Invalidated,
    );
    let BlockingTaskSpawner::Queued(tasks) = &runtime.blocking_tasks else {
        unreachable!()
    };
    drain_queued_blocking_tasks(&Arc::clone(tasks));
    let AppEventProxy::Stub(recorded) = &runtime.proxy else {
        unreachable!()
    };
    let completed = std::mem::take(&mut *recorded.lock().unwrap());
    for event in completed {
        if let Some(UserEvent::RemoteOwnerInventoryComplete(completion)) =
            runtime.accept_project_completion(event)
        {
            runtime.handle_remote_owner_inventory_complete(*completion);
        }
    }

    assert!(!runtime.pane_has_unsent_user_input(&id));
    assert!(
        queued_snapshot_requests(&runtime) > 0,
        "the wake that waited goes out"
    );
}

#[test]
fn remote_command_recovery_rejects_a_successor_session() {
    let _env = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, _probe, id) = owner_browser_input_fixture(temp.path());
    let context = runtime.test_context();
    let identity = runtime.runtimes[&id].owner_identity.clone();
    runtime
        .project_state_mut(&context)
        .unwrap()
        .project_owner_identity = None;
    assert!(runtime
        .pane_send_input_to_window_events("origin".into(), &id, "old session input\n", None)
        .is_empty());
    // An owner restart may reuse a pane ID and incarnation for another Session.
    runtime
        .tab_mut(&context.tab_id)
        .unwrap()
        .workspace
        .set_session_id("agent", Some("successor-session".into()));
    runtime
        .project_state_mut(&context)
        .unwrap()
        .project_owner_identity = Some(identity);
    let events = runtime.retry_remote_runtime_commands(&id, Instant::now());
    assert!(events.iter().any(|event| matches!(&event.event,
        BackendEvent::PaneSendResult { ok: false, error: Some(error), .. } if error.contains("Session"))));
    let BlockingTaskSpawner::Queued(tasks) = &runtime.blocking_tasks else {
        panic!("queued fixture")
    };
    assert!(
        tasks.lock().unwrap().is_empty(),
        "never send old input to a successor Session"
    );
}

fn queued_owner_inventory(
    runtime: &mut AppRuntime,
    context: &ProjectContext,
) -> crate::app_runtime::RemoteOwnerInventoryComplete {
    runtime.queue_owner_inventory(context, Some(1), None, None);
    let BlockingTaskSpawner::Queued(tasks) = &runtime.blocking_tasks else {
        panic!("queued fixture")
    };
    drain_queued_blocking_tasks(&Arc::clone(tasks));
    let AppEventProxy::Stub(recorded) = &runtime.proxy else {
        panic!("stub fixture")
    };
    let completed = std::mem::take(&mut *recorded.lock().unwrap());
    completed
        .into_iter()
        .find_map(|event| match event {
            UserEvent::RemoteOwnerInventoryComplete(completion) => Some(*completion),
            _ => None,
        })
        .expect("inventory completion")
}

/// The owner says that a pane ended to those that listen. A gwt that was not
/// connected at that moment finds out from what the owner still holds.
#[test]
fn a_pane_that_ended_while_nobody_listened_does_not_stay_running() {
    let _env = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, probe, id) = owner_browser_input_fixture(temp.path());
    let context = runtime.test_context();

    let running = queued_owner_inventory(&mut runtime, &context);
    assert!(running.ended.is_empty(), "it still runs");
    runtime.handle_remote_owner_inventory_complete(running);
    assert!(!runtime.runtimes[&id].exit_confirmed);

    let before = queued_owner_inventory(&mut runtime, &context);
    let owner = project_owner_fixture(&mut runtime, &id);
    owner_fixture_block_on(
        owner.command(gwt::project_runtime::events::OwnerCommand::Close {
            id: probe.id.clone(),
            incarnation: probe.incarnation,
        }),
    )
    .unwrap();

    // What was read before it ended does not bring back a pane that is gone.
    let window = runtime.runtimes.get_mut(&id).unwrap();
    window.closed = true;
    runtime.active_agent_sessions.remove(&id);
    assert!(runtime
        .handle_remote_owner_inventory_complete(before)
        .is_empty());
    assert!(!runtime.active_agent_sessions.contains_key(&id));
    runtime.runtimes.get_mut(&id).unwrap().closed = false;

    let ended = queued_owner_inventory(&mut runtime, &context);
    assert_eq!(ended.ended.len(), 1);
    let events = runtime.handle_remote_owner_inventory_complete(ended.clone());
    assert!(!events.is_empty());
    assert!(!runtime.runtimes.contains_key(&id), "a closed pane leaves");
    assert!(!runtime.active_agent_sessions.contains_key(&id));
    assert!(runtime
        .handle_remote_owner_inventory_complete(ended)
        .is_empty());
}

fn finish_remote_command_recovery(runtime: &mut AppRuntime) -> Vec<OutboundEvent> {
    let BlockingTaskSpawner::Queued(tasks) = &runtime.blocking_tasks else {
        panic!("queued fixture")
    };
    let tasks = Arc::clone(tasks);
    let AppEventProxy::Stub(completions) = &runtime.proxy else {
        panic!("stub fixture")
    };
    let completions = Arc::clone(completions);
    let mut events = Vec::new();
    loop {
        let queued = std::mem::take(&mut *tasks.lock().unwrap());
        let had_tasks = !queued.is_empty();
        for task in queued {
            task();
        }
        let completed = std::mem::take(&mut *completions.lock().unwrap());
        let had_completions = !completed.is_empty();
        for event in completed {
            match runtime.accept_project_completion(event) {
                Some(UserEvent::RemoteOwnerInventoryComplete(completion)) => {
                    events.extend(runtime.handle_remote_owner_inventory_complete(*completion))
                }
                Some(UserEvent::RemoteRuntimeCommandComplete(completion)) => {
                    events.extend(runtime.handle_remote_runtime_command_complete(*completion))
                }
                Some(UserEvent::ProjectOwnerSnapshot(completion)) => {
                    events.extend(runtime.handle_project_owner_snapshot(*completion))
                }
                _ => {}
            }
        }
        if !had_tasks && !had_completions {
            break;
        }
    }
    events
}

fn aggregate_test_runtime(root: &Path) -> AppRuntime {
    let tabs = ["a", "b"]
        .into_iter()
        .map(|id| {
            let mut tab = sample_project_tab_with_window_at(
                id,
                "agent",
                root.join(id),
                WindowPreset::Agent,
                WindowProcessStatus::Running,
            );
            let mut persisted = tab.workspace.persisted().clone();
            persisted.windows[0].placement = WindowPlacement::IssuePreview {
                issue_window_id: "issue".into(),
                issue_number: 4540,
            };
            persisted.windows.push(sample_window(
                "shell",
                WindowPreset::Shell,
                WindowProcessStatus::Error,
            ));
            tab.workspace = WindowRegistry::from_persisted(persisted);
            tab
        })
        .collect();
    let mut runtime = sample_runtime(root, tabs, Some("a"));
    for id in ["a::agent", "b::agent"] {
        runtime
            .window_hook_states
            .insert(id.into(), WindowProcessStatus::Running);
    }
    runtime
}

fn aggregate_payload(
    events: &[OutboundEvent],
    key: &gwt_core::repo_hash::ProjectKey,
) -> gwt::protocol::ProjectAgentAggregate {
    events
        .iter()
        .find_map(|event| match (&event.target, &event.event) {
            (
                DispatchTarget::Project(target),
                BackendEvent::ProjectAgentAggregate { aggregate },
            ) if target == key => Some(aggregate.clone()),
            _ => None,
        })
        .expect("project aggregate")
}

#[test]
fn project_aggregate_counts_hidden_agents_and_scopes_changes() {
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let mut runtime = aggregate_test_runtime(temp.path());
    let a = runtime.project_context("a").unwrap();
    let b = runtime.project_context("b").unwrap();
    let initial = runtime.refresh_project_aggregates();
    assert_eq!(aggregate_payload(&initial, &a.project_key).running_count, 1);
    assert!(!aggregate_payload(&initial, &a.project_key).unread);
    runtime
        .window_pty_statuses
        .insert("b::agent".into(), WindowProcessStatus::Error);
    let changed = runtime.refresh_project_aggregates();
    assert_eq!(changed.len(), 1);
    let aggregate = aggregate_payload(&changed, &b.project_key);
    assert_eq!(
        (
            aggregate.running_count,
            aggregate.block_count,
            aggregate.error_count
        ),
        (0, 1, 1)
    );
    assert!(aggregate.unread);
    assert!(runtime.refresh_project_aggregates().is_empty());
}

/// tray-only-browser-front-door FR-021.
#[test]
fn the_tray_counts_the_tasks_that_the_navigation_counts() {
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let mut runtime = aggregate_test_runtime(temp.path());
    let b = runtime.project_context("b").unwrap().project_key;
    insert_test_pane_runtime(&mut runtime, "b::agent");
    runtime.runtimes.get_mut("b::agent").unwrap().status = WindowProcessStatus::Running;
    let tray = |runtime: &mut AppRuntime| {
        runtime.side_list_change();
        let tray = runtime.tray_snapshot_after_aggregate_refresh();
        let entry = tray.projects.iter().find(|entry| entry.project_key == b);
        let entry = entry.unwrap();
        (entry.running_count, entry.error_count, tray.has_error())
    };
    assert_eq!(tray(&mut runtime), (1, 0, false));
    runtime.runtimes.remove("b::agent");
    runtime
        .window_pty_statuses
        .insert("b::agent".into(), WindowProcessStatus::Error);
    assert_eq!(tray(&mut runtime), (0, 1, true));
    let rest = runtime.agent_rests.get_mut("b::agent").unwrap();
    rest.since_ms = rest.since_ms.map(|at| at - 3 * 24 * 60 * 60 * 1000);
    assert_eq!(
        tray(&mut runtime),
        (0, 0, false),
        "it failed days ago, and nothing goes on with it"
    );
}

#[test]
fn project_aggregate_status_reader_respects_registered_addresses_and_first_duplicate() {
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let mut runtime = aggregate_test_runtime(temp.path());
    let context = runtime.project_context("a").unwrap();
    let id = "a::agent";
    runtime.window_pty_statuses.remove(id);
    runtime.window_hook_states.remove(id);
    let tab = runtime.tab_mut("a").unwrap();
    let mut stored = tab.workspace.persisted().clone();
    stored.windows.insert(
        0,
        sample_window("agent", WindowPreset::Shell, WindowProcessStatus::Error),
    );
    tab.workspace = gwt::WindowRegistry::from_persisted(stored);

    let statuses = runtime.project_agent_statuses(&context);
    assert_eq!(statuses.get(id), Some(&WindowProcessStatus::Error));
    let address = runtime.window_lookup.get_mut(id).unwrap();
    address.tab_id = "b".into();
    address.raw_id = "agent".into();
    let redirected = runtime.window_status(id).unwrap();
    assert_ne!(redirected, WindowProcessStatus::Error);
    assert_eq!(
        runtime.project_agent_statuses(&context).get(id),
        Some(&redirected)
    );
    runtime.window_lookup.remove(id);
    assert!(!runtime.project_agent_statuses(&context).contains_key(id));
}

#[test]
fn project_aggregate_is_the_single_definition_of_run_block_idle_error() {
    let statuses: std::collections::HashMap<String, WindowProcessStatus> = [
        WindowProcessStatus::Running,
        WindowProcessStatus::Starting,
        WindowProcessStatus::Waiting,
        WindowProcessStatus::Stopped,
        WindowProcessStatus::Interrupted,
        WindowProcessStatus::Error,
        WindowProcessStatus::Idle,
    ]
    .into_iter()
    .enumerate()
    .map(|(index, status)| (format!("agent-{index}"), status))
    .collect();
    let aggregate = AppRuntime::aggregate_counts(&statuses);
    assert_eq!(
        (
            aggregate.running_count,
            aggregate.block_count,
            aggregate.waiting_count,
            aggregate.idle_count,
            aggregate.error_count
        ),
        (2, 4, 1, 1, 1),
        "RUN counts launching agents, BLOCK includes stopped and errored agents, IDLE is waiting for work"
    );
}

#[test]
fn project_aggregate_ack_requires_current_visible_focused_project_revision() {
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let mut runtime = aggregate_test_runtime(temp.path());
    let context = runtime.project_context("a").unwrap();
    let initial = aggregate_payload(&runtime.refresh_project_aggregates(), &context.project_key);
    runtime
        .window_pty_statuses
        .insert("a::agent".into(), WindowProcessStatus::Waiting);
    runtime
        .window_hook_states
        .insert("a::agent".into(), WindowProcessStatus::Waiting);
    let current = aggregate_payload(&runtime.refresh_project_aggregates(), &context.project_key);
    for (revision, visible, focused, scope) in [
        (
            initial.revision,
            true,
            true,
            ClientScope::Project(context.project_key.clone()),
        ),
        (
            current.revision + 1,
            true,
            true,
            ClientScope::Project(context.project_key.clone()),
        ),
        (
            current.revision,
            true,
            true,
            ClientScope::Project(runtime.project_context("b").unwrap().project_key),
        ),
        (
            current.revision,
            false,
            true,
            ClientScope::Project(context.project_key.clone()),
        ),
        (
            current.revision,
            true,
            false,
            ClientScope::Project(context.project_key.clone()),
        ),
        (current.revision, true, true, ClientScope::Hub),
    ] {
        let events = runtime.handle_frontend_event_in_scope(
            "client".into(),
            FrontendEvent::ProjectAggregateAck {
                revision,
                visible,
                focused,
            },
            &scope,
        );
        assert!(events.iter().all(|event| !matches!(&event.event, BackendEvent::ProjectAgentAggregate { aggregate } if !aggregate.unread)));
    }
    let events = runtime.handle_frontend_event_in_scope(
        "client".into(),
        FrontendEvent::ProjectAggregateAck {
            revision: current.revision,
            visible: true,
            focused: true,
        },
        &ClientScope::Project(context.project_key.clone()),
    );
    let cleared = aggregate_payload(&events, &context.project_key);
    assert!(!cleared.unread);
    assert!(cleared.revision > current.revision);
}

#[test]
fn project_aggregate_reopen_discards_unread_and_fences_old_ack() {
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let mut runtime = aggregate_test_runtime(temp.path());
    let context = runtime.project_context("a").unwrap();
    runtime.refresh_project_aggregates();
    runtime
        .window_pty_statuses
        .insert("a::agent".into(), WindowProcessStatus::Stopped);
    let old = aggregate_payload(&runtime.refresh_project_aggregates(), &context.project_key);
    runtime
        .project_tab_incarnations
        .get_mut("a")
        .unwrap()
        .generation += 1;
    runtime.refresh_project_state("a");
    let reopened = aggregate_payload(&runtime.refresh_project_aggregates(), &context.project_key);
    assert!(
        !reopened.unread,
        "restored stopped panes are a baseline, not new attention"
    );
    assert!(reopened.revision > old.revision);
    runtime
        .window_pty_statuses
        .insert("a::agent".into(), WindowProcessStatus::Error);
    let current = aggregate_payload(&runtime.refresh_project_aggregates(), &context.project_key);
    assert!(current.unread);
    let events = runtime.handle_frontend_event_in_scope(
        "client".into(),
        FrontendEvent::ProjectAggregateAck {
            revision: old.revision,
            visible: true,
            focused: true,
        },
        &ClientScope::Project(context.project_key),
    );
    assert!(events.is_empty());
}

#[test]
fn project_notification_routes_one_client_and_updates_unread() {
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let mut runtime = aggregate_test_runtime(temp.path());
    let context = runtime.project_context("a").unwrap();
    let other = runtime.project_context("b").unwrap();
    let clients = crate::ClientHub::default();
    for (id, key) in [
        ("first", &context.project_key),
        ("latest", &context.project_key),
        ("foreign", &other.project_key),
    ] {
        clients.register_scoped(id.into(), ClientScope::Project(key.clone()));
        let attention = serde_json::from_value(serde_json::json!({
            "kind": "project_client_attention", "visible": false, "focused": false,
            "notification_permission": "granted"
        }))
        .unwrap();
        runtime.handle_frontend_event_in_scope(
            id.into(),
            attention,
            &ClientScope::Project(key.clone()),
        );
    }
    runtime.refresh_project_aggregates();
    let started = Instant::now() - Duration::from_secs(300);
    runtime.observe_notification_transition_at("a::agent", WindowProcessStatus::Running, started);
    runtime.apply_owner_status_projection("a::agent", WindowProcessStatus::Stopped, None);
    let (events, native) = runtime.collect_project_notifications(&clients);
    assert!(native.is_empty());
    let recipients: Vec<_> = events
        .iter()
        .filter_map(|event| match (&event.target, &event.event) {
            (DispatchTarget::Client(id), BackendEvent::ProjectNotification { .. }) => {
                Some(id.as_str())
            }
            _ => None,
        })
        .collect();
    assert_eq!(recipients, ["latest"]);
    assert!(aggregate_payload(&events, &context.project_key).unread);
    assert!(runtime.collect_project_notifications(&clients).0.is_empty());
}

#[test]
fn project_notification_monitor_replay_is_suppressed_and_close_revokes_native() {
    use std::sync::atomic::Ordering;
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let mut runtime = aggregate_test_runtime(temp.path());
    let context = runtime.project_context("a").unwrap();
    let clients = crate::ClientHub::default();
    // Establish the baseline that frontend_ready sends before attention reports.
    runtime.refresh_project_aggregates();
    let attention = serde_json::from_value(serde_json::json!({
        "kind": "project_client_attention", "visible": false, "focused": false,
        "notification_permission": "granted"
    }))
    .unwrap();
    runtime.handle_frontend_event_in_scope(
        "gone".into(),
        attention,
        &ClientScope::Project(context.project_key.clone()),
    );
    let event = OutboundEvent::project(
        context.project_key.clone(),
        BackendEvent::SchedulerToast {
            host_notice: false,
            notification_transition: Some(
                gwt::scheduler::MonitorNotificationTransition::NeedsHuman,
            ),
            notification_transition_id: Some("source-transition".into()),
            level: "error".into(),
            message: "private/path/error".into(),
            issue_number: Some(3287),
        },
    );
    runtime.observe_notification_toasts(std::slice::from_ref(&event));
    let (events, native) = runtime.collect_project_notifications(&clients);
    assert!(aggregate_payload(&events, &context.project_key).unread);
    assert_eq!(native.len(), 1);
    assert!(!native[0].intent.body.contains("private/path"));
    runtime.observe_notification_toasts(&[event]);
    assert!(runtime.collect_project_notifications(&clients).1.is_empty());
    runtime.project_tab_incarnations.remove("a");
    runtime.collect_project_notifications(&clients);
    assert!(!native[0].validity.load(Ordering::Acquire));
}

#[test]
fn project_notification_silent_process_install_does_not_infer_agent_running() {
    let temp = tempdir().unwrap();
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let mut runtime = aggregate_test_runtime(temp.path());
    let id = "a::agent";
    let context = runtime.project_context("a").unwrap();
    let owner = owner_fixture_block_on(production_owner_fixture(&context.project_root));
    let receipt = owner_fixture_block_on(owner.command(owner_fixture_agent_command(
        &owner,
        &context.project_root,
        "silent-agent",
        "silent-agent-launch",
    )))
    .expect("actual silent Agent launch");
    let snapshot: super::RemoteRuntimeSnapshot = serde_json::from_value(
        owner_fixture_block_on(owner.command(
            gwt::project_runtime::events::OwnerCommand::Snapshot {
                id: owner.pane_id("silent-agent"),
                incarnation: receipt["incarnation"].as_u64().unwrap(),
            },
        ))
        .expect("actual silent owner snapshot"),
    )
    .unwrap();
    assert_eq!(
        snapshot.status,
        WindowProcessStatus::Starting,
        "physical liveness without a provider hook must remain Starting at the owner"
    );
    let session = gwt_agent::Session::load(
        &gwt_core::paths::gwt_sessions_dir()
            .join(format!("{}.toml", snapshot.session_id.as_deref().unwrap())),
    )
    .unwrap();
    runtime.install_remote_owner_projection(&context, id, owner.client(), snapshot, Some(session));
    assert_eq!(
        runtime.window_status(id),
        Some(WindowProcessStatus::Starting)
    );
    runtime.observe_notification_transition_at(
        id,
        WindowProcessStatus::Stopped,
        Instant::now() + Duration::from_secs(300),
    );
    let intents = runtime.notification_coordinator.drain_intents();
    runtime.window_lookup.remove(id);
    assert_eq!(
        runtime.project_agent_statuses(&context).get(id),
        Some(&WindowProcessStatus::Starting),
        "a live runtime remains authoritative while its window address is absent"
    );
    owner_fixture_block_on(owner.shutdown());
    assert!(intents.is_empty(), "PTY liveness is not Agent Running");
}

#[test]
fn owner_output_interleaving_preserves_contiguous_pane_deltas() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut runtime = aggregate_test_runtime(temp.path());
    let context = runtime.project_context("a").unwrap();
    let identity = gwt::daemon_subscriber::ProjectOwnerIdentity {
        pid: 42,
        host_started_at: 100,
        host_instance_id: "interleaved-owner".into(),
    };
    let state = runtime.project_state_mut(&context).unwrap();
    state.project_owner_connection_id = 1;
    state.project_owner_identity = Some(identity.clone());
    let mut endpoint = gwt_core::daemon::DaemonEndpoint::new(
        gwt_core::daemon::RuntimeScope::new(
            context.project_key.as_str(),
            "fixture",
            context.project_root.clone(),
            gwt_core::daemon::RuntimeTarget::Host,
        )
        .unwrap(),
        identity.pid,
        "fixture".into(),
        "private-fixture".into(),
        "fixture".into(),
    );
    endpoint.project_transport_url = Some("http://127.0.0.1:1".into());
    for (alias, owner_id) in [("a::agent", "owner-a"), ("a::shell", "owner-b")] {
        runtime.runtimes.insert(
            alias.into(),
            WindowRuntime::remote(
                owner_id.into(),
                7,
                100,
                gwt::project_runtime::client::ProjectRuntimeClient::new(&endpoint).unwrap(),
                identity.clone(),
            ),
        );
    }
    let mut events = Vec::new();
    // Global stream positions interleave; each pane's own predecessor remains exact.
    for (id, seq, previous_seq) in [("owner-a", 1, 0), ("owner-b", 2, 0), ("owner-a", 3, 1)] {
        let output = serde_json::from_value(serde_json::json!({
            "type": "output", "id": id, "incarnation": 7,
            "seq": seq, "previous_seq": previous_seq, "screen_seq": seq,
            "data": [b'x'], "screen": "x", "screen_ansi": [b'x'],
        }))
        .unwrap();
        events.extend(runtime.handle_project_owner_event(&context, 1, &identity, output));
    }
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event.event, BackendEvent::TerminalOutput { .. }))
            .count(),
        3,
        "another pane's output must not replace a continuous delta with a snapshot"
    );
    assert!(!events
        .iter()
        .any(|event| matches!(event.event, BackendEvent::TerminalSnapshot { .. })));
}

#[test]
fn project_owner_health_is_project_scoped_and_rejects_stale_context() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut runtime = aggregate_test_runtime(temp.path());
    let a = runtime.project_context("a").unwrap();
    let b = runtime.project_context("b").unwrap();
    let health = gwt::protocol::ProjectOwnerHealthView {
        record_repair: None,
        recovery_id: None,
        project_key: a.project_key.to_string(),
        state: gwt::protocol::ProjectOwnerHealthState::Degraded,
        detail: Some("Project connection lost".into()),
    };
    let events = runtime.handle_project_owner_health(&a, 1, None, health.clone());
    assert!(events.iter().any(
        |event| matches!(&event.target, DispatchTarget::Project(key) if key == &a.project_key)
    ));
    assert!(!events.iter().any(
        |event| matches!(&event.target, DispatchTarget::Project(key) if key == &b.project_key)
    ));
    let catalog = runtime.hub_state_view();
    let a_health = &catalog
        .projects
        .iter()
        .find(|p| p.project_key == a.project_key.as_str())
        .unwrap()
        .owner_health;
    assert_eq!(a_health.as_ref(), Some(&health));
    assert!(catalog
        .projects
        .iter()
        .find(|p| p.project_key == b.project_key.as_str())
        .unwrap()
        .owner_health
        .is_none());
    let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
    assert!(runtime
        .scheduler_window_snapshot_for_tab("b", &now)
        .is_some());
    assert!(
        runtime
            .scheduler_window_snapshot_for_tab("a", &now)
            .is_none(),
        "a native-managed project's GUI must not publish a second physical canvas, even when degraded"
    );
    let mut stale_health = health.clone();
    stale_health.detail = Some("Stale connection failure".into());
    assert!(runtime
        .handle_project_owner_health(&a, 0, None, stale_health)
        .is_empty());
    assert_eq!(
        runtime
            .project_state(&a)
            .unwrap()
            .project_owner_health
            .as_ref(),
        Some(&health)
    );
    // Owner events are a remote read model; no physical pane is created in the GUI.
    let identity = gwt::daemon_subscriber::ProjectOwnerIdentity {
        pid: 42,
        host_started_at: 100,
        host_instance_id: "owner-a".into(),
    };
    // Seed an already-authenticated subscriber projection; no background network worker
    // or physical pane belongs to this read-model regression.
    let accepted = runtime.project_state_mut(&a).unwrap();
    accepted.project_owner_connection_id = 2;
    accepted.project_owner_identity = Some(identity.clone());
    let mut endpoint = gwt_core::daemon::DaemonEndpoint::new(
        gwt_core::daemon::RuntimeScope::new(
            a.project_key.as_str(),
            "fixture",
            a.project_root.clone(),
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
        "a::agent".into(),
        WindowRuntime::remote(
            "owner-pane-a".into(),
            7,
            100,
            gwt::project_runtime::client::ProjectRuntimeClient::new(&endpoint).unwrap(),
            identity.clone(),
        ),
    );
    // The next event is a contiguous delta after this accepted read-model position.
    runtime.runtimes.get_mut("a::agent").unwrap().output_seq = 4;
    let output = |incarnation| gwt::project_runtime::events::OwnerEvent::Output {
        id: "owner-pane-a".into(),
        incarnation,
        data: b"owner bytes".to_vec(),
        seq: 5,
        previous_seq: Some(4),
        screen: "owner screen".into(),
        screen_ansi: b"owner ANSI".to_vec(),
        screen_seq: 5,
    };
    assert!(
        runtime
            .handle_project_owner_event(&a, 1, &identity, output(7))
            .is_empty(),
        "old connection"
    );
    let mut replaced_identity = identity.clone();
    replaced_identity.host_instance_id = "replacement".into();
    assert!(
        runtime
            .handle_project_owner_event(&a, 2, &replaced_identity, output(7))
            .is_empty(),
        "old owner"
    );
    assert!(
        runtime
            .handle_project_owner_event(&b, 2, &identity, output(7))
            .is_empty(),
        "other project"
    );
    assert!(
        runtime
            .handle_project_owner_event(&a, 2, &identity, output(6))
            .is_empty(),
        "old pane incarnation"
    );
    let events = runtime.handle_project_owner_event(&a, 2, &identity, output(7));
    assert!(events.iter().any(
        |event| matches!(&event.event, BackendEvent::TerminalOutput { .. })
            && event.terminal_stream_seq == Some(5)
    ));
    assert_eq!(runtime.runtimes["a::agent"].screen, "owner screen");
    assert_eq!(runtime.runtimes["a::agent"].screen_ansi, b"owner ANSI");
    assert!(
        runtime
            .handle_project_owner_event(&a, 2, &identity, output(7))
            .is_empty(),
        "duplicate sequence"
    );
    let deadline = runtime
        .next_runtime_output_deadline()
        .expect("existing preview batch");
    // Issue #8121: no screen draws the tail, so it doesn't follow each output.
    assert!(deadline > std::time::Instant::now() + std::time::Duration::from_secs(1));
    let timing = capture_tracing_events(|| {
        assert!(runtime.flush_runtime_output_batches(deadline).iter().any(|event| matches!(&event.event, BackendEvent::TerminalPreview { text, .. } if text == "owner screen")));
    });
    assert!(
        timing.iter().any(|event| {
            event.target == "gwt.frontend.timing"
                && event.fields.get("marker").map(String::as_str)
                    == Some("issue_5379_runtime_output_batch")
                && event.fields.contains_key("elapsed_ms")
        }),
        "authoritative owner batches must remain independently measurable"
    );
    let status = gwt::project_runtime::events::OwnerEvent::Status {
        id: "owner-pane-a".into(),
        incarnation: 7,
        raw_status: WindowProcessStatus::Stopped,
        status: WindowProcessStatus::Stopped,
        detail: Some("owner exit".into()),
        exit_confirmed: true,
        exit_code: Some(0),
        hook_status: None,
        stopped_by: None,
    };
    assert!(!runtime
        .handle_project_owner_event(&a, 2, &identity, status)
        .is_empty());
    assert!(runtime.runtimes["a::agent"].exit_confirmed);
    assert_eq!(
        runtime.runtimes["a::agent"].status,
        WindowProcessStatus::Stopped
    );
    assert_eq!(runtime.runtimes["a::agent"].exit_code, Some(0));
    let snapshot = super::RemoteRuntimeSnapshot {
        has_unsent_user_input: false,
        grid: None,
        input_observation: None,
        id: "owner-pane-a".into(),
        incarnation: 7,
        screen: "new snapshot".into(),
        screen_ansi: b"new ANSI".to_vec(),
        screen_seq: 6,
        child_pid: Some(43),
        started_at_ms: 100,
        raw_status: WindowProcessStatus::Running,
        status: WindowProcessStatus::Running,
        detail: None,
        exit_confirmed: false,
        exit_code: None,
        session_id: None,
        pm_registration: None,
        agent_id: None,
        agent_name: None,
        display_name: None,
        purpose_title: None,
        branch: None,
        worktree_path: None,
        closing: false,
        runtime_target: None,
    };
    let repaired = runtime.handle_project_owner_snapshot(super::RemoteOwnerSnapshotCompletion {
        context: a.clone(),
        connection_id: 2,
        identity: identity.clone(),
        id: "a::agent".into(),
        incarnation: 7,
        status_revision: 0,
        client_id: None,
        result: Ok(snapshot),
    });
    assert!(repaired.iter().any(|event| matches!(
        &event.event,
        BackendEvent::TerminalSnapshot { .. }
    ) && event.terminal_stream_seq == Some(6)));
    assert_eq!(runtime.runtimes["a::agent"].screen, "new snapshot");
    assert_eq!(
        runtime.runtimes["a::agent"].status,
        WindowProcessStatus::Stopped,
        "an older snapshot request cannot regress newer status evidence"
    );
    assert!(runtime.runtimes["a::agent"].exit_confirmed);

    runtime.blocking_tasks = BlockingTaskSpawner::queued().0;
    let gap = runtime.handle_project_owner_event(
        &a,
        2,
        &identity,
        gwt::project_runtime::events::OwnerEvent::Output {
            id: "owner-pane-a".into(),
            incarnation: 7,
            seq: 8,
            previous_seq: Some(7),
            data: b"delta after a dropped chunk".to_vec(),
            screen: "full repaired screen".into(),
            screen_ansi: b"full repaired ANSI".to_vec(),
            screen_seq: 8,
        },
    );
    assert!(
        !gap.iter()
            .any(|event| matches!(event.event, BackendEvent::TerminalSnapshot { .. })),
        "a visible-only frame cannot replace the terminal's retained history"
    );
    let BlockingTaskSpawner::Queued(tasks) = &runtime.blocking_tasks else {
        unreachable!()
    };
    assert_eq!(
        tasks.lock().unwrap().len(),
        1,
        "request the owner's semantic snapshot"
    );
    assert!(
        !gap.iter()
            .any(|event| matches!(event.event, BackendEvent::TerminalOutput { .. })),
        "a stream gap cannot forward the surviving delta as a contiguous raw chunk"
    );

    // The reader may parse its final bytes before retirement rejects its
    // queued Output event. The successful close ACK must retain that screen.
    let closed = |incarnation, error: Option<&str>, screen_seq| {
        serde_json::from_value(serde_json::json!({
            "type": "closed", "id": "owner-pane-a", "incarnation": incarnation,
            "error": error,
            "final_screen": {
                "screen": "final diagnostic screen", "screen_ansi": b"final ANSI",
                "screen_seq": screen_seq,
            },
        }))
        .unwrap()
    };
    assert!(runtime
        .handle_project_owner_event(&a, 1, &identity, closed(7, None, 9))
        .is_empty());
    assert!(runtime
        .handle_project_owner_event(&a, 2, &replaced_identity, closed(7, None, 9))
        .is_empty());
    assert!(runtime
        .handle_project_owner_event(&b, 2, &identity, closed(7, None, 9))
        .is_empty());
    assert!(runtime
        .handle_project_owner_event(&a, 2, &identity, closed(6, None, 9))
        .is_empty());
    runtime.handle_project_owner_event(&a, 2, &identity, closed(7, Some("close failed"), 9));
    assert_eq!(runtime.runtimes["a::agent"].screen, "full repaired screen");
    let finalized = runtime.handle_project_owner_event(&a, 2, &identity, closed(7, None, 9));
    assert_eq!(
        runtime.runtimes["a::agent"].screen,
        "final diagnostic screen"
    );
    assert_eq!(runtime.runtimes["a::agent"].screen_seq, 9);
    assert_eq!(runtime.runtimes["a::agent"].output_seq, 9);
    assert!(finalized.iter().any(|event| matches!(&event.event,
        BackendEvent::TerminalSnapshot { data_base64, .. }
        if base64::engine::general_purpose::STANDARD.decode(data_base64).unwrap() == b"final ANSI")
        && event.terminal_stream_seq == Some(9)));
    let restored = runtime.request_owner_snapshot("a::agent", Some("reconnected-client".into()));
    assert!(
        restored.iter().any(|event| matches!(&event.event,
        BackendEvent::TerminalSnapshot { data_base64, .. }
        if base64::engine::general_purpose::STANDARD.decode(data_base64).unwrap() == b"final ANSI")
            && event.terminal_stream_seq == Some(9)
            && event.target == DispatchTarget::Client("reconnected-client".into())),
        "closed diagnostic panes restore the final semantic snapshot without a live owner"
    );
    assert!(runtime
        .handle_project_owner_event(&a, 2, &identity, output(7))
        .is_empty());
    runtime.handle_project_owner_event(&a, 2, &identity, closed(7, None, 7));
    assert_eq!(runtime.runtimes["a::agent"].screen_seq, 9);

    let legacy = serde_json::from_value(serde_json::json!({
        "type": "output", "id": "owner-pane-a", "incarnation": 7,
        "seq": 10, "screen_seq": 10, "data": b"legacy delta",
        "screen": "legacy screen", "screen_ansi": b"legacy ANSI",
    }))
    .unwrap();
    let legacy = runtime.handle_project_owner_event(&a, 2, &identity, legacy);
    assert!(!legacy
        .iter()
        .any(|event| matches!(event.event, BackendEvent::TerminalSnapshot { .. })));
    assert!(
        !legacy
            .iter()
            .any(|event| matches!(event.event, BackendEvent::TerminalOutput { .. })),
        "an older sender without a predecessor witness requires snapshot repair"
    );

    assert!(
        runtime
            .handle_project_owner_event(
                &a,
                2,
                &identity,
                gwt::project_runtime::events::OwnerEvent::WindowRemoved {
                    id: "owner-pane-a".into(),
                    incarnation: 6,
                    session_id: None,
                }
            )
            .is_empty(),
        "stale removal cannot close the current alias"
    );
    assert!(runtime.runtimes.contains_key("a::agent"));
    let removed = runtime.handle_project_owner_event(
        &a,
        2,
        &identity,
        gwt::project_runtime::events::OwnerEvent::WindowRemoved {
            id: "owner-pane-a".into(),
            incarnation: 7,
            session_id: None,
        },
    );
    assert!(!runtime.runtimes.contains_key("a::agent"));
    assert!(!runtime.window_lookup.contains_key("a::agent"));
    assert!(removed
        .iter()
        .any(|event| matches!(event.event, BackendEvent::WorkspaceState { .. })));
    assert!(removed
        .iter()
        .any(|event| matches!(event.event, BackendEvent::ActiveWorkProjectionPatch { .. })));

    runtime
        .project_tab_incarnations
        .get_mut("a")
        .unwrap()
        .generation += 1;
    runtime.refresh_project_state("a");
    assert!(runtime
        .handle_project_owner_health(&a, 2, None, health)
        .is_empty());
    assert!(
        runtime
            .handle_project_owner_event(&a, 2, &identity, output(7))
            .is_empty(),
        "closed ProjectContext generation"
    );
}

#[test]
fn wedged_owner_restart_requires_current_project_observation_and_confirmation() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut runtime = aggregate_test_runtime(temp.path());
    let a = runtime.project_context("a").unwrap();
    let b = runtime.project_context("b").unwrap();
    let (spawner, queued) = super::BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    runtime.handle_project_owner_health(
        &a,
        1,
        None,
        gwt::protocol::ProjectOwnerHealthView {
            record_repair: None,
            recovery_id: Some("current".into()),
            project_key: a.project_key.to_string(),
            state: gwt::protocol::ProjectOwnerHealthState::Wedged,
            detail: None,
        },
    );
    for (context, confirmed, recovery_id) in [
        (&a, false, "current"),
        (&a, true, "old"),
        (&b, true, "current"),
    ] {
        let events = runtime.handle_frontend_event_for_project(
            context,
            "client".into(),
            FrontendEvent::RestartWedgedOwner {
                confirmed,
                recovery_id: recovery_id.into(),
            },
        );
        assert!(!events.is_empty(), "refusal is visible");
        assert!(
            queued.lock().unwrap().is_empty(),
            "no process worker may start"
        );
    }
    let events = runtime.handle_frontend_event_for_project(
        &a,
        "client".into(),
        FrontendEvent::RestartWedgedOwner {
            confirmed: true,
            recovery_id: "current".into(),
        },
    );
    assert!(events.is_empty());
    assert_eq!(
        queued.lock().unwrap().len(),
        1,
        "only the exact confirmed project starts recovery"
    );
}

/// The person chose the other folder: the project goes on there, the page says
/// that the record is right, and the folder it leaves is not touched.
#[test]
fn a_repaired_record_takes_the_project_to_the_chosen_folder() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (old, new) = (temp.path().join("old"), temp.path().join("new"));
    for place in [&old, &new] {
        fs::create_dir_all(place.join(".git")).unwrap();
        fs::write(place.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(
            place.join(".git/config"),
            "[remote \"origin\"]\n    url = https://github.com/example/two.git\n",
        )
        .unwrap();
        fs::write(place.join("unsaved"), "not committed").unwrap();
    }
    let tab = sample_project_tab_with_window_at(
        "a",
        "agent",
        old.clone(),
        WindowPreset::Agent,
        WindowProcessStatus::Exited,
    );
    let mut runtime = sample_runtime(temp.path(), vec![tab], Some("a"));
    let (spawner, _queued) = super::BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let context = runtime.project_context("a").unwrap();
    let refused = gwt::protocol::ProjectOwnerHealthView {
        record_repair: Some(gwt::agent_registry::RecordRepairView {
            id: "offer".into(),
            folders: None,
            recorded: None,
            changed_at: None,
        }),
        recovery_id: None,
        project_key: context.project_key.to_string(),
        state: gwt::protocol::ProjectOwnerHealthState::Degraded,
        detail: None,
    };
    runtime.handle_project_owner_health(&context, 1, None, refused);

    let events = runtime.handle_project_record_repaired(&context, Some(new.clone()));

    let new = dunce::canonicalize(&new).unwrap();
    assert_eq!(runtime.tab("a").unwrap().project_root, new);
    let current = runtime.project_context("a").unwrap();
    assert_eq!(current.project_key, context.project_key);
    assert_eq!(runtime.recent_projects[0].path, new);
    let healths: Vec<_> = events
        .iter()
        .filter_map(|event| match &event.event {
            BackendEvent::ProjectOwnerHealth { health } => Some(health),
            _ => None,
        })
        .collect();
    assert!(
        matches!(healths[..], [health] if health.record_repair.is_none()),
        "the notice goes: {healths:?}"
    );
    assert_eq!(
        fs::read_to_string(old.join("unsaved")).unwrap(),
        "not committed"
    );

    // Already in the chosen folder, nothing about the project changes.
    runtime.handle_project_record_repaired(&current, Some(new));
    assert_eq!(runtime.project_context("a").unwrap(), current);
}

/// Issue #5016 AC-016: a repair snapshot is captured before the output that
/// streams while it is in flight. Dropping that output forced a follow-up
/// full-scrollback snapshot per round trip for as long as the pane kept
/// writing (about one per second under host load).
fn remote_repair_fixture(
    root: &Path,
) -> (
    AppRuntime,
    ProjectContext,
    gwt::daemon_subscriber::ProjectOwnerIdentity,
) {
    let mut runtime = aggregate_test_runtime(root);
    let a = runtime.project_context("a").unwrap();
    let identity = gwt::daemon_subscriber::ProjectOwnerIdentity {
        pid: 42,
        host_started_at: 100,
        host_instance_id: "owner-a".into(),
    };
    let accepted = runtime.project_state_mut(&a).unwrap();
    accepted.project_owner_connection_id = 2;
    accepted.project_owner_identity = Some(identity.clone());
    let mut endpoint = gwt_core::daemon::DaemonEndpoint::new(
        gwt_core::daemon::RuntimeScope::new(
            a.project_key.as_str(),
            "fixture",
            a.project_root.clone(),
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
        "a::agent".into(),
        WindowRuntime::remote(
            "owner-pane-a".into(),
            7,
            100,
            gwt::project_runtime::client::ProjectRuntimeClient::new(&endpoint).unwrap(),
            identity.clone(),
        ),
    );
    runtime.runtimes.get_mut("a::agent").unwrap().output_seq = 4;
    runtime.blocking_tasks = BlockingTaskSpawner::queued().0;
    (runtime, a, identity)
}

fn repair_output(
    seq: u64,
    previous_seq: u64,
    data: &[u8],
) -> gwt::project_runtime::events::OwnerEvent {
    gwt::project_runtime::events::OwnerEvent::Output {
        id: "owner-pane-a".into(),
        incarnation: 7,
        data: data.to_vec(),
        seq,
        previous_seq: Some(previous_seq),
        screen: format!("screen {seq}"),
        screen_ansi: format!("ansi {seq}").into_bytes(),
        screen_seq: seq,
    }
}

fn repair_snapshot(
    context: &ProjectContext,
    identity: &gwt::daemon_subscriber::ProjectOwnerIdentity,
    screen_seq: u64,
) -> super::RemoteOwnerSnapshotCompletion {
    super::RemoteOwnerSnapshotCompletion {
        context: context.clone(),
        connection_id: 2,
        identity: identity.clone(),
        id: "a::agent".into(),
        incarnation: 7,
        status_revision: 0,
        client_id: None,
        result: Ok(super::RemoteRuntimeSnapshot {
            has_unsent_user_input: false,
            grid: None,
            input_observation: None,
            id: "owner-pane-a".into(),
            incarnation: 7,
            screen: format!("snapshot {screen_seq}"),
            screen_ansi: format!("snapshot ansi {screen_seq}").into_bytes(),
            screen_seq,
            child_pid: Some(43),
            started_at_ms: 100,
            raw_status: WindowProcessStatus::Running,
            status: WindowProcessStatus::Running,
            detail: None,
            exit_confirmed: false,
            exit_code: None,
            session_id: None,
            pm_registration: None,
            agent_id: None,
            agent_name: None,
            display_name: None,
            purpose_title: None,
            branch: None,
            worktree_path: None,
            closing: false,
            runtime_target: None,
        }),
    }
}

fn queued_snapshot_requests(runtime: &AppRuntime) -> usize {
    let BlockingTaskSpawner::Queued(tasks) = &runtime.blocking_tasks else {
        unreachable!()
    };
    tasks.lock().unwrap().len()
}

fn forwarded_outputs(events: &[OutboundEvent]) -> Vec<(u64, Vec<u8>)> {
    events
        .iter()
        .filter_map(|event| match &event.event {
            BackendEvent::TerminalOutput { data_base64, .. } => Some((
                event.terminal_stream_seq.unwrap(),
                base64::engine::general_purpose::STANDARD
                    .decode(data_base64)
                    .unwrap(),
            )),
            _ => None,
        })
        .collect()
}

#[test]
fn repair_snapshot_forwards_output_held_while_it_was_in_flight() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, a, identity) = remote_repair_fixture(temp.path());
    // Output 5 was lost, so 6 starts a repair.
    let gap = runtime.handle_project_owner_event(&a, 2, &identity, repair_output(6, 5, b"six"));
    assert!(forwarded_outputs(&gap).is_empty());
    assert_eq!(queued_snapshot_requests(&runtime), 1);
    // The pane keeps writing while the snapshot (captured at 6) is in flight.
    for (seq, data) in [(7, &b"seven"[..]), (8, &b"eight"[..])] {
        let held =
            runtime.handle_project_owner_event(&a, 2, &identity, repair_output(seq, seq - 1, data));
        assert!(
            forwarded_outputs(&held).is_empty(),
            "output stays behind the pending snapshot"
        );
    }
    assert_eq!(
        queued_snapshot_requests(&runtime),
        1,
        "one shared repair request"
    );
    let repaired = runtime.handle_project_owner_snapshot(repair_snapshot(&a, &identity, 6));
    let snapshot_at = repaired
        .iter()
        .position(|event| matches!(event.event, BackendEvent::TerminalSnapshot { .. }))
        .expect("the snapshot is delivered");
    assert_eq!(repaired[snapshot_at].terminal_stream_seq, Some(6));
    let output_at = repaired
        .iter()
        .position(|event| matches!(event.event, BackendEvent::TerminalOutput { .. }))
        .expect("held output follows the snapshot");
    assert!(
        snapshot_at < output_at,
        "held output never overtakes the snapshot"
    );
    let forwarded: Vec<u8> = forwarded_outputs(&repaired)
        .into_iter()
        .flat_map(|(_, data)| data)
        .collect();
    assert_eq!(forwarded, b"seveneight");
    assert_eq!(
        queued_snapshot_requests(&runtime),
        1,
        "contiguous held output converges without a follow-up snapshot"
    );
    assert_eq!(runtime.runtimes["a::agent"].output_seq, 8);
    assert!(runtime.runtimes["a::agent"].pending_snapshot.is_none());
    let next = runtime.handle_project_owner_event(&a, 2, &identity, repair_output(9, 8, b"nine"));
    assert_eq!(forwarded_outputs(&next), vec![(9, b"nine".to_vec())]);
}

#[test]
fn repair_snapshot_still_follows_up_when_held_output_cannot_continue_it() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    // A held chain with its own gap cannot continue the snapshot.
    let (mut runtime, a, identity) = remote_repair_fixture(temp.path());
    runtime.handle_project_owner_event(&a, 2, &identity, repair_output(6, 5, b"six"));
    runtime.handle_project_owner_event(&a, 2, &identity, repair_output(8, 7, b"eight"));
    let repaired = runtime.handle_project_owner_snapshot(repair_snapshot(&a, &identity, 6));
    assert!(repaired
        .iter()
        .any(|event| matches!(event.event, BackendEvent::TerminalSnapshot { .. })));
    assert!(forwarded_outputs(&repaired).is_empty());
    assert_eq!(
        queued_snapshot_requests(&runtime),
        2,
        "a broken chain repairs again"
    );

    // Held output beyond one PTY batch is not retained; the repair follows up.
    let (mut runtime, a, identity) = remote_repair_fixture(temp.path());
    runtime.handle_project_owner_event(&a, 2, &identity, repair_output(6, 5, b"six"));
    let large = vec![b'x'; gwt::pane_runtime::OUTPUT_BATCH_MAX_BYTES];
    runtime.handle_project_owner_event(&a, 2, &identity, repair_output(7, 6, &large));
    runtime.handle_project_owner_event(&a, 2, &identity, repair_output(8, 7, b"eight"));
    let repaired = runtime.handle_project_owner_snapshot(repair_snapshot(&a, &identity, 6));
    assert!(forwarded_outputs(&repaired).is_empty());
    assert_eq!(
        queued_snapshot_requests(&runtime),
        2,
        "overflow repairs again"
    );
}
