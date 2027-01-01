use super::*;
use crate::WindowState;

const PROJECT: &str = "0123456789abcdef";
const OTHER: &str = "fedcba9876543210";

fn at(seconds: i64) -> UtcTimestamp {
    UtcTimestamp::from_timestamp(1_798_000_000 + seconds, 0).unwrap()
}

fn issues(level: &str, message: &str, issue_number: Option<u64>) -> NoticeSignal {
    NoticeSignal::Issues {
        project_key: Some(PROJECT.into()),
        level: level.into(),
        transition: None,
        message: message.into(),
        issue_number,
    }
}

fn window(window_id: &str, status: WindowProcessStatus, detail: Option<&str>) -> NoticeSignal {
    NoticeSignal::Window {
        project_key: PROJECT.into(),
        window_id: window_id.into(),
        status,
        ended: Some(WindowEnd {
            detail: detail.map(str::to_owned),
            retryable: false,
        }),
    }
}

fn observe(list: &mut NoticeList, signal: NoticeSignal, seconds: i64) {
    list.observe(signal, at(seconds), |id| {
        (id != "shell").then_some(NoticeAgent {
            name: "Fix the login",
            issue_number: Some(42),
            is_pm: false,
            session_id: None,
        })
    });
}

fn observe_as(list: &mut NoticeList, signal: NoticeSignal, seconds: i64, agent: NoticeAgent<'_>) {
    list.observe(signal, at(seconds), |_| Some(agent));
}

fn open() -> Vec<String> {
    vec![PROJECT.into(), OTHER.into()]
}

#[test]
fn a_cause_is_one_row_with_its_count_and_the_page_agrees_on_causes() {
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../web/__tests__/fixtures/issue-notice-causes.json"
    ))
    .unwrap();
    let texts = |value: &serde_json::Value| -> Vec<String> {
        serde_json::from_value(value.clone()).unwrap()
    };
    let groups = fixture["same_cause"].as_array().unwrap();
    let mut list = NoticeList::default();
    let mut seconds = 0;
    for group in groups {
        for text in texts(group) {
            seconds += 1;
            observe(&mut list, issues("error", &text, None), seconds);
        }
    }
    let counts: Vec<_> = list.rows().iter().map(|row| row.count).collect();
    assert_eq!(
        counts,
        [1, 1, 2, 2, 2],
        "one row for each cause, newest first"
    );
    let stall = &list.rows()[2];
    assert_eq!(stall.times, [at(5), at(6)]);
    assert!(
        stall.details.as_deref().unwrap().contains("700ms"),
        "the latest text"
    );

    for text in texts(&fixture["continued"]) {
        observe(&mut list, issues("error", &text, None), 20);
    }
    assert_eq!(
        list.rows().len(),
        groups.len(),
        "a scan that went on is no notice"
    );
    for text in texts(&fixture["stopped"]) {
        observe(&mut list, issues("error", &text, None), 21);
    }
    assert_eq!(list.rows().len(), groups.len() + 2);
    for (text, message) in fixture["messages"].as_object().unwrap() {
        assert_eq!(&failure_message(text), message);
    }

    observe(
        &mut list,
        issues("warn", "Issue #7 steering requested (1): slow", Some(7)),
        30,
    );
    observe(
        &mut list,
        issues("warn", "Issue #7 steering requested (2): slow", Some(7)),
        31,
    );
    observe(
        &mut list,
        issues("info", "Issue #7 steering requested (2): slow", Some(7)),
        32,
    );
    assert_eq!(list.rows()[1].count, 2);
    assert_eq!(
        list.rows()[1].details.as_deref(),
        Some("Issue #7 steering requested (2): slow")
    );
    assert_eq!(list.rows()[0].count, 1, "another level is another row");
}

/// launch-flow-responsiveness AC-075: the row names the window, and its details
/// hold only the cause.
#[test]
fn a_window_that_left_something_behind_is_named() {
    for said in [CLOSED_PROGRAM_MAY_RUN, CLOSED_CLEANUP_FAILED] {
        let mut list = NoticeList::default();
        let text = format!("“Fix the login” {said} (no answer (os error 11))");
        observe(&mut list, issues("error", &text, Some(42)), 1);
        let row = &list.rows()[0];
        assert_eq!(row.message, format!("“Fix the login” {said}"));
        assert_eq!(row.details.as_deref(), Some("no answer (os error 11)"));
        assert_eq!(row.issue_number, Some(42));
    }
}

#[test]
fn a_waiting_agent_is_a_decision_until_it_goes_on() {
    let mut list = NoticeList::default();
    observe(
        &mut list,
        window("shell", WindowProcessStatus::Waiting, None),
        1,
    );
    assert!(list.rows().is_empty(), "a shell asks for nothing");
    for seconds in 1..4 {
        observe(
            &mut list,
            window("a", WindowProcessStatus::Waiting, None),
            seconds,
        );
    }
    let row = &list.rows()[0];
    assert_eq!((list.rows().len(), row.count, row.unread), (1, 1, true));
    assert_eq!(row.category, NotificationCategory::Decision);
    assert_eq!(row.message, "Fix the login is waiting for your input.");
    assert_eq!(
        (row.issue_number, row.window_id.as_deref()),
        (Some(42), Some("a"))
    );

    observe(
        &mut list,
        window("a", WindowProcessStatus::Running, None),
        5,
    );
    assert!(list.rows()[0].resolved && !list.rows()[0].unread);
    observe(
        &mut list,
        window("a", WindowProcessStatus::Waiting, None),
        6,
    );
    let row = &list.rows()[0];
    assert_eq!((row.count, row.unread, row.resolved), (2, true, false));
}

