//! The navigation's list of projects and tasks (project-per-browser-tab
//! FR-043, FR-044).

use super::*;

/// What the paced refresh sends to every page now.
fn change(runtime: &mut AppRuntime) -> Option<serde_json::Value> {
    let clients = crate::ClientHub::default();
    let (events, _) = runtime.collect_project_notifications(&clients);
    let mut lists = events
        .iter()
        .filter(|event| matches!(event.event, BackendEvent::SideList { .. }));
    let list = lists.next()?;
    assert!(lists.next().is_none(), "one change is one event");
    assert_eq!(
        list.target,
        DispatchTarget::Hub,
        "every page listens on a Hub connection"
    );
    Some(serde_json::to_value(&list.event).unwrap())
}

fn ids(list: &serde_json::Value) -> Vec<&str> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|task| task["id"].as_str().unwrap())
        .collect()
}

fn register_pm(runtime: &mut AppRuntime, root: &std::path::Path) {
    let state = runtime.project_state_for_root_mut(root).unwrap();
    state
        .pm_sessions
        .insert(root.to_path_buf(), "resident-pm".into());
}

/// Give the window a process: one without is a record of an earlier run.
fn at_work(runtime: &mut AppRuntime, id: &str, status: WindowProcessStatus) {
    runtime.rebuild_window_lookup();
    insert_test_pane_runtime(runtime, id);
    runtime.runtimes.get_mut(id).unwrap().status = status;
}

/// The status of the first project's queue, as the page reads it.
fn starts_tasks(
    runtime: &AppRuntime,
    enabled: bool,
    queue: &[gwt::scheduler::SchedulerTerminalQueueEntry],
) {
    let mut status = test_monitor(gwt::SchedulerConfig::default()).status_view();
    status.enabled = enabled;
    status.terminal_queue = queue.to_vec();
    let context = runtime.project_context("a").unwrap();
    let state = runtime.project_state(&context).unwrap();
    state.scheduler_status_cache.replace(Some(status));
}

#[test]
fn every_page_gets_the_whole_list_once_and_then_only_what_changed() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut runtime = aggregate_test_runtime(temp.path());
    let [a, b] = ["a", "b"].map(|id| runtime.project_key_for_tab(id).unwrap().to_string());
    runtime.tabs[1]
        .workspace
        .set_linked_issue_number("agent", Some(42));
    for id in ["a::agent", "b::agent"] {
        at_work(&mut runtime, id, WindowProcessStatus::Running);
    }

    let first = change(&mut runtime).expect("the whole list");
    assert_eq!(first["kind"], "side_list");
    assert_eq!(first["full"], true);
    assert_eq!(first["projects"][0]["project_key"], a);
    assert_eq!(first["projects"][0]["running"], 1);
    assert_eq!(first["projects"][0]["error"], false, "a shell is no task");
    let b_task = format!("{b}:42");
    assert_eq!(ids(&first["tasks"]), ["a::agent", &b_task]);
    assert_eq!(first["tasks"][1]["state"], "running");
    assert_eq!(first["tasks"][1]["window_id"], "b::agent");
    assert!(
        !first
            .to_string()
            .contains(&temp.path().display().to_string()),
        "no folder path leaves"
    );
    assert_eq!(change(&mut runtime), None, "nothing changed");

    runtime.runtimes.get_mut("b::agent").unwrap().status = WindowProcessStatus::Error;
    let next = change(&mut runtime).expect("what changed");
    assert_eq!(next["full"], false);
    assert_eq!(next["projects"].as_array().unwrap().len(), 1);
    assert_eq!(next["projects"][0]["project_key"], b);
    assert_eq!(next["projects"][0]["error"], true);
    assert_eq!(ids(&next["tasks"]), [&b_task]);
    assert_eq!(next["removed"], serde_json::json!([]));

    runtime.tabs[0].workspace = WindowRegistry::from_persisted(empty_workspace_state());
    let gone = change(&mut runtime).expect("the task that ended");
    assert_eq!(gone["tasks"], serde_json::json!([]));
    assert_eq!(gone["removed"], serde_json::json!(["a::agent"]));

    runtime.tabs.swap(0, 1);
    let moved = change(&mut runtime).expect("the new order");
    assert_eq!(moved["full"], true);
    assert_eq!(moved["projects"][0]["project_key"], b);
}

// gui-full-refresh AC-028: count live agents before grouping by issue.
#[test]
fn project_running_agents_exclude_pm_and_records_and_count_shared_issues() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut runtime = aggregate_test_runtime(temp.path());
    let tab = &mut runtime.tabs[0];
    let root = tab.project_root.clone();
    let mut persisted = tab.workspace.persisted().clone();
    for id in ["agent", "reviewer", "history", "waiting", "pm", "earlier-pm"] {
        let mut window = sample_window(id, WindowPreset::Agent, WindowProcessStatus::Running);
        window.linked_issue_number = Some(42);
        if id == "pm" {
            window.session_id = Some("resident-pm".into());
        } else if id == "earlier-pm" {
            window.title = gwt::pm_registry::PM_WORKTREE_BRANCH.into();
        }
        persisted.windows.retain(|old| old.id != id);
        persisted.windows.push(window);
    }
    tab.workspace = WindowRegistry::from_persisted(persisted);
    register_pm(&mut runtime, &root);
    at_work(&mut runtime, "a::waiting", WindowProcessStatus::Waiting);
    for id in ["a::pm", "a::earlier-pm"] {
        at_work(&mut runtime, id, WindowProcessStatus::Running);
    }
    let key = runtime.project_key_for_tab("a").unwrap().clone();
    let other = runtime.project_key_for_tab("b").unwrap().clone();
    let project = |runtime: &mut AppRuntime| change(runtime).unwrap()["projects"][0].clone();
    assert_eq!(project(&mut runtime)["activity"]["state"], "unavailable");
    at_work(&mut runtime, "a::agent", WindowProcessStatus::Running);
    assert_eq!(project(&mut runtime)["activity"]["count"], 1);
    at_work(&mut runtime, "a::reviewer", WindowProcessStatus::Running);
    let active = project(&mut runtime);
    let expected = gwt::protocol::ProjectActivity::Running { count: 2 };
    assert_eq!(active["activity"], serde_json::to_value(expected).unwrap());
    let (tasks, activity) = runtime.phone_project_tasks(&key);
    assert_eq!(activity, expected);
    assert_eq!(
        runtime.phone_project_tasks(&other).1,
        gwt::protocol::ProjectActivity::Unavailable
    );
    assert_eq!(tasks.iter().filter(|task| task.issue_number == Some(42)).count(), 1);
    for id in ["a::agent", "a::reviewer"] {
        close_test_owner_runtime(&mut runtime, id);
    }
    assert_eq!(project(&mut runtime)["activity"]["state"], "unavailable");
}

#[test]
fn project_activity_distinguishes_manual_update_empty_queue_and_failures() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut runtime = aggregate_test_runtime(temp.path());
    let context = runtime.project_context("a").unwrap();
    let mut monitor = test_monitor(gwt::SchedulerConfig::default()).status_view();
    monitor.state = "disabled".into();
    monitor.enabled = false;
    monitor.update_drain = Some(gwt::scheduler::SchedulerUpdateDrain {
        version: "10.0.0".into(),
        since: "2027-01-03T00:00:00Z".into(),
        reason: gwt::scheduler::SchedulerUpdateDrainReason::Manual,
        automatic: Some(false),
        blocking: Vec::new(),
    });
    let state = |runtime: &mut AppRuntime, status: &gwt::SchedulerStatusView| {
        runtime.project_state(&context).unwrap().scheduler_status_cache.replace(Some(status.clone()));
        change(runtime).unwrap()["projects"][0]["activity"]["state"].clone()
    };
    assert_eq!(state(&mut runtime, &monitor), "update_drain");
    monitor.update_drain = None;
    assert_eq!(state(&mut runtime, &monitor), "auto_start_off");
    monitor.enabled = true;
    monitor.state = "idle".into();
    assert_eq!(state(&mut runtime, &monitor), "no_tasks");
    at_work(&mut runtime, "a::agent", WindowProcessStatus::Error);
    assert_eq!(state(&mut runtime, &monitor), "task_error");
    monitor.state = "error".into();
    assert_eq!(state(&mut runtime, &monitor), "queue_error");
    monitor.state = "settings_required".into();
    assert_eq!(state(&mut runtime, &monitor), "settings_required");
}

