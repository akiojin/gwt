//! The overall PM in the running app (#8152).

use super::*;
use gwt::overall_pm::{self, conversation, delivery, record::Sent};

/// Run every queued worker and every event it raised.
fn settle(runtime: &mut AppRuntime) -> Vec<OutboundEvent> {
    let BlockingTaskSpawner::Queued(tasks) = &runtime.blocking_tasks else {
        panic!("queued fixture workers");
    };
    let tasks = Arc::clone(tasks);
    let AppEventProxy::Stub(raised) = &runtime.proxy else {
        panic!("fixture event sink");
    };
    let raised = Arc::clone(raised);
    let mut events = Vec::new();
    loop {
        let queued = std::mem::take(&mut *tasks.lock().unwrap());
        let had_tasks = !queued.is_empty();
        for task in queued {
            task();
        }
        let completed = std::mem::take(&mut *raised.lock().unwrap());
        if !had_tasks && completed.is_empty() {
            return events;
        }
        for event in completed {
            events.extend(match runtime.accept_project_completion(event) {
                Some(UserEvent::OverallPmObserved(observed)) => {
                    runtime.overall_pm_observed(observed)
                }
                Some(UserEvent::PmDeliveryClaimed(claimed)) => {
                    runtime.pm_delivery_claimed(*claimed)
                }
                Some(UserEvent::ProjectNavigationPrepared(prepared)) => {
                    runtime.handle_project_navigation_prepared(*prepared)
                }
                Some(UserEvent::RemoteRuntimeCommandComplete(completion)) => {
                    runtime.handle_remote_runtime_command_complete(*completion)
                }
                Some(UserEvent::Dispatch(events)) => events,
                _ => Vec::new(),
            });
        }
    }
}

fn look(runtime: &mut AppRuntime) -> Vec<OutboundEvent> {
    runtime.scan_overall_pm();
    settle(runtime)
}

fn hub(runtime: &mut AppRuntime, event: serde_json::Value) -> Vec<serde_json::Value> {
    answers_in(runtime, event, &ClientScope::Hub)
}

fn answers_in(
    runtime: &mut AppRuntime,
    event: serde_json::Value,
    scope: &ClientScope,
) -> Vec<serde_json::Value> {
    let mut events = runtime.handle_frontend_event_in_scope(
        "home".into(),
        serde_json::from_value(event).expect("frontend event"),
        scope,
    );
    events.extend(settle(runtime));
    events
        .iter()
        .filter(|event| event.target == DispatchTarget::Client("home".into()))
        .map(|event| serde_json::to_value(&event.event).unwrap())
        .collect()
}

fn turn_on() {
    overall_pm::prepare_home().unwrap();
    overall_pm::set_enabled(true).unwrap();
}

#[test]
fn a_machine_that_never_used_it_does_nothing() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, _probe, _window) = owner_browser_input_fixture(temp.path());
    assert!(look(&mut runtime).is_empty());
    assert_eq!(runtime.tabs.len(), 1);
    let home = hub(
        &mut runtime,
        serde_json::json!({"kind": "load_home_conversation", "request_id": 1}),
    );
    assert_eq!(home.len(), 1);
    assert!(home[0].get("all").is_none(), "Home stays as it was");
    let refused = hub(
        &mut runtime,
        serde_json::json!({"kind": "home_pm_send", "text": "Hello", "request_id": 2}),
    );
    assert_eq!(refused[0]["ok"], false);
    assert!(!overall_pm::directory().exists());
}

/// first-run-setup FR-017: on a new machine the PM starts with the person's
/// Start, not with the switch.
#[test]
fn on_a_new_machine_it_waits_for_the_setup_to_start_it() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut runtime = sample_runtime(temp.path(), Vec::new(), None);
    runtime.blocking_tasks = BlockingTaskSpawner::queued().0;
    overall_pm::set_enabled(true).unwrap();
    look(&mut runtime);
    assert!(runtime.tabs.is_empty(), "nothing starts by itself");
    gwt::agent_registry::prepare_agent_storage().unwrap();
    assert!(gwt::first_run_setup::waits_for_start().unwrap());

    let tools = [gwt::first_run_setup::SetupToolView {
        name: "Claude Code 1".into(),
        tool: "claude".into(),
        installed: true,
    }];
    let offered = gwt::first_run_setup::SetupCrew::proposed().unwrap();
    gwt::first_run_setup::start(&tools, offered).unwrap();
    look(&mut runtime);
    assert!(runtime.tabs.iter().any(|tab| tab.is_overall_pm_home()));
}

/// first-run-setup FR-049: its place is no project, and nobody is offered it as
/// a folder to open.
#[test]
fn its_place_is_no_folder_to_open() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, _probe, _window) = owner_browser_input_fixture(temp.path());
    turn_on();
    look(&mut runtime);
    let tab = runtime.tabs.iter().find(|tab| tab.is_overall_pm_home());
    let place = tab.unwrap().project_root.display().to_string();
    let found = hub(
        &mut runtime,
        serde_json::json!({"kind": "find_project_folders"}),
    );
    assert!(!found.is_empty() && !serde_json::to_string(&found).unwrap().contains(&place));
}

#[test]
fn turning_it_on_opens_its_place_out_of_sight() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, _probe, _window) = owner_browser_input_fixture(temp.path());
    overall_pm::set_enabled(true).unwrap();
    let events = look(&mut runtime);
    let homes = |runtime: &AppRuntime| {
        runtime
            .tabs
            .iter()
            .filter(|tab| tab.is_overall_pm_home())
            .count()
    };
    assert_eq!(homes(&runtime), 1);
    assert!(
        !events
            .iter()
            .any(|event| matches!(event.event, BackendEvent::ProjectOpened { .. })),
        "nobody is taken to it"
    );
    assert_eq!(runtime.hub_state_view().projects.len(), 1);
    assert!(runtime.recent_projects.is_empty());
    let home = hub(
        &mut runtime,
        serde_json::json!({"kind": "load_home_conversation", "request_id": 1}),
    );
    assert_eq!(home[0]["projects"].as_array().unwrap().len(), 1);
    assert_eq!(home[0]["all"]["messages"], serde_json::json!([]));

    look(&mut runtime);
    assert_eq!(homes(&runtime), 1, "it is opened once");
    let tab = runtime
        .tabs
        .iter()
        .find(|tab| tab.is_overall_pm_home())
        .unwrap();
    let context = runtime.project_context(&tab.id).unwrap();
    assert!(
        runtime
            .project_execution_admission(&context, &["pm".into()])
            .is_ok(),
        "it runs without a window of its own"
    );
}

/// Put a PM of its own to work in `root`, in the window `agent` of `tab`.
fn run_a_pm(
    runtime: &mut AppRuntime,
    tab: &str,
    root: &Path,
) -> (
    Arc<gwt::project_runtime::test_support::ProjectOwnerHarness>,
    gwt::project_runtime::test_support::OwnerRuntimeProbe,
) {
    pane_control_tests::control_init_repo(root);
    seed_owner_fixture_roster(root, 8);
    configure_owner_fixture_tools(root, &["pane-contract-fixture"]);
    let owner = Arc::new(
        owner_fixture_block_on(
            gwt::project_runtime::test_support::ProjectOwnerHarness::start(root),
        )
        .unwrap(),
    );
    // A PM works for no Issue.
    let mut config = pane_control_tests::control_launch_config(root, 42);
    config.linked_issue_number = None;
    let probe = pane_control_tests::control_owner_launch(&owner, "agent", config);
    pane_control_tests::control_register_pm(root, &probe);
    let session = probe.session.clone().unwrap();
    let context = runtime.project_context(tab).unwrap();
    runtime
        .test_project_owners
        .insert(root.to_path_buf(), owner.clone());
    let client = owner.client();
    let state = runtime.project_state_mut(&context).unwrap();
    state.project_owner_connection_id = 1;
    state.project_owner_identity = client.identity().cloned();
    state
        .pm_sessions
        .insert(root.to_path_buf(), session.id.clone());
    let snapshot = owner_fixture_block_on(owner.command(
        gwt::project_runtime::events::OwnerCommand::Snapshot {
            id: probe.id.clone(),
            incarnation: probe.incarnation,
        },
    ))
    .unwrap();
    runtime.install_remote_owner_projection(
        &context,
        &combined_window_id(tab, "agent"),
        client,
        serde_json::from_value(snapshot).unwrap(),
        Some(session),
    );
    settle(runtime);
    (owner, probe)
}

