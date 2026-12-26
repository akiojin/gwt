use gwt_github::{
    issue_auto_claim::{ClaimStatus, QUEUED_LABEL},
    CommentSnapshot, FakeIssueClient, IssueSnapshot, IssueState, UpdatedAt,
};

use super::*;

const DESK: &str = "desk:akio:10";
const LAPTOP: &str = "laptop:akio:20";

fn at(hour: u32) -> UtcTimestamp {
    format!("2026-12-26T{hour:02}:00:00Z").parse().unwrap()
}

fn queue(waiting: &[u64], labeled: &[u64]) -> Queues {
    Queues {
        here: waiting.iter().copied().collect(),
        waiting: waiting.to_vec(),
        labeled: labeled.to_vec(),
    }
}

fn client_with(numbers: &[u64]) -> FakeIssueClient {
    let client = FakeIssueClient::new();
    for number in numbers {
        client.seed(IssueSnapshot {
            number: IssueNumber(*number),
            author_login: None,
            title: format!("Issue {number}"),
            body: String::new(),
            labels: Vec::new(),
            state: IssueState::Open,
            updated_at: UpdatedAt::new("t1"),
            comments: Vec::<CommentSnapshot>::new(),
        });
    }
    client
}

/// One pass of a machine whose file is `path`. It returns how many Issues it
/// asked about.
fn pass(
    client: &FakeIssueClient,
    path: &Path,
    owner: &str,
    queues: &Queues,
    now: UtcTimestamp,
) -> usize {
    let steps = due(&load(path), queues, now);
    run(client, path, &steps, owner, now).unwrap();
    steps.len()
}

#[test]
fn the_other_machine_sees_the_queue_and_gets_the_issue_once_it_leaves_it() {
    let dir = tempfile::tempdir().unwrap();
    let (desk, laptop) = (dir.path().join("desk.json"), dir.path().join("laptop.json"));
    let client = client_with(&[42]);

    pass(&client, &desk, DESK, &queue(&[42], &[]), at(1));
    // The laptop does not have it, and sees the label.
    pass(&client, &laptop, LAPTOP, &queue(&[], &[42]), at(1));
    let expected = QueuedElsewhere {
        issue_number: 42,
        machine: "desk".into(),
        until: "2026-12-26T07:00:00Z".into(),
        working: false,
    };
    assert_eq!(holders(&load(&laptop), at(2)), [expected]);
    // The desk was switched off: nobody holds the Issue after that time.
    assert!(holders(&load(&laptop), at(7)).is_empty());

    // Queued there as well, it still belongs to the desk.
    pass(&client, &laptop, LAPTOP, &queue(&[42], &[]), at(3));
    assert!(load(&laptop).places.is_empty());
    assert_eq!(holders(&load(&laptop), at(3)).len(), 1);

    pass(&client, &desk, DESK, &queue(&[], &[]), at(4));
    assert_eq!(load(&desk), Store::default());
    pass(&client, &laptop, LAPTOP, &queue(&[42], &[]), at(5));
    assert_eq!(load(&laptop).places.len(), 1);
    assert!(holders(&load(&laptop), at(5)).is_empty());
}

#[test]
fn github_is_asked_about_an_issue_only_when_its_answer_got_old() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("desk.json");
    let client = client_with(&[1, 2]);
    let queues = queue(&[1], &[2]);

    assert_eq!(pass(&client, &path, DESK, &queues, at(1)), 2);
    assert_eq!(pass(&client, &path, DESK, &queues, at(1)), 0);
    assert_eq!(pass(&client, &path, DESK, &queues, at(3)), 0);
    // Nobody had #2, and the place for #1 still has three hours.
    assert_eq!(
        due(&load(&path), &queues, at(4)),
        [Step::Look(2)],
        "an unclaimed Issue is looked at again after three hours"
    );
    assert!(due(&load(&path), &queues, at(6)).contains(&Step::Keep(1)));

    let many: Vec<u64> = (1..=40).collect();
    assert_eq!(
        due(&Store::default(), &queue(&many, &[]), at(1)).len(),
        MAX_STEPS
    );
}