#[test]
fn a_failure_keeps_its_details_out_of_the_file_and_an_old_window_cannot_clear_it() {
    let mut list = NoticeList::default();
    observe(
        &mut list,
        NoticeSignal::Window {
            project_key: PROJECT.into(),
            window_id: "a".into(),
            status: WindowProcessStatus::Error,
            ended: None,
        },
        0,
    );
    assert!(list.rows().is_empty(), "a saved state alone is no failure");
    let failed = |id| window(id, WindowProcessStatus::Error, Some("exit 1: token"));
    observe(&mut list, failed("a"), 1);
    observe(&mut list, failed("a"), 2);
    let row = &list.rows()[0];
    assert_eq!(
        (list.rows().len(), row.count, row.level.as_str()),
        (1, 1, "error")
    );
    assert_eq!(row.details.as_deref(), Some("exit 1: token"));
    let kept = serde_json::to_string(&list.saved()).unwrap();
    assert!(!kept.contains("token") && kept.contains("\"had_details\":true"));

    observe(
        &mut list,
        window("a", WindowProcessStatus::Running, None),
        3,
    );
    assert!(list.rows().is_empty(), "the agent runs again");
    observe(&mut list, failed("b"), 4);
    observe(
        &mut list,
        window("a", WindowProcessStatus::Stopped, None),
        5,
    );
    assert_eq!(list.rows().len(), 1, "an earlier window of the issue ended");
    list.forget_window("a");
    assert_eq!(list.rows().len(), 1);
    list.forget_window("b");
    assert!(list.rows().is_empty(), "its window was closed");
}

#[test]
fn the_same_stall_and_a_repeated_launch_request_are_no_news_once_read() {
    let mut list = NoticeList::default();
    let events = [
        issues(
            "error",
            "Issues scan stalled for 95s (poll interval 15s)",
            None,
        ),
        issues("info", "Issues launch requested", Some(7)),
        issues("warn", "Process exited with status 1", Some(7)),
    ];
    for seconds in [1, 5] {
        for event in &events {
            observe(&mut list, event.clone(), seconds);
        }
        let ids: Vec<_> = list.rows().iter().map(|row| row.id.clone()).collect();
        if seconds == 1 {
            assert!(list.rows().iter().all(|row| row.unread));
            list.apply(&ids, NoticeAction::Read);
        }
    }
    let told: Vec<_> = list
        .rows()
        .iter()
        .map(|row| (row.count, row.unread))
        .collect();
    assert_eq!(told, [(2, true), (2, false), (2, false)]);
}

#[test]
fn a_standing_failure_is_one_row_that_is_read_when_it_ends() {
    let mut list = NoticeList::default();
    let standing = |last_error: Option<&str>, blackout: Option<&str>| NoticeSignal::Standing {
        project_key: PROJECT.into(),
        last_error: last_error.map(str::to_owned),
        blackout: blackout.map(str::to_owned),
    };
    let failure = "scan failed at readback stage: offline for 3s";
    observe(&mut list, issues("error", failure, None), 1);
    for seconds in 2..5 {
        observe(
            &mut list,
            standing(Some(&format!("Issues: {failure}")), Some("no agent")),
            seconds,
        );
    }
    assert_eq!(list.rows().len(), 2, "the status tells of the same failure");
    assert!(list.rows().iter().all(|row| row.count == 1 && row.unread));
    observe(&mut list, issues("error", failure, None), 5);
    let states: Vec<_> = list.rows().iter().map(|row| row.state).collect();
    assert_eq!(
        states,
        [Some(NoticeState::IssuesFailure), Some(NoticeState::NoAgent)],
        "a page can lead to each"
    );
    // A row kept by an earlier gwt says nothing of its state.
    let mut kept = NoticeList {
        rows: list.rows().to_vec(),
        ..Default::default()
    };
    kept.rows[1].state = None;
    observe(&mut kept, standing(None, Some("no agent")), 6);
    assert_eq!(kept.rows()[1].state, Some(NoticeState::NoAgent));
    observe(&mut list, standing(None, None), 6);
    assert!(list.rows().iter().all(|row| row.resolved && !row.unread));

    observe(
        &mut list,
        issues("error", "control publish refused", None),
        7,
    );
    observe(&mut list, standing(None, None), 8);
    assert!(list.rows()[0].unread, "another failure is not over with it");
}

