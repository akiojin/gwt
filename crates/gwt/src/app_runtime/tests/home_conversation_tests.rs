//! Issue #7639 (SPEC #7007 T-021): the Home conversation on the Hub connection.

use super::*;

#[cfg(unix)]
#[path = "../../../tests/support/passkey.rs"]
mod passkey;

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
    let screen = |project, request_id, decision: &str, allowed: bool| {
        let event = FrontendEvent::AnswerDecision {
            id: "home".into(),
            request_id,
            decision_id: decision.into(),
            answer: "2. Rename".into(),
        };
        let passed = runtime.carry_out_screen(project, "home".into(), event, move || allowed);
        assert!(passed.is_none(), "it is not answered as a page of the PC");
        run();
        let mut results = decision_results(&recorded).into_iter();
        results
            .find(|result| result["request_id"] == request_id)
            .map(|result| result["error"].as_str().unwrap().to_owned())
    };
    assert_eq!(screen(&project, 11, &name, false), None);
    assert_eq!(screen(&other, 12, &name, true), None);
    let error = screen(&project, 13, &report, true).unwrap();
    assert!(error.contains("on your computer"), "{error}");
    let error = screen(&project, 14, "gone", true).unwrap();
    assert!(error.contains("no longer waits"), "{error}");

    let choose = |question: &str| MobileAsk::Choose {
        question: question.into(),
        option: 1,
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
        (3, &project, choose(&report), "on your computer"),
        (4, &project, choose("gone"), "no longer waits"),
        (
            5,
            &project,
            MobileAsk::Tell { text: "Hi".into() },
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

/// mobile-remote-access AC-057: from what the phone reads to the record of its
/// answer, and nothing of a question that changed on the way.
#[cfg(unix)]
#[test]
fn a_phones_person_answers_what_lets_gwt_act() {
    use crate::app_runtime::mobile_project::{person_step, Asker};
    use gwt::{
        mobile_connection::MobileAuthorization,
        mobile_host::person::PersonCheck,
        mobile_project::{MobilePersonAsk, MobileTold},
    };
    use gwt_core::decision_queue as queue;
    use std::{os::unix::fs::PermissionsExt as _, sync::RwLock, time::Instant};

    const PAGE: &str = "https://phone.example";
    let device = "00000000-0000-4000-8000-000000000001";
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let publish = |target: &str, materials: &str| {
        let asked = queue::Registration {
            issue: Some(6476),
            kind: Some("product".into()),
            target: Some(target.into()),
            question: Some("Send it?".into()),
            materials: Some(materials.into()),
            options: vec!["Send".into(), "Keep".into()],
            option_effects: Vec::new(),
            recommendation: Some("Send".into()),
            reason: None,
            session_id: Some("waiting-agent".into()),
            against: Some("It is public.".into()),
            unknowns: Some("None".into()),
            from_pm: false,
        };
        queue::register(temp.path(), &asked).unwrap().item.id
    };
    let question = publish("feedback:1", "All of the report");
    let (runtime, recorded, _tasks, project) = home_runtime(temp.path());
    let project = gwt_core::repo_hash::ProjectKey::parse(&project).unwrap();

    let directory = temp.path().join("host");
    std::fs::create_dir(&directory).unwrap();
    std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut key = vec![1; 65];
    key[0] = 4;
    let phone = serde_json::from_value(serde_json::json!({
        "id": device, "name": "My iPhone", "public_key": key, "project": project.as_str(),
        "issued_at": 1, "expires_at": 1 + 90 * 24 * 60 * 60, "revoked": false,
    }))
    .unwrap();
    let authority = MobileAuthorization::restore(vec![phone]).unwrap();
    let person = PersonCheck::open(&directory, Arc::new(RwLock::new(authority)), PAGE).unwrap();
    let keeper = passkey::Keeper::new();

    let step = |id, ask, allowed: bool| {
        let (told, mut hears) = tokio::sync::mpsc::channel(8);
        let asker = Asker {
            project: project.clone(),
            device: device.into(),
            client_id: "home".into(),
            id,
        };
        let root = temp.path().to_path_buf();
        person_step(&runtime.proxy, &person, root, asker, (ask, told), || {
            allowed
        });
        hears.try_recv().ok().map(|(of, told)| {
            assert_eq!(of, id);
            told
        })
    };
    let refusal = |told: Option<MobileTold>| match told {
        Some(MobileTold::Refused { reason }) => reason,
        other => panic!("not refused: {other:?}"),
    };
    let look = || MobilePersonAsk::Look {
        question: question.clone(),
    };
    let read = || match step(1, look(), true) {
        Some(MobileTold::Question { whole, passkey }) => (whole, passkey),
        other => panic!("not shown: {other:?}"),
    };
    let choose = |shown: &str| MobilePersonAsk::Sign {
        question: question.clone(),
        shown: shown.into(),
        option: 0,
    };

    assert_eq!(step(1, look(), false), None, "its access ended");
    let (whole, has) = read();
    assert!(!has);
    assert!(whole
        .parts
        .iter()
        .any(|part| part.text == "All of the report"));
    assert!(refusal(step(2, choose(&whole.shown), true)).contains("on your computer"));

    // The window on this computer was answered with yes.
    let now = Instant::now();
    let offer = person
        .offer(project.as_str(), device, keeper.passkey.clone(), now)
        .unwrap();
    let said = keeper.unlocks(&offer.challenge, PAGE);
    let offer = person
        .offered(project.as_str(), device, &said, now)
        .unwrap();
    person.settle(offer, true, now).unwrap();

    let (whole, has) = read();
    assert!(has);
    assert!(refusal(step(3, choose("what it said before"), true)).contains("Read it again"));
    let sign = || match step(4, choose(&whole.shown), true) {
        Some(MobileTold::Sign(sign)) => keeper.unlocks(&sign.challenge, PAGE),
        other => panic!("nothing to sign: {other:?}"),
    };
    let answer = |option, said| MobilePersonAsk::Answer {
        question: question.clone(),
        shown: whole.shown.clone(),
        option,
        said,
    };
    // Signed for one option, sent for the other.
    let error = refusal(step(5, answer(1, sign()), true));
    assert!(error.contains("could not show that it is you"), "{error}");
    // The access ended while the person unlocked the phone.
    assert_eq!(step(6, answer(0, sign()), false), None);
    assert_eq!(queue::snapshot(temp.path()).unwrap().waiting_count, 1);

    assert_eq!(step(7, answer(0, sign()), true), None);
    let results = decision_results(&recorded);
    let result = results.iter().find(|result| result["request_id"] == 7);
    assert_eq!(result.unwrap()["ok"], true);
    let answered = queue::list(temp.path(), None, true).unwrap();
    let answer = answered.iter().find(|item| item.id == question).unwrap();
    let answer = answer.answer.as_ref().unwrap();
    assert_eq!(answer.text, "1. Send");
    assert_eq!(answer.on_phone.as_deref(), Some("My iPhone"));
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
