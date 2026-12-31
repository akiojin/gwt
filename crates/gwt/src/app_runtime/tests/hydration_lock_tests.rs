//! Issue #7869: `FrontendReady` and `GetExecutionEnvironments` must not wait on
//! locks another process holds, and resends must not pile up worker reads.

use super::*;

/// The locks a daemon worker holds while it commits PM or Agent registry state.
fn hold_daemon_locks(root: &Path) -> Vec<gwt_core::operation_deadline::NamedFileLock> {
    let registry = gwt::agent_registry::path().with_extension("lock");
    let pm_prefs = gwt::pm_registry::pm_prefs_path_for_repo_path(root).with_file_name("pm.lock");
    [
        (
            registry.with_extension("core.lock"),
            "shared Agent registry core",
        ),
        (registry, "shared Agent registry"),
        (pm_prefs, "pm_prefs"),
    ]
    .into_iter()
    .map(|(path, operation)| {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        gwt_core::operation_deadline::NamedFileLock::acquire_quiet(&path, operation).unwrap()
    })
    .collect()
}

fn hydration_runtime(
    temp: &Path,
) -> (
    AppRuntime,
    Arc<Mutex<Vec<UserEvent>>>,
    BlockingTestTaskQueue,
) {
    let root = temp.join("repo");
    fs::create_dir_all(&root).unwrap();
    let tab = sample_project_tab("tab-a", "A", root, ProjectKind::Git, &[]);
    let (mut runtime, recorded) = sample_runtime_with_events(temp, vec![tab], Some("tab-a"));
    let (spawner, queued) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    (runtime, recorded, queued)
}

fn pm_status_replies(recorded: &Arc<Mutex<Vec<UserEvent>>>) -> usize {
    recorded
        .lock()
        .unwrap()
        .iter()
        .filter(|event| match event {
            UserEvent::AgentRosterDispatchPrepared { events, .. } => events
                .iter()
                .any(|event| matches!(event.event, BackendEvent::PmStatus { .. })),
            _ => false,
        })
        .count()
}

fn execution_environment_replies(recorded: &Arc<Mutex<Vec<UserEvent>>>) -> usize {
    recorded
        .lock()
        .unwrap()
        .iter()
        .filter(|event| match event {
            UserEvent::Dispatch(events) => events
                .iter()
                .any(|event| matches!(event.event, BackendEvent::ExecutionEnvironments { .. })),
            _ => false,
        })
        .count()
}

#[test]
fn frontend_ready_returns_while_daemon_holds_pm_and_registry_locks() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, recorded, queued) = hydration_runtime(temp.path());
    let context = runtime.test_context();
    let scope = ClientScope::Project(context.project_key.clone());
    let locks = hold_daemon_locks(&context.project_root);

    // The locks stay held until after this dispatch, and the old handler
    // waited on them without a deadline: returning at all proves the event
    // loop no longer waits on them (no wall-clock bound needed).
    let events = runtime.handle_frontend_event_in_scope(
        "client-a".into(),
        FrontendEvent::FrontendReady,
        &scope,
    );
    assert!(
        events
            .iter()
            .all(|event| !matches!(event.event, BackendEvent::PmStatus { .. })),
        "the PM status is read off the event loop: {events:?}"
    );

    // AC-2: resends while that read runs join it instead of queueing more.
    let queued_after_first = queued.lock().unwrap().len();
    for _ in 0..50 {
        runtime.handle_frontend_event_in_scope(
            "client-a".into(),
            FrontendEvent::FrontendReady,
            &scope,
        );
    }
    drop(locks);
    drain_queued_blocking_tasks(&queued);
    assert_eq!(
        pm_status_replies(&recorded),
        2,
        "one read plus one rerun covers every resend (first ready queued {queued_after_first} tasks)"
    );
}