#[test]
fn project_activity_waits_for_inventory_from_the_reconnected_owner() {
    use gwt::protocol::{ProjectActivity, ProjectOwnerHealthState, ProjectOwnerHealthView};
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut runtime = aggregate_test_runtime(temp.path());
    let context = runtime.project_context("a").unwrap();
    at_work(&mut runtime, "a::agent", WindowProcessStatus::Running);
    let activity = |runtime: &AppRuntime| runtime.phone_project_tasks(&context.project_key).1;
    let running = ProjectActivity::Running { count: 1 };
    assert_eq!(activity(&runtime), running);
    let health = |state| ProjectOwnerHealthView {
        project_key: context.project_key.to_string(),
        state,
        recovery_id: None,
        record_repair: None,
        detail: None,
    };
    let state = runtime.project_state_mut(&context).unwrap();
    state.project_owner_connection_id = 2;
    state.project_owner_health = Some(health(ProjectOwnerHealthState::Degraded));
    assert_eq!(activity(&runtime), ProjectActivity::Unavailable);
    runtime.project_state_mut(&context).unwrap().project_owner_health =
        Some(health(ProjectOwnerHealthState::Healthy));
    assert_eq!(activity(&runtime), ProjectActivity::Unavailable);
    runtime.project_state_mut(&context).unwrap().activity_inventory_connection_id = Some(2);
    assert_eq!(activity(&runtime), ProjectActivity::Unavailable, "no stale agent count");
    runtime.runtimes.get_mut("a::agent").unwrap().activity_connection_id = Some(2);
    assert_eq!(activity(&runtime), running);
}

/// The Project Manager has its own place. The saved window does not carry
/// `is_pm`, so the list used to show it as a task named "Claude Code".
#[test]
fn a_starting_or_running_project_manager_is_no_task() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut runtime = aggregate_test_runtime(temp.path());
    let tab = &mut runtime.tabs[0];
    let (tab_id, root) = (tab.id.clone(), tab.project_root.clone());
    let mut persisted = tab.workspace.persisted().clone();
    let mut pm = sample_window("pm", WindowPreset::Agent, WindowProcessStatus::Running);
    pm.session_id = Some("pm-session".into());
    persisted.windows = vec![pm];
    tab.workspace = WindowRegistry::from_persisted(persisted);
    let window = combined_window_id(&tab_id, "pm");
    let listed = |runtime: &mut AppRuntime| {
        runtime.sent_side_list = None;
        let list = change(runtime).expect("the first list");
        let tasks = list["tasks"].as_array().unwrap().clone();
        tasks.iter().any(|task| task["window_id"] == window)
    };
    assert!(listed(&mut runtime), "an agent is a task");

    let state = runtime.project_state_for_root_mut(&root).unwrap();
    state
        .pending_pm_launches
        .insert(window.clone(), root.clone());
    assert!(!listed(&mut runtime), "a starting PM is no task");

    let state = runtime.project_state_for_root_mut(&root).unwrap();
    state.pending_pm_launches.clear();
    state.pm_sessions.insert(root, "pm-session".into());
    assert!(!listed(&mut runtime), "a running PM is no task");
}

#[test]
fn a_task_is_one_issue_and_shows_its_most_pressing_agent() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut runtime = aggregate_test_runtime(temp.path());
    let tab = &mut runtime.tabs[0];
    let mut persisted = tab.workspace.persisted().clone();
    let mut second = sample_window("second", WindowPreset::Agent, WindowProcessStatus::Waiting);
    second.linked_issue_number = Some(42);
    let mut pm = sample_window("pm", WindowPreset::Agent, WindowProcessStatus::Error);
    pm.session_id = Some("resident-pm".into());
    persisted.windows[0].linked_issue_number = Some(42);
    persisted.windows.extend([second, pm]);
    tab.workspace = WindowRegistry::from_persisted(persisted);
    let root = tab.project_root.clone();
    register_pm(&mut runtime, &root);
    at_work(&mut runtime, "a::second", WindowProcessStatus::Waiting);
    let mut inbox = [
        (42, gwt::MonitorInboxState::AgentFailed),
        (43, gwt::MonitorInboxState::NeedsHuman),
        (44, gwt::MonitorInboxState::LaunchFailed),
        (45, gwt::MonitorInboxState::Queued),
        (46, gwt::MonitorInboxState::AwaitingVerification),
        (47, gwt::MonitorInboxState::AwaitingVerification),
    ]
    .map(|(number, state)| pm_wake_inbox_item(number, state));
    // issue-completion-settlement FR-034: only the person can check it.
    inbox[4].own_checks = 1;
    runtime.replace_knowledge_monitor_snapshot(&root, &inbox);
    starts_tasks(&runtime, true, &[]);

    let list = change(&mut runtime).unwrap();
    let key = list["projects"][0]["project_key"].as_str().unwrap();
    let tasks: Vec<_> = list["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|task| task["project_key"] == key)
        .map(|task| {
            (
                task["issue_number"].as_u64().unwrap(),
                task["title"].as_str().unwrap(),
                task["state"].as_str().unwrap(),
                task["window_id"].as_str(),
            )
        })
        .collect();
    assert_eq!(
        tasks,
        [
            (42, "Issue 42", "waiting", Some("a::second")),
            // The Project Manager looks at one that gwt gave up first.
            (43, "Issue 43", "paused", None),
            (44, "Issue 44", "error", None),
            (46, "Issue 46", "waiting", None),
        ]
    );
    assert_eq!(list["projects"][0]["error"], true);
    assert_eq!(list["projects"][0]["running"], 0);
}

/// A rehearsal: a task that was stopped once and finished later stayed
/// "stopped" in the list for good, because of its first agent's window.
#[test]
fn a_finished_task_is_not_shown_as_stopped_for_an_earlier_agent() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut runtime = aggregate_test_runtime(temp.path());
    for (first, later, shown) in [
        (
            WindowProcessStatus::Stopped,
            WindowProcessStatus::Idle,
            "idle",
        ),
        (
            WindowProcessStatus::Idle,
            WindowProcessStatus::Stopped,
            "stopped",
        ),
        (
            WindowProcessStatus::Waiting,
            WindowProcessStatus::Idle,
            "waiting",
        ),
    ] {
        for reversed in [false, true] {
            let mut windows =
                [("first", first, 1_000), ("later", later, 2_000)].map(|(id, status, started)| {
                    let mut window = sample_window(id, WindowPreset::Agent, status);
                    window.linked_issue_number = Some(42);
                    window.runtime_started_at_ms = Some(started);
                    window
                });
            if reversed {
                windows.reverse();
            }
            let tab = &mut runtime.tabs[0];
            let mut persisted = tab.workspace.persisted().clone();
            persisted.windows = windows.to_vec();
            tab.workspace = WindowRegistry::from_persisted(persisted);
            if first == WindowProcessStatus::Waiting && !reversed {
                at_work(&mut runtime, "a::first", first);
            }
            runtime.sent_side_list = None;
            let list = change(&mut runtime).expect("the whole list");
            let tasks = list["tasks"].as_array().unwrap();
            let task = tasks.iter().find(|task| task["issue_number"] == 42);
            assert_eq!(task.unwrap()["state"], shown);
        }
    }
    // The last round ended with a waiting and an idle agent. Now both ended.
    close_test_owner_runtime(&mut runtime, "a::first");
    for (merged, listed) in [(false, true), (true, false)] {
        let tab = &mut runtime.tabs[0];
        let mut persisted = tab.workspace.persisted().clone();
        for window in &mut persisted.windows {
            window.status = WindowProcessStatus::Stopped;
        }
        tab.workspace = WindowRegistry::from_persisted(persisted);
        let root = tab.project_root.clone();
        let state = if merged {
            gwt::MonitorInboxState::Merged
        } else {
            gwt::MonitorInboxState::Launched
        };
        runtime.replace_knowledge_monitor_snapshot(&root, &[pm_wake_inbox_item(42, state)]);
        runtime.sent_side_list = None;
        let list = change(&mut runtime).expect("the whole list");
        let mut tasks = list["tasks"].as_array().unwrap().iter();
        assert_eq!(tasks.any(|task| task["issue_number"] == 42), listed);
    }
}

