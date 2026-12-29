//! Settings > PM: how every PM is, and the standing instructions
//! (settings-and-profiles FR-039, FR-040).

use super::*;

fn ask(
    runtime: &mut AppRuntime,
    recorded: &Arc<Mutex<Vec<UserEvent>>>,
    tasks: &BlockingTestTaskQueue,
    event: serde_json::Value,
) -> serde_json::Value {
    recorded.lock().unwrap().clear();
    let scope = ClientScope::Project(runtime.test_context().project_key.clone());
    let event = serde_json::from_value(event).expect("frontend event");
    let immediate = runtime.handle_frontend_event_in_scope("page".into(), event, &scope);
    assert!(immediate.is_empty(), "files are read off the event loop");
    let waiting: Vec<_> = tasks.lock().unwrap().drain(..).collect();
    for task in waiting {
        task();
    }
    let recorded = recorded.lock().unwrap();
    let reply = recorded.iter().find_map(|event| match event {
        UserEvent::Dispatch(events) => events
            .iter()
            .find(|event| event.target == DispatchTarget::Client("page".into())),
        _ => None,
    });
    serde_json::to_value(&reply.expect("one answer").event).unwrap()
}

#[test]
fn every_project_shows_how_its_pm_is_and_why_one_did_not_start() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (one, two) = (temp.path().join("one"), temp.path().join("two"));
    for root in [&one, &two] {
        std::fs::create_dir_all(root).unwrap();
    }
    let tabs = vec![
        sample_project_tab("tab-1", "One", one.clone(), ProjectKind::Git, &[]),
        sample_project_tab("tab-2", "Two", two.clone(), ProjectKind::Git, &[]),
    ];
    let (mut runtime, recorded) = sample_runtime_with_events(temp.path(), tabs, Some("tab-1"));
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let block = gwt::pm_registry::PmStartBlock::new(
        gwt::pm_registry::PmStartBlockKind::LaunchFailed,
        "the tool is not installed",
    );
    gwt::pm_registry::record_pm_start_block(
        &gwt::pm_registry::pm_prefs_path_for_repo_path(&two),
        block.clone(),
    )
    .unwrap();

    let load = serde_json::json!({"kind": "load_pm_overview", "request_id": 3});
    let reply = ask(&mut runtime, &recorded, &tasks, load);
    assert_eq!(reply["kind"], "pm_overview");
    assert_eq!(reply["request_id"], 3);
    assert_eq!(reply["overall_on"], false);
    assert!(reply.get("overall").is_none());
    let rows = reply["projects"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["name"], "One");
    assert_eq!(rows[0]["state"], "stopped");
    assert!(rows[0].get("detail").is_none());
    assert_eq!(rows[1]["state"], "blocked");
    assert_eq!(rows[1]["detail"], "the tool is not installed");
    assert_eq!(rows[1]["next_step"], block.required_operation);
}

/// project-list-screen FR-011: gwt's own screens open with no project.
#[test]
fn a_page_without_a_project_reads_what_gwt_settings_show() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let (mut runtime, recorded) = sample_runtime_with_events(temp.path(), Vec::new(), None);
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let mut ask = |event: serde_json::Value| {
        recorded.lock().unwrap().clear();
        let event = serde_json::from_value(event).expect("frontend event");
        runtime.handle_frontend_event_in_scope("home".into(), event, &ClientScope::Hub);
        let waiting: Vec<_> = tasks.lock().unwrap().drain(..).collect();
        for task in waiting {
            task();
        }
        let recorded = recorded.lock().unwrap();
        let reply = recorded.iter().find_map(|event| match event {
            UserEvent::Dispatch(events) => events.first(),
            _ => None,
        });
        serde_json::to_value(&reply.expect("one answer").event).unwrap()
    };
    let overview = ask(serde_json::json!({"kind": "load_pm_overview", "request_id": 1}));
    assert_eq!(overview["projects"], serde_json::json!([]));
    let added = ask(
        serde_json::json!({"kind": "standing_instructions", "request_id": 2,
        "action": "add", "scope": "every_project", "text": "Answer in short lines"}),
    );
    assert!(added.get("error").is_none(), "{added}");
    assert_eq!(
        added["lists"][0]["items"][0]["text"],
        "Answer in short lines"
    );
    let refused = ask(
        serde_json::json!({"kind": "standing_instructions", "request_id": 3,
        "action": "add", "scope": "project", "text": "Only here"}),
    );
    assert!(
        refused["error"].is_string(),
        "there is no project: {refused}"
    );
    let report = ask(serde_json::json!({"kind": "bug_report", "request_id": 4,
        "action": "preview", "draft": {"text": "Home stays empty"}}));
    assert_eq!(report["result"], "preview", "{report}");
    assert!(report["text"]["body"]
        .as_str()
        .unwrap()
        .contains("Home stays empty"));
}

