use std::time::Duration;

use gwt_core::test_support::fixture_git_command;

use super::super::{run, tests::Fixture, View};
use super::*;
use crate::{IssueMonitorConfig, IssueMonitorPrefs};

fn at(seconds: i64) -> UtcTimestamp {
    UtcTimestamp::from_unix_seconds(seconds).unwrap()
}

fn work(issue: u64, state: WorkState, claim: Option<&str>) -> LocalWork {
    LocalWork {
        issue,
        title: Some(format!("title of {issue}")),
        state,
        branch: Some(format!("work/issue-{issue}")),
        pull_request: None,
        claim_id: claim.map(str::to_string),
    }
}

/// One exchange of `machine` while its scheduler sees `local`.
fn pass(fixture: &Fixture, machine: &str, seconds: i64, local: &[LocalWork]) -> View {
    fixture.on(machine, |project| {
        run(
            project,
            &fixture.remote(),
            local,
            at(seconds),
            Duration::ZERO,
            |_| unreachable!("not a GitHub repository"),
        )
        .unwrap();
        super::super::view(project).unwrap()
    })
}

fn change(fixture: &Fixture, machine: &str, action: WorkAction) -> Result<View, SharingError> {
    fixture.on(machine, |project| act(project, 7, &action))
}

fn only(view: &View) -> &WorkView {
    assert_eq!(view.work.len(), 1, "{view:?}");
    assert!(view.unreadable.is_empty(), "{view:?}");
    &view.work[0]
}

#[test]
fn the_others_see_the_work_and_a_claim_moves_it() {
    let fixture = Fixture::new();
    pass(
        &fixture,
        "desk",
        1,
        &[work(7, WorkState::Working, Some("c1"))],
    );
    let seen = pass(&fixture, "laptop", 2, &[]);
    let first = only(&seen);
    assert!(!first.this_machine);
    assert_eq!(first.work.state, WorkState::Working);
    assert_eq!(first.work.title, "title of 7");
    assert_eq!(first.work.branch.as_deref(), Some("work/issue-7"));
    // Request tasks and work do not mix.
    assert!(seen.machines[0].tasks.is_empty());

    // Without a claim the laptop never writes the item, whatever it thinks.
    let seen = pass(&fixture, "laptop", 3, &[work(7, WorkState::Queued, None)]);
    assert!(!only(&seen).this_machine);

    // The desk went offline and its claim ran out; the laptop got the next.
    let seen = pass(
        &fixture,
        "laptop",
        4,
        &[work(7, WorkState::Starting, Some("c2"))],
    );
    assert!(only(&seen).this_machine);
    assert_eq!(only(&seen).work.state, WorkState::Starting);

    // What the desk wrote meanwhile is shown, and changes nothing by itself.
    fixture.on("desk", |project| {
        let mut state = load(project, &fixture.remote()).unwrap();
        state.others.clear();
        let me = gwt_core::sharing::git_mailbox::machine_id(&super::super::root()).unwrap();
        keep_up(
            project,
            &mut state,
            &me,
            &[work(7, WorkState::Stopped, None)],
            at(5),
        );
        save(project, &state).unwrap();
    });
    let desk = pass(&fixture, "desk", 6, &[work(7, WorkState::Stopped, None)]);
    assert!(!only(&desk).this_machine);
    let seen = pass(&fixture, "laptop", 7, &[]);
    assert_eq!(only(&seen).not_taken_in.len(), 1);
    assert_eq!(only(&seen).not_taken_in[0].work.state, WorkState::Stopped);

    let seen = change(&fixture, "laptop", WorkAction::TakeIn {}).unwrap();
    assert!(only(&seen).not_taken_in.is_empty());
    pass(&fixture, "laptop", 8, &[]);
    let desk = pass(&fixture, "desk", 9, &[]);
    assert!(only(&desk).not_taken_in.is_empty());
    assert!(!only(&desk).this_machine);
}

