//! Issue #7639 (SPEC #7007 T-021): the Home conversation on the Hub connection.

use super::*;

fn home_runtime(
    temp: &Path,
) -> (
    AppRuntime,
    Arc<Mutex<Vec<UserEvent>>>,
    BlockingTestTaskQueue,
    String,
) {
    let tab = sample_project_tab("tab-1", "Repo", temp.into(), ProjectKind::Git, &[]);
    let (mut runtime, recorded) = sample_runtime_with_events(temp, vec![tab], Some("tab-1"));
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let project_key = runtime.test_context().project_key.to_string();
    (runtime, recorded, tasks, project_key)
}

fn hub_event(runtime: &mut AppRuntime, event: serde_json::Value) -> Vec<serde_json::Value> {
    runtime
        .handle_frontend_event_in_scope(
            "home".into(),
            serde_json::from_value(event).expect("frontend event"),
            &ClientScope::Hub,
        )
        .iter()
        .map(|event| serde_json::to_value(&event.event).expect("serialize"))
        .collect()
}

#[test]
fn home_reads_the_decisions_of_an_open_project_without_its_other_reports() {
    use gwt_core::pm_report::{post_report, PmReportKind};
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    post_report(temp.path(), PmReportKind::Progress, "Work is moving.", None).unwrap();
    post_report(
        temp.path(),
        PmReportKind::Decision,
        "Ship the release?",
        None,
    )
    .unwrap();
    let (mut runtime, recorded, tasks, project_key) = home_runtime(temp.path());

    let immediate = hub_event(
        &mut runtime,
        serde_json::json!({"kind": "load_home_conversation", "request_id": 7}),
    );
    assert!(immediate.is_empty(), "the store is read off the event loop");
    let task = tasks.lock().unwrap().remove(0);
    task();

    let replies: Vec<serde_json::Value> = recorded
        .lock()
        .unwrap()
        .iter()
        .filter_map(|event| match event {
            UserEvent::Dispatch(events) => Some(events.clone()),
            _ => None,
        })
        .flatten()
        .filter(|event| event.target == DispatchTarget::Client("home".into()))
        .map(|event| serde_json::to_value(&event.event).unwrap())
        .filter(|value| value["kind"] == "home_conversation")
        .collect();
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0]["request_id"], 7);
    let project = &replies[0]["projects"][0];
    assert_eq!(project["project_key"], project_key.as_str());
    assert_eq!(project["title"], "Repo");
    assert_eq!(project["pm_available"], false);
    // Issue #7742: the decisions are the project's decision queue; a decision
    // the PM raised through a report is bridged into it.
    let decisions = project["decisions"].as_array().unwrap();
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0]["question"], "Ship the release?");
    assert_eq!(project["waiting_count"], 1);
}

fn decision_results(recorded: &Arc<Mutex<Vec<UserEvent>>>) -> Vec<serde_json::Value> {
    recorded
        .lock()
        .unwrap()
        .iter()
        .filter_map(|event| match event {
            UserEvent::Dispatch(events) => Some(events.clone()),
            _ => None,
        })
        .flatten()
        .filter(|event| event.target == DispatchTarget::Client("home".into()))
        .map(|event| serde_json::to_value(&event.event).unwrap())
        .filter(|value| value["kind"] == "decision_result")
        .collect()
}

/// Issue #7742 AC-2 / AC-4: Home answers and defers through the project's
/// decision queue. No PM is registered here, and the answer is still recorded.
#[test]
fn home_answers_and_defers_through_the_queue_without_a_pm() {
    use gwt_core::decision_queue as queue;
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let register = |target: &str| {
        queue::register(
            temp.path(),
            &queue::Registration {
                issue: Some(7742),
                kind: Some("product".into()),
                target: Some(target.into()),
                question: Some("Which storage should the queue use?".into()),
                materials: Some("Both options pass the existing tests.".into()),
                options: vec!["Keep JSON".into(), "Move to SQLite".into()],
                option_effects: Vec::new(),
                recommendation: Some("Keep JSON".into()),
                against: Some("None found".into()),
                unknowns: Some("None".into()),
                reason: None,
                session_id: Some("waiting-agent".into()),
                from_pm: false,
                ask_for_the_whole: false,
            },
        )
        .unwrap()
        .item
        .id
    };
    let (older, newer) = (register("storage"), register("ordering"));
    let (mut runtime, recorded, tasks, project_key) = home_runtime(temp.path());

    let immediate = hub_event(
        &mut runtime,
        serde_json::json!({"kind": "home_defer_decision", "project_key": project_key,
            "decision_id": newer, "request_id": 4}),
    );
    assert!(
        immediate.is_empty(),
        "the queue is written off the event loop"
    );
    tasks.lock().unwrap().remove(0)();
    let results = decision_results(&recorded);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["id"], project_key.as_str());
    assert_eq!(results[0]["request_id"], 4);
    assert_eq!(results[0]["action"], "defer");
    assert_eq!(results[0]["ok"], true);
    assert_eq!(
        results[0]["decisions"]["waiting_count"], 2,
        "deferring is not a decision"
    );
    assert_eq!(
        results[0]["decisions"]["items"][1]["id"],
        newer.as_str(),
        "deferred to the tail"
    );

    hub_event(
        &mut runtime,
        serde_json::json!({"kind": "home_answer_decision", "project_key": project_key,
            "decision_id": older, "answer": "1. Keep JSON", "request_id": 5}),
    );
    tasks.lock().unwrap().remove(0)();
    let results = decision_results(&recorded);
    assert_eq!(results[1]["action"], "answer");
    assert_eq!(results[1]["ok"], true);
    assert_eq!(results[1]["decisions"]["waiting_count"], 1);
    let pending = queue::pending_deliveries(temp.path()).unwrap();
    assert_eq!(
        pending.len(),
        1,
        "gwtd owes the answer to the waiting session"
    );
    assert!(pending[0].message.contains("1. Keep JSON"));

    // A project that is not open is refused out loud, and so is a project
    // connection borrowing the Home request.
    let refused = hub_event(
        &mut runtime,
        serde_json::json!({"kind": "home_answer_decision", "project_key": "ffffffffffffffff",
            "decision_id": newer, "answer": "x", "request_id": 6}),
    );
    assert_eq!(refused[0]["kind"], "decision_result");
    assert_eq!(refused[0]["ok"], false);
    assert!(refused[0]["error"].as_str().unwrap().contains("not open"));
    let scope = ClientScope::Project(runtime.test_context().project_key.clone());
    let replies = runtime.handle_frontend_event_in_scope(
        "project".into(),
        serde_json::from_value(serde_json::json!({"kind": "home_defer_decision",
            "project_key": project_key, "decision_id": newer, "request_id": 7}))
        .unwrap(),
        &scope,
    );
    let value = serde_json::to_value(&replies[0].event).unwrap();
    assert_eq!(value["kind"], "decision_result");
    assert_eq!(value["ok"], false);
    assert_eq!(queue::snapshot(temp.path()).unwrap().waiting_count, 1);
}

