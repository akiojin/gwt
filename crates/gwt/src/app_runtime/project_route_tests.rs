// Issue #4538 AC-1 / AC-2 / AC-4: per-project URL routing. A browser tab bound
// to `/p/<hash>` announces itself with `frontend_ready` on a Project-scoped
// connection; the runtime resolves that hash against open Projects and Recent
// entries without touching the filesystem on the tao thread.

fn take_recorded_event<T>(
    label: &str,
    recorded_events: &Arc<Mutex<Vec<UserEvent>>>,
    extract: impl Fn(&UserEvent) -> Option<T>,
) -> T {
    wait_for_recorded_event(label, recorded_events, |events| {
        events
            .iter()
            .any(|event| extract(recorded_project_payload(event)).is_some())
    });
    let mut events = recorded_events.lock().expect("event log");
    let index = events
        .iter()
        .position(|event| extract(recorded_project_payload(event)).is_some())
        .expect(label);
    let event = events.remove(index);
    extract(recorded_project_payload(&event)).expect(label)
}

fn take_recent_project_keys_resolution(
    recorded_events: &Arc<Mutex<Vec<UserEvent>>>,
) -> RecentProjectKeysResolved {
    take_recorded_event(
        "recent project key resolution",
        recorded_events,
        |event| match event {
            UserEvent::RecentProjectKeysResolved(resolved) if resolved.gone.is_none() => {
                Some(resolved.clone())
            }
            _ => None,
        },
    )
}

fn route_test_runtime(
    temp: &Path,
    recent: &[&Path],
) -> (AppRuntime, Arc<Mutex<Vec<UserEvent>>>, BlockingTestTaskQueue) {
    let (mut runtime, recorded_events) = sample_runtime_with_events(temp, Vec::new(), None);
    let (blocking_tasks, queued_tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = blocking_tasks;
    runtime.recent_projects = recent
        .iter()
        .map(|path| gwt::RecentProjectEntry {
            path: path.to_path_buf(),
            title: gwt::project_title_from_path(path),
            kind: ProjectKind::NonRepo,
            project_key: None,
            opened_at: None,
            off_list: false,
        })
        .collect();
    (runtime, recorded_events, queued_tasks)
}

#[test]
fn project_route_for_a_known_recent_project_auto_opens_it_for_the_bound_client() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let recent = temp.path().join("recent-project");
    fs::create_dir_all(&recent).expect("recent project");
    let key = gwt_core::paths::resolve_project_scope(&recent).hash;
    let (mut runtime, recorded_events, queued_tasks) =
        route_test_runtime(temp.path(), &[recent.as_path()]);

    let ready = runtime.handle_frontend_event_in_scope(
        "client-a".into(),
        FrontendEvent::FrontendReady,
        &crate::app_runtime::ClientScope::Project(key.clone()),
    );
    assert!(
        ready.is_empty(),
        "hash resolution runs off the tao thread: {ready:?}"
    );
    assert!(runtime.tabs.is_empty());

    drain_queued_blocking_tasks(&queued_tasks);
    let resolved = take_recent_project_keys_resolution(&recorded_events);
    runtime.handle_recent_project_keys_resolved(resolved);
    let committed = commit_pending_project_navigation(&mut runtime, &queued_tasks, &recorded_events);

    assert_eq!(runtime.tabs.len(), 1, "the known Recent project opens");
    assert!(
        committed.iter().any(|event| matches!(event.event, BackendEvent::WorkspaceState { .. })
            && event.target == DispatchTarget::Project(key.clone())),
        "the waiting /p/<hash> client receives the Project full sync: {committed:?}"
    );
    assert!(committed
        .iter()
        .all(|event| !matches!(event.event, BackendEvent::ProjectNotFound { .. })));
}

/// mobile-remote-access FR-049: a project is opened on the computer only. The
/// screens of a phone connect again by themselves, also after it was closed.
#[test]
fn a_phones_screen_does_not_open_a_closed_project() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let recent = temp.path().join("recent-project");
    fs::create_dir_all(&recent).expect("recent project");
    let key = gwt_core::paths::resolve_project_scope(&recent).hash;
    let (runtime, _, _) = route_test_runtime(temp.path(), &[recent.as_path()]);
    let ask = FrontendEvent::FrontendReady;
    let passed = runtime.carry_out_screen(&key, "phone-screen-1".into(), ask, || true);
    assert!(passed.is_none(), "{passed:?}");
}