#[test]
fn stopped_work_is_handed_over_and_begins_only_with_a_claim() {
    let fixture = Fixture::new();
    let running = work(7, WorkState::Working, Some("c1"));
    let stopped = work(7, WorkState::Stopped, None);
    let laptop = pass(&fixture, "laptop", 1, &[]).this_machine.unwrap();
    pass(&fixture, "desk", 2, std::slice::from_ref(&running));
    let to_laptop = || WorkAction::HandOver { to: laptop.clone() };
    let nobody = MachineId::generate();
    assert!(change(&fixture, "desk", WorkAction::HandOver { to: nobody }).is_err());

    pass(&fixture, "desk", 3, std::slice::from_ref(&stopped));
    // Only the holder offers, and only the machine that is asked answers.
    assert!(change(&fixture, "laptop", to_laptop()).is_err());
    assert!(change(&fixture, "laptop", WorkAction::Accept {}).is_err());
    let offered = change(&fixture, "desk", to_laptop()).unwrap();
    let step = |view: &View| only(view).hand_over.as_ref().map(|over| over.step);
    assert_eq!(step(&offered), Some(HandOverStep::Offered));
    assert!(change(&fixture, "desk", WorkAction::Accept {}).is_err());

    // Work that runs again here is no longer offered.
    let again = pass(&fixture, "desk", 4, &[running]);
    assert_eq!(step(&again), None);
    pass(&fixture, "desk", 5, std::slice::from_ref(&stopped));
    change(&fixture, "desk", to_laptop()).unwrap();
    pass(&fixture, "desk", 6, std::slice::from_ref(&stopped));

    pass(&fixture, "laptop", 7, &[]);
    let answered = change(&fixture, "laptop", WorkAction::Accept {}).unwrap();
    assert_eq!(step(&answered), Some(HandOverStep::Accepted));
    assert!(!only(&answered).this_machine);
    pass(&fixture, "laptop", 8, &[]);
    let released = pass(&fixture, "desk", 9, std::slice::from_ref(&stopped));
    assert_eq!(step(&released), Some(HandOverStep::Released));

    // Released is not begun: that takes a claim of the laptop.
    let waiting = pass(&fixture, "laptop", 10, &[work(7, WorkState::Queued, None)]);
    assert_eq!(step(&waiting), Some(HandOverStep::Released));
    let begun = pass(
        &fixture,
        "laptop",
        11,
        &[work(7, WorkState::Starting, Some("c2"))],
    );
    assert_eq!(step(&begun), None);
    assert!(only(&begun).this_machine);
    assert!(only(&begun).not_taken_in.is_empty());
    let desk = pass(&fixture, "desk", 12, &[stopped]);
    assert!(!only(&desk).this_machine);
    assert_eq!(only(&desk).work.state, WorkState::Starting);
}

#[test]
fn a_declined_offer_leaves_the_work_where_it_is() {
    let fixture = Fixture::new();
    let stopped = work(7, WorkState::Stopped, None);
    let laptop = pass(&fixture, "laptop", 1, &[]).this_machine.unwrap();
    pass(
        &fixture,
        "desk",
        2,
        &[work(7, WorkState::Working, Some("c1"))],
    );
    pass(&fixture, "desk", 3, std::slice::from_ref(&stopped));
    change(&fixture, "desk", WorkAction::HandOver { to: laptop }).unwrap();
    pass(&fixture, "desk", 4, std::slice::from_ref(&stopped));
    pass(&fixture, "laptop", 5, &[]);
    change(&fixture, "laptop", WorkAction::Decline {}).unwrap();
    pass(&fixture, "laptop", 6, &[]);
    let desk = pass(&fixture, "desk", 7, &[stopped]);
    assert!(only(&desk).this_machine);
    assert_eq!(only(&desk).hand_over, None);
    // The answer is not said any longer once the offer is closed.
    pass(&fixture, "laptop", 8, &[]);
    fixture.on("laptop", |project| {
        let state = load(project, &fixture.remote()).unwrap();
        assert!(state.answers.is_empty());
    });
}