/// common-pm-per-terminal AC-015: one PM for everything and one for each open
/// project, each in a session of its own. Closing a project ends neither the
/// overall PM nor the other project's.
#[test]
fn each_project_and_the_whole_have_a_pm_of_their_own_and_a_closed_project_ends_only_its_own() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let roots = [temp.path().join("one"), temp.path().join("two")];
    let tabs = ["one", "two"].map(|name| {
        let root = temp.path().join(name);
        pane_control_tests::control_init_repo(&root);
        sample_project_tab_with_window_at(
            name,
            "agent",
            root,
            WindowPreset::Agent,
            WindowProcessStatus::Idle,
        )
    });
    let mut runtime = sample_runtime(temp.path(), tabs.into(), Some("one"));
    runtime.sessions_dir = gwt_core::paths::gwt_sessions_dir();
    runtime.blocking_tasks = BlockingTaskSpawner::queued().0;
    turn_on();
    look(&mut runtime);
    let place = |runtime: &AppRuntime| {
        let mut places = runtime.tabs.iter().filter(|tab| tab.is_overall_pm_home());
        let place = places
            .next()
            .map(|tab| (tab.id.clone(), tab.project_root.clone()));
        assert!(places.next().is_none(), "there is one");
        place.unwrap()
    };
    let (home, home_root) = place(&runtime);
    runtime
        .tabs
        .iter_mut()
        .find(|tab| tab.id == home)
        .unwrap()
        .workspace = sample_project_tab_with_window_at(
        &home,
        "agent",
        home_root.clone(),
        WindowPreset::Agent,
        WindowProcessStatus::Idle,
    )
    .workspace;
    runtime.rebuild_window_lookup();
    let _running = [
        run_a_pm(&mut runtime, "one", &roots[0]),
        run_a_pm(&mut runtime, "two", &roots[1]),
        run_a_pm(&mut runtime, &home, &home_root),
    ];

    let window = |runtime: &AppRuntime, root: &Path| {
        let session = runtime.pm_session_for_root(root)?;
        runtime.live_pm_window_id(session)
    };
    let sessions = [&roots[0], &roots[1], &home_root]
        .map(|root| runtime.pm_session_for_root(root).unwrap().clone());
    assert_eq!(
        sessions
            .iter()
            .collect::<std::collections::HashSet<_>>()
            .len(),
        3
    );
    for root in [&roots[0], &roots[1], &home_root] {
        assert!(window(&runtime, root).is_some(), "{}", root.display());
    }
    assert_eq!(runtime.hub_state_view().projects.len(), 2);

    runtime.close_project_tab_events("one");
    settle(&mut runtime);
    look(&mut runtime);
    assert!(window(&runtime, &roots[0]).is_none());
    assert_eq!(place(&runtime), (home, home_root.clone()));
    for (root, session) in [(&roots[1], &sessions[1]), (&home_root, &sessions[2])] {
        assert!(window(&runtime, root).is_some(), "{}", root.display());
        assert_eq!(runtime.pm_session_for_root(root), Some(session));
    }
    assert_eq!(runtime.hub_state_view().projects.len(), 1);
}

/// The pause is for a start that failed. Opening its place is the first half
/// of a start, and the second half follows it at once.
#[test]
fn it_starts_as_soon_as_its_place_is_open() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, _probe, _window) = owner_browser_input_fixture(temp.path());
    turn_on();
    let _pm_gate = super::super::pm::test_gate::PmEnsureTestGuard::enable();
    look(&mut runtime);
    assert!(runtime.tabs.iter().any(|tab| tab.is_overall_pm_home()));
    look(&mut runtime);
    let load = serde_json::json!({"kind": "load_home_conversation", "request_id": 1});
    let shown = hub(&mut runtime, load).remove(0);
    assert_ne!(shown["all"]["pm_hold"]["why"], "stopped", "{shown}");
}

/// pm-agent AS-PM-RESTART-FAST-EXIT: another gwt holds its place. Nothing tells
/// when that one leaves, so the looks go on, but less and less often. The look
/// that keeps it running every minute does not come in between.
#[test]
fn a_place_that_another_gwt_holds_is_looked_at_less_and_less_often() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, _probe, _window) = owner_browser_input_fixture(temp.path());
    turn_on();
    look(&mut runtime);
    let tab = runtime.tabs.iter().find(|tab| tab.is_overall_pm_home());
    let (tab, root) = tab
        .map(|tab| (tab.id.clone(), tab.project_root.clone()))
        .unwrap();
    let context = runtime.project_context(&tab).unwrap();
    let worktree = gwt::pm_registry::pm_worktree_path_for_repo_path(&root);
    fs::create_dir_all(&worktree).unwrap();
    let mut session = gwt_agent::Session::new(&worktree, "", gwt_agent::AgentId::ClaudeCode);
    session.agent_session_id = Some("conversation".into());
    session.update_status(gwt_agent::AgentStatus::Stopped);
    session.save(&runtime.sessions_dir).unwrap();
    let prefs = gwt::pm_registry::pm_prefs_path_for_repo_path(&root);
    let registration = pm_registration_fixture(&session.id, &worktree);
    gwt::pm_registry::try_register_pm(&prefs, registration, |_| false).unwrap();

    let _pm_gate = super::super::pm::test_gate::PmEnsureTestGuard::enable();
    let (spawner, _tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    // gwt has been running for a while: this is no first start.
    runtime.keep_overall_pm_running(false);
    let taken = "The saved Session worktree already has a live or pending owner pane";
    let refuse = |runtime: &mut AppRuntime| {
        let state = runtime.project_state_mut(&context).unwrap();
        state.pending_pm_worktree_preparations.clear();
        state.pending_pm_launches.clear();
        runtime.pending_startup_pm_tabs.clear();
        assert!(!runtime.pm_start_in_flight(&context));
        runtime.record_pm_launch_failure(&context, &format!("{tab}::pm"), taken);
    };
    assert!(runtime.pm_start_in_flight(&context));
    refuse(&mut runtime);

    let step = Duration::from_secs(30);
    let mut starts = Vec::new();
    for at in 0..=40 {
        runtime.retry_transient_pm_launch_failures();
        let mut budget = super::super::GuiSliceBudget::production();
        runtime.startup_pm_ensure_slice(&mut budget);
        runtime.keep_overall_pm_running(false);
        if runtime.pm_start_in_flight(&context) {
            starts.push(at * 30);
            // Each of these looks asks for one start, not for two.
            let state = runtime.project_state(&context).unwrap();
            assert_eq!(state.pending_pm_worktree_preparations.len(), 1);
            refuse(&mut runtime);
        }
        let state = runtime.project_state_mut(&context).unwrap();
        state.pm_place_looks.let_time_pass(step);
        runtime.let_overall_pm_time_pass(step);
    }
    assert_eq!(starts, [0, 30, 150, 450, 750, 1050]);
}

/// pm-conversation-home FR-065: Home says why it is not running, and the
/// person starts it again without waiting for the pause a failed start leaves.
#[test]
fn home_says_why_it_did_not_start_and_starts_it_again() {
    use gwt::pm_registry::{self, PmStartBlock, PmStartBlockKind};
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, _probe, _window) = owner_browser_input_fixture(temp.path());
    let start = |request: u64, new: bool| serde_json::json!({"kind": "start_overall_pm", "request_id": request, "new_conversation": new});
    let refused = hub(&mut runtime, start(1, false));
    assert_eq!(refused[0]["kind"], "overall_pm_start");
    assert!(refused[0]["error"].as_str().unwrap().contains("off"));

    turn_on();
    look(&mut runtime);
    let root = runtime
        .tabs
        .iter()
        .find(|tab| tab.is_overall_pm_home())
        .unwrap()
        .project_root
        .clone();
    let prefs = pm_registry::pm_prefs_path_for_repo_path(&root);
    pm_registry::record_pm_start_block(
        &prefs,
        PmStartBlock::new(PmStartBlockKind::LaunchFailed, "claude ended at once"),
    )
    .unwrap();
    let load = serde_json::json!({"kind": "load_home_conversation", "request_id": 2});
    let shown = hub(&mut runtime, load.clone()).remove(0);
    assert_eq!(shown["all"]["pm_hold"]["why"], "stopped");
    assert_eq!(shown["all"]["pm_hold"]["block"]["kind"], "launch_failed");
    assert_eq!(
        shown["all"]["pm_hold"]["block"]["reason"],
        "claude ended at once"
    );

    let _pm_gate = super::super::pm::test_gate::PmEnsureTestGuard::enable();
    let started = hub(&mut runtime, start(3, false));
    let answer = started
        .iter()
        .find(|event| event["kind"] == "overall_pm_start")
        .unwrap();
    assert_eq!(answer["request_id"], 3);
    assert!(answer.get("error").is_none(), "{answer}");
    let shown = hub(&mut runtime, load).remove(0);
    assert_ne!(shown["all"]["pm_hold"]["why"], "stopped", "{shown}");
}