/// decision-queue FR-019: what gwt goes on with by itself needs nobody, and a
/// decision needs the person whatever the agent does meanwhile.
#[test]
fn only_what_waits_for_the_person_needs_them() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut runtime = aggregate_test_runtime(temp.path());
    let root = runtime.tabs[0].project_root.clone();
    let mut persisted = runtime.tabs[0].workspace.persisted().clone();
    persisted.windows = [
        ("limit", WindowProcessStatus::Waiting, 41),
        ("asks", WindowProcessStatus::Waiting, 42),
        ("runs", WindowProcessStatus::Running, 43),
    ]
    .map(|(id, status, number)| {
        let mut window = sample_window(id, WindowPreset::Agent, status);
        window.linked_issue_number = Some(number);
        window
    })
    .into();
    runtime.tabs[0].workspace = WindowRegistry::from_persisted(persisted);
    at_work(&mut runtime, "a::asks", WindowProcessStatus::Waiting);
    at_work(&mut runtime, "a::runs", WindowProcessStatus::Running);
    let waiting = WindowProcessStatus::Waiting;
    runtime
        .window_hook_states
        .insert("a::limit".into(), waiting);
    runtime.window_details.insert(
        "a::limit".into(),
        "claude usage limit reached \u{2014} resumes after 2026-12-27T08:17:00Z".into(),
    );
    let mut inbox = [
        (44, gwt::MonitorInboxState::NeedsHuman),
        (45, gwt::MonitorInboxState::Queued),
    ]
    .map(|(number, state)| pm_wake_inbox_item(number, state));
    inbox[0].error_message = Some("stopped: wrong direction".into());
    runtime.replace_knowledge_monitor_snapshot(&root, &inbox);
    let key = runtime.project_key_for_tab("a").unwrap().to_string();
    let states = |list: &serde_json::Value| -> Vec<(u64, String)> {
        let tasks = list["tasks"].as_array().unwrap().iter();
        let own = tasks.filter(|task| task["project_key"] == key.as_str());
        let mut states: Vec<_> = own
            .map(|task| {
                let state = task["state"].as_str().unwrap().to_owned();
                (task["issue_number"].as_u64().unwrap(), state)
            })
            .collect();
        states.sort();
        states
    };
    let told = |states: &[(u64, &str)]| -> Vec<(u64, String)> {
        let states = states.iter();
        states.map(|(n, state)| (*n, (*state).into())).collect()
    };
    let list = change(&mut runtime).unwrap();
    assert_eq!(
        states(&list),
        told(&[
            (41, "paused"),
            (42, "waiting"),
            (43, "running"),
            (44, "stopped")
        ])
    );

    assert_eq!(list["projects"][0]["limit"], serde_json::Value::Null);

    let count = |runtime: &mut AppRuntime, scan, tasks: &[u64]| {
        let notes = gwt::task_state::TaskNotes {
            decisions: tasks.iter().copied().collect(),
            ..Default::default()
        };
        let tasks = [(root.clone(), notes)].into();
        let events = runtime.waiting_decisions_counted(scan, Default::default(), tasks);
        let mut lists = events.iter();
        let list = lists.find(|event| matches!(event.event, BackendEvent::SideList { .. }))?;
        Some(serde_json::to_value(&list.event).unwrap())
    };
    let list = count(&mut runtime, 1, &[43, 45]).expect("the pages hear at once");
    assert_eq!(states(&list), told(&[(43, "waiting"), (45, "waiting")]));
    assert_eq!(count(&mut runtime, 2, &[43, 45]), None);
    let list = count(&mut runtime, 3, &[]).expect("answered");
    assert_eq!(states(&list), told(&[(43, "running")]));
    assert_eq!(list["removed"], serde_json::json!([format!("{key}:45")]));
}

#[test]
fn a_page_that_connects_later_starts_from_the_list_the_others_have() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut runtime = aggregate_test_runtime(temp.path());
    let before = change(&mut runtime).unwrap();
    // This is not sent yet when the page connects.
    runtime.apply_owner_status_projection("b::agent", WindowProcessStatus::Error, None);
    let events = runtime.handle_frontend_event_in_scope(
        "later".into(),
        serde_json::from_value(serde_json::json!({"kind": "frontend_ready"})).unwrap(),
        &ClientScope::Hub,
    );
    let list = events
        .iter()
        .find(|event| matches!(event.event, BackendEvent::SideList { .. }))
        .expect("the whole list");
    assert_eq!(list.target, DispatchTarget::Client("later".into()));
    assert_eq!(serde_json::to_value(&list.event).unwrap(), before);
    assert_eq!(ids(&change(&mut runtime).unwrap()["tasks"]), ["b::agent"]);
}

#[test]
fn a_project_that_starts_tasks_by_itself_names_the_first_ones_in_line() {
    use gwt::MonitorInboxState::{Launched, Merged, Queued};
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut runtime = aggregate_test_runtime(temp.path());
    let root = runtime.tabs[0].project_root.clone();
    // #45 is at work already, and #42 waits outside of the line.
    runtime.tabs[0]
        .workspace
        .set_linked_issue_number("agent", Some(45));
    let mut inbox = vec![
        pm_wake_inbox_item(41, Merged),
        pm_wake_inbox_item(45, Launched),
    ];
    inbox.extend([42, 43, 44, 46, 47].map(|number| pm_wake_inbox_item(number, Queued)));
    runtime.replace_knowledge_monitor_snapshot(&root, &inbox);
    let queue: Vec<gwt::scheduler::SchedulerTerminalQueueEntry> = [45, 44, 43, 46, 47]
        .map(|number| {
            serde_json::from_value(serde_json::json!({"number": number, "queued_at": ""})).unwrap()
        })
        .into();
    // More projects than the Tasks screen keeps the queues of.
    for index in 0..8 {
        let other = temp.path().join(format!("other-{index}"));
        runtime.replace_knowledge_terminal_queue(&other, &[]);
    }
    starts_tasks(&runtime, false, &queue);
    let list = change(&mut runtime).unwrap();
    assert_eq!(list["projects"][0]["next"], serde_json::json!([]));

    starts_tasks(&runtime, true, &queue);
    let list = change(&mut runtime).expect("the line shows");
    assert_eq!(list["full"], false);
    assert_eq!(list["projects"].as_array().unwrap().len(), 1);
    assert_eq!(
        list["projects"][0]["next"],
        serde_json::json!([
            {"issue_number": 44, "title": "Issue 44", "position": 2},
            {"issue_number": 43, "title": "Issue 43", "position": 3},
            {"issue_number": 46, "title": "Issue 46", "position": 4},
        ])
    );
    assert_eq!(change(&mut runtime), None);
    // project-list-screen FR-005: the row counts the same line.
    let context = runtime.project_context("a").unwrap();
    let row = runtime.project_autonomy_view(&context).unwrap();
    assert_eq!(row.queued_tasks, Some(4), "#45 started");
}

/// decision-queue FR-019: the window of its agent stays open.
#[test]
fn a_task_that_gwt_gave_up_is_stuck_although_its_agent_is_still_open() {
    for (status, expected) in [
        (WindowProcessStatus::Idle, "paused"),
        (WindowProcessStatus::Stopped, "paused"),
        (WindowProcessStatus::Running, "running"),
    ] {
        let temp = tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let mut runtime = aggregate_test_runtime(temp.path());
        let root = runtime.tabs[0].project_root.clone();
        let mut persisted = runtime.tabs[0].workspace.persisted().clone();
        let mut window = sample_window("given-up", WindowPreset::Agent, status);
        window.linked_issue_number = Some(42);
        persisted.windows = vec![window];
        runtime.tabs[0].workspace = WindowRegistry::from_persisted(persisted);
        if status == WindowProcessStatus::Running {
            at_work(&mut runtime, "a::given-up", status);
        }
        let given_up = pm_wake_inbox_item(42, gwt::MonitorInboxState::NeedsHuman);
        runtime.replace_knowledge_monitor_snapshot(&root, &[given_up]);
        starts_tasks(&runtime, true, &[]);
        let list = change(&mut runtime).unwrap();
        assert_eq!(list["tasks"][0]["state"], expected, "{list}");
    }
}