/// The text holds inner values and a command for agents.
#[test]
fn a_changed_record_is_told_without_its_inner_values_and_is_over_when_put_right() {
    let mut list = NoticeList::default();
    let conflict = |revision: u32| {
        format!(
            "Agent mirror conflict: project={PROJECT}, phase=Active, revision={revision}, observed=ab12; inspect agent.registry.status, then explicitly quarantine_replay_mirror"
        )
    };
    let standing = |last_error: Option<String>| NoticeSignal::Standing {
        project_key: PROJECT.into(),
        last_error,
        blackout: None,
    };
    observe(&mut list, issues("error", &conflict(7), None), 1);
    observe(&mut list, issues("error", &conflict(8), None), 2);
    observe(&mut list, standing(Some(conflict(9))), 3);
    assert_eq!(list.rows().len(), 1, "one cause, whatever its values");
    assert_eq!(list.rows()[0].message, RECORD_CONFLICT);
    assert!(list.rows()[0].unread && !list.rows()[0].resolved);
    // A task whose start met it is another row, and ends with it.
    observe(&mut list, issues("error", &conflict(9), Some(42)), 4);
    observe(
        &mut list,
        window("a", WindowProcessStatus::Running, None),
        5,
    );
    observe(
        &mut list,
        window("a", WindowProcessStatus::Error, Some(&conflict(9))),
        6,
    );
    let told = serde_json::to_string(list.rows()).unwrap();
    for inner in ["quarantine", "revision", "ab12", "registry"] {
        assert!(!told.contains(inner), "{inner} is not for a person");
    }

    observe(&mut list, standing(None), 7);
    let over: Vec<_> = (list.rows().iter())
        .filter(|row| row.message == RECORD_CONFLICT)
        .collect();
    assert_eq!(over.len(), 2);
    assert!(over.iter().all(|row| row.resolved && !row.unread));
}

#[test]
fn every_page_gets_the_list_once_and_then_only_what_changed() {
    let mut list = NoticeList::default();
    observe(&mut list, issues("done", "Issue #1 finished", Some(1)), 1);
    let mut other = issues("info", "Issue registered", Some(2));
    let NoticeSignal::Issues { project_key, .. } = &mut other else {
        unreachable!()
    };
    *project_key = Some(OTHER.into());
    observe(&mut list, other, 2);

    let whole = list.change(open()).unwrap();
    assert_eq!((whole.full, whole.notices.len()), (true, 2));
    assert_eq!(whole.notices[1].category, NotificationCategory::Report);
    assert_eq!(list.change(open()), None);
    assert_eq!(list.whole_for_new_page(open).notices, whole.notices);

    let ids = [whole.notices[0].id.clone(), "gone".to_owned()];
    list.apply(&ids, NoticeAction::Read);
    let read = list.change(open()).unwrap();
    assert_eq!(
        (read.full, read.notices.len(), read.notices[0].unread),
        (false, 1, false)
    );
    list.apply(&ids, NoticeAction::Read);
    assert_eq!(list.change(open()), None, "it was read already");

    let closed = list.change(vec![PROJECT.into()]).unwrap();
    assert_eq!(
        closed.removed,
        [ids[0].clone()],
        "a closed project's rows wait"
    );
    assert_eq!(list.change(open()).unwrap().notices.len(), 1);
    list.apply(&ids, NoticeAction::Dismiss);
    assert_eq!(list.change(open()).unwrap().removed, [ids[0].clone()]);
}

#[test]
fn a_busy_project_never_pushes_out_the_rows_of_another() {
    let mut list = NoticeList::default();
    observe(
        &mut list,
        NoticeSignal::Issues {
            project_key: None,
            level: "info".into(),
            transition: None,
            message: "Update ready".into(),
            issue_number: None,
        },
        0,
    );
    for number in 1..=MAX_ROWS as u64 + 5 {
        observe(
            &mut list,
            issues("info", "queued", Some(number)),
            number as i64,
        );
    }
    assert_eq!(list.rows().len(), MAX_ROWS + 1);
    assert_eq!(list.dropped, 5);
    let last = list.rows().last().unwrap();
    assert_eq!(
        (last.project_key.as_ref(), last.message.as_str()),
        (None, "Update ready")
    );
}

#[test]
fn the_rows_come_back_after_a_restart_and_the_same_wait_is_not_new() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notices.json");
    let mut list = NoticeList::default();
    observe(
        &mut list,
        window("a", WindowProcessStatus::Waiting, None),
        1,
    );
    let row = list.rows()[0].clone();
    save(&path, &list.saved()).unwrap();

    let mut list = NoticeList::open(path.clone());
    assert_eq!(list.rows(), std::slice::from_ref(&row));
    let id = [row.id];
    list.apply(&id, NoticeAction::Read);
    observe(
        &mut list,
        window("a", WindowProcessStatus::Waiting, None),
        9,
    );
    assert_eq!((list.rows()[0].count, list.rows()[0].unread), (1, false));

    std::fs::write(&path, "not a list").unwrap();
    assert!(NoticeList::open(path.clone()).rows().is_empty());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "not a list");
}