/// Its place is an ordinary repository that gwt made for itself. A project of
/// that shape waits until its folders change, and nobody could agree to that
/// here: the PM would never start.
#[test]
fn its_place_never_waits_for_a_change_of_its_folders() {
    use gwt::pm_registry;
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, _probe, _window) = owner_browser_input_fixture(temp.path());
    turn_on();
    let _pm_gate = super::super::pm::test_gate::PmEnsureTestGuard::enable();
    look(&mut runtime);
    let tab = runtime
        .tabs
        .iter()
        .find(|tab| tab.is_overall_pm_home())
        .unwrap();
    assert!(!tab.migration_pending);
    let root = tab.project_root.clone();
    let prefs = pm_registry::pm_prefs_path_for_repo_path(&root);
    let block = pm_registry::load_pm_prefs(&prefs).unwrap().start_block;
    assert!(
        block
            .as_ref()
            .is_none_or(|block| block.kind != pm_registry::PmStartBlockKind::MigrationPending),
        "{block:?}"
    );

    // It has no remote, and the folder its agent works in is made all the same.
    pm_registry::refresh_pm_worktree_for_repo_path(&root).unwrap();
    let worktree = pm_registry::pm_worktree_path_for_repo_path(&root);
    assert!(overall_pm::is_home_worktree(&worktree) && worktree.join("README.md").exists());

    // One that an earlier gwt saved as waiting starts as well.
    let saved = gwt::PersistedSessionTabState {
        id: "overall".into(),
        title: "home".into(),
        project_root: root,
        kind: gwt::ProjectKind::Git,
        migration_pending: true,
    };
    let tab = ProjectTabRuntime::from_persisted(saved, gwt::empty_workspace_state());
    assert!(!tab.migration_pending);
}

#[test]
fn a_project_pm_gets_the_message_when_it_is_free_and_only_once() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, _probe, window) = owner_browser_input_fixture(temp.path());
    let shown = runtime.test_context().project_key.to_string();
    turn_on();
    look(&mut runtime);
    let root = temp.path().join("browser-input-project");
    let key = overall_pm::project_key(&root);
    assert_eq!(
        shown, key,
        "the app and the record name a project the same way"
    );
    let said = conversation::say("Fix the login", None).unwrap();
    conversation::forward(
        vec![said.id.clone()],
        vec![Sent {
            project: key.clone(),
            part: None,
            theme: None,
        }],
        |_| false,
    )
    .unwrap();
    let waits = || delivery::owner_waits_for(&key);

    for busy in [WindowProcessStatus::Running, WindowProcessStatus::Waiting] {
        runtime.runtimes.get_mut(&window).unwrap().status = busy;
        look(&mut runtime);
        assert!(waits(), "{busy:?}: it is not cut into a turn or a question");
    }
    runtime.runtimes.get_mut(&window).unwrap().status = WindowProcessStatus::Idle;
    runtime.runtimes[&window]
        .has_unsent_user_input
        .store(true, std::sync::atomic::Ordering::Release);
    look(&mut runtime);
    assert!(waits(), "what a person is typing is left alone");
    runtime.runtimes[&window]
        .has_unsent_user_input
        .store(false, std::sync::atomic::Ordering::Release);
    look(&mut runtime);
    assert!(!waits());
    assert!(runtime.overall_pm_in_flight_is_empty());

    // The overall PM itself is not running here, so its own copy stays.
    assert!(delivery::owner_waits_for(
        &overall_pm::load().unwrap().home_key.unwrap()
    ));
}

/// The end of a PM's turn hands out what waits, and not the next tick. The tick
/// may look in the same moment: the words are still handed over once.
#[test]
fn what_waits_goes_out_when_a_pm_ends_its_turn_and_only_once() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, probe, window) = owner_browser_input_fixture(temp.path());
    let context = runtime.test_context();
    let session = probe.session.as_ref().unwrap().id.clone();
    turn_on();
    look(&mut runtime);
    let key = context.project_key.to_string();
    let said = conversation::say("Fix the login", None).unwrap();
    let to = Sent {
        project: key.clone(),
        part: None,
        theme: None,
    };
    conversation::forward(vec![said.id], vec![to], |_| false).unwrap();
    runtime.runtimes.get_mut(&window).unwrap().status = WindowProcessStatus::Idle;
    let identity = runtime
        .project_state(&context)
        .unwrap()
        .project_owner_identity
        .clone()
        .unwrap();
    let hears = |runtime: &mut AppRuntime, session: &str, source: &str| {
        let mut event = runtime_hook_coordination_event(session);
        event.source_event = Some(source.into());
        let event = gwt::project_runtime::events::OwnerEvent::Hook { event };
        runtime.handle_project_owner_event(&context, 1, &identity, event);
    };
    let waits = || delivery::owner_waits_for(&key);

    hears(&mut runtime, &session, "PostToolUse");
    hears(&mut runtime, "another-agent", "Stop");
    // The pane rests, and a Stop check may still send the PM on.
    runtime.handle_runtime_hook_event(runtime_hook_state_for_event("idle", "Stop", &session));
    settle(&mut runtime);
    assert!(waits(), "no PM ended its turn");

    // No tick comes between: only the end of the turn hands them out.
    hears(&mut runtime, &session, "Stop");
    hears(&mut runtime, &session, "Stop");
    settle(&mut runtime);
    assert!(!waits());
    look(&mut runtime);
    let later = gwt_core::timestamp::UtcTimestamp::now() + time::Duration::hours(1);
    let handed = delivery::due(later).unwrap().unseen;
    let handed: Vec<_> = handed.iter().filter(|entry| entry.to == key).collect();
    assert_eq!(handed.len(), 1);
    assert_eq!(handed[0].handouts, 1);
}

#[test]
fn home_records_a_message_and_lets_the_owner_put_it_right() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, _probe, window) = owner_browser_input_fixture(temp.path());
    runtime.runtimes.get_mut(&window).unwrap().status = WindowProcessStatus::Idle;
    let key = runtime.test_context().project_key.to_string();
    turn_on();
    look(&mut runtime);
    let sent = hub(
        &mut runtime,
        serde_json::json!({"kind": "home_pm_send", "text": "Make it faster\r", "request_id": 5}),
    );
    assert_eq!(sent[0]["kind"], "pane_send_result");
    assert_eq!(sent[0]["ok"], true);
    let id = sent[0]["message_id"].as_str().unwrap().to_owned();

    let refused = hub(
        &mut runtime,
        serde_json::json!({"kind": "home_message_move", "message_id": id,
            "project_keys": ["ffffffffffffffff"], "request_id": 6}),
    );
    assert_eq!(refused[0]["ok"], false);
    let moved = hub(
        &mut runtime,
        serde_json::json!({"kind": "home_message_move", "message_id": id,
            "project_keys": [key], "request_id": 7}),
    );
    assert_eq!(moved[0]["kind"], "home_message_result");
    assert_eq!(moved[0]["ok"], true, "{moved:?}");
    let all = |runtime: &mut AppRuntime| {
        hub(
            runtime,
            serde_json::json!({"kind": "load_home_conversation", "request_id": 8}),
        )
        .remove(0)["all"]
            .clone()
    };
    let shown = all(&mut runtime);
    let message = &shown["messages"][0];
    assert_eq!(message["text"], "Make it faster");
    assert_eq!(message["sent_to"][0]["project_key"], key.as_str());
    assert_eq!(message["sent_to"][0]["state"], "queued");
    // It counts as passed on once that project's PM began on it.
    conversation::begin_turn(
        &overall_pm::Role::Project(key.clone()),
        "pm",
        "Make it faster",
    )
    .unwrap();
    let shown = all(&mut runtime);
    assert_eq!(shown["messages"][0]["sent_to"][0]["state"], "delivered");

    let cancelled = hub(
        &mut runtime,
        serde_json::json!({"kind": "home_message_cancel", "message_id": id, "request_id": 9}),
    );
    assert_eq!(cancelled[0]["ok"], true);
    assert_eq!(all(&mut runtime)["messages"][0]["cancelled"], true);
}

#[test]
fn home_shows_decisions_in_the_chat_and_tells_the_overall_pm_the_answer() {
    use gwt_core::decision_queue as queue;
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, _probe, _window) = owner_browser_input_fixture(temp.path());
    let key = runtime.test_context().project_key.to_string();
    turn_on();
    look(&mut runtime);
    let root = temp.path().join("browser-input-project");
    let decision = queue::register(
        &root,
        &queue::Registration {
            issue: Some(1),
            kind: Some("product".into()),
            target: Some("storage".into()),
            question: Some("Which storage?".into()),
            materials: Some("Both work.".into()),
            options: vec!["Keep".into(), "Change".into()],
            option_effects: Vec::new(),
            recommendation: Some("Keep".into()),
            against: Some("None found".into()),
            unknowns: Some("None".into()),
            reason: None,
            session_id: Some("gone".into()),
            from_pm: false,
            ask_for_the_whole: false,
        },
    )
    .unwrap()
    .item;
    let load = serde_json::json!({"kind": "load_home_conversation", "request_id": 1});
    let shown = hub(&mut runtime, load.clone()).remove(0);
    assert_eq!(shown["all"]["waiting_total"], 1);
    let card = &shown["all"]["messages"][0]["decision"];
    assert_eq!(card["project_key"], key.as_str());
    assert_eq!(card["decision"]["question"], "Which storage?");

    hub(
        &mut runtime,
        serde_json::json!({"kind": "home_answer_decision", "project_key": key,
            "decision_id": decision.id, "answer": "Keep", "request_id": 2}),
    );
    let shown = hub(&mut runtime, load).remove(0);
    assert_eq!(shown["all"]["waiting_total"], 0);
    let card = &shown["all"]["messages"][0]["decision"]["decision"];
    assert_eq!(card["answer"]["text"], "Keep", "the card stays in place");
    let told = &overall_pm::record::conversation().unwrap().outcomes[0];
    assert_eq!(told.asked.as_deref(), Some("Which storage?"));
    assert_eq!(told.text, "Keep");
}