/// project-list-screen FR-016.
#[test]
fn a_project_whose_agents_all_wait_for_a_limit_says_until_when() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut runtime = aggregate_test_runtime(temp.path());
    let mut persisted = runtime.tabs[0].workspace.persisted().clone();
    persisted.windows = [("late", 41), ("early", 42), ("unknown", 43)]
        .map(|(id, number)| {
            let mut window = sample_window(id, WindowPreset::Agent, WindowProcessStatus::Waiting);
            window.linked_issue_number = Some(number);
            window
        })
        .into();
    runtime.tabs[0].workspace = WindowRegistry::from_persisted(persisted);
    for (id, until) in [
        ("late", "resumes after 2026-12-27T09:00:00Z"),
        ("early", "resumes after 2026-12-27T08:17:00Z"),
        ("unknown", "reset time unknown"),
    ] {
        let detail = format!("claude usage limit reached \u{2014} {until}");
        runtime.window_details.insert(format!("a::{id}"), detail);
    }
    let list = change(&mut runtime).unwrap();
    assert_eq!(
        list["projects"][0]["limit"],
        serde_json::json!({ "returns_at": "2026-12-27T08:17:00Z" })
    );
}

/// project-list-screen FR-010: gwt starts no more than the number of this
/// computer, and an agent that waits is one of them.
#[test]
fn an_agent_that_waits_keeps_its_place() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut runtime = aggregate_test_runtime(temp.path());
    let mut persisted = runtime.tabs[0].workspace.persisted().clone();
    let waiting = |id: &str| {
        let mut window = sample_window(id, WindowPreset::Agent, WindowProcessStatus::Waiting);
        window.linked_issue_number = Some(42);
        window
    };
    // One without a process is what an earlier run of gwt left.
    persisted.windows = vec![waiting("asks"), waiting("left")];
    runtime.tabs[0].workspace = WindowRegistry::from_persisted(persisted);
    runtime.rebuild_window_lookup();
    insert_test_pane_runtime(&mut runtime, "a::asks");
    runtime.runtimes.get_mut("a::asks").unwrap().status = WindowProcessStatus::Waiting;
    let list = change(&mut runtime).unwrap();
    let project = &list["projects"][0];
    assert_eq!(
        (&project["running"], &project["places"]),
        (&0.into(), &1.into())
    );
    // A review that only starts can be put off again.
    let review = "a::asks".to_string();
    runtime.scheduler_review_dispatch_windows.insert(review);
    for (status, places) in [
        (WindowProcessStatus::Starting, 0),
        (WindowProcessStatus::Running, 1),
    ] {
        runtime.runtimes.get_mut("a::asks").unwrap().status = status;
        let list = change(&mut runtime).unwrap();
        assert_eq!(list["projects"][0]["places"], places);
    }
    close_test_owner_runtime(&mut runtime, "a::asks");
    let list = change(&mut runtime).expect("the place is free");
    assert_eq!(list["projects"][0]["places"], 0);
}

#[test]
fn a_pm_that_failed_is_told_apart_from_a_failed_task() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut runtime = aggregate_test_runtime(temp.path());
    let tab = &mut runtime.tabs[0];
    let mut persisted = tab.workspace.persisted().clone();
    let mut pm = sample_window("pm", WindowPreset::Agent, WindowProcessStatus::Error);
    pm.session_id = Some("resident-pm".into());
    pm.dynamic_title_detail = Some(gwt::pm_registry::PM_WORKTREE_BRANCH.into());
    persisted.windows.push(pm);
    tab.workspace = WindowRegistry::from_persisted(persisted);
    let root = tab.project_root.clone();
    register_pm(&mut runtime, &root);
    let list = change(&mut runtime).unwrap();
    assert_eq!(list["projects"][0]["pm_error"], true);
    assert_eq!(list["projects"][0]["error"], false);
    assert_eq!(list["projects"][1]["pm_error"], false);
    assert_eq!(list["projects"][1]["pm"], "stopped");
    assert_eq!(
        list["pm"],
        serde_json::Value::Null,
        "no PM for all projects"
    );
}

/// A PM whose place another conversation took keeps its window. Only that of the
/// one at work is known by its session.
#[test]
fn the_window_of_an_earlier_pm_is_no_task() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut runtime = aggregate_test_runtime(temp.path());
    let tab = &mut runtime.tabs[0];
    let mut persisted = tab.workspace.persisted().clone();
    for (id, status) in [
        ("ended", WindowProcessStatus::Stopped),
        ("failed", WindowProcessStatus::Error),
    ] {
        let mut window = sample_window(id, WindowPreset::Agent, status);
        window.title = gwt::pm_registry::PM_WORKTREE_BRANCH.into();
        window.session_id = Some(format!("{id}-pm"));
        persisted.windows.push(window);
    }
    tab.workspace = WindowRegistry::from_persisted(persisted);
    let list = change(&mut runtime).unwrap();
    assert_eq!(ids(&list["tasks"]), ["a::agent", "b::agent"]);
    assert_eq!(list["projects"][0]["error"], false);
    assert_eq!(list["projects"][0]["pm_error"], false);
}

/// FR-045: a chosen mark reaches every page with the list, stays after a
/// restart, and belongs to one open project only.
#[test]
fn a_chosen_mark_is_saved_for_its_project_and_sent_to_every_page() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut runtime = aggregate_test_runtime(temp.path());
    let first = change(&mut runtime).unwrap();
    assert!(first["projects"][0].get("mark").is_none());
    let set = |runtime: &mut AppRuntime, tab: &str, mark: Option<&str>| {
        let events = runtime.handle_frontend_event_in_scope(
            "page".into(),
            serde_json::from_value(serde_json::json!({"kind": "set_project_mark", "mark": mark}))
                .unwrap(),
            &ClientScope::Project(runtime.project_key_for_tab(tab).unwrap().clone()),
        );
        let events: Vec<_> = events
            .iter()
            .map(|event| serde_json::to_value(&event.event).unwrap())
            .collect();
        assert_eq!(events[0]["kind"], "project_mark");
        (events[0]["error"].clone(), events.get(1).cloned())
    };

    let (error, list) = set(&mut runtime, "a", Some(" gx "));
    assert!(error.is_null());
    let list = list.expect("the change for every page");
    assert_eq!(list["projects"].as_array().unwrap().len(), 1);
    assert_eq!(list["projects"][0]["mark"], "GX");
    assert_eq!(change(&mut runtime), None, "it was sent already");

    let (error, list) = set(&mut runtime, "b", Some("GX"));
    assert!(error.as_str().unwrap().contains("already has this mark"));
    assert!(list.is_none());
    for refused in ["", "  ", "abc", "a b"] {
        assert!(
            set(&mut runtime, "b", Some(refused)).0.is_string(),
            "{refused:?}"
        );
    }
    assert!(set(&mut runtime, "b", Some("🗓️")).0.is_null());

    let saved = || {
        gwt_config::Settings::load_from_path(&gwt_core::paths::gwt_config_path())
            .unwrap()
            .project_marks
    };
    assert_eq!(saved().len(), 2);
    assert!(set(&mut runtime, "a", None).0.is_null());
    assert_eq!(saved().into_values().collect::<Vec<_>>(), ["🗓️"]);
}