/// notification-toast-center FR-036: after a restart of gwt an agent goes on in
/// a window with another id. An agent with a task is known by the task, the
/// Project Manager by its place and any other by its session.
#[test]
fn what_an_agent_waited_for_ends_in_its_new_window_too() {
    use WindowState::{Error, Idle, Running, Stopped, Waiting};
    const SIGNED_OUT: &str = "Claude Code reauthentication required; sign in again.";
    let pm = |session_id| NoticeAgent {
        name: "Claude Code",
        issue_number: None,
        is_pm: true,
        session_id,
    };
    let own = |session_id| NoticeAgent {
        is_pm: false,
        ..pm(session_id)
    };
    let restarted = |list: &NoticeList| NoticeList {
        rows: list.rows.clone(),
        ..NoticeList::default()
    };
    for (before, after) in [
        (pm(Some("one")), pm(Some("one"))),
        (pm(Some("one")), pm(Some("two"))),
        (own(Some("one")), own(Some("one"))),
        // Its registration was not read yet.
        (own(Some("one")), pm(Some("one"))),
    ] {
        for detail in [None, Some(SIGNED_OUT)] {
            let mut list = NoticeList::default();
            observe_as(&mut list, window("old", Waiting, detail), 1, before);

            for goes_on in [Running, Idle, Stopped] {
                let mut list = restarted(&list);
                observe_as(&mut list, window("new", goes_on, None), 2, after);
                let row = &list.rows()[0];
                assert!(row.resolved && !row.unread, "{goes_on:?}: {row:?}");
            }

            let mut list = restarted(&list);
            observe_as(&mut list, window("new", Waiting, detail), 2, after);
            let [row] = list.rows() else {
                panic!("one row: {:?}", list.rows());
            };
            assert_eq!((row.count, row.resolved), (1, false), "the same wait");
            assert_eq!(row.window_id.as_deref(), Some("new"), "where it is now");
        }
        let mut list = NoticeList::default();
        observe_as(&mut list, window("old", Error, Some("it ended")), 1, before);
        let mut list = restarted(&list);
        observe_as(&mut list, window("new", Running, None), 2, after);
        assert!(list.rows().is_empty(), "it runs again");
    }

    let mut list = NoticeList::default();
    observe_as(&mut list, window("old", Waiting, None), 1, own(Some("one")));
    let mut list = restarted(&list);
    observe_as(&mut list, window("new", Running, None), 2, own(Some("two")));
    observe_as(&mut list, window("pm", Running, None), 3, pm(Some("three")));
    assert!(
        !list.rows()[0].resolved,
        "another agent says nothing about it"
    );
}

/// Opening and saving the agent settings is seen on the screen itself.
#[test]
fn a_press_that_the_screen_answers_leaves_no_notice() {
    let signal = |message: &str| {
        NoticeSignal::of(
            &DispatchTarget::Project(PROJECT.parse().expect("project key")),
            &BackendEvent::SchedulerToast {
                notification_transition_id: None,
                notification_transition: None,
                level: "info".into(),
                message: message.into(),
                issue_number: None,
                host_notice: false,
            },
            |_| None,
        )
    };
    assert_eq!(signal(SETTINGS_OPENED), None);
    assert_eq!(signal(SETTINGS_SAVED), None);
    assert!(signal("Issues launch requested").is_some());
}

/// notification-toast-center FR-043: a person reads what happened to the task,
/// and nothing of the queue's own housekeeping.
#[test]
fn what_the_queue_did_is_told_in_words_for_a_person() {
    let told = |level: &str, text: &str| {
        let mut list = NoticeList::default();
        observe(&mut list, issues(level, text, Some(2)), 1);
        let row = list.rows().first()?;
        Some((row.message.clone(), row.details.clone()))
    };
    for (text, message) in [
        ("Issues launch requested", "The task started."),
        (REVIEW_LAUNCHED, "Its review started."),
        (
            "Issue #2 gate passed \u{2014} auto-merge armed",
            "It passed its checks and its review. It is merged by itself.",
        ),
        ("Issue #2 merged autonomously", "The change was merged."),
        (
            "Issue #2 closed after PR #3 merged",
            "The change was merged, and the task is finished.",
        ),
    ] {
        assert_eq!(told("info", text), Some((message.into(), None)), "{text}");
    }
    // FR-045: the person did not see the Project Manager close it.
    for (how, message) in [
        (
            "as done",
            "The Project Manager closed this task as finished.",
        ),
        (
            "as not planned",
            "The Project Manager closed this task without doing it.",
        ),
        (
            "as a duplicate",
            "The Project Manager closed this task. Another one covers it.",
        ),
    ] {
        let mut list = NoticeList::default();
        let text = format!("Issue #2 closed by the Project Manager {how}");
        observe(&mut list, issues("done", &text, Some(2)), 1);
        let row = list.rows().first().unwrap();
        assert_eq!(row.message, message);
        assert_eq!(row.category, NotificationCategory::Report);
    }
    for (text, message) in [
        (
            "Issue #2 attempt 1/3 failed (retry scheduled): the pane closed",
            "Try 1 of 3 failed. gwt tries it again by itself.",
        ),
        (
            "Issue #2 attempt 3/3 failed (attempts spent): the pane closed",
            "Try 3 of 3 failed. gwt does not try it again by itself.",
        ),
        (
            "Issue #2 requeued: its launch is gone",
            "It went back into the queue.",
        ),
    ] {
        let kept = Some(text.to_owned());
        assert_eq!(told("warn", text), Some((message.into(), kept)), "{text}");
    }
    for own in [
        "Issue #2: released idle window p::a (execution_settled) \u{2014} released automatically by Issues",
        "Issue #2: launch binding moved from idle window p::a (review_settled) to running window p::b",
    ] {
        assert_eq!(told("info", own), None, "{own}");
    }
    let known = "Issue #2 goes on: its tool is signed in again";
    assert_eq!(told("info", known), Some((known.into(), None)));
}