#[test]
fn an_instruction_is_added_for_one_or_every_project_and_withdrawn() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let tab = sample_project_tab("tab-1", "Repo", temp.path().into(), ProjectKind::Git, &[]);
    let (mut runtime, recorded) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let mut send = |event: serde_json::Value| ask(&mut runtime, &recorded, &tasks, event);

    let empty = send(serde_json::json!({
        "kind": "standing_instructions", "request_id": 1, "action": "status"
    }));
    assert_eq!(
        empty["lists"],
        serde_json::json!([
            {"scope": "every_project", "items": []},
            {"scope": "project", "items": []},
        ])
    );
    let mut added = serde_json::Value::Null;
    for scope in ["every_project", "project"] {
        added = send(serde_json::json!({
            "kind": "standing_instructions", "request_id": 2, "action": "add",
            "scope": scope, "text": format!("For {scope}")
        }));
    }
    assert!(added.get("error").is_none(), "{added}");
    for (list, scope) in [(0, "every_project"), (1, "project")] {
        assert_eq!(
            added["lists"][list]["items"][0]["text"],
            format!("For {scope}")
        );
    }
    let id = added["lists"][1]["items"][0]["id"].clone();
    let withdraw = serde_json::json!({
        "kind": "standing_instructions", "request_id": 3, "action": "withdraw",
        "scope": "project", "id": id
    });
    assert_eq!(
        send(withdraw.clone())["lists"][1]["items"],
        serde_json::json!([])
    );
    let again = send(withdraw);
    assert_eq!(again["error"], "This instruction is not in use any more.");
    assert_eq!(again["lists"][0]["items"].as_array().unwrap().len(), 1);
}

/// pm-evaluation-and-audit AC-003, AC-011, AC-012.
#[test]
fn how_a_pm_did_is_read_for_one_project_and_the_check_is_turned_off() {
    use gwt_core::decision_queue::{self as queue, AnsweredBy, Registration};
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let root = temp.path().join("one");
    std::fs::create_dir_all(&root).unwrap();
    let tab = sample_project_tab("tab-1", "One", root.clone(), ProjectKind::Git, &[]);
    let (mut runtime, recorded) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let word = |text: &str| Some(text.to_string());
    let registration = Registration {
        kind: word("product"),
        target: word("export"),
        question: word("Keep the old format?"),
        materials: word("It is used by one tool."),
        options: vec!["Yes".into(), "No".into()],
        option_effects: vec!["Both are written.".into(), "One is written.".into()],
        recommendation: word("Yes"),
        reason: word("It costs little."),
        against: word("Two formats to care for."),
        unknowns: word("Nothing found."),
        session_id: word("pm-a"),
        from_pm: true,
        ..Default::default()
    };
    let asked = queue::register(&root, &registration).unwrap().item;
    queue::answer(&root, &asked.id, "Yes", AnsweredBy::User).unwrap();

    let mut review = |more: serde_json::Value| {
        let mut event = serde_json::json!({"kind": "pm_review", "request_id": 1});
        event
            .as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        ask(&mut runtime, &recorded, &tasks, event)
    };
    let list = review(serde_json::json!({"action": "status"}));
    assert_eq!(list["enabled"], true, "it is on from the start");
    assert_eq!(list["projects"][0]["name"], "One");
    assert!(list.get("shown").is_none());
    let key = list["projects"][0]["project_key"].clone();

    let shown = review(serde_json::json!({"action": "status", "shown": key}));
    assert_eq!(shown["shown"]["evaluation"]["questions"]["answered"], 1);
    assert_eq!(shown["shown"]["questions"][0]["needless"], false);
    let marked = review(serde_json::json!({
        "action": "needless", "shown": key, "decision": asked.id, "needless": true}));
    assert_eq!(marked["shown"]["questions"][0]["needless"], true);
    assert_eq!(marked["shown"]["evaluation"]["questions"]["needless"], 1);

    let off = review(serde_json::json!({"action": "switch", "enabled": false}));
    assert_eq!(off["enabled"], false);
    let gone = review(serde_json::json!({"action": "run", "shown": "0123456789abcdef"}));
    assert!(gone["error"].as_str().unwrap().contains("not open"));
}