/// FR-046: a chosen picture is kept as gwt's own copy, reaches every page with
/// the list, and leaves with its copy once letters or the automatic mark come back.
#[test]
fn a_chosen_picture_is_kept_for_its_project_until_another_mark_is_chosen() {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut runtime = aggregate_test_runtime(temp.path());
    change(&mut runtime).unwrap();
    let set = |runtime: &mut AppRuntime, tab: &str, chosen: serde_json::Value| {
        let mut event = serde_json::json!({"kind": "set_project_mark"});
        event
            .as_object_mut()
            .unwrap()
            .extend(chosen.as_object().unwrap().clone());
        let events = runtime.handle_frontend_event_in_scope(
            "page".into(),
            serde_json::from_value(event).unwrap(),
            &ClientScope::Project(runtime.project_key_for_tab(tab).unwrap().clone()),
        );
        let events: Vec<_> = events
            .iter()
            .map(|event| serde_json::to_value(&event.event).unwrap())
            .collect();
        (events[0]["error"].clone(), events.get(1).cloned())
    };
    let png = |shade: u8| {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(128, 128, image::Rgba([shade, 0, 0, 255]))
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        STANDARD.encode(bytes.into_inner())
    };
    let copies = || {
        std::fs::read_dir(gwt::project_pictures::directory())
            .map(|files| files.count())
            .unwrap_or_default()
    };

    assert!(set(&mut runtime, "a", serde_json::json!({"mark": "gx"}))
        .0
        .is_null());
    let (error, list) = set(&mut runtime, "a", serde_json::json!({"picture": png(1)}));
    assert!(error.is_null());
    let row = &list.expect("the change for every page")["projects"][0];
    assert_eq!(row["mark"], "GX", "the letters wait under the picture");
    let address = row["picture"].as_str().unwrap().to_string();
    let name = address.strip_prefix("/project-pictures/").unwrap();
    assert!(
        gwt::project_pictures::file(&gwt::project_pictures::directory(), name)
            .unwrap()
            .is_file()
    );

    // Two projects with one picture share the copy.
    assert!(
        set(&mut runtime, "b", serde_json::json!({"picture": png(1)}))
            .0
            .is_null()
    );
    assert_eq!(copies(), 1);
    assert!(
        set(&mut runtime, "a", serde_json::json!({"picture": png(2)}))
            .0
            .is_null()
    );
    assert_eq!(copies(), 2, "the other project still uses the first one");

    let (error, list) = set(
        &mut runtime,
        "a",
        serde_json::json!({"picture": "nonsense"}),
    );
    assert!(error.is_string());
    assert!(list.is_none());
    let (_, list) = set(&mut runtime, "a", serde_json::json!({"mark": "gy"}));
    let row = &list.unwrap()["projects"][0];
    assert_eq!(
        (&row["mark"], row.get("picture")),
        (&serde_json::json!("GY"), None)
    );
    assert!(set(&mut runtime, "b", serde_json::json!({"mark": null}))
        .0
        .is_null());
    assert_eq!(copies(), 0);
    let saved = gwt_config::Settings::load_from_path(&gwt_core::paths::gwt_config_path()).unwrap();
    assert!(saved.project_pictures.is_empty());
}

/// Its reason shows in the PM tab, and the next start takes its place.
#[test]
fn a_project_manager_that_could_not_start_is_no_task() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut runtime = aggregate_test_runtime(temp.path());
    let tab = &mut runtime.tabs[0];
    let mut persisted = tab.workspace.persisted().clone();
    persisted.windows.push(sample_window(
        "pm",
        WindowPreset::Agent,
        WindowProcessStatus::Error,
    ));
    tab.workspace = WindowRegistry::from_persisted(persisted);
    let (id, root) = (combined_window_id(&tab.id, "pm"), tab.project_root.clone());
    let state = runtime.project_state_for_root_mut(&root).unwrap();
    state.failed_pm_windows.insert(id);
    let list = change(&mut runtime).unwrap();
    assert_eq!(list["projects"][0]["pm_error"], true);
    assert!(!list["tasks"].to_string().contains("::pm\""));
}

/// FR-051: a project that was closed for weeks listed a hundred red tasks. A
/// stop ends its agent, which then read as a failure, and every old failure
/// stayed one for good.
#[test]
fn what_was_stopped_or_failed_long_ago_is_no_error_now() {
    use gwt::MonitorInboxState::{AgentFailed, LaunchFailed, Merged, NeedsHuman, Queued};
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut runtime = aggregate_test_runtime(temp.path());
    let root = runtime.tabs[0].project_root.clone();
    let now = u64::try_from(gwt_core::timestamp::UtcTimestamp::now().timestamp_millis()).unwrap();
    let old = now - 15 * 24 * 60 * 60 * 1000;
    let mut persisted = runtime.tabs[0].workspace.persisted().clone();
    persisted.windows = [
        ("stopped", 41, old),
        ("failed", 42, old),
        ("new", 43, now - 60_000),
        ("landed", 44, now - 60_000),
        ("alone", 0, old),
        ("held", 46, old),
        ("again", 47, old),
    ]
    .map(|(id, number, started)| {
        let mut window = sample_window(id, WindowPreset::Agent, WindowProcessStatus::Error);
        window.linked_issue_number = (number > 0).then_some(number);
        window.runtime_started_at_ms = Some(started);
        window
    })
    .into();
    runtime.tabs[0].workspace = WindowRegistry::from_persisted(persisted);
    let mut inbox = [
        (41, NeedsHuman),
        (42, AgentFailed),
        (43, AgentFailed),
        (44, Merged),
        (45, LaunchFailed),
        (46, NeedsHuman),
        (47, Queued),
        (48, LaunchFailed),
    ]
    .map(|(number, state)| pm_wake_inbox_item(number, state));
    inbox[0].error_message = Some("stopped: not now".into());
    inbox[7].error_message = Some("stopped: twice".into());
    runtime.replace_knowledge_monitor_snapshot(&root, &inbox);
    let told = |runtime: &mut AppRuntime, enabled| {
        starts_tasks(runtime, enabled, &[]);
        runtime.sent_side_list = None;
        let list = change(runtime).expect("the whole list");
        let key = list["projects"][0]["project_key"].clone();
        let tasks = list["tasks"].as_array().unwrap().iter();
        let own = tasks.filter(|task| task["project_key"] == key);
        let mut rows: Vec<_> = own
            .map(|task| {
                let state = task["state"].as_str().unwrap().to_string();
                let recent = task["recent"].as_bool().unwrap();
                (task["issue_number"].as_u64().unwrap_or(0), state, recent)
            })
            .collect();
        rows.sort();
        (rows, list["projects"][0]["error"].as_bool().unwrap())
    };
    let row = |number, state: &str, recent| (number, state.to_string(), recent);

    // Nothing goes on by itself: only what failed lately is told as a failure.
    let (rows, error) = told(&mut runtime, false);
    assert_eq!(
        rows,
        [
            row(0, "stopped", false),
            row(41, "stopped", false),
            row(42, "stopped", false),
            row(43, "error", true),
            row(45, "stopped", false),
            row(46, "stopped", false),
            row(47, "stopped", false),
            row(48, "stopped", false),
        ]
    );
    assert!(error, "the new one");

    // gwt and its Project Manager go on with what failed.
    let (rows, _) = told(&mut runtime, true);
    assert_eq!(
        rows,
        [
            row(0, "stopped", false),
            row(41, "stopped", false),
            row(42, "error", true),
            row(43, "error", true),
            row(45, "error", true),
            row(46, "paused", true),
            row(47, "stopped", false),
            row(48, "stopped", false),
        ]
    );
}

/// FR-051: an agent can work for days before it fails.
#[test]
fn a_failure_counts_from_when_the_agent_ended() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut runtime = aggregate_test_runtime(temp.path());
    let state = |list: &serde_json::Value| {
        let tasks = list["tasks"].as_array().unwrap();
        let task = tasks.iter().find(|task| task["id"] == "b::agent").unwrap();
        (task["state"].clone(), task["recent"].clone())
    };
    at_work(&mut runtime, "b::agent", WindowProcessStatus::Running);
    let list = change(&mut runtime).unwrap();
    assert_eq!(state(&list), ("running".into(), true.into()));
    runtime.runtimes.remove("b::agent");
    runtime.apply_owner_status_projection("b::agent", WindowProcessStatus::Error, None);
    let list = change(&mut runtime).unwrap();
    assert_eq!(state(&list), ("error".into(), true.into()));
    let three_days = 3 * 24 * 60 * 60 * 1000;
    let rest = runtime.agent_rests.get_mut("b::agent").unwrap();
    rest.since_ms = rest.since_ms.map(|at| at - three_days);
    let list = change(&mut runtime).expect("it is no news any more");
    assert_eq!(state(&list), ("stopped".into(), false.into()));
    assert_eq!(list["projects"][0]["error"], false);
}