#[test]
fn tasks_that_are_not_ready_are_told_as_that_and_not_as_an_account() {
    let mut list = NoticeList::default();
    let text = format!("{}Open one.", crate::scheduler::NOTHING_READY);
    let signal = NoticeSignal::Standing {
        project_key: PROJECT.into(),
        last_error: None,
        blackout: Some(text.clone()),
    };
    observe(&mut list, signal, 1);
    let row = &list.rows()[0];
    assert_eq!((&row.message, &row.details), (&text, &None));
    assert_eq!(row.state, Some(NoticeState::NoAgent));
}

/// notification-toast-center FR-049: whichever is reported first, the tasks or
/// the project, the row says what helps, and stays one row.
#[test]
fn without_a_free_terminal_the_row_says_that_and_not_to_check_the_accounts() {
    let standing = |blackout: Option<&str>| NoticeSignal::Standing {
        project_key: PROJECT.into(),
        last_error: None,
        blackout: blackout.map(str::to_owned),
    };
    let tasks = |no_terminal| NoticeSignal::Checks {
        project_key: PROJECT.into(),
        tasks: Some(Vec::new()),
        asking: Vec::new(),
        open: vec![7],
        no_terminal,
    };
    let unread = NoticeSignal::Checks {
        project_key: PROJECT.into(),
        tasks: None,
        asking: Vec::new(),
        open: Vec::new(),
        no_terminal: Some(false),
    };
    let down = "No implementation agent has been running for 900s";
    let said = |list: &NoticeList| {
        let [row] = list.rows() else {
            panic!("one row: {:?}", list.rows());
        };
        (
            row.message.contains("Close terminals"),
            row.message.contains("accounts"),
        )
    };

    let mut list = NoticeList::default();
    observe(&mut list, tasks(Some(true)), 1);
    observe(&mut list, standing(Some(down)), 2);
    assert_eq!(said(&list), (true, false));
    assert_eq!(list.rows()[0].details.as_deref(), Some(down));

    let mut list = NoticeList::default();
    observe(&mut list, standing(Some(down)), 1);
    assert_eq!(said(&list), (false, true));
    observe(&mut list, tasks(Some(true)), 2);
    assert_eq!(said(&list), (true, false));

    // gwt started again: only what it kept is left of the reason.
    let saved = serde_json::to_vec(&list.saved()).unwrap();
    let mut again = NoticeList::from_saved(Some(serde_json::from_slice(&saved).unwrap()));
    observe(&mut again, standing(Some(down)), 3);
    observe(&mut again, unread, 4);
    assert_eq!(said(&again), (true, false), "no task was read yet");
    observe(&mut again, tasks(Some(true)), 5);
    observe(&mut again, tasks(None), 6);
    assert_eq!(said(&again), (true, false), "a new start has not ended yet");

    // Every account is held now: closing terminals would not help.
    let held = "No implementation agent can launch: every launch candidate provider is held; 1 Issue(s) wait";
    observe(&mut again, standing(Some(held)), 7);
    assert_eq!(said(&again), (false, true));
    observe(&mut again, standing(Some(down)), 8);
    assert_eq!(said(&again), (true, false));
    observe(&mut again, tasks(Some(false)), 9);
    assert_eq!(said(&again), (false, true));
}

#[test]
fn a_task_whose_start_found_no_terminal_tells_its_project() {
    let told = |tasks: &[(&str, &str)]| {
        let items = (7..)
            .zip(tasks)
            .map(|(number, (state, why))| {
                serde_json::from_value(serde_json::json!({
                    "issue": {"number": number, "title": "A task", "labels": [], "state": "open"},
                    "state": state, "error_message": why,
                }))
                .unwrap()
            })
            .collect();
        let event = BackendEvent::SchedulerInbox { items };
        let key = gwt_core::repo_hash::ProjectKey::parse(PROJECT).unwrap();
        match NoticeSignal::of(&DispatchTarget::Project(key), &event, |_| None) {
            Some(NoticeSignal::Checks { no_terminal, .. }) => no_terminal,
            other => panic!("{other:?}"),
        }
    };
    let full = format!(
        "PTY creation failed: failed to openpty: Device not configured [{} (511 are open): close terminals you do not use, then try again]",
        gwt_terminal::pty::NO_TERMINAL_LEFT
    );
    assert_eq!(told(&[("queued", &full)]), Some(true));
    assert_eq!(told(&[("queued", "the tool left at once")]), Some(false));
    for over in ["merged", "needs_human", "launch_failed"] {
        assert_eq!(
            told(&[(over, &full)]),
            Some(false),
            "{over} is an old reason"
        );
    }
    assert_eq!(told(&[("launching", "")]), None);
    assert_eq!(told(&[("launching", ""), ("queued", &full)]), Some(true));
}