#[test]
fn home_send_is_refused_out_loud_when_no_pm_can_receive_it() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, _recorded, _tasks, project_key) = home_runtime(temp.path());

    for (key, expected) in [
        (project_key.as_str(), "No Project Manager is running"),
        ("ffffffffffffffff", "This project is not open"),
    ] {
        let replies = hub_event(
            &mut runtime,
            serde_json::json!({"kind": "home_pm_send", "project_key": key,
                "text": "Approve it\r", "request_id": 9}),
        );
        assert_eq!(replies.len(), 1, "{key}");
        assert_eq!(replies[0]["kind"], "pane_send_result");
        assert_eq!(replies[0]["ok"], false);
        assert_eq!(replies[0]["request_id"], 9);
        assert!(
            replies[0]["error"].as_str().unwrap().contains(expected),
            "{key}: {}",
            replies[0]["error"]
        );
    }
}

#[test]
fn a_project_connection_cannot_use_the_home_send() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, _recorded, _tasks, project_key) = home_runtime(temp.path());
    let scope = ClientScope::Project(runtime.test_context().project_key.clone());
    let replies = runtime.handle_frontend_event_in_scope(
        "project".into(),
        serde_json::from_value(serde_json::json!({"kind": "home_pm_send",
            "project_key": project_key, "text": "Approve it\r", "request_id": 2}))
        .unwrap(),
        &scope,
    );
    let value = serde_json::to_value(&replies[0].event).unwrap();
    assert_eq!(value["kind"], "pane_send_result");
    assert_eq!(value["ok"], false);
}

/// pm-conversation-home FR-031: a project's page reads the chat with its own
/// PM, not the conversations of every open project.
#[test]
fn a_read_that_names_a_project_returns_that_project_alone() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let tabs = ["one", "two"].map(|id| {
        let root = temp.path().join(id);
        std::fs::create_dir_all(&root).unwrap();
        sample_project_tab(id, id, root, ProjectKind::Git, &[])
    });
    // One answer in the second project's queue.
    use gwt_core::decision_queue as queue;
    let root = temp.path().join("two");
    let asked = queue::OwnerDecision {
        target: "storage",
        question: "Which storage?",
        materials: "Both pass.",
        options: &["Keep JSON", "Move to SQLite"],
        reason: "Nothing else changes.",
    };
    let asked = queue::register_owner_decision(&root, &asked, false).unwrap();
    queue::answer(&root, &asked.id, "1. Keep JSON", queue::AnsweredBy::User).unwrap();
    let (mut runtime, recorded) = sample_runtime_with_events(temp.path(), tabs.into(), Some("one"));
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let two = runtime.project_key_for_tab("two").unwrap().to_string();
    let status = gwt_core::pm_status::PmStatusInput {
        items: vec![gwt_core::pm_status::PmStatusItem {
            kind: gwt_core::pm_status::PmStatusItemKind::Working,
            text: "The guide".into(),
            started_at: gwt_core::timestamp::UtcTimestamp::now(),
        }],
        next_trigger: "The checks end".into(),
        user_action: None,
        stale_after_minutes: 15,
    };
    gwt_core::pm_status::set_status(&root, status, None).unwrap();
    let mut read = |project: Option<&str>| -> Vec<(String, usize, bool)> {
        hub_event(
            &mut runtime,
            serde_json::json!({"kind": "load_home_conversation", "request_id": 1,
                "project_key": project}),
        );
        for task in std::mem::take(&mut *tasks.lock().unwrap()) {
            task();
        }
        let replies = std::mem::take(&mut *recorded.lock().unwrap());
        replies
            .into_iter()
            .filter_map(|event| match event {
                UserEvent::Dispatch(events) => Some(events),
                _ => None,
            })
            .flatten()
            .find_map(|event| match event.event {
                BackendEvent::HomeConversation { projects, .. } => Some(projects),
                _ => None,
            })
            .expect("the conversation")
            .into_iter()
            .map(|project| {
                let present = project.pm_present.is_some();
                (project.project_key, project.answered.len(), present)
            })
            .collect()
    };
    // Home reads every project and draws neither answers nor what a PM is on.
    assert_eq!(
        read(None)
            .iter()
            .map(|(_, answers, _)| answers)
            .sum::<usize>(),
        0
    );
    assert_eq!(read(None).len(), 2);
    assert!(read(None).iter().all(|(_, _, present)| !present));
    assert_eq!(read(Some(&two)), [(two.clone(), 1, true)]);
    assert!(read(Some("ffffffffffffffff")).is_empty());
}

/// Issue #7654: a project page reads the waiting count of every open
/// project's decision queue, with no PM window, so its header and status bar
/// count what Home shows.
#[test]
fn a_project_connection_reads_the_decision_counts_without_a_pm_window() {
    use gwt_core::decision_queue as queue;
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    for target in ["storage", "ordering", "naming"] {
        queue::register(
            temp.path(),
            &queue::Registration {
                issue: Some(7654),
                kind: Some("product".into()),
                target: Some(target.into()),
                question: Some(format!("Which {target}?")),
                materials: Some("Both options work.".into()),
                options: vec!["Keep".into(), "Change".into()],
                option_effects: Vec::new(),
                recommendation: Some("Keep".into()),
                against: Some("None found".into()),
                unknowns: Some("None".into()),
                reason: None,
                session_id: Some("waiting-agent".into()),
                from_pm: false,
                ask_for_the_whole: false,
            },
        )
        .unwrap();
    }
    let (mut runtime, recorded, tasks, project_key) = home_runtime(temp.path());
    // issue-completion-settlement FR-034: a merged task to check counts too.
    let root = runtime.tabs[0].project_root.clone();
    let mut merged = [7, 8]
        .map(|number| pm_wake_inbox_item(number, gwt::MonitorInboxState::AwaitingVerification));
    merged[0].own_checks = 2;
    runtime.replace_knowledge_monitor_snapshot(&root, &merged);
    let scope = ClientScope::Project(runtime.test_context().project_key.clone());
    let immediate = runtime.handle_frontend_event_in_scope(
        "project".into(),
        serde_json::from_value(
            serde_json::json!({"kind": "load_decision_counts", "request_id": 4}),
        )
        .unwrap(),
        &scope,
    );
    assert!(
        immediate.is_empty(),
        "the queues are read off the event loop"
    );
    let task = tasks.lock().unwrap().remove(0);
    task();

    let replies: Vec<serde_json::Value> = recorded
        .lock()
        .unwrap()
        .iter()
        .filter_map(|event| match event {
            UserEvent::Dispatch(events) => Some(events.clone()),
            _ => None,
        })
        .flatten()
        .filter(|event| event.target == DispatchTarget::Client("project".into()))
        .map(|event| serde_json::to_value(&event.event).unwrap())
        .filter(|value| value["kind"] == "decision_counts")
        .collect();
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0]["request_id"], 4);
    assert_eq!(
        replies[0]["projects"],
        serde_json::json!([{"project_key": project_key, "waiting_count": 3, "checks_count": 1, "asking_count": 0}])
    );
}