/// FR-052: gwt restarted after the agents ended. Their records say when they
/// worked last, and until they are read nothing old is told as news.
#[test]
fn a_restart_does_not_make_what_failed_today_old() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut runtime = aggregate_test_runtime(temp.path());
    let (proxy, recorded) = AppEventProxy::stub();
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    (runtime.proxy, runtime.blocking_tasks) = (proxy, spawner);
    let now = gwt_core::timestamp::UtcTimestamp::now();
    let mut persisted = runtime.tabs[0].workspace.persisted().clone();
    persisted.windows = [("today", 41, 1), ("old", 42, 15 * 24), ("lost", 43, 0)]
        .map(|(id, number, hours)| {
            let mut window = sample_window(id, WindowPreset::Agent, WindowProcessStatus::Error);
            window.linked_issue_number = Some(number);
            window.session_id = Some(id.into());
            assert_eq!(window.runtime_started_at_ms, None, "no window keeps it");
            if hours > 0 {
                let agent = gwt_agent::AgentId::Codex;
                let mut session = gwt_agent::Session::new(temp.path(), "work", agent);
                session.id = id.into();
                session.last_activity_at = now - time::Duration::hours(hours);
                session.save(&runtime.sessions_dir).unwrap();
            }
            window
        })
        .into();
    runtime.tabs[0].workspace = WindowRegistry::from_persisted(persisted);
    let states = |list: &serde_json::Value| {
        let tasks = list["tasks"].as_array().unwrap().iter();
        let mut own: Vec<_> = tasks
            .filter(|task| task["issue_number"].is_u64())
            .map(|task| {
                let state = task["state"].as_str().unwrap().to_string();
                (task["issue_number"].as_u64().unwrap(), state)
            })
            .collect();
        own.sort();
        own
    };
    let row = |number, state: &str| (number, state.to_string());

    let first = change(&mut runtime).unwrap();
    assert_eq!(
        states(&first),
        [row(41, "stopped"), row(42, "stopped"), row(43, "stopped")]
    );
    let read = |runtime: &mut AppRuntime| {
        for task in std::mem::take(&mut *tasks.lock().unwrap()) {
            task();
        }
        let events = std::mem::take(&mut *recorded.lock().unwrap());
        let since = events.into_iter().find_map(|event| match event {
            UserEvent::AgentRestsRead(since) => Some(since),
            _ => None,
        })?;
        let mut told = runtime.agent_rests_read(since).into_iter();
        let list = told.find(|event| matches!(event.event, BackendEvent::SideList { .. }));
        Some(serde_json::to_value(&list?.event).unwrap())
    };
    let told = read(&mut runtime).expect("the records are read off the event loop");
    assert_eq!(
        states(&told),
        [row(41, "error")],
        "only the new one changed"
    );
    let counts = runtime.side_list_counts();
    let key = runtime.project_key_for_tab("a").unwrap().to_string();
    assert_eq!(counts[&key], (0, 1), "the tray counts it too");

    assert_eq!(change(&mut runtime), None);
    assert!(read(&mut runtime).is_none(), "each record is read once");

    // Another Session in the same window has a time of its own.
    let mut persisted = runtime.tabs[0].workspace.persisted().clone();
    persisted.windows[1].session_id = Some("today".into());
    runtime.tabs[0].workspace = WindowRegistry::from_persisted(persisted);
    change(&mut runtime);
    let told = read(&mut runtime).expect("its record is read");
    assert_eq!(states(&told), [row(42, "error")]);
}

/// FR-052: a start that failed has no agent. Its last try says when.
#[test]
fn a_start_that_failed_today_is_new_without_an_agent() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut runtime = aggregate_test_runtime(temp.path());
    let root = runtime.tabs[0].project_root.clone();
    let inbox =
        [51, 52, 53].map(|number| pm_wake_inbox_item(number, gwt::MonitorInboxState::LaunchFailed));
    runtime.replace_knowledge_monitor_snapshot(&root, &inbox);
    starts_tasks(&runtime, false, &[]);
    let now = gwt_core::timestamp::UtcTimestamp::now();
    let failed = |number: u64, days: &[i64]| {
        let tries: Vec<_> = (days.iter().zip(1..))
            .map(|(days, one)| {
                let at = (now - time::Duration::days(*days)).to_rfc3339();
                serde_json::json!({"number": one, "failed_at": at, "reason": "no start"})
            })
            .collect();
        serde_json::from_value(serde_json::json!({
            "issue_number": number, "phase": "idle", "attempts": days.len(),
            "needs_human": false, "tries": tries,
        }))
        .unwrap()
    };
    let context = runtime.project_context("a").unwrap();
    let state = runtime.project_state(&context).unwrap();
    let mut status = state.scheduler_status_cache.borrow_mut();
    status.as_mut().unwrap().autonomous_issues = vec![failed(51, &[9, 0]), failed(52, &[9])];
    drop(status);
    let list = change(&mut runtime).unwrap();
    let tasks = list["tasks"].as_array().unwrap().iter();
    let mut rows: Vec<_> = tasks
        .filter_map(|task| Some((task["issue_number"].as_u64()?, task["state"].as_str()?)))
        .collect();
    rows.sort();
    assert_eq!(rows, [(51, "error"), (52, "stopped"), (53, "stopped")]);
}

/// FR-052: the pages ask gwt about a task, and `recent.js` about the rest.
#[test]
fn the_pages_and_gwt_agree_on_what_is_recent() {
    let page = include_str!("../../../web/recent.js");
    assert_eq!(gwt::task_state::RECENT_MS, 3 * 24 * 60 * 60 * 1000);
    assert!(page.contains("export const RECENT_MS = 3 * 24 * 60 * 60 * 1000;"));
}

/// issue-window-sole-work-surface FR-067: the Tasks screen knows the window of
/// an earlier PM by the same branch.
#[test]
fn the_tasks_screen_knows_the_branch_of_a_pm() {
    let page = include_str!("../../../web/tasks-view.js");
    let branch = gwt::pm_registry::PM_WORKTREE_BRANCH;
    assert!(page.contains(&format!("export const PM_BRANCH = \"{branch}\";")));
}

/// task-site FR-021: the picture of a task shows its record, and a look at the
/// gate that finds nothing new sends nothing.
#[test]
fn a_task_at_work_brings_what_its_picture_shows() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut runtime = aggregate_test_runtime(temp.path());
    let context = runtime.project_context("a").unwrap();
    let mut persisted = runtime.tabs[0].workspace.persisted().clone();
    let mut reviewer = sample_window(
        "reviewer",
        WindowPreset::Agent,
        WindowProcessStatus::Running,
    );
    reviewer.linked_issue_number = Some(42);
    reviewer.session_id = Some("reads".into());
    persisted.windows[0].linked_issue_number = Some(42);
    persisted.windows[0].session_id = Some("writes".into());
    // An earlier try, whose branch still holds commits.
    let mut earlier = persisted.windows[0].clone();
    (earlier.id, earlier.session_id) = ("earlier".into(), Some("gave up".into()));
    earlier.status = WindowProcessStatus::Stopped;
    persisted.windows.push(earlier);
    persisted.windows.insert(0, reviewer);
    runtime.tabs[0].workspace = WindowRegistry::from_persisted(persisted);
    at_work(&mut runtime, "a::agent", WindowProcessStatus::Running);
    at_work(&mut runtime, "a::reviewer", WindowProcessStatus::Running);
    runtime
        .scheduler_review_dispatch_windows
        .insert("a::reviewer".into());
    let task = |runtime: &mut AppRuntime| {
        runtime.sent_side_list = None;
        change(runtime).unwrap()["tasks"][0].clone()
    };
    let bare = task(&mut runtime);
    for field in ["labels", "commits", "record"] {
        assert!(bare.get(field).is_none(), "{field} is not known yet");
    }

    let inbox = [42, 43].map(|number| pm_wake_inbox_item(number, gwt::MonitorInboxState::Launched));
    runtime.replace_knowledge_monitor_snapshot(&context.project_root, &inbox);
    starts_tasks(&runtime, true, &[]);
    let record = |scans: u32| {
        serde_json::from_value(serde_json::json!({
            "issue_number": 42, "phase": "reviewing", "attempts": 1, "needs_human": false,
            "conditions": {"met": 2, "total": 5}, "sent_back": 1,
            "gate_hold": {"reason": "checks failed", "since": "2026-12-31T00:00:00Z",
                "scans": scans, "failed_checks": {"Test": "https://example.com/1"}},
            "review_failure": {"reviewed_sha": "abc", "criteria": [], "findings": ["no test"]},
        }))
        .unwrap()
    };
    let found = |runtime: &AppRuntime, scans| {
        let state = runtime.project_state(&context).unwrap();
        let mut status = state.scheduler_status_cache.borrow_mut();
        status.as_mut().unwrap().autonomous_issues = vec![record(scans)];
    };
    found(&runtime, 1);
    let roster = |commits: &[(&str, u32)]| {
        let facts = |ahead| serde_json::json!({"branch": null, "ahead_of_base": ahead, "model": null, "provider": "codex", "last_action": null, "elapsed_seconds": null, "warning_count": null});
        let by_session: serde_json::Map<_, _> = (commits.iter())
            .map(|(session, ahead)| (session.to_string(), facts(ahead)))
            .collect();
        let roster = serde_json::from_value(serde_json::json!({
            "project_key": context.project_key.as_str(), "revision": 1, "members": [], "capacity": 1,
            "past_contributors": [], "past_complete": true, "by_session": by_session,
        }));
        OutboundEvent::reply(
            "page",
            BackendEvent::AgentRoster {
                roster: roster.unwrap(),
                request_id: None,
            },
        )
    };
    runtime.note_agent_roster_response(
        &context,
        &[roster(&[("writes", 0), ("reads", 9), ("gave up", 4)])],
    );

    let known = task(&mut runtime);
    assert_eq!(known["labels"], serde_json::json!(["auto-merge"]));
    assert_eq!(
        known["commits"], 0,
        "those of the agent at work, and a reviewer has none"
    );
    assert_eq!(
        known["record"],
        serde_json::json!({
            "phase": "reviewing",
            "conditions": {"met": 2, "total": 5},
            "gate_hold": {"reason": "checks failed", "failed_checks": {"Test": true}},
            "review_failure": {"reviewed_sha": "abc"},
        })
    );
    found(&runtime, 2);
    assert_eq!(change(&mut runtime), None, "the gate was only read again");

    runtime.note_agent_roster_response(&context, &[roster(&[("writes", 3)])]);
    assert_eq!(change(&mut runtime).unwrap()["tasks"][0]["commits"], 3);
    // The change is in, and the scheduler has no more on record of the task.
    let state = runtime.project_state(&context).unwrap();
    (state.scheduler_status_cache.borrow_mut().as_mut().unwrap()).autonomous_issues = vec![];
    let inbox = [42, 43].map(|number| pm_wake_inbox_item(number, gwt::MonitorInboxState::Merged));
    runtime.replace_knowledge_monitor_snapshot(&context.project_root, &inbox);
    assert_eq!(
        task(&mut runtime)["record"],
        serde_json::json!({"phase": "delivering"})
    );
    runtime.forget_commits(&context.project_root);
    assert!(change(&mut runtime).unwrap()["tasks"][0]
        .get("commits")
        .is_none());
}