/// The notice knows a hold on every account by the scheduler's own words.
#[test]
fn the_scheduler_still_says_a_hold_on_every_account_in_the_words_the_notice_knows() {
    assert!(include_str!("../scheduler.rs").contains(super::PROVIDERS_HELD));
}

fn checks(tasks: &[(u64, &str)]) -> NoticeSignal {
    let tasks = tasks
        .iter()
        .map(|(number, title)| (*number, title.to_string()))
        .collect();
    NoticeSignal::Checks {
        project_key: PROJECT.into(),
        tasks: Some(tasks),
        asking: Vec::new(),
        open: Vec::new(),
        no_terminal: Some(false),
    }
}

/// notification-toast-center FR-036: a restart is no news. Before its first
/// scan a project says that it has no task at all.
#[test]
fn a_check_that_was_told_is_not_told_again_after_a_restart() {
    let nothing_read = || NoticeSignal::Checks {
        project_key: PROJECT.into(),
        tasks: None,
        asking: Vec::new(),
        open: Vec::new(),
        no_terminal: Some(false),
    };
    let two = [(7, "Tidy the panel"), (8, "Export")];
    let mut list = NoticeList::default();
    observe(&mut list, checks(&two), 1);
    let id_of = |list: &NoticeList, issue| {
        let row = list.rows().iter().find(|row| row.issue_number == issue);
        row.unwrap().id.clone()
    };
    list.apply(&[id_of(&list, Some(7))], NoticeAction::Dismiss);
    list.apply(&[id_of(&list, Some(8))], NoticeAction::Read);

    let saved = serde_json::to_vec(&list.saved()).unwrap();
    let mut again = NoticeList::from_saved(Some(serde_json::from_slice(&saved).unwrap()));
    observe(&mut again, nothing_read(), 2);
    assert!(!again.rows()[0].resolved, "nothing is known yet");
    observe(&mut again, checks(&two), 3);
    let row = &again.rows()[0];
    assert_eq!((again.rows().len(), row.issue_number), (1, Some(8)));
    assert_eq!((row.count, row.unread, row.resolved), (1, false, false));

    // The project's own process starts again, and then its last task is done.
    observe(&mut again, nothing_read(), 4);
    observe(&mut again, checks(&two), 5);
    assert_eq!(again.rows().len(), 1);
    assert!(!again.rows()[0].unread);
}

/// What was said before a restart, or in a window that is closed, is over.
#[test]
fn a_mark_whose_cause_is_gone_does_not_stay_unread() {
    let mut list = NoticeList::default();
    let status = |last_error: Option<&str>| NoticeSignal::Standing {
        project_key: PROJECT.into(),
        last_error: last_error.map(str::to_string),
        blackout: None,
    };
    observe(&mut list, status(Some("GitHub did not answer")), 1);
    assert!(list.rows()[0].unread);
    let mut again = NoticeList {
        rows: list.rows.clone(),
        ..NoticeList::default()
    };
    observe(&mut again, status(Some("GitHub did not answer")), 2);
    assert!(again.rows()[0].unread, "it still fails");
    let mut again = NoticeList {
        rows: list.rows.clone(),
        ..NoticeList::default()
    };
    observe(&mut again, status(None), 2);
    assert!(again.rows()[0].resolved && !again.rows()[0].unread);

    let mut list = NoticeList::default();
    observe(
        &mut list,
        window("a", WindowProcessStatus::Waiting, None),
        3,
    );
    assert!(list.rows()[0].unread);
    list.forget_window("a");
    assert!(list.rows()[0].resolved && !list.rows()[0].unread);
}

/// issue-completion-settlement FR-034.
#[test]
fn a_task_to_check_after_the_merge_is_told_once_until_it_is_checked() {
    let mut list = NoticeList::default();
    let signal = checks;
    observe(&mut list, signal(&[]), 1);
    assert!(list.rows().is_empty());
    observe(&mut list, signal(&[(7, "Tidy the panel")]), 2);
    observe(&mut list, signal(&[(7, "Tidy the panel")]), 3);
    let row = list.rows()[0].clone();
    assert_eq!((list.rows().len(), row.count, row.unread), (1, 1, true));
    assert_eq!(row.category, NotificationCategory::Decision);
    assert_eq!(row.issue_number, Some(7));
    list.apply(&[row.id], NoticeAction::Dismiss);
    observe(&mut list, signal(&[(7, "Tidy the panel")]), 4);
    assert!(list.rows().is_empty(), "one that was dismissed stays away");
    observe(
        &mut list,
        signal(&[(7, "Tidy the panel"), (8, "Export")]),
        5,
    );
    assert_eq!(list.rows()[0].issue_number, Some(8));
    observe(&mut list, signal(&[]), 6);
    assert!(list.rows().iter().all(|row| row.resolved && !row.unread));
}