/// decision-queue AC-010: an agent that asks in its terminal waits for the
/// person as a decision does, and is not counted twice.
#[test]
fn an_agent_that_asks_in_its_terminal_waits_for_the_person() {
    use gwt_core::decision_queue as queue;
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    queue::register(
        temp.path(),
        &queue::Registration {
            issue: Some(1),
            kind: Some("product".into()),
            target: Some("name".into()),
            question: Some("Which name?".into()),
            materials: Some("Both fit.".into()),
            options: vec!["Keep".into(), "Change".into()],
            option_effects: Vec::new(),
            recommendation: Some("Keep".into()),
            against: Some("None found".into()),
            unknowns: Some("None".into()),
            reason: None,
            session_id: Some("asked-the-queue".into()),
            from_pm: false,
            ask_for_the_whole: false,
        },
    )
    .unwrap();
    let (mut runtime, recorded, tasks, _) = home_runtime(temp.path());
    let root = runtime.tabs[0].project_root.clone();
    let mut persisted = empty_workspace_state();
    let waiting = WindowProcessStatus::Waiting;
    for (id, session, status) in [
        ("asks", "asks", waiting),
        ("names-what", "names-what", waiting),
        ("in-the-queue", "asked-the-queue", waiting),
        ("on-its-quota", "on-its-quota", waiting),
        ("goes-on-elsewhere", "goes-on-elsewhere", waiting),
        ("told-to-go-on", "told-to-go-on", waiting),
        ("no-account", "no-account", waiting),
        ("pm", "resident-pm", waiting),
        ("works", "works", WindowProcessStatus::Running),
        ("done", "done", WindowProcessStatus::Idle),
    ] {
        let mut window = sample_window(id, WindowPreset::Agent, status);
        window.session_id = Some(session.into());
        window.purpose_title = Some(format!("Task of {id}"));
        window.linked_issue_number = (id == "asks").then_some(42);
        persisted.windows.push(window);
        runtime
            .window_hook_states
            .insert(format!("tab-1::{id}"), status);
    }
    runtime.tabs[0].workspace = WindowRegistry::from_persisted(persisted);
    let state = runtime.project_state_for_root_mut(&root).unwrap();
    state.pm_sessions.insert(root, "resident-pm".into());
    for (id, detail) in [
        ("names-what", "Approval needed"),
        (
            "on-its-quota",
            "Claude usage limit reached — resumes after 2026-12-27T09:00:00Z",
        ),
        ("goes-on-elsewhere", "Resuming with another account"),
        (
            "told-to-go-on",
            "Provider API error (claude) HTTP 529: Overloaded. gwt tells it so in a minute.",
        ),
        (
            "no-account",
            "Waiting to resume (no signed-in account for this tool)",
        ),
    ] {
        runtime
            .window_details
            .insert(format!("tab-1::{id}"), detail.into());
    }
    runtime.rebuild_window_lookup();

    hub_event(
        &mut runtime,
        serde_json::json!({"kind": "load_home_conversation", "request_id": 1}),
    );
    let scope = ClientScope::Project(runtime.test_context().project_key.clone());
    runtime.handle_frontend_event_in_scope(
        "project".into(),
        serde_json::from_value(
            serde_json::json!({"kind": "load_decision_counts", "request_id": 2}),
        )
        .unwrap(),
        &scope,
    );
    runtime.scan_waiting_decisions();
    tasks.lock().unwrap().drain(..).for_each(|task| task());

    let recorded = recorded.lock().unwrap();
    let replies: Vec<serde_json::Value> = recorded
        .iter()
        .filter_map(|event| match event {
            UserEvent::Dispatch(events) => Some(events),
            _ => None,
        })
        .flatten()
        .map(|event| serde_json::to_value(&event.event).unwrap())
        .collect();
    let project =
        |kind: &str| &replies.iter().find(|reply| reply["kind"] == kind).unwrap()["projects"][0];
    assert_eq!(
        project("home_conversation")["asking"],
        serde_json::json!([
            {"window_id": "tab-1::asks", "issue_number": 42, "title": "Task of asks"},
            {"window_id": "tab-1::names-what", "title": "Task of names-what", "detail": "Approval needed"},
            {"window_id": "tab-1::no-account", "title": "Task of no-account",
                "detail": "It cannot go on: no signed-in account for this tool."},
        ])
    );
    let counts = project("decision_counts");
    assert_eq!(
        (&counts["waiting_count"], &counts["asking_count"]),
        (&serde_json::json!(1), &serde_json::json!(3))
    );
    let menu = recorded.iter().find_map(|event| match event {
        UserEvent::WaitingDecisionsCounted { waiting, .. } => Some(waiting.count),
        _ => None,
    });
    assert_eq!(menu, Some(4), "the menu bar counts the same");
}

