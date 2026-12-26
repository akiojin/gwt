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