/// project-list-screen FR-014: a closed project says that its folder is not
/// there any more before anybody opens it.
#[test]
fn the_list_says_which_closed_projects_lost_their_folder() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let here = temp.path().join("here");
    fs::create_dir_all(&here).expect("recent project");
    let gone = temp.path().join("moved");
    let (mut runtime, recorded_events, queued_tasks) =
        route_test_runtime(temp.path(), &[here.as_path(), gone.as_path()]);
    runtime.ensure_recent_project_keys();
    drain_queued_blocking_tasks(&queued_tasks);
    let read = take_recorded_event("folders", &recorded_events, |event| match event {
        UserEvent::RecentProjectKeysResolved(resolved) if resolved.gone.is_some() => {
            Some(resolved.clone())
        }
        _ => None,
    });
    assert_eq!(
        runtime
            .handle_recent_project_keys_resolved(read.clone())
            .len(),
        1
    );
    assert!(
        runtime.handle_recent_project_keys_resolved(read).is_empty(),
        "the same answer changes nothing"
    );
    let marks: Vec<_> = runtime
        .hub_state_view()
        .recent_projects
        .iter()
        .map(|project| project.folder_gone)
        .collect();
    assert_eq!(marks, [false, true]);
}

/// project-list-screen FR-018: only the list changes. The entry stays with its
/// address, and opening the project puts it back.
#[test]
fn a_closed_project_leaves_the_list_and_comes_back_when_it_is_opened() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let (old, other) = (temp.path().join("old"), temp.path().join("other"));
    for folder in [&old, &other] {
        fs::create_dir_all(folder).expect("recent project");
    }
    let key = gwt_core::paths::resolve_project_scope(&old).hash;
    let (mut runtime, recorded_events, queued_tasks) =
        route_test_runtime(temp.path(), &[old.as_path(), other.as_path()]);
    runtime.ensure_recent_project_keys();
    drain_queued_blocking_tasks(&queued_tasks);
    let resolved = take_recent_project_keys_resolution(&recorded_events);
    runtime.handle_recent_project_keys_resolved(resolved);
    let set_listed = |runtime: &mut AppRuntime, listed| {
        runtime.handle_frontend_event_in_scope(
            "hub".into(),
            FrontendEvent::SetClosedProjectListed {
                project_key: key.to_string(),
                listed,
            },
            &crate::app_runtime::ClientScope::Hub,
        )
    };
    let listed = |runtime: &AppRuntime| -> Vec<String> {
        let hub = runtime.hub_state_view();
        let titles = hub.recent_projects.iter().map(|project| &project.title);
        titles.cloned().collect()
    };

    let answer = set_listed(&mut runtime, false);
    assert!(
        matches!(&answer[..], [OutboundEvent { target: DispatchTarget::Hub, event: BackendEvent::HubState { hub }, .. }]
            if hub.recent_projects.len() == 1),
        "{answer:?}"
    );
    assert_eq!(listed(&runtime), ["other"]);
    let offered = runtime.known_projects();
    assert!(offered.iter().all(|project| project.title != "old"));
    let saved: Vec<_> = runtime
        .recent_projects
        .iter()
        .map(|entry| serde_json::to_value(entry).expect("entry")["off_list"].clone())
        .collect();
    assert_eq!(saved, [serde_json::json!(true), serde_json::Value::Null]);

    set_listed(&mut runtime, true);
    assert_eq!(listed(&runtime), ["old", "other"]);

    set_listed(&mut runtime, false);
    runtime.open_project_path_events(old);
    commit_pending_project_navigation(&mut runtime, &queued_tasks, &recorded_events);
    assert_eq!(listed(&runtime), ["old", "other"]);
    // An old page asks while the project is open: closing it later must not
    // find it gone from the list.
    set_listed(&mut runtime, false);
    assert_eq!(listed(&runtime), ["old", "other"]);
}