/// task-site FR-020: the town comes from the list of finished tasks, off the
/// event loop, and only when that list changed.
#[test]
fn what_a_project_built_is_sent_once_when_it_changes() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut runtime = aggregate_test_runtime(temp.path());
    let (proxy, recorded) = AppEventProxy::stub();
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    (runtime.proxy, runtime.blocking_tasks) = (proxy, spawner);
    let root = runtime.tabs[0].project_root.clone();
    let records =
        gwt::scheduler_prefs_path_for_repo_path(&root).with_file_name("work-results.jsonl");
    std::fs::create_dir_all(records.parent().unwrap()).unwrap();
    let landed = |number: u64, day: u32| {
        [("started", ""), ("landed", "")].map(|(event, _)| {
            serde_json::json!({"issue_number": number, "at": format!("2026-01-{day:02}T00:00:00Z"), "event": event, "tool": "codex"}).to_string()
        }).join("\n") + "\n"
    };
    std::fs::write(&records, landed(5, 1)).unwrap();
    assert!(change(&mut runtime).unwrap()["projects"][0]
        .get("town")
        .is_none());

    let scan = |runtime: &mut AppRuntime| {
        runtime.scan_waiting_decisions();
        for task in std::mem::take(&mut *tasks.lock().unwrap()) {
            task();
        }
        let events = std::mem::take(&mut *recorded.lock().unwrap());
        let towns = events.into_iter().find_map(|event| match event {
            UserEvent::TownsRead(towns) => Some(towns),
            _ => None,
        })?;
        let sent = runtime.towns_read(towns);
        Some(serde_json::to_value(&sent[0].event).unwrap())
    };
    let first = scan(&mut runtime).unwrap();
    assert_eq!(first["full"], false);
    assert_eq!(first["tasks"], serde_json::json!([]));
    assert_eq!(
        first["projects"][0]["town"],
        serde_json::json!({"total": 1, "today": 0, "latest": [
            {"issue_number": 5, "title": "", "landed_at": "2026-01-01T00:00:00Z"}]})
    );
    assert_eq!(scan(&mut runtime), None, "nothing was finished since");
    assert_eq!(change(&mut runtime), None);

    std::fs::write(&records, landed(5, 1) + &landed(6, 2)).unwrap();
    let next = scan(&mut runtime).unwrap();
    assert_eq!(next["projects"][0]["town"]["total"], 2);
    assert_eq!(next["projects"][0]["town"]["latest"][0]["issue_number"], 6);
}

/// task-site FR-022: between the state and its reason, a page showed an agent
/// at its limit as one that waits for the person, or nothing at all.
#[test]
fn a_state_and_its_reason_reach_a_page_together() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut runtime = aggregate_test_runtime(temp.path());
    let reason = "Codex usage limit reached — resumes after 2026-08-22T03:46:00Z";
    let events = runtime.apply_owner_status_projection(
        "a::agent",
        WindowProcessStatus::Waiting,
        Some(reason.into()),
    );
    let told: Vec<_> = (events.iter())
        .map(|event| serde_json::to_value(&event.event).unwrap())
        .filter(|event| event.get("window_id").or(event.get("id")) == Some(&"a::agent".into()))
        .collect();
    assert_eq!(told.len(), 2);
    assert!(
        told.iter().all(|event| event["detail"] == reason),
        "{told:?}"
    );
}

