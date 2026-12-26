use gwt_core::workspace_projection::{
    load_workspace_work_items, record_workspace_work_event, WorkEvent, WorkEventKind,
};

use super::super::cleanup::tests::{git, record, Fixture, CLOSED, REOPENED};
use super::*;

fn work_on(fixture: &Fixture, id: &str, issue: u64, worktree: Option<&Path>) {
    let mut event = WorkEvent::new(
        WorkEventKind::Start,
        id,
        gwt_core::timestamp::UtcTimestamp::now(),
    );
    event.title = Some(id.to_string());
    event.owner = Some(format!("Issue #{issue}"));
    event.agent_session_id = Some(format!("session-{id}"));
    event.execution_container = worktree.map(|path| WorkspaceExecutionContainerRef {
        branch: Some(format!("work/issue-{issue}")),
        worktree_path: Some(path.to_path_buf()),
        pr_number: None,
        pr_url: None,
        pr_state: None,
    });
    record_workspace_work_event(worktree.unwrap_or(&fixture.repo), event).expect("work event");
}

fn in_progress(fixture: &Fixture) -> Vec<String> {
    let mut open: Vec<String> = load_workspace_work_items(&fixture.repo)
        .expect("works")
        .map(|projection| projection.work_items)
        .unwrap_or_default()
        .into_iter()
        .filter(|work| !work.is_terminal())
        .map(|work| work.id)
        .collect();
    open.sort();
    open
}

/// Issue #9045 AC-1 to AC-3.
#[test]
fn a_closed_issue_closes_its_works_unless_something_in_them_is_not_delivered() {
    let fixture = Fixture::new();
    fixture.save_closures(vec![
        record(1, CLOSED),
        record(2, CLOSED),
        record(3, CLOSED),
        record(4, REOPENED),
    ]);
    let delivered = fixture.worktree(1);
    Fixture::write(&delivered, ".env", "ignored by git");
    work_on(&fixture, "delivered", 1, Some(&delivered));
    work_on(&fixture, "nowhere", 1, None);
    let changed = fixture.worktree(2);
    Fixture::write(&changed, "new.txt", "nobody committed this");
    work_on(&fixture, "changed", 2, Some(&changed));
    let unmerged = fixture.worktree(3);
    git(&unmerged, &["commit", "-q", "--allow-empty", "-m", "ahead"]);
    work_on(&fixture, "unmerged", 3, Some(&unmerged));
    work_on(&fixture, "reopened", 4, None);
    work_on(&fixture, "of-an-open-issue", 5, None);

    let settled = settle(&fixture.repo, &[1, 2, 3, 4, 6]);
    assert_eq!(
        settled.into_iter().collect::<Vec<_>>(),
        [
            (1, Settled::Done),
            (2, Settled::Kept),
            (3, Settled::Kept),
            (4, Settled::Unknown),
            (6, Settled::Done),
        ]
    );
    assert_eq!(
        in_progress(&fixture),
        ["changed", "of-an-open-issue", "reopened", "unmerged"]
    );
    for worktree in [&delivered, &changed, &unmerged] {
        assert!(worktree.is_dir(), "no worktree is removed");
    }
    let branches = git(&fixture.repo, &["branch", "--list", "work/*"]);
    assert_eq!(branches.lines().count(), 3, "{branches}");

    // The branch alone still holds the commit once its worktree is gone.
    git(
        &fixture.repo,
        &["worktree", "remove", unmerged.to_str().expect("utf8")],
    );
    assert_eq!(settle(&fixture.repo, &[3])[&3], Settled::Kept);
    git(&fixture.repo, &["branch", "-D", "work/issue-3"]);
    assert_eq!(settle(&fixture.repo, &[3])[&3], Settled::Done);
}

/// Issue #9045 AC-2: a window that is still open keeps the Work.
#[test]
fn a_work_with_an_open_window_stays_in_progress() {
    let fixture = Fixture::new();
    work_on(&fixture, "open", 1, None);
    let works = load_workspace_work_items(&fixture.repo)
        .expect("works")
        .expect("a projection");
    let keep = |session: &str| {
        let windows = [session.to_string()].into();
        keep_reason(&fixture.repo, "develop", &windows, &works.work_items[0])
    };
    assert!(keep("session-open").is_some_and(|reason| reason.contains("window")));
    assert_eq!(keep("another-session"), None);
}

/// Issue #9045 AC-4: an Issue is looked into a few times and then never
/// again, unless it is reopened.
#[test]
fn an_unchanged_issue_is_not_looked_into_again() {
    let fixture = Fixture::new();
    fixture.save_closures(vec![record(1, CLOSED), record(2, CLOSED)]);
    let worktree = fixture.worktree(2);
    Fixture::write(&worktree, "new.txt", "nobody committed this");
    work_on(&fixture, "changed", 2, Some(&worktree));
    let records = [record(1, CLOSED), record(2, CLOSED)];
    let mut now = Instant::now();
    let due = |records: &[IssueClosureRecord], active: Vec<u64>, now| {
        due_issues(&fixture.repo, records.iter(), || active, now)
    };

    assert!(
        due(&records, vec![], now).is_empty(),
        "the pane may still close"
    );
    now += WAIT_BEFORE[0];
    assert_eq!(
        due(&records, vec![2], now),
        [1],
        "a seat works on the other"
    );
    run(&fixture.repo, &[1, 2], now);
    for wait in &WAIT_BEFORE[1..] {
        assert!(due(&records, vec![], now).is_empty());
        now += *wait;
        assert_eq!(due(&records, vec![], now), [2]);
        run(&fixture.repo, &[2], now);
    }
    now += Duration::from_secs(30 * 24 * 60 * 60);
    assert!(due(&records, vec![], now).is_empty());
    assert_eq!(load_handled(&fixture.repo), [1, 2].into());

    let reopened = [record(1, CLOSED), record(2, REOPENED)];
    assert!(due(&reopened, vec![], now).is_empty());
    assert_eq!(load_handled(&fixture.repo), [1].into());
    assert!(due(&records, vec![], now).is_empty());
    now += WAIT_BEFORE[0];
    assert_eq!(due(&records, vec![], now), [2], "closed again");
}