#[test]
fn project_route_for_an_unknown_hash_replies_not_found_to_that_client_only() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let recent = temp.path().join("recent-project");
    fs::create_dir_all(&recent).expect("recent project");
    let unknown = gwt_core::repo_hash::ProjectKey::parse("cccccccccccccccc").expect("valid unresolved hash");
    let (mut runtime, recorded_events, queued_tasks) =
        route_test_runtime(temp.path(), &[recent.as_path()]);

    assert!(runtime
        .handle_frontend_event_in_scope(
            "client-a".into(),
            FrontendEvent::FrontendReady,
            &crate::app_runtime::ClientScope::Project(unknown.clone()),
        )
        .is_empty());
    drain_queued_blocking_tasks(&queued_tasks);
    let resolved = take_recent_project_keys_resolution(&recorded_events);
    let events = runtime.handle_recent_project_keys_resolved(resolved);

    let not_found: Vec<_> = events
        .iter()
        .filter(|event| matches!(event.event, BackendEvent::ProjectNotFound { .. }))
        .collect();
    assert_eq!(not_found.len(), 1, "{events:?}");
    assert_eq!(
        not_found[0].target,
        DispatchTarget::Client("client-a".to_string())
    );
    let payload = serde_json::to_string(&not_found[0].event).expect("serialize");
    assert!(payload.contains("cccccccccccccccc"));
    assert!(
        !payload.contains(&recent.display().to_string()),
        "not-found never discloses a filesystem path: {payload}"
    );
    assert!(runtime.tabs.is_empty());
    assert!(queued_tasks.lock().expect("task queue").is_empty());

    // With every Recent key cached, the answer needs no further worker.
    let again = runtime.handle_frontend_event_in_scope(
        "client-b".into(),
        FrontendEvent::FrontendReady,
        &crate::app_runtime::ClientScope::Project(unknown),
    );
    assert!(again.iter().any(|event| matches!(event.event, BackendEvent::ProjectNotFound { .. })
        && event.target == DispatchTarget::Client("client-b".to_string())));
}

#[test]
fn a_page_whose_turn_another_project_took_is_not_left_waiting() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let first = temp.path().join("first");
    let second = temp.path().join("second");
    fs::create_dir_all(&first).expect("first project");
    fs::create_dir_all(&second).expect("second project");
    let (mut runtime, recorded_events, queued_tasks) =
        route_test_runtime(temp.path(), &[first.as_path(), second.as_path()]);
    let first_key = gwt_core::paths::resolve_project_scope(&first).hash;
    let second_key = gwt_core::paths::resolve_project_scope(&second).hash;
    runtime.remember_recent_project_key(first, first_key.clone());
    runtime.remember_recent_project_key(second, second_key.clone());

    let ready = |runtime: &mut AppRuntime, client: &str, key: &gwt_core::repo_hash::ProjectKey| {
        runtime.handle_frontend_event_in_scope(
            client.into(),
            FrontendEvent::FrontendReady,
            &crate::app_runtime::ClientScope::Project(key.clone()),
        )
    };
    ready(&mut runtime, "client-a", &first_key);
    ready(&mut runtime, "client-b", &second_key);
    ready(&mut runtime, "client-c", &second_key);
    let events: Vec<_> = (0..3)
        .flat_map(|_| {
            commit_pending_project_navigation(&mut runtime, &queued_tasks, &recorded_events)
        })
        .collect();

    let told: Vec<_> = events
        .iter()
        .filter_map(|event| match (&event.target, &event.event) {
            (
                DispatchTarget::Project(key),
                BackendEvent::ProjectNotFound {
                    folder: Some(folder),
                    ..
                },
            ) => Some((key.clone(), folder.state)),
            _ => None,
        })
        .collect();
    assert_eq!(
        told,
        [(first_key, gwt::ProjectFolderState::Superseded)],
        "the second project was still coming for both of its pages"
    );
    assert!(events
        .iter()
        .any(|event| matches!(event.event, BackendEvent::WorkspaceState { .. })
            && event.target == DispatchTarget::Project(second_key.clone())));
}