/// A rehearsal of a whole task: an agent at its limit "waited for your input",
/// though nobody can answer a limit, and one sign-in that had ended made three
/// notices that did not name it.
#[test]
fn an_agent_that_waits_for_no_answer_says_what_it_waits_for() {
    let waiting = |detail| window("a", WindowProcessStatus::Waiting, detail);
    let state_alone = || NoticeSignal::Window {
        project_key: PROJECT.into(),
        window_id: "a".into(),
        status: WindowProcessStatus::Waiting,
        ended: None,
    };
    let limit = "claude usage limit reached — resumes after 2026-12-26T13:44:00Z";
    let mut list = NoticeList::default();
    observe(&mut list, state_alone(), 1);
    observe(&mut list, waiting(Some(limit)), 1);
    observe(&mut list, state_alone(), 2);
    let row = &list.rows()[0];
    assert_eq!((list.rows().len(), row.count), (1, 1));
    assert_eq!(row.category, NotificationCategory::Info, "no decision");
    assert_eq!(row.title.as_deref(), Some("At its usage limit"));
    assert_eq!(
        row.message,
        "Fix the login waits until the usage limit ends."
    );
    assert_eq!(row.details.as_deref(), Some(limit));
    observe(
        &mut list,
        window("a", WindowProcessStatus::Running, None),
        3,
    );
    assert!(list.rows()[0].resolved);

    // The words of a pane whose tool has more than one account.
    let resets = format!(
        "{} 2026-12-26T13:44:00Z)",
        crate::pm_limit::ACCOUNT_RESETS_AT
    );
    for (detail, category, title) in [
        (&*resets, NotificationCategory::Info, "At its usage limit"),
        (
            crate::pm_limit::ACCOUNT_RESET_UNKNOWN,
            NotificationCategory::Info,
            "At its usage limit",
        ),
        (
            crate::pm_limit::RESUMING_ELSEWHERE,
            NotificationCategory::Info,
            "Changing its account",
        ),
        (
            "Waiting to resume (no signed-in account for this tool)",
            NotificationCategory::Decision,
            "No account to go on with",
        ),
    ] {
        let mut list = NoticeList::default();
        observe(&mut list, waiting(Some(limit)), 1);
        observe(&mut list, waiting(Some(detail)), 2);
        assert_eq!(list.rows().len(), 1, "{detail}");
        let row = &list.rows()[0];
        assert_eq!(row.category, category, "{detail}");
        assert_eq!(row.title.as_deref(), Some(title), "{detail}");
        assert!(!row.message.contains("your input"), "{}", row.message);
    }

    let reason =
        "Claude Code reauthentication required; sign in to the provider CLI, then retry the Issue.";
    let mut list = NoticeList::default();
    observe(&mut list, state_alone(), 1);
    observe(&mut list, waiting(Some(reason)), 1);
    observe(
        &mut list,
        NoticeSignal::Issues {
            project_key: Some(PROJECT.into()),
            level: "error".into(),
            transition: Some(MonitorNotificationTransition::NeedsHuman),
            message: format!("Issue #42 needs human [provider_authentication_required]: {reason}"),
            issue_number: Some(42),
        },
        1,
    );
    observe(
        &mut list,
        NoticeSignal::Standing {
            project_key: PROJECT.into(),
            last_error: Some(format!("issue #42: {reason}")),
            blackout: None,
        },
        1,
    );
    let row = &list.rows()[0];
    assert_eq!((list.rows().len(), row.count), (1, 1), "one happening");
    assert_eq!(row.category, NotificationCategory::Decision);
    assert_eq!(row.title.as_deref(), Some("Sign in again"));
    assert!(row.message.contains("signed out"), "{}", row.message);
    assert_eq!(row.details.as_deref(), Some(reason));
    observe(
        &mut list,
        window("a", WindowProcessStatus::Running, None),
        2,
    );
    assert!(list.rows()[0].resolved);
}

/// A start that a tool refused fails until the person signs in, so it is no
/// "tries again by itself".
#[test]
fn a_refused_start_asks_to_sign_in_again() {
    let mut list = NoticeList::default();
    let told = format!(
        "Issue #7 launch hit transient infrastructure (retry in 30s, no attempt consumed): {}the 'claude' CLI has no usable credentials. Log the CLI in.",
        crate::scheduler::TOOL_SIGN_IN_REFUSAL
    );
    observe(&mut list, issues("info", &told, Some(7)), 1);
    observe(&mut list, issues("info", &told, Some(7)), 2);
    let [row] = &list.rows[..] else {
        panic!("one row for the same wait: {:?}", list.rows);
    };
    assert_eq!(row.title.as_deref(), Some("Sign in again"));
    assert_eq!(row.category, NotificationCategory::Decision);
    assert_eq!(row.count, 1);
    assert!(row
        .details
        .as_deref()
        .is_some_and(|told| told.starts_with("the 'claude' CLI")));
}