fn ask_from(root: &Path, session: &str, target: &str) -> gwt_core::decision_queue::DecisionItem {
    gwt_core::decision_queue::register(
        root,
        &gwt_core::decision_queue::Registration {
            kind: Some("product".into()),
            target: Some(target.into()),
            question: Some("Which project first?".into()),
            materials: Some("Both are ready.".into()),
            options: vec!["a".into(), "b".into()],
            recommendation: Some("a".into()),
            against: Some("None found".into()),
            unknowns: Some("None".into()),
            session_id: Some(session.into()),
            from_pm: true,
            ..Default::default()
        },
    )
    .unwrap()
    .item
}

/// decision-queue FR-026: what the overall PM asks waits on Home like a
/// project's question, and the answer reaches the overall PM once.
#[test]
fn the_overall_pms_own_question_is_answered_on_home_and_reaches_it_once() {
    use gwt_core::decision_queue as queue;
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    turn_on();
    let root = overall_pm::home_root();
    let (mut runtime, probe, window) = owner_input_fixture_at(temp.path(), root.clone());
    runtime.runtimes.get_mut(&window).unwrap().status = WindowProcessStatus::Running;
    let session = probe.session.as_ref().unwrap().id.clone();
    let context = runtime.test_context();
    runtime
        .project_state_mut(&context)
        .unwrap()
        .pm_sessions
        .insert(context.project_root.clone(), session.clone());
    look(&mut runtime);
    let asked = ask_from(&root, &session, "order");
    let key = overall_pm::project_key(&root);

    let load = serde_json::json!({"kind": "load_home_conversation", "request_id": 1});
    let shown = hub(&mut runtime, load.clone()).remove(0);
    assert_eq!(shown["projects"], serde_json::json!([]), "it is no project");
    let own = &shown["all"]["own"];
    assert_eq!(own["project_key"], key.as_str());
    assert_eq!(own["waiting_count"], 1);
    assert_eq!(own["decisions"][0]["id"], asked.id.as_str());
    let scope = ClientScope::Project(context.project_key.clone());
    let counts = answers_in(
        &mut runtime,
        serde_json::json!({"kind": "load_decision_counts", "request_id": 1}),
        &scope,
    );
    assert_eq!(counts[0]["projects"][0]["project_key"], key.as_str());
    assert_eq!(counts[0]["projects"][0]["waiting_count"], 1);

    let answer = |id: &str, request: u64| {
        serde_json::json!({"kind": "home_answer_decision", "project_key": key,
            "decision_id": id, "answer": "1. a", "request_id": request})
    };
    let answered = hub(&mut runtime, answer(&asked.id, 2));
    let result = answered
        .iter()
        .find(|event| event["kind"] == "decision_result")
        .expect("the answer is acknowledged");
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["decisions"]["waiting_count"], 0);
    super::runtime_contract_tests::drain_decision_queue(&mut runtime);
    runtime.scan_decision_answers();
    super::runtime_contract_tests::drain_decision_queue(&mut runtime);
    assert!(queue::pending_deliveries(&root).unwrap().is_empty());
    runtime.scan_decision_answers();
    super::runtime_contract_tests::drain_decision_queue(&mut runtime);
    assert_eq!(runtime.decision_answers_sent.len(), 1, "it is told once");
    assert!(
        overall_pm::record::conversation()
            .unwrap()
            .outcomes
            .is_empty(),
        "not a second time as another project's news"
    );

    // It is closed now: a late answer changes nothing.
    let late = hub(&mut runtime, answer(&asked.id, 3));
    assert_eq!(late[0]["ok"], false);
    let shown = hub(&mut runtime, load).remove(0);
    assert_eq!(shown["all"]["own"]["waiting_count"], 0);
    assert_eq!(shown["all"]["own"]["decisions"], serde_json::json!([]));
}

/// Home shows the question also while the overall PM is not running.
#[test]
fn the_overall_pms_question_is_answered_while_its_place_is_not_open() {
    use gwt_core::decision_queue as queue;
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, _probe, _window) = owner_browser_input_fixture(temp.path());
    overall_pm::prepare_home().unwrap();
    let root = overall_pm::home_root();
    let asked = ask_from(&root, "gone", "order");
    let answer = serde_json::json!({"kind": "home_answer_decision",
        "project_key": overall_pm::project_key(&root), "decision_id": asked.id,
        "answer": "1. a", "request_id": 2});
    // Off, nothing of it is on Home.
    let refused = hub(&mut runtime, answer.clone());
    assert_eq!(refused[0]["ok"], false);
    overall_pm::set_enabled(true).unwrap();
    assert!(!runtime.tabs.iter().any(|tab| tab.is_overall_pm_home()));
    let done = hub(&mut runtime, answer);
    assert_eq!(done[0]["ok"], true, "{done:?}");
    // It waits there until the overall PM runs.
    assert_eq!(queue::pending_deliveries(&root).unwrap().len(), 1);
}

#[test]
fn a_pm_that_waits_for_its_quota_keeps_what_is_said_until_it_goes_on() {
    // Its own channel does not need the overall PM.
    for overall in [true, false] {
        keeps_what_is_said_until_the_quota_is_back(overall);
    }
}

fn keeps_what_is_said_until_the_quota_is_back(overall: bool) {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, probe, window) = owner_browser_input_fixture(temp.path());
    let context = runtime.test_context();
    let session = probe.session.as_ref().unwrap().id.clone();
    runtime
        .project_state_mut(&context)
        .unwrap()
        .pm_sessions
        .insert(context.project_root.clone(), session);
    if overall {
        turn_on();
    }
    look(&mut runtime);
    runtime.window_details.insert(
        window.clone(),
        "Claude usage limit reached \u{2014} resumes after 2026-12-24T15:00:00Z".into(),
    );
    // A detail left behind while the PM works again says nothing.
    assert_eq!(runtime.window_quota_wait(&window), None);
    runtime.runtimes.get_mut(&window).unwrap().status = WindowProcessStatus::Waiting;
    assert!(runtime.window_quota_wait(&window).is_some());
    // The settings say the same of it, and what it asks when it is no limit.
    let tab = runtime.listed_tabs().next().unwrap();
    let (row, _) = runtime.pm_row(tab).unwrap();
    assert_eq!(row.state, gwt::protocol::PmCondition::Limit);
    assert!(row.returns_at.is_some() && row.detail.is_none());
    let limit = runtime
        .window_details
        .insert(window.clone(), "Trust this folder?".into())
        .unwrap();
    let tab = runtime.listed_tabs().next().unwrap();
    let (row, _) = runtime.pm_row(tab).unwrap();
    assert_eq!(row.state, gwt::protocol::PmCondition::Waiting);
    assert_eq!(row.detail.as_deref(), Some("Trust this folder?"));
    runtime.window_details.insert(window.clone(), limit);

    let key = context.project_key.to_string();
    let send = |runtime: &mut AppRuntime, text: &str| {
        hub(
            runtime,
            serde_json::json!({"kind": "home_pm_send", "project_key": key,
                "text": text, "request_id": 5}),
        )
        .remove(0)
    };
    let channel = |runtime: &mut AppRuntime| {
        hub(
            runtime,
            serde_json::json!({"kind": "load_home_conversation", "request_id": 1}),
        )
        .remove(0)["projects"][0]
            .clone()
    };
    let words = |shown: &serde_json::Value| -> Vec<String> {
        shown["held"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|held| held["text"].as_str().unwrap().to_owned())
            .collect()
    };
    for text in ["First\r", "Second", "Third"] {
        let sent = send(&mut runtime, text);
        assert_eq!(sent["ok"], true, "{sent}");
    }
    let shown = channel(&mut runtime);
    assert_eq!(shown["pm_window_id"], window.as_str());
    assert_eq!(shown["pm_limit"]["returns_at"], "2026-12-24T15:00:00Z");
    assert_eq!(words(&shown), ["First", "Second", "Third"]);
    let cancelled = hub(
        &mut runtime,
        serde_json::json!({"kind": "home_message_cancel",
            "message_id": shown["held"][1]["id"], "request_id": 9}),
    );
    assert_eq!(cancelled[0]["ok"], true);
    assert_eq!(words(&channel(&mut runtime)), ["First", "Third"]);

    // The PM is back: one at a time, in the order they were said.
    runtime.runtimes.get_mut(&window).unwrap().status = WindowProcessStatus::Idle;
    look(&mut runtime);
    let shown = channel(&mut runtime);
    assert_eq!(words(&shown), ["Third"]);
    assert!(shown.get("pm_limit").is_none());
    look(&mut runtime);
    assert!(words(&channel(&mut runtime)).is_empty());
    // What was passed on cannot be taken back.
    let late = hub(
        &mut runtime,
        serde_json::json!({"kind": "home_message_cancel",
            "message_id": shown["held"][0]["id"], "request_id": 10}),
    );
    assert_eq!(late[0]["ok"], false);
}