/// The repository was moved out of a folder that is still there. Opened as it
/// is, the project would come up empty, without Git and without its tasks.
#[test]
fn a_project_whose_repository_left_its_folder_keeps_its_address_and_asks_for_the_new_place() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let folder = temp.path().join("shop");
    fs::create_dir_all(folder.join(".gwt")).expect("what stayed behind");
    let key = gwt_core::repo_hash::ProjectKey::parse("abcdefabcdefabcd").expect("key");
    let (mut runtime, recorded_events, queued_tasks) =
        route_test_runtime(temp.path(), &[folder.as_path()]);
    runtime.recent_projects[0].kind = ProjectKind::Git;
    runtime.recent_projects[0].project_key = Some(key.to_string());

    runtime.handle_frontend_event_in_scope(
        "client-a".into(),
        FrontendEvent::FrontendReady,
        &crate::app_runtime::ClientScope::Project(key.clone()),
    );
    drain_queued_blocking_tasks(&queued_tasks);
    let resolved = take_recent_project_keys_resolution(&recorded_events);
    runtime.handle_recent_project_keys_resolved(resolved);
    let events = commit_pending_project_navigation(&mut runtime, &queued_tasks, &recorded_events);

    let told: Vec<_> = events
        .iter()
        .filter_map(|event| match (&event.target, &event.event) {
            (
                DispatchTarget::Project(told),
                BackendEvent::ProjectNotFound {
                    folder: Some(folder),
                    ..
                },
            ) => Some((told.clone(), folder.state, folder.path.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        told,
        [(
            key.clone(),
            gwt::ProjectFolderState::NoRepository,
            "~/shop".to_string()
        )]
    );
    assert!(runtime.tabs.is_empty());
    assert_eq!(
        runtime.recent_projects[0].project_key,
        Some(key.to_string())
    );

    runtime.ensure_recent_project_keys();
    drain_queued_blocking_tasks(&queued_tasks);
    let gone = take_recorded_event("folders", &recorded_events, |event| match event {
        UserEvent::RecentProjectKeysResolved(resolved) => resolved.gone.clone(),
        _ => None,
    });
    assert_eq!(gone, HashSet::from([folder]));
}

/// The page of a project whose folder is away: what it is told, and where the
/// person goes on once the folder is back.
#[test]
fn project_route_without_its_folder_says_where_it_looked_and_follows_the_folder_back() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let folder = temp.path().join("disk").join("shop");
    let key = gwt_core::repo_hash::ProjectKey::parse("abcdefabcdefabcd").expect("key");
    let (mut runtime, recorded_events, queued_tasks) =
        route_test_runtime(temp.path(), &[folder.as_path()]);
    runtime.recent_projects[0].project_key = Some(key.to_string());
    runtime.project_route = crate::app_runtime::project_route::ProjectRouteState::at_startup(&runtime.recent_projects, &[]);

    let ready = |runtime: &mut AppRuntime| {
        runtime.handle_frontend_event_in_scope(
            "client-a".into(),
            FrontendEvent::FrontendReady,
            &crate::app_runtime::ClientScope::Project(key.clone()),
        )
    };
    let told = |events: &[OutboundEvent]| {
        let replies: Vec<_> = events
            .iter()
            .filter(|event| matches!(event.event, BackendEvent::ProjectNotFound { .. }))
            .collect();
        assert_eq!(replies.len(), 1, "{events:?}");
        assert_eq!(replies[0].target, DispatchTarget::Project(key.clone()));
        serde_json::to_value(&replies[0].event).expect("serialize")
    };

    assert!(ready(&mut runtime).is_empty());
    let events = commit_pending_project_navigation(&mut runtime, &queued_tasks, &recorded_events);
    let away = told(&events);
    assert_eq!(away["folder"]["title"], "shop");
    assert_eq!(away["folder"]["path"], "~/disk/shop");
    assert_eq!(away["folder"]["state"], "unreachable");
    assert!(runtime.tabs.is_empty());

    fs::create_dir_all(&folder).expect("the disk is connected again");
    assert!(ready(&mut runtime).is_empty());
    let events = commit_pending_project_navigation(&mut runtime, &queued_tasks, &recorded_events);
    let back = told(&events);
    let now = gwt_core::paths::resolve_project_scope(&folder).hash;
    assert!(back.get("folder").is_none());
    assert_eq!(back["moved_to"], now.to_string());
    assert_eq!(runtime.tabs.len(), 1);
    assert_eq!(
        runtime.recent_projects[0].project_key,
        Some(now.to_string())
    );
}

#[test]
fn hub_catalog_carries_recent_project_keys_once_they_are_resolved() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let recent = temp.path().join("recent-project");
    fs::create_dir_all(&recent).expect("recent project");
    let key = gwt_core::paths::resolve_project_scope(&recent).hash;
    let (mut runtime, recorded_events, queued_tasks) =
        route_test_runtime(temp.path(), &[recent.as_path()]);

    let hub = runtime.handle_frontend_event_in_scope(
        "hub".into(),
        FrontendEvent::FrontendReady,
        &crate::app_runtime::ClientScope::Hub,
    );
    assert!(hub.iter().any(|event| matches!(&event.event, BackendEvent::HubState { hub }
        if hub.recent_projects[0].project_key.is_none())));

    drain_queued_blocking_tasks(&queued_tasks);
    let resolved = take_recent_project_keys_resolution(&recorded_events);
    let events = runtime.handle_recent_project_keys_resolved(resolved);

    assert!(
        events.iter().any(|event| event.target == DispatchTarget::Hub
            && matches!(&event.event, BackendEvent::HubState { hub }
                if hub.recent_projects[0].project_key.as_deref() == Some(key.as_str()))),
        "Hub clients receive path-free Recent links after resolution: {events:?}"
    );
}

