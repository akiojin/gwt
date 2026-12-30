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
        .filter(|value| value["kind"].as_str().unwrap().contains("spec"))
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

/// spec-progress-view AC-003 (FR-008): the progress is made from the Issues
/// kept on this computer. GitHub is neither asked nor written to, however often
/// the spec is shown.
#[test]
fn the_progress_of_a_spec_is_shown_without_a_word_to_github() {
    fn files_below(dir: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
        let mut files = std::collections::BTreeMap::new();
        for entry in fs::read_dir(dir).expect("kept Issues") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                files.extend(files_below(&path));
            } else {
                let bytes = fs::read(&path).expect("kept file");
                files.insert(path, bytes);
            }
        }
        files
    }

    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(repo.join("specs/core")).expect("specs");
    init_repo_with_initial_commit(&repo);
    fs::write(
        repo.join("specs/core/alpha.md"),
        "---\nid: alpha\ntitle: Alpha\narea: core\nversion: 1\nrevision: 1\nstatus: current\nissues: [7]\n---\n\n## 受け入れ基準\n\n- **AC-001**: first\n",
    )
    .expect("spec");
    run_git(&repo, &["add", "specs"]);
    run_git(&repo, &["commit", "-m", "spec"]);
    // As fetched from GitHub, whose repository the project belongs to.
    run_git(
        &repo,
        &["update-ref", "refs/remotes/origin/develop", "HEAD"],
    );
    let kept = issue_cache_root(&repo);
    Cache::new(kept.clone())
        .write_snapshot(&sample_issue_snapshot(
            7,
            "Take on the criterion",
            &[],
            "Spec: specs/core/alpha.md AC-001\n",
            "2026-12-27T00:00:00Z",
        ))
        .expect("keep the Issue");
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (mut runtime, recorded) = sample_runtime_with_events(temp.path(), vec![tab], Some("tab-1"));
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;

    // Every call to GitHub starts `gh`, at the latest for the credentials.
    let fake_gh = write_fake_gh_issue_list(temp.path());
    let asked = temp.path().join("gh-called");
    let _path = prepend_fake_gh_to_path(&fake_gh);
    let _gh = ScopedEnvOverride::set("GWT_TEST_GH", &fake_gh);
    let _mode = ScopedEnvOverride::set("GWT_FAKE_GH_MODE", "ok");
    let _marker = ScopedEnvOverride::set("GWT_FAKE_GH_MARKER", &asked);
    let before = files_below(&kept);
    assert!(!before.is_empty());

    for request in [
        serde_json::json!({"kind": "load_specs", "request_id": 1}),
        serde_json::json!({"kind": "load_specs", "request_id": 2, "spec": "alpha"}),
        serde_json::json!({"kind": "load_specs", "request_id": 3, "spec": "alpha"}),
        serde_json::json!({"kind": "load_specs", "request_id": 4, "issue": 7}),
        serde_json::json!({"kind": "load_specs", "request_id": 5, "issue": 8}),
    ] {
        let issue = request["issue"].as_u64();
        let detail = request.get("spec").is_some();
        let reply = specs_reply(&mut runtime, &recorded, &tasks, request);
        if detail {
            let criterion = &reply["view"]["sections"][0]["entries"][0];
            assert_eq!(criterion["id"], "AC-001", "{reply}");
            assert_eq!(criterion["progress"]["state"], "open");
            assert_eq!(criterion["progress"]["issues"][0]["number"], 7);
        }
        // specs-screen AC-012: what the Issue takes care of, and nothing for
        // one that is not kept here.
        match issue {
            Some(7) => {
                assert_eq!(reply["kind"], "task_specs", "{reply}");
                assert_eq!(reply["specs"][0]["id"], "alpha");
                assert_eq!(reply["specs"][0]["rules"][0]["id"], "AC-001");
            }
            Some(_) => assert_eq!(reply["specs"], serde_json::json!([]), "{reply}"),
            None => {}
        }
    }

    assert!(!asked.exists(), "GitHub was asked");
    assert!(
        files_below(&kept) == before,
        "the kept Issues are only read"
    );
}