/// Issue #6476 AC-032: a phone's answer goes the way Home's does, checked
/// against what waits, and only while its access is open.
#[test]
fn a_phone_reads_and_answers_only_its_own_project() {
    use gwt::mobile_project::{MobileAsk, MobileProjectRequest};
    use gwt_core::decision_queue as queue;
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let register = |target: &str| {
        queue::register(
            temp.path(),
            &queue::Registration {
                issue: Some(6476),
                kind: Some("product".into()),
                target: Some(target.into()),
                question: Some("Which name?".into()),
                materials: Some("Both fit.".into()),
                options: vec!["Keep".into(), "Rename".into()],
                option_effects: Vec::new(),
                recommendation: Some("Keep".into()),
                reason: None,
                session_id: Some("waiting-agent".into()),
                against: Some("Links to the old name break.".into()),
                unknowns: Some("None".into()),
                from_pm: false,
                ask_for_the_whole: false,
            },
        )
        .unwrap()
        .item
        .id
    };
    let (name, report) = (register("name"), register("feedback:1"));
    let (mut runtime, recorded, tasks, project_key) = home_runtime(temp.path());
    let project = gwt_core::repo_hash::ProjectKey::parse(&project_key).unwrap();
    let other = gwt_core::repo_hash::ProjectKey::parse("ffffffffffffffff").unwrap();
    let run = || tasks.lock().unwrap().drain(..).for_each(|task| task());

    let mut view = |project: &gwt_core::repo_hash::ProjectKey| {
        let (reply, mut view) = tokio::sync::mpsc::channel(1);
        let project = project.clone();
        let events = runtime.mobile_project_events(MobileProjectRequest::View { project, reply });
        assert!(events.is_empty());
        run();
        view.try_recv().ok()
    };
    assert!(view(&other).is_none(), "another project is not shown");
    let seen = view(&project).unwrap();
    assert_eq!(seen.questions.len(), 2);

    // The computer's own page on the phone may answer no more than this.
    let screen = |project, request_id, decision: &str, answer: &str, allowed: bool| {
        let event = FrontendEvent::AnswerDecision {
            id: "home".into(),
            request_id,
            decision_id: decision.into(),
            answer: answer.into(),
            sure: false,
        };
        let passed = runtime.carry_out_screen(project, "home".into(), event, move || allowed);
        assert!(passed.is_none(), "it is not answered as a page of the PC");
        run();
        let mut results = decision_results(&recorded).into_iter();
        results
            .find(|result| result["request_id"] == request_id)
            .map(|result| {
                (
                    result["error"].as_str().unwrap().to_owned(),
                    result["sure"].is_string(),
                )
            })
    };
    assert_eq!(screen(&project, 11, &name, "2. Rename", false), None);
    assert_eq!(screen(&other, 12, &name, "2. Rename", true), None);
    let (error, asks) = screen(&project, 13, &report, "1. Keep", true).unwrap();
    assert!(asks && error.contains("Nothing was sent"), "{error}");
    let (error, asks) = screen(&project, 14, "gone", "2. Rename", true).unwrap();
    assert!(!asks && error.contains("no longer waits"), "{error}");

    let choose = |question: &str| MobileAsk::Choose {
        question: question.into(),
        option: 1,
        sure: false,
    };
    let twice = MobileAsk::Choose {
        question: report.clone(),
        option: 0,
        sure: false,
    };
    let mut ask = |project, id, ask, allowed: bool| {
        let events = runtime.carry_out_ask(
            project,
            "home".into(),
            id,
            ("phone".into(), ask),
            move || allowed,
        );
        run();
        let mut results = decision_results(&recorded);
        results.extend(
            recorded
                .lock()
                .unwrap()
                .iter()
                .filter_map(|event| match event {
                    UserEvent::Dispatch(events) => Some(events.clone()),
                    _ => None,
                })
                .flatten()
                .chain(events)
                .map(|event| serde_json::to_value(&event.event).unwrap())
                .filter(|value| value["kind"] == "pane_send_result"),
        );
        results
            .into_iter()
            .find(|result| result["request_id"] == id)
            .map(|result| result["error"].as_str().map(str::to_owned))
    };
    let waiting = || queue::snapshot(temp.path()).unwrap().waiting_count;
    assert_eq!(ask(&project, 1, choose(&name), false), None);
    for (id, project, asked, words) in [
        (2, &other, choose(&name), "not open"),
        (3, &project, twice, "Nothing was sent"),
        (4, &project, choose("gone"), "no longer waits"),
        (
            5,
            &project,
            MobileAsk::Tell {
                text: "Hi".into(),
                files: Vec::new(),
                name: None,
            },
            "No Project Manager",
        ),
    ] {
        let error = ask(project, id, asked, true).unwrap().unwrap();
        assert!(error.contains(words), "{error}");
    }
    assert_eq!(waiting(), 2);
    assert_eq!(ask(&project, 6, choose(&name), true), Some(None));
    assert_eq!(waiting(), 1);
    let pending = queue::pending_deliveries(temp.path()).unwrap();
    assert!(pending[0].message.contains("2. Rename"));
}

/// tray-only-browser-front-door FR-017: the menu bar counts what Home counts,
/// with no page open, and an older scan never replaces a newer one.
#[test]
fn the_menu_bar_counts_the_waiting_decisions_with_no_page_open() {
    use gwt_core::decision_queue as queue;
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let raise = |root: &Path, target: &str| {
        let registration = queue::Registration {
            issue: Some(7007),
            kind: Some("product".into()),
            target: Some(target.into()),
            question: Some(format!("Which {target}?")),
            materials: Some("Both options work.".into()),
            options: vec!["Keep".into(), "Change".into()],
            option_effects: Vec::new(),
            recommendation: Some("Keep".into()),
            reason: None,
            against: Some("None found".into()),
            unknowns: Some("None found".into()),
            session_id: Some("waiting-agent".into()),
            from_pm: false,
            ask_for_the_whole: false,
        };
        queue::register(root, &registration).unwrap();
    };
    raise(temp.path(), "storage");
    raise(temp.path(), "ordering");
    let (mut runtime, recorded, tasks, _) = home_runtime(temp.path());
    let label = |runtime: &AppRuntime| {
        let snapshot = runtime.tray_snapshot_after_aggregate_refresh();
        snapshot.waiting.menu_label()
    };
    assert_eq!(label(&runtime), "Needs you");

    runtime.scan_waiting_decisions();
    runtime.scan_waiting_decisions();
    let mut counted = Vec::new();
    for task in std::mem::take(&mut *tasks.lock().unwrap()) {
        task();
        // The overall PM asks through a queue of its own.
        if counted.is_empty() {
            gwt::overall_pm::set_enabled(true).unwrap();
            let own = gwt::overall_pm::home_root();
            fs::create_dir_all(&own).unwrap();
            raise(&own, "release day");
        }
        counted.extend(std::mem::take(&mut *recorded.lock().unwrap()));
    }
    // The newer scan ends first.
    for event in counted.into_iter().rev() {
        if let UserEvent::WaitingDecisionsCounted {
            scan,
            waiting,
            tasks,
        } = event
        {
            runtime.waiting_decisions_counted(scan, waiting, tasks);
        }
        assert_eq!(label(&runtime), "Needs you (3)");
    }

    // What the badges of a page count too: a merged task to check.
    let root = runtime.tabs[0].project_root.clone();
    let mut merged = [pm_wake_inbox_item(
        7,
        gwt::MonitorInboxState::AwaitingVerification,
    )];
    merged[0].own_checks = 2;
    runtime.replace_knowledge_monitor_snapshot(&root, &merged);
    runtime.scan_waiting_decisions();
    let task = tasks.lock().unwrap().remove(0);
    task();
    let counted = std::mem::take(&mut *recorded.lock().unwrap());
    assert!(counted.iter().any(|event| matches!(
        event,
        UserEvent::WaitingDecisionsCounted { waiting, .. } if waiting.count == 4
    )));
}

/// A PM whose talk grows in its tool's own record, and the three chats that
/// show it, each asked as its page asks.
struct Talk {
    runtime: AppRuntime,
    recorded: Arc<Mutex<Vec<UserEvent>>>,
    tasks: BlockingTestTaskQueue,
    key: gwt_core::repo_hash::ProjectKey,
    session: gwt_agent::Session,
    file: PathBuf,
    written: usize,
    /// The queue takes the real time, so what follows an answer is later.
    year: u32,
}