/// AC-2 of Issue #9167: the screens and `scheduler.status` get the same value
/// from the same facts, whichever of the two ways they came.
#[test]
fn the_screens_and_the_status_say_the_same_of_every_task() {
    use gwt::{task_state, MonitorInboxState as Row};
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let time = || gwt_core::timestamp::UtcTimestamp::now().timestamp_millis();
    let just_now = u64::try_from(time()).unwrap();
    let mut runtime = aggregate_test_runtime(temp.path());
    let root = runtime.tabs[0].project_root.clone();
    // During restore the Issue is known only to the source Session.
    save_restore_fixture_session(&runtime.sessions_dir, "source", &root, None, Some(27));
    runtime.launch_wizard_cache = LaunchWizardMemoryCache::load(&runtime.sessions_dir);
    assert!(runtime.launch_wizard_cache.session_by_id("source").is_some());
    runtime.restore_launch_windows.insert("a::restored".into(), Some("source".into()));
    let mut persisted = runtime.tabs[0].workspace.persisted().clone();
    persisted.windows = [
        ("runs", WindowProcessStatus::Running, 1),
        ("restored", WindowProcessStatus::Running, 27),
        ("asks", WindowProcessStatus::Waiting, 2),
        ("previous", WindowProcessStatus::Error, 3),
        ("limit", WindowProcessStatus::Waiting, 3),
        ("idle", WindowProcessStatus::Idle, 4),
        ("ended", WindowProcessStatus::Error, 5),
        ("left", WindowProcessStatus::Running, 6),
        ("both", WindowProcessStatus::Error, 2),
        ("merged", WindowProcessStatus::Idle, 21),
    ]
    .map(|(id, status, number)| {
        let mut window = sample_window(id, WindowPreset::Agent, status);
        window.linked_issue_number = (number != 27).then_some(number);
        if number == 27 {
            window.session_id = None;
        }
        if id == "ended" {
            window.runtime_started_at_ms = Some(just_now);
        }
        window
    })
    .into();
    runtime.tabs[0].workspace = WindowRegistry::from_persisted(persisted);
    for (id, status) in [
        ("a::runs", WindowProcessStatus::Running),
        ("a::restored", WindowProcessStatus::Running),
        ("a::asks", WindowProcessStatus::Waiting),
        ("a::idle", WindowProcessStatus::Idle),
        ("a::merged", WindowProcessStatus::Idle),
    ] {
        at_work(&mut runtime, id, status);
    }
    let limit = "claude usage limit reached \u{2014} resumes after 2026-12-27T08:17:00Z";
    let details = [
        ("a::limit", limit),
        ("a::ended", "It broke."),
        ("a::previous", "Old failure"),
    ];
    let details = details.map(|(id, detail)| (id.to_string(), detail.to_string()));
    runtime.window_details.extend(details);
    let waiting = WindowProcessStatus::Waiting;
    runtime
        .window_hook_states
        .insert("a::limit".into(), waiting);

    let states = [
        (1, Row::Launched),
        (2, Row::Launched),
        (3, Row::Launched),
        (4, Row::Launched),
        (5, Row::Launched),
        (6, Row::Launched),
        (10, Row::Queued),
        (11, Row::NotReady),
        (12, Row::SourceExcluded),
        (13, Row::AwaitingMeasurement),
        (14, Row::AwaitingVerification),
        (15, Row::Launching),
        (16, Row::LaunchFailed),
        (17, Row::AgentFailed),
        (18, Row::BlockedByClaim),
        (19, Row::BundledWith),
        (20, Row::Skipped),
        (21, Row::Merged),
        (22, Row::Released),
        (23, Row::NeedsHuman),
        (24, Row::NeedsHuman),
        (25, Row::NotReady),
        (26, Row::Queued),
        (27, Row::Queued),
    ];
    let mut monitor = test_monitor(gwt::SchedulerConfig::default());
    let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
    monitor.inbox = states.map(|(n, state)| pm_wake_inbox_item(n, state)).into();
    let stopped = monitor
        .inbox
        .iter_mut()
        .find(|item| item.issue.number == 24);
    stopped.unwrap().error_message = Some("stopped: not now".into());
    monitor.terminal_queue_push(&[10, 26, 27], "operator", &now);
    let outside = task_state::BlockedPost {
        stuck: gwt_core::stuck_reason::StuckReason::from_blocked_body("Cause: no access"),
        at_ms: just_now,
    };
    let notes = task_state::TaskNotes {
        decisions: [26].into(),
        blocked: [(4, outside.clone()), (25, outside)].into(),
        closed: [20].into(),
    };

    let view = monitor.inbox_view_at(&now);
    runtime.replace_knowledge_monitor_snapshot(&root, &view);
    let context = runtime.project_context("a").unwrap();
    let state = runtime.project_state(&context).unwrap();
    let status = monitor.status_view();
    state.scheduler_status_cache.replace(Some(status));
    let all = [(root.clone(), notes.clone())].into();
    let events = runtime.waiting_decisions_counted(1, Default::default(), all);
    let own = |event: &&OutboundEvent| {
        event.target == DispatchTarget::Project(context.project_key.clone())
    };
    let mut told = events.iter().filter(own).map(|event| match &event.event {
        BackendEvent::TaskStandings {
            full: true, revision: 1, tasks, ..
        } => tasks.clone(),
        other => panic!("{other:?}"),
    });
    let screens = told.next().expect("the pages hear of every task");

    let snapshot = runtime.scheduler_window_snapshot_for_tab_cached("a", &now);
    monitor.record_window_snapshot(snapshot.unwrap());
    // The commands read it from the daemon, as text.
    let status = serde_json::to_string(&monitor.agent_status_at(&now)).unwrap();
    let status = serde_json::from_str(&status).unwrap();
    let now_ms = u64::try_from(time());
    let commands: BTreeMap<_, _> = task_state::of_status(&status, &notes, now_ms.unwrap())
        .into_iter()
        .map(|(number, standing)| (number, standing.into_owned()))
        .collect();
    assert_eq!(commands.len(), states.len());
    assert_eq!(commands[&27].state, task_state::TaskState::Running);
    assert_eq!(screens[&27], commands[&27], "restoring from the source Session");
    assert_eq!(screens, commands);
    // The facts were not all the same nothing.
    let words: std::collections::BTreeSet<_> = (screens.values())
        .map(|standing| serde_json::to_string(&standing.state).unwrap())
        .collect();
    assert_eq!(words.len(), 7, "{words:?}");
    assert_eq!(screens[&3].state, task_state::TaskState::Stuck);
    assert_eq!(screens[&3].reason.as_deref(), Some(limit));
    assert_eq!(screens[&3].next, Some(task_state::NextMove::Gwt));
    assert_eq!(screens[&3].pause, Some(task_state::TaskPause::Waits));

    // A page that connects later, or once more, gets what the others have, and
    // nothing is sent again while nothing changed.
    let sync = runtime.frontend_project_sync_events("late", &context);
    let mut whole = sync.into_iter().filter_map(|event| match event.event {
        BackendEvent::TaskStandings {
            full: true, revision: 1, tasks, ..
        } => Some((event.target, tasks)),
        _ => None,
    });
    let late = DispatchTarget::Client("late".into());
    assert_eq!(whole.next(), Some((late, screens)));
    assert!(runtime.side_list_change().is_empty());
    let mut fewer = view;
    fewer.retain(|item| item.issue.number != 22);
    runtime.replace_knowledge_monitor_snapshot(&root, &fewer);
    let events = runtime.side_list_change();
    let change = events.iter().find(own).expect("one is gone");
    assert!(matches!(
        &change.event,
        BackendEvent::TaskStandings { full: false, revision: 2, tasks, removed }
            if tasks.is_empty() && removed == &[22]
    ));
}

#[test]
fn tasks_outside_the_inbox_include_a_closed_record_and_a_recent_blocked_post() {
    use gwt::task_state::{BlockedPost, TaskNotes, TaskState};
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut runtime = aggregate_test_runtime(temp.path());
    let context = runtime.project_context("a").unwrap();
    let mut window = sample_window("past", WindowPreset::Agent, WindowProcessStatus::Stopped);
    window.linked_issue_number = Some(41);
    let mut persisted = runtime.tabs[0].workspace.persisted().clone();
    persisted.windows = vec![window];
    runtime.tabs[0].workspace = WindowRegistry::from_persisted(persisted);
    runtime.rebuild_window_lookup();
    let asked = runtime.tasks_out_of_the_queue(&runtime.tabs[0]);
    let notes = TaskNotes {
        closed: asked.into_iter().filter(|number| *number == 41).collect(),
        blocked: [(42, BlockedPost {
            stuck: gwt_core::stuck_reason::StuckReason::from_blocked_body("Cause: no access"),
            at_ms: u64::try_from(gwt_core::timestamp::UtcTimestamp::now().timestamp_millis()).unwrap(),
        })].into(),
        ..Default::default()
    };
    let all = [(context.project_root.clone(), notes)].into();
    let events = runtime.waiting_decisions_counted(1, Default::default(), all);
    let tasks = events.iter().find_map(|event| match &event.event {
        BackendEvent::TaskStandings { tasks, .. } if tasks.contains_key(&41) => Some(tasks),
        _ => None,
    }).unwrap();
    assert_eq!(tasks.get(&41).map(|t| t.state), Some(TaskState::Finished));
    assert_eq!(tasks.get(&42).map(|t| t.state), Some(TaskState::Stuck));
}

#[test]
fn a_paused_task_links_to_the_current_agent_in_either_window_order() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut runtime = aggregate_test_runtime(temp.path());
    let mut persisted = runtime.tabs[0].workspace.persisted().clone();
    persisted.windows = [
        ("previous", WindowProcessStatus::Error, "claude"),
        ("limit", WindowProcessStatus::Waiting, "codex"),
    ]
    .map(|(id, status, tool)| {
        let mut window = sample_window(id, WindowPreset::Agent, status);
        window.linked_issue_number = Some(9167);
        window.agent_id = Some(tool.into());
        window
    })
    .into();
    let limit = "claude usage limit reached \u{2014} resumes after 2026-12-27T08:17:00Z";
    runtime.window_details.insert("a::limit".into(), limit.into());
    runtime.window_hook_states.insert("a::limit".into(), WindowProcessStatus::Waiting);
    for _ in 0..2 {
        runtime.tabs[0].workspace = WindowRegistry::from_persisted(persisted.clone());
        runtime.rebuild_window_lookup();
        runtime.sent_side_list = None;
        let list = change(&mut runtime).unwrap();
        let row = list["tasks"].as_array().unwrap().iter()
            .find(|task| task["issue_number"] == 9167).unwrap();
        assert_eq!(row["state"], "paused");
        assert_eq!(row["window_id"], "a::limit");
        assert_eq!(row["agent_id"], "codex");
        persisted.windows.reverse();
    }
}
