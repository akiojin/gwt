//! SPEC lessons-semantic-search: the project memory list, from the page to its
//! reply.

use super::*;

#[test]
fn the_list_is_answered_to_its_page_and_a_change_comes_with_the_new_list() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("repo");
    init_repo_with_initial_commit(&repo);
    let log = gwt_core::paths::gwt_work_notes_memory_path(&repo);
    fs::create_dir_all(log.parent().unwrap()).expect("work notes");
    fs::write(
        &log,
        "# Memory\n\n## 2026-12-01 — One\n\nA.\n\n## 2026-12-02 — Two\n\nB.\n",
    )
    .expect("memory");
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (mut runtime, recorded) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let mut ask = |event: serde_json::Value| {
        let scope = ClientScope::Project(runtime.test_context().project_key.clone());
        let immediate = runtime.handle_frontend_event_in_scope(
            "page".into(),
            serde_json::from_value(event).expect("frontend event"),
            &scope,
        );
        assert!(immediate.is_empty(), "the log is read off the event loop");
        let task = tasks.lock().unwrap().remove(0);
        task();
        let mut replies: Vec<serde_json::Value> = recorded
            .lock()
            .unwrap()
            .drain(..)
            .filter_map(|event| match event {
                UserEvent::ProjectCompletion { event, .. } => match *event {
                    UserEvent::Dispatch(events) => Some(events),
                    _ => None,
                },
                _ => None,
            })
            .flatten()
            .filter(|event| event.target == DispatchTarget::Client("page".into()))
            .map(|event| serde_json::to_value(&event.event).unwrap())
            .filter(|value| value["kind"] == "project_memory")
            .collect();
        assert_eq!(replies.len(), 1, "one reply to the requesting client");
        replies.remove(0)
    };

    let list = ask(serde_json::json!({"kind": "project_memory", "request_id": 1, "limit": 1}));
    assert_eq!(list["request_id"], 1);
    assert_eq!(list["view"]["total"], 2);
    let entry = &list["view"]["entries"][0];
    assert_eq!(
        (&entry["title"], &entry["parts"][0]["text"]),
        (&"Two".into(), &"B.".into())
    );

    let forgotten = ask(serde_json::json!({
        "kind": "project_memory", "request_id": 2, "limit": 20,
        "change": {"action": "forget", "id": entry["id"]},
    }));
    assert_eq!(forgotten["view"]["entries"][0]["title"], "One");
    assert_eq!(
        forgotten["forgotten"]["text"],
        "## 2026-12-02 — Two\n\nB.\n"
    );

    let mut restore = forgotten["forgotten"].clone();
    restore["action"] = "restore".into();
    let back = ask(serde_json::json!({
        "kind": "project_memory", "request_id": 3, "query": "two", "limit": 20, "change": restore,
    }));
    assert_eq!(
        (&back["view"]["matched"], &back["view"]["total"]),
        (&1.into(), &2.into())
    );

    let refused = ask(serde_json::json!({
        "kind": "project_memory", "request_id": 4, "limit": 20,
        "change": {"action": "forget", "id": "gone"},
    }));
    assert!(refused["change_error"]
        .as_str()
        .unwrap()
        .contains("meanwhile"));
    assert_eq!(refused["view"]["total"], 2);
}