impl Talk {
    /// `native` is where both tools keep their records.
    fn new(agent: gwt_agent::AgentId, root: &Path, native: &Path) -> Self {
        let mut tab = sample_project_tab_with_window_at(
            "tab-1",
            "pm",
            root.into(),
            WindowPreset::Agent,
            WindowProcessStatus::Running,
        );
        let mut windows = tab.workspace.persisted().clone();
        windows.windows[0].session_id = Some("pm-session".into());
        tab.workspace = WindowRegistry::from_persisted(windows);
        let (mut runtime, recorded) = sample_runtime_with_events(root, vec![tab], Some("tab-1"));
        let (spawner, tasks) = BlockingTaskSpawner::queued();
        runtime.blocking_tasks = spawner;
        let context = runtime.test_context();
        (runtime.project_state_mut(&context).unwrap().pm_sessions)
            .insert(root.into(), "pm-session".into());
        let mut session = gwt_agent::Session::new(root, "pm", agent.clone());
        session.id = "pm-session".into();
        session.agent_session_id = Some("talk".into());
        session.save(&runtime.sessions_dir).unwrap();
        gwt::pm_registry::save_pm_prefs(
            &gwt::pm_registry::pm_prefs_path_for_repo_path(root),
            &gwt::pm_registry::PmPrefs {
                registration: Some(pm_registration_fixture("pm-session", root)),
                ..Default::default()
            },
        )
        .unwrap();
        let file = native.join(match agent {
            gwt_agent::AgentId::ClaudeCode => "projects/project/talk.jsonl",
            _ => "sessions/2026/12/31/rollout-2026-12-31T00-00-00-talk.jsonl",
        });
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let mut talk = Self {
            runtime,
            recorded,
            tasks,
            key: context.project_key,
            session,
            file,
            written: 0,
            year: 2026,
        };
        talk.write(serde_json::json!({"type": "session_meta",
            "payload": {"id": "talk", "cwd": root}}));
        talk
    }

    fn is_claude(&self) -> bool {
        self.session.agent_id == gwt_agent::AgentId::ClaudeCode
    }

    fn write(&mut self, mut record: serde_json::Value) {
        use std::io::Write as _;
        self.written += 1;
        let (minute, second) = (self.written / 60, self.written % 60);
        record["timestamp"] = format!("{}-01-01T01:{minute:02}:{second:02}Z", self.year).into();
        let mut file = (fs::OpenOptions::new().create(true).append(true))
            .open(&self.file)
            .unwrap();
        writeln!(file, "{record}").unwrap();
    }

    fn says(&mut self, role: &str, blocks: serde_json::Value, ends: bool) {
        let id = format!("record-{}", self.written);
        let record = if self.is_claude() {
            serde_json::json!({"type": role, "uuid": id, "sessionId": "talk",
                "cwd": self.session.worktree_path, "message": {"role": role, "content": blocks,
                    "stop_reason": if ends { "end_turn" } else { "tool_use" }}})
        } else {
            serde_json::json!({"type": "response_item", "payload": {"type": "message", "id": id,
                "role": role, "content": blocks,
                "phase": if ends { "final_answer" } else { "commentary" }}})
        };
        self.write(record);
    }

    fn hears(&mut self, text: &str) {
        let kind = if self.is_claude() {
            "text"
        } else {
            "input_text"
        };
        let blocks = serde_json::json!([{"type": kind, "text": text}]);
        self.says("user", blocks, true);
    }

    fn answers(&mut self, text: &str) {
        let kind = if self.is_claude() {
            "text"
        } else {
            "output_text"
        };
        let blocks = serde_json::json!([{"type": kind, "text": text}]);
        self.says("assistant", blocks, true);
    }

    /// It says `text` and writes `note` down with a tool.
    fn works(&mut self, text: &str, note: &str) {
        let kind = if self.is_claude() {
            "text"
        } else {
            "output_text"
        };
        let blocks = serde_json::json!([{"type": kind, "text": text}]);
        self.says("assistant", blocks, false);
        if self.is_claude() {
            let call = serde_json::json!([{"type": "tool_use", "id": "call", "name": "Bash",
                "input": {"command": note}}]);
            self.says("assistant", call, false);
            let result = serde_json::json!([{"type": "tool_result", "tool_use_id": "call",
                "content": note}]);
            self.says("user", result, true);
        } else {
            self.write(serde_json::json!({"type": "response_item", "payload": {
                "type": "function_call", "call_id": "call", "name": "shell", "arguments": note}}));
            self.write(serde_json::json!({"type": "response_item", "payload": {
                "type": "function_call_output", "call_id": "call", "output": note}}));
            self.write(serde_json::json!({"type": "event_msg", "payload": {
                "type": "agent_message", "message": text}}));
        }
    }

    /// Its tool gives the turn up, and no answer comes.
    fn fails(&mut self, why: &str) {
        let text = format!("Error: {why}");
        if self.is_claude() {
            let id = format!("record-{}", self.written);
            self.write(
                serde_json::json!({"type": "assistant", "uuid": id, "sessionId": "talk",
                "cwd": self.session.worktree_path, "isApiErrorMessage": true,
                "message": {"role": "assistant", "stop_reason": "stop_sequence",
                    "content": [{"type": "text", "text": text}]}}),
            );
        } else {
            self.write(serde_json::json!({"type": "event_msg", "payload": {
                "type": "task_complete", "turn_id": format!("turn-{}", self.written),
                "last_agent_message": null,
                "error": {"message": why, "codex_error_info": "other"}}}));
        }
    }

    /// A round that gwt wakes the PM for.
    fn round(&mut self) {
        use gwt::pm_registry::*;
        self.hears(&format!(
            "{PM_STILL_WAKE_INSTRUCTION} {PM_STEERING_WAKE_CLAUSE} {PM_GWTD_EXECUTION_WAKE_CLAUSE} {PM_CYCLE_REPORTING_CLAUSE}"
        ));
    }

    /// The events that came of what a page asked.
    fn come(&mut self) -> Vec<UserEvent> {
        for task in std::mem::take(&mut *self.tasks.lock().unwrap()) {
            task();
        }
        std::mem::take(&mut *self.recorded.lock().unwrap())
    }

    /// What the PM's window, Home and the phone get, as it is sent to them.
    fn pages(&mut self) -> [serde_json::Value; 3] {
        let context = self.runtime.test_context();
        let asked =
            self.runtime
                .load_pm_conversation_events(&context, "window".into(), "tab-1::pm");
        assert!(asked.is_empty());
        let window = (self.come().into_iter())
            .find_map(|event| match into_recorded_project_payload(event) {
                UserEvent::PmConversationLoaded { snapshot, .. } => Some(snapshot),
                _ => None,
            })
            .expect("the window's conversation");
        hub_event(
            &mut self.runtime,
            serde_json::json!({"kind": "load_home_conversation", "request_id": 1}),
        );
        let home = (self.come().into_iter())
            .filter_map(|event| match event {
                UserEvent::Dispatch(events) => Some(events),
                _ => None,
            })
            .flatten()
            .find_map(|event| match event.event {
                BackendEvent::HomeConversation { mut projects, .. } => Some(projects.remove(0)),
                _ => None,
            })
            .expect("Home's conversation");
        let (reply, mut phone) = tokio::sync::mpsc::channel(1);
        let project = self.key.clone();
        let request = gwt::mobile_project::MobileProjectRequest::View { project, reply };
        assert!(self.runtime.mobile_project_events(request).is_empty());
        self.come();
        let phone = phone.try_recv().expect("the phone's view");
        [
            serde_json::to_value(window).unwrap(),
            serde_json::to_value(home).unwrap(),
            serde_json::to_value(phone).unwrap(),
        ]
    }

