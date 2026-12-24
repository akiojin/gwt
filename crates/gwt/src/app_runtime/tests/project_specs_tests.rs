//! SPEC specs-screen: the Specs screen's requests, from the page to its reply.

use super::*;

fn specs_reply(
    runtime: &mut AppRuntime,
    recorded: &Arc<Mutex<Vec<UserEvent>>>,
    tasks: &BlockingTestTaskQueue,
    event: serde_json::Value,
) -> serde_json::Value {
    let scope = ClientScope::Project(runtime.test_context().project_key.clone());
    let immediate = runtime.handle_frontend_event_in_scope(
        "specs".into(),
        serde_json::from_value(event).expect("frontend event"),
        &scope,
    );
    assert!(immediate.is_empty(), "Git is read off the event loop");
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
        .filter(|event| event.target == DispatchTarget::Client("specs".into()))
        .map(|event| serde_json::to_value(&event.event).unwrap())
        .filter(|value| value["kind"].as_str().unwrap().starts_with("spec"))
        .collect();
    assert_eq!(replies.len(), 1, "one reply to the requesting client");
    replies.remove(0)
}

#[test]
fn the_specs_screen_reads_the_list_and_one_spec_of_its_project() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(repo.join("specs/core")).expect("specs");
    init_repo_with_initial_commit(&repo);
    fs::write(
        repo.join("specs/core/alpha.md"),
        "---\nid: alpha\ntitle: Alpha\narea: core\nversion: 1\nrevision: 1\nstatus: retired\nissues: [5]\n---\n\n## 機能要件\n\n- **FR-001**: first\n",
    )
    .expect("spec");
    run_git(&repo, &["add", "specs"]);
    run_git(&repo, &["commit", "-m", "spec"]);
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (mut runtime, recorded) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let mut ask = |event| specs_reply(&mut runtime, &recorded, &tasks, event);

    let list = ask(serde_json::json!({"kind": "load_specs", "request_id": 1}));
    assert_eq!(
        (&list["kind"], &list["request_id"]),
        (&"specs".into(), &1.into())
    );
    assert_eq!(list["view"]["specs"][0]["id"], "alpha");
    assert_eq!(list["view"]["specs"][0]["status"], "retired");
    assert_eq!(list["view"]["specs"][0]["requirements"], 1);

    let detail = ask(serde_json::json!({"kind": "load_specs", "request_id": 2, "spec": "alpha"}));
    assert_eq!(detail["kind"], "spec_detail");
    assert_eq!(detail["view"]["sections"][0]["kind"], "requirements");
    assert_eq!(detail["view"]["sections"][0]["entries"][0]["id"], "FR-001");
    // The repository's own HEAD was read, which GitHub may not have.
    assert_eq!(detail["view"]["url"], serde_json::Value::Null);

    let missing =
        ask(serde_json::json!({"kind": "load_specs", "request_id": 3, "spec": "../secret"}));
    assert_eq!(
        (&missing["kind"], &missing["missing"]),
        (&"specs_error".into(), &true.into())
    );
}