/// AC-021: its tool reads nothing yet, so what is typed into its terminal
/// would be lost, and the owner told that it arrived.
#[test]
fn a_pm_that_is_still_starting_gets_what_was_said_once_it_runs() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, probe, window) = owner_browser_input_fixture(temp.path());
    let context = runtime.test_context();
    let session = probe.session.as_ref().unwrap().id.clone();
    runtime
        .project_state_mut(&context)
        .unwrap()
        .pm_sessions
        .insert(context.project_root.clone(), session);
    let key = context.project_key.to_string();
    let say = |runtime: &mut AppRuntime, text: &str| {
        let sent = hub(
            runtime,
            serde_json::json!({"kind": "home_pm_send", "project_key": key,
                "text": text, "request_id": 5}),
        );
        assert_eq!(sent[0]["ok"], true, "{sent:?}");
    };
    let held = |runtime: &mut AppRuntime| -> Vec<String> {
        let load = serde_json::json!({"kind": "load_home_conversation", "request_id": 1});
        let shown = hub(runtime, load).remove(0);
        let held = shown["projects"][0]["held"].as_array().cloned();
        held.into_iter()
            .flatten()
            .map(|held| held["text"].as_str().unwrap().to_owned())
            .collect()
    };
    let is = |runtime: &mut AppRuntime, status| {
        runtime.runtimes.get_mut(&window).unwrap().status = status;
    };
    is(&mut runtime, WindowProcessStatus::Starting);
    say(&mut runtime, "First");
    assert_eq!(held(&mut runtime), ["First"]);
    look(&mut runtime);
    assert_eq!(held(&mut runtime), ["First"], "it still starts");

    is(&mut runtime, WindowProcessStatus::Running);
    // gwt started again meanwhile, so nothing in memory tells of the first.
    runtime.overall_pm = Default::default();
    look(&mut runtime);
    say(&mut runtime, "Second");
    assert_eq!(held(&mut runtime), ["First", "Second"], "in their order");
    is(&mut runtime, WindowProcessStatus::Idle);
    look(&mut runtime);
    assert_eq!(held(&mut runtime), ["Second"]);
    look(&mut runtime);
    assert!(held(&mut runtime).is_empty());

    look(&mut runtime);
    is(&mut runtime, WindowProcessStatus::Running);
    say(&mut runtime, "Third");
    assert!(
        held(&mut runtime).is_empty(),
        "it runs, so it is told at once"
    );
}

/// AC-047: the chat learns when its PM went on without its conversation.
#[test]
fn a_new_conversation_is_told_to_the_chat_it_happened_in() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, _probe, _window) = owner_browser_input_fixture(temp.path());
    let root = runtime.test_context().project_root.clone();
    let mut told = || {
        hub(
            &mut runtime,
            serde_json::json!({"kind": "load_home_conversation", "request_id": 1}),
        )
        .remove(0)["projects"][0]["new_conversations"]
            .clone()
    };
    let prefs = gwt::pm_registry::pm_prefs_path_for_repo_path(&root);
    gwt::pm_registry::record_new_conversation(&prefs, None).unwrap();
    assert_eq!(told(), serde_json::Value::Null, "its first one");
    let reason = Some("It moves from Claude Code to Codex.".to_string());
    gwt::pm_registry::record_new_conversation(&prefs, reason.clone()).unwrap();
    let marks = told();
    assert_eq!(marks.as_array().unwrap().len(), 1);
    assert_eq!(marks[0]["reason"], serde_json::json!(reason));
    assert!(marks[0]["at"].as_str().unwrap().ends_with('Z'));
}

/// AC-041: the chat learns why the PM does not answer.
#[test]
fn a_pm_that_does_not_answer_says_why() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, probe, window) = owner_browser_input_fixture(temp.path());
    let context = runtime.test_context();
    let root = context.project_root.clone();
    let session = probe.session.as_ref().unwrap().id.clone();
    let hold = |runtime: &mut AppRuntime| {
        hub(
            runtime,
            serde_json::json!({"kind": "load_home_conversation", "request_id": 1}),
        )
        .remove(0)["projects"][0]["pm_hold"]
            .clone()
    };
    let sessions = |runtime: &mut AppRuntime| {
        std::mem::take(&mut runtime.project_state_mut(&context).unwrap().pm_sessions)
    };
    sessions(&mut runtime);
    assert_eq!(hold(&mut runtime), serde_json::json!({"why": "stopped"}));
    let prefs = gwt::pm_registry::pm_prefs_path_for_repo_path(&root);
    gwt::pm_registry::record_pm_start_block(
        &prefs,
        gwt::pm_registry::PmStartBlock::new(
            gwt::pm_registry::PmStartBlockKind::LaunchFailed,
            "claude was not found",
        ),
    )
    .unwrap();
    let stopped = hold(&mut runtime);
    assert_eq!(stopped["block"]["kind"], "launch_failed");
    assert_eq!(stopped["block"]["reason"], "claude was not found");
    assert_eq!(stopped["block"]["restart_clears_it"], true);

    let state = runtime.project_state_mut(&context).unwrap();
    state.pending_pm_worktree_preparations.insert(root.clone());
    assert_eq!(hold(&mut runtime), serde_json::json!({"why": "starting"}));

    let state = runtime.project_state_mut(&context).unwrap();
    state.pending_pm_worktree_preparations.clear();
    state.pm_sessions.insert(root, session);
    runtime.runtimes.get_mut(&window).unwrap().status = WindowProcessStatus::Idle;
    assert_eq!(hold(&mut runtime), serde_json::Value::Null);
    runtime.runtimes.get_mut(&window).unwrap().status = WindowProcessStatus::Waiting;
    runtime
        .window_details
        .insert(window.clone(), "Approval needed".into());
    assert_eq!(
        hold(&mut runtime),
        serde_json::json!({"why": "asking", "detail": "Approval needed"})
    );
    // Without an account nothing runs in its terminal, so words are kept.
    runtime.window_details.insert(
        window.clone(),
        "Waiting to resume (no signed-in account for this tool)".into(),
    );
    assert_eq!(hold(&mut runtime)["why"], "no_account");
    let key = context.project_key.to_string();
    let sent = hub(
        &mut runtime,
        serde_json::json!({"kind": "home_pm_send", "project_key": key,
            "text": "Go on\r", "request_id": 5}),
    );
    assert_eq!(sent[0]["ok"], true, "{sent:?}");
    let held = gwt::overall_pm::delivery::held().unwrap();
    assert_eq!(held[&key][0].text, "Go on");
    // The quota has its own notice, with the time.
    runtime.window_details.insert(
        window,
        "Claude usage limit reached \u{2014} resumes after 2026-12-24T15:00:00Z".into(),
    );
    assert_eq!(hold(&mut runtime), serde_json::Value::Null);
}

/// On the way to the next account the terminal of the one before is gone and
/// there is none yet, also while it waits for the first that has room again.
/// What was said then came back as not sent.
#[test]
fn words_to_a_pm_on_its_way_to_another_account_are_kept() {
    // The window has its next session before the agent of it is known.
    let going = "Resuming with another account";
    let waiting = "Waiting to resume (account resets at 2026-12-30T00:06:00+00:00)";
    for (detail, next_session) in [
        (going, None),
        (going, Some("next")),
        (waiting, None),
        (waiting, Some("next")),
    ] {
        let temp = tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let (mut runtime, probe, window) = owner_browser_input_fixture(temp.path());
        let context = runtime.test_context();
        let session = probe.session.as_ref().unwrap().id.clone();
        if let Some(next) = next_session {
            assert!(runtime.tabs[0]
                .workspace
                .set_session_id("agent", Some(next.into())));
        }
        let session = next_session.map_or(session, str::to_owned);
        let state = runtime.project_state_mut(&context).unwrap();
        state
            .pm_sessions
            .insert(context.project_root.clone(), session);
        runtime.runtimes.get_mut(&window).unwrap().status = WindowProcessStatus::Waiting;
        runtime.window_details.insert(window, detail.into());
        let key = context.project_key.to_string();
        let sent = hub(
            &mut runtime,
            serde_json::json!({"kind": "home_pm_send", "project_key": key,
                "text": "And then?\r", "request_id": 6}),
        );
        assert_eq!(sent[0]["ok"], true, "{sent:?}");
        let held = gwt::overall_pm::delivery::held().unwrap();
        assert_eq!(held[&key][0].text, "And then?", "{detail} {next_session:?}");
    }
}

/// The person accepted the notice of Claude Code there (agent-management
/// FR-261).
fn accept_the_notice_in_claude_code(home: &Path) {
    let settings = r#"{"skipDangerousModePermissionPrompt":true}"#;
    fs::create_dir_all(home.join(".claude")).unwrap();
    fs::write(home.join(".claude/settings.json"), settings).unwrap();
}

