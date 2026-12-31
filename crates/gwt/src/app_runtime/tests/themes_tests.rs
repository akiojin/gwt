//! Issue #7643 (SPEC #7007 T-025): the Themes screen of a project.

use super::*;
use gwt_github::client::{ThemeIssue, ThemeSubIssue};

fn theme(number: u64, sub_issues: &[(u64, IssueState)]) -> ThemeIssue {
    ThemeIssue {
        number: IssueNumber(number),
        title: format!("Theme {number}"),
        body: "What the theme is for.".to_string(),
        url: format!("https://github.com/example/repo/issues/{number}"),
        sub_issues_total: sub_issues.len() as u64,
        sub_issues_completed: sub_issues
            .iter()
            .filter(|(_, state)| *state == IssueState::Closed)
            .count() as u64,
        sub_issues: sub_issues
            .iter()
            .map(|(number, state)| ThemeSubIssue {
                number: IssueNumber(*number),
                title: format!("Issue {number}"),
                state: *state,
                cancelled: false,
                closed_at: None,
                url: format!("https://github.com/example/repo/issues/{number}"),
                in_repository: true,
            })
            .collect(),
    }
}

struct ThemesFixture {
    runtime: AppRuntime,
    recorded: Arc<Mutex<Vec<UserEvent>>>,
    tasks: BlockingTestTaskQueue,
    client: Arc<FakeIssueClient>,
    repo: PathBuf,
}

fn themes_fixture(temp: &Path, git: bool) -> ThemesFixture {
    let repo = temp.join("repo");
    fs::create_dir_all(&repo).expect("repo");
    if git {
        init_repo(&repo);
    }
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (mut runtime, recorded) = sample_runtime_with_events(temp, vec![tab], Some("tab-1"));
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    let client = Arc::new(FakeIssueClient::new());
    runtime.issue_client_factory = Arc::new({
        let client = Arc::clone(&client);
        move |_owner, _repo| {
            let client: Arc<dyn IssueClient> = client.clone();
            Ok(client)
        }
    });
    ThemesFixture {
        runtime,
        recorded,
        tasks,
        client,
        repo,
    }
}

/// Send one request from the project page and return its off-loop reply.
fn themes_reply(fixture: &mut ThemesFixture, event: serde_json::Value) -> serde_json::Value {
    let scope = ClientScope::Project(fixture.runtime.test_context().project_key.clone());
    let immediate = fixture.runtime.handle_frontend_event_in_scope(
        "themes".into(),
        serde_json::from_value(event).expect("frontend event"),
        &scope,
    );
    assert!(immediate.is_empty(), "GitHub is read off the event loop");
    let task = fixture.tasks.lock().unwrap().remove(0);
    task();
    let mut replies: Vec<serde_json::Value> = fixture
        .recorded
        .lock()
        .unwrap()
        .drain(..)
        // The reply is bound to the project it was asked for, so it is
        // dropped if that project is gone by the time it arrives.
        .filter_map(|event| match event {
            UserEvent::ProjectCompletion { event, .. } => match *event {
                UserEvent::Dispatch(events) => Some(events),
                _ => None,
            },
            _ => None,
        })
        .flatten()
        .filter(|event| event.target == DispatchTarget::Client("themes".into()))
        .map(|event| serde_json::to_value(&event.event).unwrap())
        .filter(|value| {
            [
                "themes",
                "theme_error",
                "finished_work",
                "follow_up_task_result",
                "task_tokens",
            ]
            .contains(&value["kind"].as_str().unwrap())
        })
        .collect();
    assert_eq!(replies.len(), 1, "one reply to the requesting client");
    replies.remove(0)
}