    /// What the PM says in every chat now. They show the same, the person's
    /// words too, and carry nothing of the work in any field.
    fn shown(&mut self) -> Vec<String> {
        let pages = self.pages();
        for page in &pages {
            for hidden in [WORKING, NOTED, "Reports only", "[gwt"] {
                assert!(!page.to_string().contains(hidden), "{hidden}: {page}");
            }
        }
        let [window, home, phone] = pages;
        let said = |messages: &serde_json::Value| -> Vec<(String, bool, String)> {
            (messages.as_array().unwrap().iter())
                .map(|message| {
                    let pm = message["role"] == "assistant" || message["pm"] == true;
                    let word = |field: &str| message[field].as_str().unwrap().to_owned();
                    (word("id"), pm, word("text"))
                })
                .collect()
        };
        let window = said(&window["messages"]);
        assert_eq!(said(&home["conversation"]["messages"]), window);
        // The phone gets the person's answers to questions in the same list.
        let mut phone = said(&phone["messages"]);
        phone.retain(|(id, ..)| !id.starts_with("answer:"));
        assert_eq!(phone, window);
        // One that starts to read now finds the same.
        let anew = gwt::pm_conversation::PmConversationReader::default().read_chat(&self.session);
        assert_eq!(
            said(&serde_json::to_value(anew).unwrap()["messages"]),
            window
        );
        let of_the_pm = window.into_iter().filter(|(_, pm, _)| *pm);
        of_the_pm.map(|(.., text)| text).collect()
    }
}

const WORKING: &str = "I compare the records.";
const NOTED: &str = "Applied 2a024c2a-14ad-44b8-b653-0ee257e5ebd6";

/// pm-conversation-home AC-077: the PM's window, Home and the phone show the
/// same of a PM on either tool, while its talk grows.
#[test]
fn every_chat_shows_the_answers_of_a_pm_and_not_its_work() {
    use gwt_core::decision_queue as queue;
    const WARNING: &str = "The release **failed**. I check it.";
    const CHOICES: &str = "Which one?\n\n1. Wait for the fix (Recommended)\n2. Ship it today";
    for agent in [gwt_agent::AgentId::ClaudeCode, gwt_agent::AgentId::Codex] {
        let temp = tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let native = temp.path().join("native");
        let _claude = ScopedEnvOverride::set("CLAUDE_CONFIG_DIR", &native);
        let _codex = ScopedEnvOverride::set("CODEX_HOME", &native);
        let mut talk = Talk::new(agent, temp.path(), &native);

        // Words that the phone sent are in its list once, before and after the
        // PM has read them.
        let context = talk.runtime.test_context();
        let words = Arc::clone(&talk.runtime.project_state(&context).unwrap().pm_words);
        let sender = ("phone".to_owned(), 1);
        let at = gwt_core::timestamp::UtcTimestamp::parse_rfc3339("2026-01-01T00:00:00Z").unwrap();
        let mut sent = words.lock().unwrap();
        sent.begin(Some("name-1"), sender, Some("pm-session"), "Is it out?", at);
        sent.arrived("phone", 1);
        drop(sent);
        let [.., phone] = talk.pages();
        assert_eq!(phone["messages"].as_array().unwrap().len(), 1);
        assert_eq!(phone["messages"][0]["sent"], "arrived");
        talk.hears("Is it out?");
        talk.works(WORKING, NOTED);
        assert!(talk.shown().is_empty(), "it still works");
        let [.., phone] = talk.pages();
        assert_eq!(phone["messages"].as_array().unwrap().len(), 1);
        assert_eq!(phone["messages"][0]["sent"], "read");
        assert_eq!(phone["messages"][0]["name"], "name-1");
        talk.answers(WARNING);
        let mut expected = vec![WARNING];
        assert_eq!(talk.shown(), expected);

        // Rounds without news change nothing of what is sent.
        let before = talk.pages();
        for _ in 0..8 {
            talk.round();
            talk.works(WORKING, NOTED);
            talk.answers("[gwt] Reports only");
            assert_eq!(talk.pages(), before);
        }

        // The same failure in the next round is news of its own.
        talk.round();
        talk.works(WORKING, NOTED);
        talk.answers(WARNING);
        talk.round();
        talk.works(WORKING, NOTED);
        talk.answers(CHOICES);
        talk.round();
        talk.works(WORKING, NOTED);
        talk.fails("stream disconnected before completion");
        let lost = "Error: stream disconnected before completion";
        expected.extend([WARNING, CHOICES, lost]);
        assert_eq!(talk.shown(), expected);

        // The choice also waits as a card. Its answer stands in the phone's
        // talk once, where it was given, and not as a word of the PM.
        let asked = queue::register(
            temp.path(),
            &queue::Registration {
                issue: None,
                kind: Some("product".into()),
                target: Some("release".into()),
                question: Some("Which one?".into()),
                materials: Some("The fix takes a day.".into()),
                options: vec!["Wait for the fix".into(), "Ship it today".into()],
                option_effects: Vec::new(),
                recommendation: Some("Wait for the fix".into()),
                against: Some("None found".into()),
                unknowns: Some("None".into()),
                reason: None,
                session_id: Some("pm-session".into()),
                from_pm: true,
                ask_for_the_whole: false,
            },
        )
        .unwrap();
        let [_, home, phone] = talk.pages();
        assert_eq!(home["decisions"][0]["question"], "Which one?");
        assert_eq!(phone["questions"][0]["question"], "Which one?");
        assert_eq!(phone["questions"][0]["options"][0]["recommended"], true);
        let by = queue::AnsweredBy::User;
        queue::answer(temp.path(), &asked.item.id, "1. Wait for the fix", by).unwrap();
        let notice = queue::pending_deliveries(temp.path()).unwrap();
        talk.year = 2099;
        talk.hears(&notice[0].message);
        talk.works(WORKING, NOTED);
        talk.answers("I wait for the fix.");
        expected.push("I wait for the fix.");
        assert_eq!(talk.shown(), expected);
        let [.., phone] = talk.pages();
        let messages = phone["messages"].as_array().unwrap();
        let is_answer = |message: &serde_json::Value| message["about"] == "Which one?";
        assert_eq!(messages.iter().filter(|said| is_answer(said)).count(), 1);
        let place = messages.iter().position(is_answer).unwrap();
        assert_eq!(messages[place - 1]["text"], lost);
        assert_eq!(messages[place]["text"], "Wait for the fix");
        assert_eq!(messages.last().unwrap()["text"], "I wait for the fix.");

        // Whoever looks for what happened still finds the work.
        let all = gwt::pm_conversation::read_for_session(&talk.session).messages;
        let worked = all.iter().filter(|message| message.text == WORKING);
        assert_eq!(worked.count(), 13);
    }
}