/// FR-036: a task that was handed back asks no more once it is answered, put
/// back or closed, and a refused start once its task is gone.
#[test]
fn a_notice_about_a_task_ends_with_what_it_asked_for() {
    let tasks = |asking: &[u64], open: &[u64]| NoticeSignal::Checks {
        project_key: PROJECT.into(),
        tasks: Some(Vec::new()),
        asking: asking.to_vec(),
        open: open.to_vec(),
        no_terminal: Some(false),
    };
    let resolved = |list: &NoticeList, issue| {
        let row = list.rows.iter().find(|row| row.issue_number == Some(issue));
        row.unwrap().resolved
    };
    let mut list = NoticeList::default();
    let mut handed_back = issues("error", "Issue #7 needs human [failed]: gave up", Some(7));
    if let NoticeSignal::Issues { transition, .. } = &mut handed_back {
        *transition = Some(MonitorNotificationTransition::NeedsHuman);
    }
    observe(&mut list, handed_back, 1);
    let refused = format!(
        "Issue #8 launch hit transient infrastructure (retry in 30s): {}no usable credentials.",
        crate::scheduler::TOOL_SIGN_IN_REFUSAL
    );
    observe(&mut list, issues("info", &refused, Some(8)), 1);

    observe(&mut list, tasks(&[], &[7, 8]), 2);
    assert!(
        !resolved(&list, 7),
        "this list may be older than the notice"
    );
    observe(&mut list, tasks(&[7], &[7, 8]), 3);
    assert!(!resolved(&list, 7));
    let saved = serde_json::to_vec(&list.saved()).unwrap();
    observe(&mut list, tasks(&[], &[7, 8]), 4);
    assert!(resolved(&list, 7));
    observe(&mut list, tasks(&[], &[7, 8]), 100);
    assert!(
        !resolved(&list, 8),
        "it is tried again until the person signs in"
    );
    observe(&mut list, tasks(&[], &[7]), 101);
    assert!(resolved(&list, 8));
    // Its end can come right after it.
    observe(&mut list, tasks(&[], &[7, 9]), 200);
    let refused = refused.replace("#8", "#9");
    observe(&mut list, issues("info", &refused, Some(9)), 201);
    observe(&mut list, tasks(&[], &[7]), 202);
    assert!(resolved(&list, 9));

    // It was answered while gwt was closed.
    let mut again = NoticeList::from_saved(Some(serde_json::from_slice(&saved).unwrap()));
    observe(&mut again, tasks(&[], &[7, 8]), 200);
    assert!(resolved(&again, 7) && !resolved(&again, 8));
}

/// notification-toast-center FR-035: the file is written once a second at most,
/// and gwt can close before the next time.
#[test]
fn what_came_in_the_last_second_is_kept_when_gwt_closes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notices.json");
    let mut list = NoticeList::open(path.clone());
    // As many rows as gwt keeps for a project.
    for number in 1..MAX_ROWS as u64 {
        observe(&mut list, issues("info", "Merged.", Some(number)), 1);
    }
    list.change(open());
    // The first of these the thread writes at once. The next has to wait.
    std::thread::sleep(Duration::from_millis(100));
    let first = list.rows()[0].id.clone();
    list.apply(std::slice::from_ref(&first), NoticeAction::Read);
    list.change(open());
    // This one no page got yet.
    observe(
        &mut list,
        window("a", WindowProcessStatus::Waiting, None),
        2,
    );

    let started = std::time::Instant::now();
    list.keep_now();
    let took = started.elapsed();

    let kept = NoticeList::open(path.clone());
    assert_eq!(kept.rows(), list.rows());
    let kept = kept.rows().iter().find(|row| row.id == first);
    assert!(!kept.unwrap().unread);
    assert!(
        // test-hygiene: allow-wall-clock-deadline closing must not wait for the pause of the writing thread
        took < SAVE_INTERVAL * 3 / 4,
        "closing waited for the pause: {took:?}"
    );
    // The thread has nothing left to write over it.
    std::fs::remove_file(&path).unwrap();
    std::thread::sleep(SAVE_INTERVAL + Duration::from_millis(200));
    assert!(!path.exists());
}

#[test]
fn a_gwt_that_closes_with_nothing_new_leaves_the_file_alone() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notices.json");
    std::fs::write(&path, "not a list").unwrap();
    NoticeList::open(path.clone()).keep_now();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "not a list");
}

#[test]
fn what_could_not_be_written_is_written_when_gwt_closes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notices.json");
    let mut list = NoticeList::open(path.clone());
    // Nothing can be written over a folder.
    std::fs::create_dir(&path).unwrap();
    observe(&mut list, issues("info", "Merged.", Some(1)), 1);
    list.change(open());
    list.keep_now();
    assert!(path.is_dir());
    std::fs::remove_dir(&path).unwrap();
    list.keep_now();
    assert_eq!(NoticeList::open(path).rows(), list.rows());
}