#[test]
fn themes_screen_reads_themes_and_what_finished_today() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut fixture = themes_fixture(temp.path(), true);
    fixture.client.seed_themes(vec![theme(
        7,
        &[(8, IssueState::Open), (9, IssueState::Closed)],
    )]);
    // Only the work of #9 was merged today. #10 was closed without any, and the
    // work of #11 finished on another day.
    let cache = Cache::new(issue_cache_root(&fixture.repo));
    for number in [9, 10, 11] {
        let mut issue = sample_issue_snapshot(number, "Issue", &[], "", "2026-04-20T00:00:00Z");
        cache.write_snapshot(&issue).unwrap();
        issue.state = IssueState::Closed;
        cache.write_snapshot(&issue).unwrap();
    }
    let records =
        gwt::scheduler_prefs_path_for_repo_path(&fixture.repo).with_file_name("work-results.jsonl");
    std::fs::create_dir_all(records.parent().unwrap()).unwrap();
    let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
    let line = |number: u64, at: &str, event: serde_json::Value| {
        let mut line = event;
        line["issue_number"] = number.into();
        line["at"] = at.into();
        format!("{line}\n")
    };
    let started = serde_json::json!({ "event": "started", "tool": "codex" });
    let merged = serde_json::json!({ "event": "merged", "pr_number": 90, "merged_sha": "abc" });
    let work = [
        line(9, "2026-04-20T00:00:00Z", started.clone()),
        line(9, &now, merged.clone()),
        line(11, "2026-04-20T00:00:00Z", started),
        line(11, "2026-04-20T00:30:00Z", merged),
    ];
    std::fs::write(&records, work.concat()).unwrap();

    let reply = themes_reply(
        &mut fixture,
        serde_json::json!({"kind": "load_themes", "request_id": 3}),
    );

    assert_eq!(reply["kind"], "themes");
    assert_eq!(reply["request_id"], 3);
    assert_eq!(reply["view"]["completed_today"], 1);
    let themes = reply["view"]["themes"].as_array().unwrap();
    assert_eq!(themes.len(), 1);
    assert_eq!(themes[0]["number"], 7);
    assert_eq!(themes[0]["issues_total"], 2);
    assert_eq!(themes[0]["issues_completed"], 1);
    assert_eq!(themes[0]["issues"][1]["state"], "closed");
}

// SPEC gui/theme-management FR-019 to FR-022: a change answers with the themes
// as they are then, and a refusal with its reason.
#[test]
fn a_theme_is_described_stopped_and_started_again_from_the_screen() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut fixture = themes_fixture(temp.path(), true);
    fixture.client.seed(sample_issue_snapshot(
        7,
        "Theme 7",
        &["gwt-theme"],
        "What the theme is for.",
        "2026-04-20T00:00:00Z",
    ));
    let mut change = |change: serde_json::Value| {
        let mut event = serde_json::json!({"kind": "change_theme", "number": 7, "request_id": 5});
        for (key, value) in change.as_object().unwrap() {
            event[key] = value.clone();
        }
        themes_reply(&mut fixture, event)
    };

    let reply = change(serde_json::json!({"change": "describe",
        "words": {"purpose": "New words.", "done_when": ["It works"]},
        "previous": {"purpose": "What the theme is for.", "done_when": []}}));
    assert_eq!(reply["request_id"], 5);
    assert_eq!(reply["view"]["themes"][0]["purpose"], "New words.");
    assert_eq!(reply["view"]["themes"][0]["done_when"][0], "It works");

    let reply = change(serde_json::json!({"change": "stop"}));
    assert_eq!(reply["view"]["themes"], serde_json::json!([]));
    assert_eq!(reply["view"]["ended"][0]["state"]["kind"], "stopped");

    let reply = change(serde_json::json!({"change": "unfinished", "why": "Not yet"}));
    assert_eq!(reply["kind"], "theme_error");
    assert_eq!(reply["message"], "Theme #7 is not finished.");

    let reply = change(serde_json::json!({"change": "restart"}));
    assert_eq!(reply["view"]["themes"][0]["number"], 7);
    assert_eq!(reply["view"]["ended"], serde_json::json!([]));
}

