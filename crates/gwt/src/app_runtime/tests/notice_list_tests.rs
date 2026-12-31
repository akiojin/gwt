//! The notices of every project on every page
//! (notification-toast-center FR-033, FR-034, FR-036).

use super::*;

fn lists(events: &[OutboundEvent]) -> Vec<serde_json::Value> {
    events
        .iter()
        .filter(|event| matches!(event.event, BackendEvent::NoticeList { .. }))
        .inspect(|event| assert_eq!(event.target, DispatchTarget::Hub))
        .map(|event| serde_json::to_value(&event.event).unwrap())
        .collect()
}

#[test]
fn what_happens_while_no_page_is_open_is_told_to_the_next_one() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut runtime = aggregate_test_runtime(temp.path());
    let [a, b] = ["a", "b"].map(|id| runtime.project_key_for_tab(id).unwrap().clone());
    let clients = crate::ClientHub::default().collecting_notice_signals();
    let toast = |level: &str| BackendEvent::SchedulerToast {
        host_notice: false,
        notification_transition: None,
        notification_transition_id: None,
        level: level.into(),
        message: "Issue #8 finished".into(),
        issue_number: Some(8),
    };
    // What a project's page asked for belongs to the project. Home shows its
    // answers itself, and the PM reads its own.
    let _page = clients.register_scoped("page".into(), ClientScope::Project(a.clone()));
    clients.register_scoped("gone".into(), ClientScope::Project(a.clone()));
    clients.unregister("gone");
    clients.register("home".into());
    clients.register_operation("pm".into(), ClientScope::Project(a.clone()));
    clients.dispatch(vec![
        OutboundEvent::project(a.clone(), toast("done")),
        OutboundEvent::reply("page", toast("error")),
        OutboundEvent::reply("gone", toast("error")),
        OutboundEvent::reply("home", toast("info")),
        OutboundEvent::reply("pm", toast("info")),
        OutboundEvent::global_update_notice("info", "Host update ready"),
    ]);
    clients.dispatch(runtime.status_events("b::agent", WindowProcessStatus::Waiting, None));
    clients.dispatch(runtime.status_events("b::shell", WindowProcessStatus::Waiting, None));
    let sent = lists(&runtime.collect_project_notifications(&clients).0);
    let [list] = sent.as_slice() else {
        panic!("one list: {sent:?}");
    };
    let rows = list["notices"].as_array().unwrap();
    let told: Vec<_> = rows
        .iter()
        .map(|row| {
            (
                row["project_key"].as_str(),
                row["category"].as_str().unwrap(),
                row["window_id"].as_str(),
            )
        })
        .collect();
    assert_eq!(
        told,
        [
            (Some(b.as_str()), "decision", Some("b::agent")),
            (None, "info", None),
            (Some(a.as_str()), "info", None),
            (Some(a.as_str()), "report", None),
        ]
    );
    assert_eq!(rows[2]["count"], 2, "also for a page that is gone");
    assert!(lists(&runtime.collect_project_notifications(&clients).0).is_empty());

    let hub = |runtime: &mut AppRuntime, event| {
        runtime.handle_frontend_event_in_scope(
            "later".into(),
            serde_json::from_value(event).unwrap(),
            &ClientScope::Hub,
        )
    };
    let id = rows[0]["id"].clone();
    let read = hub(
        &mut runtime,
        serde_json::json!({"kind": "mark_notices", "ids": [id], "action": "read"}),
    );
    let [read] = lists(&read)
        .try_into()
        .expect("every page hears of it at once");
    assert_eq!(
        (
            read["full"].as_bool(),
            read["notices"][0]["unread"].as_bool()
        ),
        (Some(false), Some(false))
    );

    let ready = hub(&mut runtime, serde_json::json!({"kind": "frontend_ready"}));
    let whole = ready
        .iter()
        .find(|event| matches!(event.event, BackendEvent::NoticeList { full: true, .. }))
        .expect("the whole list");
    assert_eq!(whole.target, DispatchTarget::Client("later".into()));
    let BackendEvent::NoticeList { notices, .. } = &whole.event else {
        unreachable!()
    };
    assert_eq!(notices.len(), 4);
}

/// board-remote-discussion-sync FR-038.
#[test]
fn the_end_of_the_older_board_copy_is_told_in_its_project_once() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut runtime = aggregate_test_runtime(temp.path());
    let key = runtime.project_key_for_tab("a").unwrap().clone();
    let root = runtime.project_context("a").unwrap().project_root;
    let work = gwt_core::paths::gwt_repo_local_work_dir(&root);
    let copied = gwt_core::coordination::coordination_dir(&root);
    for dir in [&work, &copied] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(
        work.join("board.toml"),
        "[github_discussion]\nowner = \"octo\"\nrepo = \"app\"\n",
    )
    .unwrap();
    std::fs::write(copied.join("discussion-topics-sync.json"), "{}").unwrap();
    let clients = crate::ClientHub::default();
    let sent = lists(&runtime.collect_project_notifications(&clients).0);
    let told = &sent[0]["notices"][0];
    assert_eq!(told["project_key"], key.to_string());
    assert_eq!(told["category"], "info");
    assert!(told["message"].as_str().unwrap().contains("octo/app"));
    for _ in 0..2 {
        runtime.board_copies_looked_at.clear();
        assert!(lists(&runtime.collect_project_notifications(&clients).0).is_empty());
    }
}

/// notification-toast-center AC-059.
#[test]
fn what_no_page_was_told_of_yet_is_kept_when_gwt_closes() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut runtime = aggregate_test_runtime(temp.path());
    let path = temp.path().join("notices.json");
    runtime.notices = gwt::notices::NoticeList::open(path.clone());
    let clients = crate::ClientHub::default().collecting_notice_signals();
    clients.dispatch(vec![OutboundEvent::global_update_notice(
        "info",
        "Host update ready",
    )]);
    runtime.keep_last_notices(&clients);
    let kept = gwt::notices::NoticeList::open(path);
    let [row] = kept.rows() else {
        panic!("one notice: {:?}", kept.rows());
    };
    assert_eq!(row.message, "Host update ready");
}