#[test]
fn control_project_open_replies_with_the_committed_project_key() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let target = temp.path().join("cli-project");
    fs::create_dir_all(&target).expect("cli project");
    let key = gwt_core::paths::resolve_project_scope(&target).hash;
    let (mut runtime, recorded_events, queued_tasks) = route_test_runtime(temp.path(), &[]);
    let (reply, mut outcome) = ProjectOpenReply::channel();

    assert!(runtime.control_project_open_events(target, reply).is_empty());
    assert!(
        outcome.try_recv().is_err(),
        "the reply waits for the committed open"
    );
    commit_pending_project_navigation(&mut runtime, &queued_tasks, &recorded_events);

    assert_eq!(outcome.try_recv().expect("reply sent"), Ok(key));
    assert_eq!(runtime.tabs.len(), 1);
}

#[test]
fn control_project_open_rejects_a_path_that_cannot_be_opened() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let missing = temp.path().join("missing-project");
    let (mut runtime, recorded_events, queued_tasks) = route_test_runtime(temp.path(), &[]);
    let (reply, mut outcome) = ProjectOpenReply::channel();

    runtime.control_project_open_events(missing, reply);
    commit_pending_project_navigation(&mut runtime, &queued_tasks, &recorded_events);

    assert!(matches!(
        outcome.try_recv().expect("reply sent"),
        Err(ProjectOpenControlFailure::Rejected(_))
    ));
    assert!(runtime.tabs.is_empty());
}

#[test]
fn control_project_open_reports_a_superseded_request_as_unavailable() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = ScopedGwtHome::set(temp.path());
    let first = temp.path().join("first");
    let second = temp.path().join("second");
    fs::create_dir_all(&first).expect("first project");
    fs::create_dir_all(&second).expect("second project");
    let (mut runtime, recorded_events, queued_tasks) = route_test_runtime(temp.path(), &[]);
    let (reply, mut outcome) = ProjectOpenReply::channel();

    runtime.control_project_open_events(first, reply);
    runtime.open_project_path_events(second);
    drain_queued_blocking_tasks(&queued_tasks);
    for _ in 0..2 {
        let prepared = take_project_navigation_completion(&recorded_events);
        runtime.handle_project_navigation_prepared(prepared);
    }

    assert!(matches!(
        outcome.try_recv().expect("reply sent"),
        Err(ProjectOpenControlFailure::Unavailable(_))
    ));
}