// SPEC gui/theme-management FR-025: the task is answered to the page that asked
// first, then the queue is changed by the request the page itself would send.
#[test]
fn a_task_is_added_under_its_theme_and_then_queued() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut fixture = themes_fixture(temp.path(), true);
    fixture
        .client
        .create_issue("Refresh", "Why.", &["gwt-theme".to_string()])
        .unwrap();
    let mut add = |event: serde_json::Value| {
        let scope = ClientScope::Project(fixture.runtime.test_context().project_key.clone());
        let immediate = fixture.runtime.handle_frontend_event_in_scope(
            "themes".into(),
            serde_json::from_value(event).expect("frontend event"),
            &scope,
        );
        assert!(immediate.is_empty(), "GitHub is written off the event loop");
        let task = fixture.tasks.lock().unwrap().remove(0);
        task();
        let mut replies = Vec::new();
        let mut follow_ups = Vec::new();
        for event in fixture.recorded.lock().unwrap().drain(..) {
            let UserEvent::ProjectCompletion { event, .. } = event else {
                panic!("bound to the project it was asked for");
            };
            match *event {
                UserEvent::Dispatch(events) => replies.extend(
                    events
                        .into_iter()
                        .map(|event| serde_json::to_value(&event.event).unwrap()),
                ),
                UserEvent::Frontend {
                    client_id, event, ..
                } => {
                    assert_eq!(client_id, "themes");
                    follow_ups.push(format!("{event:?}"));
                }
                _ => panic!("an answer and a request"),
            }
        }
        assert_eq!(replies.len(), 1);
        (replies.remove(0), follow_ups)
    };

    let (reply, follow_ups) = add(serde_json::json!({"kind": "add_task", "request_id": 4,
        "title": "Search", "body": "Find a word.", "theme": 1, "queue": true}));
    assert_eq!(reply["kind"], "task_added");
    assert_eq!(reply["request_id"], 4);
    assert_eq!(reply["task"]["number"], 2);
    assert_eq!(reply["task"]["theme"], 1);
    assert_eq!(
        follow_ups,
        ["SchedulerQueuePush { issue_numbers: [2], force: false }"]
    );

    let (_, follow_ups) =
        add(serde_json::json!({"kind": "add_task", "request_id": 5, "title": "Later"}));
    assert_eq!(follow_ups, ["ListScheduler"]);

    let (reply, follow_ups) =
        add(serde_json::json!({"kind": "add_task", "request_id": 6, "title": " ", "queue": true}));
    assert!(reply["error"].as_str().unwrap().contains("title"));
    assert!(follow_ups.is_empty(), "nothing was added");
}

// issue-window-sole-work-surface FR-065: the records are read when asked, off
// the event loop, and the titles come from the project's Issue cache.
#[test]
fn finished_work_is_read_from_the_records_with_its_titles() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut fixture = themes_fixture(temp.path(), true);
    Cache::new(issue_cache_root(&fixture.repo))
        .write_snapshot(&sample_issue_snapshot(
            9,
            "Shared status bar",
            &[],
            "body",
            "2026-04-20T00:00:00Z",
        ))
        .unwrap();
    let records =
        gwt::scheduler_prefs_path_for_repo_path(&fixture.repo).with_file_name("work-results.jsonl");
    std::fs::create_dir_all(records.parent().unwrap()).unwrap();
    std::fs::write(
        &records,
        concat!(
            r#"{"issue_number":9,"at":"2026-12-25T01:00:00Z","event":"started","tool":"codex","model":"m"}"#,
            "\n",
            r#"{"issue_number":9,"at":"2026-12-25T01:30:00Z","event":"landed"}"#,
            "\n",
        ),
    )
    .unwrap();
    let mut ruling = gwt_core::coordination::BoardEntry::new(
        gwt_core::coordination::AuthorKind::Agent,
        "codex",
        gwt_core::coordination::BoardEntryKind::Decision,
        "PM default ruling (override available): the bar is shared. Reason: one place.",
        None,
        None,
        Vec::new(),
        vec!["#9".to_string()],
    );
    ruling.origin_session_id = None;
    gwt::board_provider::post_entry(&fixture.repo, ruling).unwrap();

    let reply = themes_reply(
        &mut fixture,
        serde_json::json!({"kind": "load_finished_work", "request_id": 4}),
    );

    assert_eq!(reply["kind"], "finished_work");
    assert_eq!(reply["request_id"], 4);
    assert_eq!(reply["finished"][0]["title"], "Shared status bar");
    assert_eq!(reply["finished"][0]["minutes"], 30);
    assert_eq!(reply["finished"][0]["own_decisions"], 1);
    assert_eq!(reply["rows"][0]["done"], 1);
    assert!(reply.get("error").is_none());
}