/// Runs `check` with a PM on each tool whose window waits or works as `now`
/// says.
fn with_a_pm_on_each_tool(check: impl Fn(&mut Talk)) {
    for agent in [gwt_agent::AgentId::ClaudeCode, gwt_agent::AgentId::Codex] {
        let temp = tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let native = temp.path().join("native");
        let _claude = ScopedEnvOverride::set("CLAUDE_CONFIG_DIR", &native);
        let _codex = ScopedEnvOverride::set("CODEX_HOME", &native);
        let mut talk = Talk::new(agent, temp.path(), &native);
        let mut active = sample_active_agent_session("tab-1", "tab-1::pm");
        active.session_id = "pm-session".into();
        (talk.runtime.active_agent_sessions).insert("tab-1::pm".into(), active);
        check(&mut talk);
    }
}

impl Talk {
    /// What the window of the PM tells of itself. Nothing: the PM works.
    fn now(&mut self, waits: Option<&str>) {
        let status = match waits {
            Some(_) => WindowProcessStatus::Waiting,
            None => WindowProcessStatus::Running,
        };
        self.runtime.set_window_status("tab-1", "pm", status);
        (self.runtime.window_hook_states).insert("tab-1::pm".into(), status);
        let details = &mut self.runtime.window_details;
        match waits {
            Some(detail) => details.insert("tab-1::pm".into(), detail.into()),
            None => details.remove("tab-1::pm"),
        };
    }

    /// The notice beside the chat, on Home and on the phone.
    fn notice(&mut self) -> (String, String) {
        let [_, home, phone] = self.pages();
        let home = match &home["pm_limit"] {
            serde_json::Value::Null => home["pm_hold"]["why"].as_str().unwrap_or("none").into(),
            _ => "limit".into(),
        };
        let phone = match &phone["pm_asks"] {
            serde_json::Value::Null => phone["pm"]["state"].as_str().unwrap().into(),
            _ => "asking".into(),
        };
        (home, phone)
    }
}