/// AC-025. A PM that its limit stopped has no round of its own, and the
/// overall PM never has one.
#[test]
fn a_pm_its_limit_stopped_goes_on_with_another_contract() {
    for overall in [false, true] {
        let temp = tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        accept_the_notice_in_claude_code(temp.path());
        let (_, (first, second)) = gwt::execution_environments::mutate(|store| {
            let first = store.register_account("claude").unwrap().id.clone();
            Ok((first, store.add_pool_account("claude")?))
        })
        .unwrap();
        fs::write(
            Path::new(second.credential_home.as_ref().unwrap()).join(".credentials.json"),
            r#"{"claudeAiOauth":{"accessToken":"fixture"}}"#,
        )
        .unwrap();
        let root = if overall {
            overall_pm::set_enabled(true).unwrap();
            overall_pm::prepare_home().unwrap()
        } else {
            let repo = temp.path().join("repo");
            init_git_clone_with_origin(&repo);
            repo
        };
        let tab = sample_project_tab_with_window_at(
            "tab-1",
            "agent-1",
            root.clone(),
            WindowPreset::Agent,
            WindowProcessStatus::Waiting,
        );
        let (mut runtime, _raised) =
            sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
        let (spawner, _tasks) = BlockingTaskSpawner::queued();
        runtime.blocking_tasks = spawner;
        let window = "tab-1::agent-1".to_string();
        runtime
            .window_hook_states
            .insert(window.clone(), WindowProcessStatus::Waiting);
        let worktree = gwt::pm_registry::pm_worktree_path_for_repo_path(&root);
        let mut session = gwt_agent::Session::new(&worktree, "", gwt_agent::AgentId::ClaudeCode);
        session.agent_session_id = Some("conversation".into());
        session.execution_account = Some(gwt_agent::ExecutionAccount {
            account_id: first.clone(),
            env_key: "CLAUDE_CONFIG_DIR".into(),
            credential_home: None,
            owner_identity: None,
        });
        session.save(&runtime.sessions_dir).unwrap();
        let mut active = sample_active_agent_session("tab-1", &window);
        active.session_id = session.id.clone();
        runtime.active_agent_sessions.insert(window.clone(), active);
        let prefs = gwt::pm_registry::pm_prefs_path_for_repo_path(&root);
        gwt::pm_registry::try_register_pm(
            &prefs,
            pm_registration_fixture(&session.id, &worktree),
            |_| false,
        )
        .unwrap();
        let registered = gwt::pm_registry::load_pm_prefs(&prefs)
            .unwrap()
            .registration;
        runtime.sync_pm_session_cache(&root, registered.as_ref());
        assert_eq!(
            runtime.window_status(&window),
            Some(WindowProcessStatus::Waiting)
        );

        let turn = |runtime: &mut AppRuntime| {
            if overall {
                look(runtime);
            } else {
                runtime.pm_periodic_wake_events_for_monitor_at(
                    &root,
                    &gwt::SchedulerState::new(Default::default()),
                    "2027-01-01T00:00:00Z",
                );
            }
            runtime.live_pm_window_id(&session.id).is_some()
        };
        let detail =
            |until: &str| format!("Claude usage limit reached \u{2014} resumes after {until}");
        runtime
            .window_details
            .insert(window, "Allow this command?".into());
        assert!(turn(&mut runtime), "a question is no limit");

        runtime
            .window_details
            .insert("tab-1::agent-1".into(), detail("2999-01-01T00:00:00Z"));
        runtime.forget_overall_pm_limit_check();
        assert!(!turn(&mut runtime), "overall: {overall}");
        let left = gwt::pm_registry::load_pm_prefs(&prefs)
            .unwrap()
            .registration;
        assert!(left.is_none());
        let now = gwt_core::timestamp::UtcTimestamp::now();
        assert!(gwt::conversation_move::is_at_limit(&session.id, now));
        // Its successor is started from the same record.
        let goes_on = |lowered| {
            let runs = gwt::pm_registry::ProjectManagerRuns {
                tool: "claude".into(),
                account: Some(first.clone()),
                lowered,
            };
            gwt::pm_registry::project_manager_place(&root, "claude", Some(&runs)).account
        };
        assert_eq!(
            [goes_on(false), goes_on(true)],
            [Some(first.clone()), Some(second.id.clone())]
        );
    }
}

/// launch-resolver FR-039, AC-036.
#[test]
fn a_pm_is_not_started_on_an_account_that_is_at_its_limit() {
    a_pm_comes_back_where_there_is_room(true);
}

/// The same where gwt starts no PM by itself: it was open, so it comes back.
#[test]
fn a_pm_that_was_open_comes_back_where_there_is_room() {
    a_pm_comes_back_where_there_is_room(false);
}