#[test]
fn the_tokens_of_a_task_are_answered_to_the_screen_that_asked() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut fixture = themes_fixture(temp.path(), true);

    let reply = themes_reply(
        &mut fixture,
        serde_json::json!({"kind": "load_task_tokens", "request_id": 4, "issue_number": 9}),
    );

    assert_eq!(reply["kind"], "task_tokens");
    assert_eq!(reply["request_id"], 4);
    assert_eq!(reply["issue_number"], 9);
    assert_eq!(reply["tokens"]["conversations"], 0);
    assert_eq!(reply["tokens"]["agents"], serde_json::json!({}));
    assert!(reply.get("error").is_none());
}

#[test]
fn deleting_a_theme_closes_its_issue_and_answers_with_the_remaining_themes() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut fixture = themes_fixture(temp.path(), true);
    fixture.client.seed(sample_issue_snapshot(
        7,
        "Theme 7",
        &[],
        "body",
        "2026-04-20T00:00:00Z",
    ));
    fixture.client.seed_themes(vec![
        theme(7, &[(8, IssueState::Open)]),
        theme(20, &[(21, IssueState::Open)]),
    ]);

    let reply = themes_reply(
        &mut fixture,
        serde_json::json!({"kind": "delete_theme", "number": 7, "request_id": 4}),
    );

    assert_eq!(reply["kind"], "themes");
    assert_eq!(reply["request_id"], 4);
    let numbers: Vec<u64> = reply["view"]["themes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|theme| theme["number"].as_u64().unwrap())
        .collect();
    assert_eq!(numbers, vec![20]);
    assert!(fixture
        .client
        .call_log()
        .contains(&"set_state:#7:not_planned".to_string()));
}

#[test]
fn deleting_an_issue_that_is_not_a_theme_is_refused() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut fixture = themes_fixture(temp.path(), true);
    fixture
        .client
        .seed_themes(vec![theme(7, &[(8, IssueState::Open)])]);

    let reply = themes_reply(
        &mut fixture,
        serde_json::json!({"kind": "delete_theme", "number": 8, "request_id": 5}),
    );

    assert_eq!(reply["kind"], "theme_error");
    assert_eq!(reply["request_id"], 5);
    assert!(!fixture
        .client
        .call_log()
        .iter()
        .any(|call| call.starts_with("set_state")));
}

#[test]
fn themes_screen_says_why_a_project_without_github_has_no_themes() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut fixture = themes_fixture(temp.path(), false);

    let reply = themes_reply(
        &mut fixture,
        serde_json::json!({"kind": "load_themes", "request_id": 6}),
    );

    assert_eq!(reply["kind"], "theme_error");
    assert_eq!(reply["request_id"], 6);
    assert!(!reply["message"].as_str().unwrap().is_empty());
}

// task-conversation-screen FR-027, AC-024: GitHub is written off the event
// loop and the screen that asked learns the new task's number.
#[test]
fn a_follow_up_of_a_finished_task_answers_with_the_new_task() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut fixture = themes_fixture(temp.path(), true);
    let finished = fixture
        .client
        .create_issue("Work", "body", &[])
        .unwrap()
        .number;
    let request = serde_json::json!({
        "kind": "add_follow_up_task", "request_id": 4,
        "issue_number": finished.0, "text": "Fix the print view. No hurry."
    });
    let refused = themes_reply(&mut fixture, request.clone());
    assert!(refused.get("created").is_none());
    assert!(refused["message"]
        .as_str()
        .unwrap()
        .contains("not finished"));

    fixture
        .client
        .set_state(finished, IssueState::Closed, None)
        .unwrap();
    let made = themes_reply(&mut fixture, request);
    assert_eq!(made["issue_number"], finished.0);
    assert_eq!(made["title"], "Fix the print view");
    assert!(made.get("message").is_none(), "{made}");
    assert_ne!(made["created"], finished.0);
}