#[test]
fn an_answer_github_does_not_give_changes_no_place_and_is_not_asked_every_time() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("desk.json");
    // GitHub knows none of them.
    let client = client_with(&[]);
    update(&path, |store| {
        store.places.insert(1, "2026-12-26T02:00:00Z".into());
    })
    .unwrap();

    pass(&client, &path, DESK, &queue(&[1, 2, 3], &[]), at(1));
    let store = load(&path);
    assert_eq!(store.places.len(), 1);
    assert!(store.seen[&2].failed);
    assert!(
        !store.seen.contains_key(&3),
        "two failures end the pass, and the rest waits for the next one"
    );
    assert!(!store.seen[&2].is_due(at(1)));
    assert!(store.seen[&2].is_due(at(2)));
}

#[test]
fn a_push_leaves_out_what_another_machine_has_unless_the_person_takes_it() {
    let dir = tempfile::tempdir().unwrap();
    let client = client_with(&[1, 2]);
    let desk = dir.path().join("desk.json");
    pass(&client, &desk, DESK, &queue(&[1], &[]), at(1));

    let left_out = held(&client, &[1, 2], LAPTOP, false, at(1));
    assert_eq!(left_out.len(), 1);
    assert_eq!(
        left_out[0].sentence(),
        "This issue is in the queue of desk."
    );
    // The queue of this machine never holds itself back.
    assert!(held(&client, &[1], "desk:akio:77", false, at(1)).is_empty());
    // GitHub does not know #9: the person goes on.
    assert!(held(&client, &[9], LAPTOP, false, at(1)).is_empty());

    assert!(held(&client, &[1], LAPTOP, true, at(1)).is_empty());
    assert!(held(&client, &[1], LAPTOP, false, at(1)).is_empty());
    let laptop = dir.path().join("laptop.json");
    pass(&client, &laptop, LAPTOP, &queue(&[1], &[]), at(1));
    pass(&client, &desk, DESK, &queue(&[1], &[]), at(6));
    assert!(load(&desk).places.is_empty());
    assert_eq!(holders(&load(&desk), at(6))[0].machine, "laptop");
}

#[test]
fn a_queued_issue_says_that_another_machine_has_it() {
    let issue = |number| crate::SchedulerIssue {
        author_login: None,
        number,
        title: format!("Issue {number}"),
        labels: vec![QUEUED_LABEL.to_string()],
        state: SchedulerIssueState::Open,
        body: Some("## Acceptance Criteria\n- [ ] AC-1: works\n".into()),
        url: None,
        readiness: crate::SchedulerReadiness::NotApplicable,
        updated_at: None,
    };
    let mut monitor = SchedulerState::new(crate::SchedulerConfig {
        enabled: true,
        ..Default::default()
    });
    monitor.set_source_repository(Some(("example", "project")));
    monitor.terminal_queue_push(&[1], "operator", "2026-12-26T01:00:00Z");
    monitor.record_candidate(issue(1));
    monitor.record_candidate(issue(2));
    assert_eq!(Queues::of(&monitor), queue(&[1], &[2]));

    let claim = |number, status| ClaimComment {
        comment_id: None,
        claim_id: format!("claim-{number}"),
        owner: DESK.into(),
        issue_number: number,
        status,
        heartbeat_at: "2026-12-26T01:00:00Z".into(),
        expires_at: "2026-12-26T07:00:00Z".into(),
        launched_work_id: None,
    };
    monitor.queued_elsewhere = vec![
        QueuedElsewhere::new(&claim(1, ClaimStatus::Queued)),
        QueuedElsewhere::new(&claim(2, ClaimStatus::Active)),
    ];
    let status = monitor.status_view_at("2026-12-26T02:00:00Z");
    assert_eq!(status.other_terminal_queue_count, 2);
    assert_eq!(
        status.queued_elsewhere[1].sentence(),
        "desk is working on this issue."
    );

    let waits = |now| {
        monitor
            .start_waits_at(1, now)
            .into_iter()
            .filter(|wait| wait.code == crate::scheduler::IssueStartWaitCode::ClaimedElsewhere)
            .collect::<Vec<_>>()
    };
    let wait = &waits("2026-12-26T02:00:00Z")[0];
    assert_eq!(wait.message, "This issue is in the queue of desk.");
    assert_eq!(wait.until.as_deref(), Some("2026-12-26T07:00:00Z"));
    assert!(waits("2026-12-26T08:00:00Z").is_empty());
}