fn a_pm_comes_back_where_there_is_room(auto_start: bool) {
    use gwt_core::usage::{account_limits, LimitObservation, UsageProvider};
    let _pm_gate = super::super::pm::test_gate::PmEnsureTestGuard::enable();
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    accept_the_notice_in_claude_code(temp.path());
    let (_, (first, second)) = gwt::execution_environments::mutate(|store| {
        let first = store.register_account("claude").unwrap().id.clone();
        Ok((first, store.add_pool_account("claude")?))
    })
    .unwrap();
    fs::write(
        Path::new(second.credential_home.as_ref().unwrap()).join(".credentials.json"),
        r#"{"claudeAiOauth":{"accessToken":"fixture"}}"#,
    )
    .unwrap();
    let limits = account_limits::account_limits_path();
    let refused = |account: &str, back: &str| {
        let limit = account_limits::AccountLimit {
            provider: UsageProvider::ClaudeCode,
            account_id: account.into(),
            observation: LimitObservation {
                detected_at: gwt_core::timestamp::UtcTimestamp::now(),
                resets_at: Some(back.parse().unwrap()),
                series: None,
            },
        };
        account_limits::record_account_limit(&limits, limit).unwrap();
    };
    refused(&first, "2999-01-02T00:00:00Z");
    refused(&second.id, "2999-01-01T00:00:00Z");

    let repo = temp.path().join("repo");
    init_git_clone_with_origin(&repo);
    let worktree = gwt::pm_registry::pm_worktree_path_for_repo_path(&repo);
    fs::create_dir_all(&worktree).unwrap();
    let mut session = gwt_agent::Session::new(&worktree, "", gwt_agent::AgentId::ClaudeCode);
    // Its window stands there from before gwt closed.
    let mut persisted = empty_workspace_state();
    let mut window = sample_window("agent-1", WindowPreset::Agent, WindowProcessStatus::Stopped);
    window.agent_id = Some("claude".into());
    window.session_id = Some(session.id.clone());
    persisted.windows.push(window);
    persisted.next_z_index = 2;
    let mut tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    tab.workspace = WindowRegistry::from_persisted(persisted.clone());
    let (mut runtime, _raised) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let (spawner, _tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    session.restore_window_on_startup = true;
    session.update_status(gwt_agent::AgentStatus::Stopped);
    session.agent_session_id = Some("conversation".into());
    session.execution_account = Some(gwt_agent::ExecutionAccount {
        account_id: first.clone(),
        env_key: "CLAUDE_CONFIG_DIR".into(),
        credential_home: None,
        owner_identity: None,
    });
    session.save(&runtime.sessions_dir).unwrap();
    let prefs = gwt::pm_registry::pm_prefs_path_for_repo_path(&repo);
    let registration = pm_registration_fixture(&session.id, &worktree);
    gwt::pm_registry::try_register_pm(&prefs, registration, |_| false).unwrap();
    gwt::pm_registry::set_pm_auto_start(&repo, auto_start).unwrap();
    let registered = || {
        let prefs = gwt::pm_registry::load_pm_prefs(&prefs).unwrap();
        prefs
            .registration
            .map(|registration| registration.session_id)
    };
    let context = runtime.test_context();
    let starts = |runtime: &mut AppRuntime| {
        runtime.ensure_pm_agent_for_tab("tab-1", super::super::pm::PmEnsureTrigger::Automatic);
        runtime.pm_start_in_flight(&context)
    };

    // Opened again, neither way back starts it just where it was.
    let restored = |runtime: &mut AppRuntime| {
        let asked = std::mem::take(&mut runtime.pending_startup_pm_tabs);
        (runtime.pm_start_in_flight(&context), asked == ["tab-1"])
    };
    runtime.restore_open_project_windows("tab-1");
    assert_eq!(restored(&mut runtime), (false, true));
    let pending = super::super::PendingStartupAutoResumeSession {
        tab_id: "tab-1".into(),
        session: session.clone(),
        workspace_resume_context: None,
    };
    runtime.startup_auto_resume_admission_prepared_events(
        super::super::StartupAutoResumeAdmissionPrepared {
            sessions: vec![(pending, true)],
        },
    );
    assert!(!runtime.pm_start_in_flight(&context));
    assert!(
        runtime.pm_start_waits(&repo).is_some(),
        "its start looked for room"
    );

    // No account has room: the person reads when one does.
    assert!(!starts(&mut runtime));
    assert_eq!(
        registered(),
        Some(session.id.clone()),
        "nothing was given up"
    );
    let shown = |runtime: &mut AppRuntime| {
        let ask = serde_json::json!({"kind": "load_home_conversation", "request_id": 1});
        hub(runtime, ask).remove(0)["projects"][0].clone()
    };
    let home = shown(&mut runtime);
    assert_eq!(home["pm_limit"]["returns_at"], "2999-01-01T00:00:00Z");
    assert!(home.get("pm_hold").is_none(), "{home}");
    let (row, _) = runtime
        .pm_row(runtime.listed_tabs().next().unwrap())
        .unwrap();
    assert_eq!(row.state, gwt::protocol::PmCondition::Limit);
    // What is said meanwhile waits with it.
    let said = serde_json::json!({"kind": "home_pm_send", "project_key": context.project_key.to_string(),
        "text": "Are you there?", "request_id": 5});
    assert_eq!(hub(&mut runtime, said).remove(0)["ok"], true);
    assert_eq!(shown(&mut runtime)["held"][0]["text"], "Are you there?");

    // A person got it going another way, and stopped it again. Only the setting
    // starts it after that.
    let window = "tab-1::agent-1";
    let mut active = sample_active_agent_session("tab-1", window);
    active.session_id = session.id.clone();
    runtime.active_agent_sessions.insert(window.into(), active);
    runtime.set_window_status("tab-1", "agent-1", WindowProcessStatus::Waiting);
    assert!(runtime.live_pm_window_id(&session.id).is_some());
    assert!(runtime.pm_start_waits(&repo).is_none());
    runtime.retry_transient_pm_launch_failures();
    runtime.active_agent_sessions.remove(window);
    runtime.set_window_status("tab-1", "agent-1", WindowProcessStatus::Stopped);
    assert!(
        runtime.pm_start_waits(&repo).is_none(),
        "nobody waits any more"
    );
    assert!(!starts(&mut runtime));
    assert_eq!(runtime.pm_start_waits(&repo).is_some(), auto_start);
    // It was open once more when gwt closed, and the person closes it. Room
    // does not bring it back then, whatever the setting says.
    runtime.restore_open_project_windows("tab-1");
    assert_eq!(restored(&mut runtime), (false, true));
    assert!(!starts(&mut runtime));
    assert!(runtime.pm_start_waits(&repo).is_some());
    // Also where the look that finds room meets an update of its tool.
    runtime.agent_maintenance.busy = true;
    assert!(runtime.pm_start_waits_for_update("tab-1"));
    runtime.close_window_events(window);
    assert!(!runtime.pm_waits_for_agent_update("tab-1"));
    runtime.agent_maintenance.busy = false;
    assert!(runtime.pm_start_waits(&repo).is_none());
    assert!(runtime.pending_pm_launch_retry_tabs.is_empty());
    runtime.retry_transient_pm_launch_failures();
    assert!(runtime.pending_startup_pm_tabs.is_empty());
    if !auto_start {
        assert!(!starts(&mut runtime));
        assert!(runtime.pm_start_waits(&repo).is_none());
    }

    // The same where it is closed before gwt looked for room.
    runtime.tabs[0].workspace = WindowRegistry::from_persisted(persisted.clone());
    runtime.rebuild_window_lookup();
    runtime.restore_open_project_windows("tab-1");
    assert_eq!(runtime.pending_startup_pm_tabs, ["tab-1"]);
    runtime.close_window_events(window);
    assert!(runtime.pending_startup_pm_tabs.is_empty());

    // And once more, and it stays.
    runtime.tabs[0].workspace = WindowRegistry::from_persisted(persisted);
    runtime.rebuild_window_lookup();
    runtime.restore_open_project_windows("tab-1");
    assert_eq!(restored(&mut runtime), (false, true));
    assert!(!starts(&mut runtime));

    // Asked again, it waits on, until another account has room.
    runtime.retry_transient_pm_launch_failures();
    assert!(runtime.pending_startup_pm_tabs.is_empty());
    fs::remove_file(&limits).unwrap();
    let told = || gwt::pm_registry::load_pm_prefs(&prefs).unwrap().start_block;
    // Where it can go on just where it was, nothing said before gwt closed is
    // left: it would hide why that fails.
    let said = gwt::pm_registry::PmStartBlock::new(
        gwt::pm_registry::PmStartBlockKind::LaunchFailed,
        super::super::pm::THE_LAST_PM_STILL_RUNS.to_string(),
    );
    gwt::pm_registry::record_pm_start_block(&prefs, said).unwrap();
    assert!(!runtime.pm_restore_is_left_to_its_start("tab-1", &session));
    assert!(told().is_none());
    refused(&first, "2999-01-02T00:00:00Z");
    runtime.retry_transient_pm_launch_failures();
    assert_eq!(runtime.pending_startup_pm_tabs, ["tab-1"]);
    runtime.pending_startup_pm_tabs.clear();

    // The tool of the one before outlived gwt: its conversation is not given up
    // for a place that is still taken, and gwt looks again.
    let mut left = gwt_agent::SessionRuntimeState::new(gwt_agent::AgentStatus::Running);
    left.child_pid = Some(std::process::id());
    left.child_started_at = gwt::process::host_process_start_time(std::process::id());
    let sidecar =
        gwt_agent::runtime_state_path_for_pid(&runtime.sessions_dir, 4_000_000_000, &session.id);
    left.save(&sidecar).unwrap();
    assert!(!starts(&mut runtime));
    assert_eq!(registered(), Some(session.id.clone()));
    assert_eq!(runtime.pending_pm_launch_retry_tabs, ["tab-1"]);
    // The person reads why, and a start by hand does not give it up either.
    assert!(told().unwrap().reason.contains("still running"));
    let refused = runtime.restart_pm(&context, false).err().unwrap();
    assert!(refused.contains("still running"), "{refused}");
    assert_eq!(registered(), Some(session.id.clone()));
    assert_eq!(runtime.pending_pm_launch_retry_tabs, ["tab-1"]);
    runtime.retry_transient_pm_launch_failures();
    assert_eq!(runtime.pending_startup_pm_tabs, ["tab-1"]);
    runtime.pending_startup_pm_tabs.clear();
    // Whoever does not want it any more is not told that it waits.
    runtime.set_pm_auto_start_events(&context, false);
    assert!(told().is_none());
    assert!(!starts(&mut runtime));
    // Asked for by hand, it comes as soon as it can, whatever the setting says.
    runtime.retry_transient_pm_launch_failures();
    runtime.pending_startup_pm_tabs.clear();
    assert!(runtime.pending_pm_launch_retry_tabs.is_empty());
    runtime.restart_pm(&context, false).unwrap_err();
    assert!(told().is_some());
    assert_eq!(runtime.pending_pm_launch_retry_tabs, ["tab-1"]);
    // Also where the switch went off while gwt still meant to look.
    runtime.set_pm_auto_start_events(&context, false);
    assert!(told().is_none());
    runtime.restart_pm(&context, false).unwrap_err();
    assert!(told().is_some());
    // Switched off from a terminal, gwt hears of it at its next look.
    gwt::pm_registry::set_pm_auto_start(&repo, true).unwrap();
    assert!(!starts(&mut runtime));
    assert!(told().is_some());
    gwt::pm_registry::set_pm_auto_start(&repo, false).unwrap();
    assert!(!starts(&mut runtime));
    assert!(told().is_none());
    runtime.restart_pm(&context, false).unwrap_err();
    assert!(!starts(&mut runtime));
    assert!(told().is_some(), "asked for by hand");
    fs::remove_file(&sidecar).unwrap();
    assert!(starts(&mut runtime));
    assert!(told().is_none());
    assert_eq!(
        registered(),
        None,
        "its successor takes the conversation over"
    );
    let runs = gwt::pm_registry::ProjectManagerRuns {
        tool: "claude".into(),
        account: Some(first.clone()),
        lowered: false,
    };
    let place = gwt::pm_registry::project_manager_place(&repo, "claude", Some(&runs));
    assert_eq!(place.account, Some(second.id.clone()));
    assert_eq!(shown(&mut runtime)["held"][0]["text"], "Are you there?");
    assert!(shown(&mut runtime).get("pm_limit").is_none());
    let state = runtime.project_state(&context).unwrap();
    assert!(state.pm_to_bring_back.is_none());
}

#[test]
fn the_list_of_projects_counts_what_landed_today_and_says_what_it_could_not_read() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, _probe, _window) = owner_browser_input_fixture(temp.path());
    let records = gwt::scheduler_prefs_path_for_repo_path(&runtime.tabs[0].project_root)
        .with_file_name("work-results.jsonl");
    std::fs::create_dir_all(records.parent().unwrap()).unwrap();
    let line = |issue: u64, at: &str, event: &str| {
        serde_json::json!({"issue_number": issue, "at": at, "event": event, "tool": "codex"})
            .to_string()
    };
    let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
    std::fs::write(
        records,
        [
            line(8, "2026-01-01T01:00:00Z", "started"),
            line(8, "2026-01-01T02:00:00Z", "landed"),
            line(9, "2026-01-01T01:00:00Z", "started"),
            line(9, &now, "landed"),
            // The clock was ahead then.
            line(10, "2026-01-01T01:00:00Z", "started"),
            line(10, "2999-01-01T00:00:00Z", "landed"),
        ]
        .join("\n"),
    )
    .unwrap();
    let today = hub(
        &mut runtime,
        serde_json::json!({"kind": "load_today", "request_id": 3}),
    )
    .remove(0);
    assert_eq!(today["kind"], "today");
    assert_eq!(today["request_id"], 3);
    assert_eq!(
        today["finished"],
        serde_json::json!({"count": 1, "unread_projects": 0})
    );
    // No pull requests were read for this project: that is not "none landed".
    assert_eq!(
        today["landed"],
        serde_json::json!({"count": 0, "unread_projects": 1})
    );
}