#[test]
fn work_that_exists_only_here_is_not_offered() {
    let fixture = Fixture::new();
    let project = fixture.project();
    let git = |args: &[&str]| {
        let output = fixture_git_command(&project).args(args).output().unwrap();
        assert!(output.status.success(), "{args:?} {output:?}");
    };
    git(&["init", "--bare", "--quiet", "../origin.git"]);
    let origin = fixture.directory.path().join("origin.git");
    git(&["config", "remote.origin.pushurl", &origin.to_string_lossy()]);
    git(&["checkout", "--quiet", "-b", "work/issue-7"]);
    std::fs::write(project.join("a.txt"), "1").unwrap();
    git(&["add", "a.txt"]);
    git(&[
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@example.com",
        "commit",
        "--quiet",
        "-m",
        "one",
    ]);
    let reason = || match refuse_unsent(&project, "work/issue-7") {
        Err(SharingError::Invalid(reason)) => reason,
        other => panic!("{other:?}"),
    };
    assert!(reason().contains("push it first"), "{}", reason());
    git(&["push", "--quiet", "origin", "work/issue-7"]);
    refuse_unsent(&project, "work/issue-7").unwrap();
    std::fs::write(project.join("a.txt"), "2").unwrap();
    assert!(reason().contains("not committed"), "{}", reason());
    refuse_unsent(&project, "work/issue-8").unwrap();
}

#[test]
fn the_scheduler_decides_what_is_said_and_a_running_agent_is_not_offered() {
    let prefs: IssueMonitorPrefs = serde_json::from_value({
        let mut prefs = serde_json::to_value(IssueMonitorPrefs::default()).unwrap();
        prefs["launched_issues"] = serde_json::json!([{"issue_number":7,"window_id":"tab-1::a"}]);
        prefs["launched_claims"] = serde_json::json!({"7":"c1"});
        prefs
    })
    .unwrap();
    let mut monitor = IssueMonitorState::with_prefs(IssueMonitorConfig::default(), prefs.clone());
    let [running] = observe(&monitor, &[]).try_into().unwrap();
    assert_eq!(running.issue, 7);
    assert_eq!(running.state, WorkState::Working);
    assert_eq!(running.claim_id.as_deref(), Some("c1"));

    let fixture = Fixture::new();
    pass(&fixture, "desk", 1, &[running]);
    fixture.on("desk", |project| {
        let path = crate::issue_monitor_prefs_path_for_repo_path(project);
        crate::save_issue_monitor_prefs(&path, &prefs).unwrap();
        let error = refuse_running(project, 7).unwrap_err().to_string();
        assert!(error.contains("issue.monitor.stop"), "{error}");
        refuse_running(project, 8).unwrap();
    });

    let target = crate::IssueMonitorStopTarget {
        issue_number: 7,
        claim_id: Some("c1".into()),
        delivery_id: None,
        window_id: Some("tab-1::a".into()),
    };
    monitor.stop_only(&target, "a secret reason", "2026-12-25T00:00:00Z");
    // It no longer runs, so it is said only because it was said before.
    assert!(observe(&monitor, &[]).is_empty());
    let known = fixture.on("desk", |project| {
        load(project, &fixture.remote()).unwrap().work
    });
    let [stopped] = observe(&monitor, &known).try_into().unwrap();
    assert_eq!(stopped.state, WorkState::Stopped);
    assert_eq!(stopped.claim_id, None);
    let said = pass(&fixture, "desk", 2, &[stopped]);
    assert_eq!(only(&said).work.state, WorkState::Stopped);
    assert!(!format!("{said:?}").contains("secret"));
}

#[test]
fn finished_work_is_forgotten_after_two_weeks() {
    let fixture = Fixture::new();
    pass(
        &fixture,
        "desk",
        1,
        &[work(7, WorkState::Working, Some("c1"))],
    );
    let done = pass(&fixture, "desk", 2, &[work(7, WorkState::Finished, None)]);
    assert_eq!(only(&done).work.state, WorkState::Finished);
    let later = pass(&fixture, "desk", 3 + KEEP_FINISHED_SECONDS, &[]);
    assert!(later.work.is_empty());
}