/// What a failure can carry, and the part of it that nobody may read. Every
/// value is made up. None stands for a real account, key or person.
fn made_up_secrets() -> Vec<(&'static str, String, &'static str)> {
    const KEY: &str = "FAKE0123456789abcdefFAKE";
    let about = |name, told: String, hidden| (name, told, hidden);
    vec![
        about("bearer", format!("Authorization: Bearer {KEY}"), KEY),
        about("key by its shape", format!("bad key sk-{KEY}"), KEY),
        about("key by its name", format!("OPENAI_API_KEY={KEY}"), KEY),
        about(
            "password in an address",
            format!("https://x:{KEY}@example.test/v1"),
            KEY,
        ),
        about(
            "token in an address",
            format!("https://example.test/v1?token={KEY}"),
            KEY,
        ),
        about(
            "token in JSON",
            format!(r#"{{"access_token":"{KEY}"}}"#),
            KEY,
        ),
        about("mail", "of someone@example.test".into(), "someone"),
        about("Mac", "/Users/someone/.codex/auth.json".into(), "someone"),
        about("Linux", "/home/someone/.codex/auth.json".into(), "someone"),
        about(
            "Windows",
            r"C:\Users\someone\.codex\auth.json".into(),
            "someone",
        ),
        // A space in the name of a folder.
        about(
            "Mac with a space",
            "/Users/made up-name/.codex/auth.json".into(),
            "up-name",
        ),
        about(
            "Linux with a space, in quotes",
            "'/home/made up-name/.codex/auth.json' denied".into(),
            "up-name",
        ),
        about(
            "Windows with a space",
            r"C:\Users\made up-name\.codex\auth.json is in use".into(),
            "up-name",
        ),
        about(
            "Japanese with a space",
            "/Users/山田 太郎/設定.json を開けません".into(),
            "太郎",
        ),
        // The name in an address, with a password and without one.
        about(
            "name and password",
            format!("https://someone:{KEY}@example.test/v1"),
            "someone",
        ),
        about("name", "ssh://someone@example.test/v1".into(), "someone"),
        about(
            "name on a host",
            "http://someone@localhost:80/v1".into(),
            "someone",
        ),
    ]
}

/// pm-conversation-home AC-078.
#[test]
fn a_failure_in_the_chats_tells_no_secret_and_no_place_of_a_person() {
    const WHY: &str = "stream disconnected";
    let leaks = std::cell::RefCell::new(Vec::new());
    with_a_pm_on_each_tool(|talk| {
        let agent = talk.session.agent_id.clone();
        for (name, told, hidden) in made_up_secrets() {
            talk.fails(&format!("{WHY}: {told}. Try again"));
            for (at, page) in ["window", "Home", "phone"].iter().zip(talk.pages()) {
                let list = (page.get("messages")).or(page["conversation"].get("messages"));
                let last = list.unwrap().as_array().unwrap().last().unwrap();
                let text = last["text"].as_str().unwrap();
                assert!(text.starts_with(&format!("Error: {WHY}: ")), "{text}");
                if page.to_string().contains(hidden) {
                    leaks.borrow_mut().push(format!("{agent:?}: {at}: {name}"));
                }
            }
            // No other reader gets it either.
            let all = gwt::pm_conversation::read_for_session(&talk.session).messages;
            if all.iter().any(|message| message.text.contains(hidden)) {
                (leaks.borrow_mut()).push(format!("{agent:?}: other readers: {name}"));
            }
        }
    });
    let leaks = leaks.into_inner();
    assert!(
        leaks.is_empty(),
        "{} leaks:\n{}",
        leaks.len(),
        leaks.join("\n")
    );
}

/// Only what the tool says of its failure is masked, and its reason stays.
#[test]
fn the_reason_of_a_failure_and_the_talk_itself_stay_as_they_are() {
    with_a_pm_on_each_tool(|talk| {
        let mut expected = Vec::new();
        for why in [
            "stream disconnected before completion",
            // Over when it was refused, so gwt gives no notice of it (FR-075).
            "You've hit your usage limit. Upgrade to Pro or try again at Dec 29th, 2025 6:00 AM.",
            "Your access token could not be refreshed. Please log out and sign in again.",
            "unexpected status 401 Unauthorized, url: https://example.test/v1/responses",
            "max_output_tokens: 4096 is too large. See crates/gwt/src/lib.rs",
        ] {
            talk.fails(why);
            expected.push(format!("Error: {why}"));
        }
        for (_, told, _) in made_up_secrets() {
            let warning = format!("The release failed: {told}");
            talk.answers(&warning);
            expected.push(warning);
        }
        assert_eq!(talk.shown(), expected);
        // AC-079: gwt tells of a limit that lasts by itself, and no chat repeats it.
        // The words of Claude Code, which carry no "Error:", are in `chat_tests`.
        if !talk.is_claude() {
            talk.fails("You've hit your usage limit. Upgrade to Pro or try again at Jan 9th, 2026 6:00 AM.");
            assert_eq!(talk.shown(), expected);
        }
        talk.hears("Look at /Users/someone/notes.md");
        let [window, ..] = talk.pages();
        let last = window["messages"].as_array().unwrap().last().unwrap();
        assert_eq!(last["text"], "Look at /Users/someone/notes.md");
    });
}

/// The same reason, as the PM's screen tells it beside the chat.
#[test]
fn a_notice_that_the_pm_waits_tells_no_secret_and_no_place_of_a_person() {
    use gwt_core::usage::{describe_provider_api_error, detect_provider_api_error};
    let leaks = std::cell::RefCell::new(Vec::new());
    with_a_pm_on_each_tool(|talk| {
        let agent = talk.session.agent_id.clone();
        for (name, told, hidden) in made_up_secrets() {
            // A long reason is cut, here in the middle of what nobody may read.
            let cut = 160 - "500 stream disconnected: ".len() - told.find(hidden).unwrap() - 5;
            for filler in ["", &"long ".repeat(cut / 5)] {
                let said = format!("API Error: 500 stream disconnected: {filler}{told}");
                let error = detect_provider_api_error(&said).unwrap();
                let detail = describe_provider_api_error(&error, Some("codex"));
                talk.now(Some(&detail));
                let [_, home, phone] = talk.pages();
                let row = {
                    let tab = talk.runtime.listed_tabs().next().unwrap();
                    talk.runtime.pm_row(tab).unwrap().0.detail.unwrap()
                };
                let shown = [
                    ("Home", home["pm_hold"]["detail"].as_str().unwrap()),
                    ("phone", phone["pm_asks"]["detail"].as_str().unwrap()),
                    ("settings", row.as_str()),
                ];
                for (at, shown) in shown {
                    let why = "Provider API error (codex) HTTP 500: 500 stream disconnected: ";
                    assert!(shown.starts_with(why), "{shown}");
                    if shown.contains(hidden.get(..4).unwrap_or(hidden)) {
                        let long = filler.len();
                        (leaks.borrow_mut()).push(format!("{agent:?}: {at}: {name} {long}"));
                    }
                }
            }
        }
        // What is asked there is no failure. The person has to read all of it.
        let asks = "Allow `cat /Users/someone/notes.md`?";
        talk.now(Some(asks));
        let [_, home, phone] = talk.pages();
        assert_eq!(home["pm_hold"]["detail"], asks);
        assert_eq!(phone["pm_asks"]["detail"], asks);
    });
    let leaks = leaks.into_inner();
    assert!(
        leaks.is_empty(),
        "{} leaks:\n{}",
        leaks.len(),
        leaks.join("\n")
    );
}

/// The notice beside the chat and the line in it come from two places: the
/// PM's screen and its tool's record. Both stand there only while it waits.
#[test]
fn a_failure_stands_beside_a_notice_only_while_the_pm_waits() {
    use gwt_core::usage::*;
    let limit = describe_provider_limit_notice(
        &ProviderLimitNotice {
            provider: None,
            resets_at: None,
        },
        Some("Codex"),
    );
    let signed_out = gwt::scheduler::provider_reauthentication_required_message("codex");
    let crowd = detect_provider_api_error("API Error: 529 Overloaded.").unwrap();
    let crowd = describe_provider_api_error(&crowd, Some("codex"));
    with_a_pm_on_each_tool(|talk| {
        talk.now(None);
        talk.fails("made-up reason");
        let line = ["Error: made-up reason"];
        for (waits, home, phone) in [
            (None, "none", "ready"),
            (Some(limit.as_str()), "limit", "limit"),
            (Some(signed_out.as_str()), "signed_out", "signed_out"),
            (
                Some("Resuming with another account"),
                "starting",
                "starting",
            ),
            (
                Some("Waiting to resume (no signed-in account for this tool)"),
                "no_account",
                "no_account",
            ),
            (Some(crowd.as_str()), "asking", "asking"),
            (None, "none", "ready"),
        ] {
            talk.now(waits);
            assert_eq!(talk.shown(), line, "{waits:?}");
            assert_eq!(talk.notice(), (home.into(), phone.into()), "{waits:?}");
        }
    });
    // Which words of a tool raise the notice.
    let now = gwt_core::timestamp::UtcTimestamp::parse_rfc3339("2026-08-17T00:00:00Z").unwrap();
    for (screen, limit, sign_in) in [
        ("■ You've hit your usage limit. Upgrade to Pro or try again at 3:45 PM.", true, false),
        ("You've hit your weekly limit · resets Aug 20 at 6am (Asia/Tokyo)\n/usage-credits to finish what you're working on.", true, false),
        ("■ Your access token could not be refreshed because your refresh token has expired. Please log out and sign in again.", false, true),
        ("Login expired · Please run /login", false, true),
        ("■ unexpected status 401 Unauthorized: made-up reason", false, false),
        ("■ stream disconnected before completion: made-up reason", false, false),
    ] {
        assert_eq!(detect_provider_limit_notice(screen, now).is_some(), limit, "{screen}");
        assert_eq!(limit_notice::detect_provider_auth_notice(screen).is_some(), sign_in, "{screen}");
    }
}

#[test]
fn two_warnings_in_a_row_both_stay() {
    const WARNING: &str = "The release failed.";
    const LOST: &str = "Error: stream disconnected";
    with_a_pm_on_each_tool(|talk| {
        let limit = "Codex usage limit reached \u{2014} reset time unknown";
        for waits in [None, Some(limit), None] {
            talk.now(waits);
            for _ in 0..2 {
                talk.round();
                talk.works(WORKING, NOTED);
                talk.answers(WARNING);
            }
            for _ in 0..2 {
                talk.round();
                talk.fails("stream disconnected");
            }
            let shown = talk.shown();
            assert_eq!(shown[shown.len() - 4..], [WARNING, WARNING, LOST, LOST]);
        }
        let before = talk.pages();
        for _ in 0..8 {
            talk.round();
            talk.works(WORKING, NOTED);
            talk.answers("[gwt] Reports only");
        }
        assert_eq!(talk.pages(), before, "rounds without news add nothing");
        assert_eq!(talk.shown().len(), 12);
        // The record that ends one turn, read twice, is one failure.
        let all = fs::read_to_string(&talk.file).unwrap();
        let mut ends = all.lines().rev();
        let last = (ends.find(|line| line.contains("stream disconnected"))).unwrap();
        fs::write(&talk.file, format!("{all}{last}\n")).unwrap();
        assert_eq!(talk.shown().len(), 12);
    });
}