#[test]
fn every_page_hears_what_the_overall_pm_is_doing() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, probe, window) = owner_browser_input_fixture(temp.path());
    let session = probe.session.as_ref().unwrap().id.clone();
    let pm = |runtime: &mut AppRuntime| {
        let changes = runtime.side_list_change();
        let mut lists = changes
            .iter()
            .filter(|change| change.target == DispatchTarget::Hub);
        let change = lists.next()?;
        Some(serde_json::to_value(&change.event).unwrap()["pm"].clone())
    };
    assert_eq!(pm(&mut runtime), Some(serde_json::Value::Null));
    turn_on();
    look(&mut runtime);
    assert_eq!(pm(&mut runtime).unwrap(), "stopped");
    let home = runtime.tabs.iter().find(|tab| tab.is_overall_pm_home());
    let home = home.unwrap().id.clone();
    let context = runtime.project_context(&home).unwrap();
    runtime
        .project_state_mut(&context)
        .unwrap()
        .pm_sessions
        .insert(context.project_root.clone(), session);
    runtime.runtimes.get_mut(&window).unwrap().status = WindowProcessStatus::Idle;
    assert_eq!(pm(&mut runtime).unwrap(), "running");
    assert_eq!(pm(&mut runtime), None, "told once");
    runtime.window_details.insert(
        window.clone(),
        "Claude usage limit reached \u{2014} resumes after 2026-12-24T15:00:00Z".into(),
    );
    runtime.runtimes.get_mut(&window).unwrap().status = WindowProcessStatus::Waiting;
    assert_eq!(pm(&mut runtime).unwrap(), "limit");
}

/// pm-conversation-home FR-072, AC-074: a message that was sent while the PM is
/// in the middle of a turn stays in every chat that is opened meanwhile, until
/// the PM's own conversation holds it, and reaches the PM once.
#[test]
fn what_was_sent_stays_until_the_pm_read_it() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let claude = temp.path().join("claude");
    let _claude = gwt_core::test_support::ScopedEnvOverride::set("CLAUDE_CONFIG_DIR", &claude);
    let (mut runtime, probe, window) = owner_browser_input_fixture(temp.path());
    let context = runtime.test_context();
    let mut session = probe.session.clone().unwrap();
    session.agent_id = gwt_agent::AgentId::ClaudeCode;
    session.agent_session_id = Some("conversation".into());
    session.save(&runtime.sessions_dir).unwrap();
    let pm = |runtime: &mut AppRuntime, id: &str| {
        let state = runtime.project_state_mut(&context).unwrap();
        (state.pm_sessions).insert(context.project_root.clone(), id.to_owned());
    };
    pm(&mut runtime, &session.id);
    let is = |runtime: &mut AppRuntime, status| {
        runtime.runtimes.get_mut(&window).unwrap().status = status;
    };
    let transcript = claude.join("projects/project/conversation.jsonl");
    std::fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    let cwd = session.worktree_path.display().to_string();
    let record = |id: &str, kind: &str, content: serde_json::Value| {
        use std::io::Write;
        let line = serde_json::json!({"uuid": id, "sessionId": "conversation", "cwd": cwd,
            "type": kind, "isSidechain": false, "userType": "external",
            "timestamp": gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds(),
            "message": {"role": kind, "content": content}});
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&transcript)
            .unwrap();
        writeln!(file, "{line}").unwrap();
    };
    record("u0", "user", serde_json::json!("Go on"));
    let key = context.project_key.to_string();
    let send = |runtime: &mut AppRuntime, name: &str, text: &str| {
        hub(
            runtime,
            serde_json::json!({"kind": "home_pm_send", "project_key": key,
                "text": format!("{text}\r"), "request_id": 5, "name": name}),
        )
        .remove(0)
    };
    // Each read is a page that was just opened.
    let chat = |runtime: &mut AppRuntime| {
        let load = serde_json::json!({"kind": "load_home_conversation", "request_id": 1});
        hub(runtime, load).remove(0)["projects"][0].clone()
    };
    let sent = |chat: &serde_json::Value| -> Vec<(String, String)> {
        let of = |words: &serde_json::Value, part: &str| words[part].as_str().unwrap().to_owned();
        (chat["sent"].as_array().into_iter().flatten())
            .map(|words| (of(words, "id"), of(words, "state")))
            .collect()
    };
    let both = |state: &str| ["a", "b"].map(|name| (name.to_owned(), state.to_owned()));

    is(&mut runtime, WindowProcessStatus::Running);
    for name in ["a", "b", "a"] {
        // The third is the first one again, as from a phone that heard nothing.
        assert_eq!(send(&mut runtime, name, "Look here")["ok"], true);
    }
    for _ in 0..2 {
        let shown = chat(&mut runtime);
        assert_eq!(sent(&shown), both("arrived"));
        assert_eq!(shown["pm_working"], true);
    }
    // The PM takes up the first one.
    record("u1", "user", serde_json::json!("Look here"));
    let shown = chat(&mut runtime);
    assert_eq!(sent(&shown), both("arrived")[1..]);
    assert_eq!(shown["names"], serde_json::json!({"u1": "a"}));
    assert_eq!(send(&mut runtime, "a", "Look here")["ok"], true);
    assert_eq!(sent(&chat(&mut runtime)).len(), 1);

    // It ends before it read the second one, which can go once more.
    is(&mut runtime, WindowProcessStatus::Idle);
    assert!(chat(&mut runtime).get("pm_working").is_none());
    pm(&mut runtime, "another-session");
    assert_eq!(sent(&chat(&mut runtime)), both("lost")[1..]);
    pm(&mut runtime, &session.id);
    record("u2", "user", serde_json::json!("Look here"));
    let shown = chat(&mut runtime);
    assert!(sent(&shown).is_empty());
    assert_eq!(shown["names"], serde_json::json!({"u1": "a", "u2": "b"}));

    // At the limit another account goes on, and gwt asks it once more by itself.
    assert_eq!(send(&mut runtime, "c", "And this")["ok"], true);
    let mut next = session.clone();
    next.id = "next-session".into();
    next.restore_source_session_id = Some(session.id.clone());
    next.account_switches.push(gwt_agent::AccountSwitch {
        from: "one".into(),
        to: "two".into(),
        reason: gwt_agent::AccountSwitchReason::RateLimit,
        at: gwt_core::timestamp::UtcTimestamp::now(),
    });
    next.save(&runtime.sessions_dir).unwrap();
    let prefs = gwt::pm_registry::pm_prefs_path_for_repo_path(&context.project_root);
    let mut registration = gwt::pm_registry::load_pm_prefs(&prefs)
        .unwrap()
        .registration
        .unwrap();
    registration.session_id = next.id.clone();
    gwt::pm_registry::try_register_pm(&prefs, registration, |_| false).unwrap();
    pm(&mut runtime, &next.id);
    let arrived = [("c".to_owned(), "arrived".to_owned())];
    for _ in 0..2 {
        assert_eq!(sent(&chat(&mut runtime)), arrived);
    }

    // One that was refused stays for whoever opens a page next, until the
    // person is done with it.
    runtime
        .project_state_mut(&context)
        .unwrap()
        .pm_sessions
        .clear();
    assert_eq!(send(&mut runtime, "d", "No one is here")["ok"], false);
    let shown = chat(&mut runtime);
    let refused = shown["sent"].as_array().unwrap().last().unwrap();
    assert_eq!(
        (&refused["id"], &refused["state"]),
        (&"d".into(), &"refused".into())
    );
    assert!(refused["why"]
        .as_str()
        .unwrap()
        .contains("No Project Manager"));
    let done =
        serde_json::json!({"kind": "home_message_cancel", "message_id": "d", "request_id": 6});
    assert_eq!(hub(&mut runtime, done).remove(0)["ok"], true);
    assert!(sent(&chat(&mut runtime)).iter().all(|(id, _)| id != "d"));
}