#[test]
fn get_execution_environments_returns_while_daemon_holds_locks_and_coalesces_resends() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, recorded, queued) = hydration_runtime(temp.path());
    let context = runtime.test_context();
    let scope = ClientScope::Project(context.project_key.clone());
    let locks = hold_daemon_locks(&context.project_root);

    // Nothing but in-memory capture runs before the worker is queued.
    let events = runtime.handle_frontend_event_in_scope(
        "client-a".into(),
        FrontendEvent::GetExecutionEnvironments,
        &scope,
    );
    assert!(
        events.is_empty(),
        "the view is built off the event loop: {events:?}"
    );
    assert_eq!(queued.lock().unwrap().len(), 1);

    for _ in 0..50 {
        runtime.handle_frontend_event_in_scope(
            "client-a".into(),
            FrontendEvent::GetExecutionEnvironments,
            &scope,
        );
    }
    assert_eq!(
        queued.lock().unwrap().len(),
        1,
        "resends join the read in flight instead of queueing workers"
    );
    drop(locks);
    drain_queued_blocking_tasks(&queued);
    assert_eq!(execution_environment_replies(&recorded), 2);

    // A request after the read finished starts a fresh one.
    runtime.handle_frontend_event_in_scope(
        "client-a".into(),
        FrontendEvent::GetExecutionEnvironments,
        &scope,
    );
    assert_eq!(queued.lock().unwrap().len(), 1);
}

/// Issue #8639 AC-3: a slow first PM status must be explainable from the log.
/// The reply records how long it waited for a worker and how long the read
/// took (the read waits on the PM and registry locks a daemon may hold), and a
/// reply the epoch fence drops says so instead of vanishing.
#[test]
fn issue_8639_pm_status_reply_logs_its_wait_and_a_fence_drop() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, recorded, queued) = hydration_runtime(temp.path());
    runtime.handle_frontend_event("client-1".to_string(), FrontendEvent::FrontendReady);
    let prepared = capture_tracing_events(|| drain_queued_blocking_tasks(&queued));
    let reply = prepared
        .iter()
        .find(|event| {
            event.fields.get("message").map(String::as_str) == Some("PM status reply prepared")
        })
        .expect("the prepared PM status reply is logged");
    for field in ["client_id", "queue_wait_ms", "read_ms"] {
        assert!(
            reply.fields.contains_key(field),
            "missing {field}: {:?}",
            reply.fields
        );
    }

    let (context, pm_status_epoch, events) = recorded
        .lock()
        .unwrap()
        .iter()
        .find_map(|event| match event {
            UserEvent::AgentRosterDispatchPrepared {
                context,
                pm_status_epoch,
                events,
            } if events
                .iter()
                .any(|event| matches!(event.event, BackendEvent::PmStatus { .. })) =>
            {
                Some((context.clone(), pm_status_epoch.clone(), events.clone()))
            }
            _ => None,
        })
        .expect("prepared PM status reply");
    // A valid delayed reply uses the project-local launch evidence at delivery.
    runtime
        .project_state_mut(&context)
        .unwrap()
        .pending_pm_worktree_preparations
        .insert(context.project_root.clone());
    let current = runtime.agent_roster_dispatch_prepared_events(
        &context,
        pm_status_epoch.clone(),
        events.clone(),
    );
    assert!(current.iter().any(|event| matches!(
        event.event,
        BackendEvent::PmStatus {
            is_starting: true,
            ..
        }
    )));
    // A PM transition broadcasts a newer status before the reply is delivered.
    runtime.pm_status_broadcast_events(&context);
    let mut delivered = Vec::new();
    let fenced = capture_tracing_events(|| {
        delivered =
            runtime.agent_roster_dispatch_prepared_events(&context, pm_status_epoch, events);
    });
    assert!(delivered
        .iter()
        .all(|event| !matches!(event.event, BackendEvent::PmStatus { .. })));
    let drop = fenced
        .iter()
        .find(|event| {
            event.fields.get("message").map(String::as_str)
                == Some("PM status reply dropped for a newer broadcast")
        })
        .expect("the dropped reply is logged");
    for field in ["client_id", "captured_epoch", "current_epoch"] {
        assert!(
            drop.fields.contains_key(field),
            "missing {field}: {:?}",
            drop.fields
        );
    }
}
