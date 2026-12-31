//! Acceptance tests for the spec `scheduler-decisions`. The numbers in the
//! comments are those of the spec `scheduler`.

use std::collections::{BTreeSet, HashSet};

use gwt_decisions::{
    pick, start_waits, By, Candidate, Cause, Ending, Issue, Moment, NotNow, Phase, Refusal,
    Settings, Tell, Why, Work,
};

fn refusal(until: Option<Moment>) -> Refusal {
    Refusal {
        account: "claude".into(),
        reason: "weekly limit".into(),
        until,
    }
}

fn bad_work() -> Ending {
    Ending {
        finished: true,
        ..Ending::default()
    }
}

fn broken_link() -> Ending {
    Ending {
        finished: true,
        link_fault: true,
        ..Ending::default()
    }
}

fn gone() -> Ending {
    Ending::default()
}

fn limit(until: Option<Moment>) -> Ending {
    Ending {
        refusal: Some(refusal(until)),
        ..Ending::default()
    }
}

fn settings() -> Settings {
    Settings::default()
}

/// Lets an attempt start and end.
fn attempt(work: &mut Work, ending: Ending, now: Moment) -> Vec<Tell> {
    assert_eq!(work.started(now), Ok(vec![Tell::Started]));
    work.failed(ending, now, &settings()).unwrap()
}

#[test]
fn every_ending_has_one_cause_and_a_refusal_comes_first() {
    // FR-047, FR-049: (refusal, finished, link fault) in every combination.
    for (refused, finished, link_fault, cause) in [
        (false, false, false, Cause::Unknown),
        (false, false, true, Cause::Unknown),
        (false, true, false, Cause::Work),
        (false, true, true, Cause::Infrastructure),
        (true, false, false, Cause::Unavailable),
        (true, false, true, Cause::Unavailable),
        (true, true, false, Cause::Unavailable),
        (true, true, true, Cause::Unavailable),
    ] {
        let ending = Ending {
            refusal: refused.then(|| refusal(None)),
            finished,
            link_fault,
        };
        assert_eq!(ending.cause(), cause, "{ending:?}");
    }
}

#[test]
fn work_that_was_not_good_enough_waits_for_the_pm() {
    // FR-014, AC-011
    let mut work = Work::new();
    let tell = attempt(&mut work, bad_work(), 0);
    let cause = Cause::Work;
    assert_eq!(tell, [Tell::Failed { cause, attempts: 1 }]);
    assert_eq!(work.phase(), &Phase::WithPm);
    assert_eq!(work.may_start(Moment::MAX), Err(None));
    assert_eq!(work.started(Moment::MAX), Err(NotNow::OutOfPlace));

    work.decided().unwrap();
    assert_eq!(work.decided(), Err(NotNow::OutOfPlace));
    assert_eq!((work.may_start(0), work.attempts()), (Ok(()), 1));
}

#[test]
fn what_was_not_the_agents_fault_is_tried_again_by_itself() {
    // FR-014: the same setup, after a pause, within the attempts.
    for ending in [broken_link(), gone()] {
        let mut work = Work::new();
        attempt(&mut work, ending.clone(), 1000);
        assert_eq!(work.may_start(1059), Err(Some(1060)));
        assert_eq!(work.started(1059), Err(NotNow::TooEarly));
        attempt(&mut work, ending.clone(), 1060);
        assert_eq!(work.may_start(1179), Err(Some(1180)));
        let tell = attempt(&mut work, ending.clone(), 1180);
        let cause = ending.cause();
        assert_eq!(
            tell,
            [
                Tell::Failed { cause, attempts: 3 },
                Tell::NeedsAttention { cause, attempts: 3 }
            ]
        );
        assert_eq!(work.may_start(Moment::MAX), Err(None));
    }
}

#[test]
fn the_last_attempt_needs_attention_whatever_the_cause() {
    // FR-012, FR-014, AC-010: the attempts of an Issue add up over causes.
    let mut work = Work::new();
    attempt(&mut work, gone(), 0);
    attempt(&mut work, bad_work(), 60);
    work.decided().unwrap();
    attempt(&mut work, bad_work(), 60);
    let cause = Cause::Work;
    assert_eq!(work.phase(), &Phase::NeedsAttention { cause });
}

#[test]
fn a_refused_start_waits_and_costs_no_attempt() {
    // FR-043, FR-044, FR-046, FR-057, AC-033, AC-036, AC-042
    let mut work = Work::new();
    let tell = work.refused(refusal(Some(5000)), 1000, &settings());
    let waiting = Tell::WaitingToStart {
        refusal: refusal(Some(5000)),
    };
    assert_eq!(tell, Ok(vec![waiting]));
    assert_eq!(work.may_start(4999), Err(Some(5000)));
    // Still the same limit: nothing new to tell.
    let tell = work.refused(refusal(Some(5000)), 5000, &settings());
    assert_eq!(tell, Ok(Vec::new()));
    let later = refusal(Some(9000));
    let Phase::StartWait { at, .. } = *work.phase() else {
        panic!("{work:?}")
    };
    assert_eq!(work.refused(later, at, &settings()).unwrap().len(), 1);
    assert_eq!(work.started(9000), Ok(vec![Tell::Started]));

    // The same if the limit is reached in the middle of the work.
    let tell = work.failed(limit(None), 9500, &settings()).unwrap();
    assert!(matches!(tell[..], [Tell::WaitingToStart { .. }]));
    assert_eq!(work.attempts(), 0);
}

#[test]
fn without_a_time_to_come_back_the_pauses_grow_up_to_the_longest() {
    // FR-044, AC-034
    let mut work = Work::new();
    let mut now = 0;
    let mut pauses = Vec::new();
    for _ in 0..80 {
        work.refused(refusal(None), now, &settings()).unwrap();
        let Err(Some(at)) = work.may_start(now) else {
            panic!("{work:?}")
        };
        pauses.push(at - now);
        now = at;
    }
    assert_eq!(pauses[..7], [60, 120, 240, 480, 960, 1800, 1800]);
    assert!(pauses[7..].iter().all(|pause| *pause == 1800));

    // A start in between begins again with the first pause.
    work.started(now).unwrap();
    work.failed(limit(None), now, &settings()).unwrap();
    assert_eq!(work.may_start(now), Err(Some(now + 60)));
}

#[test]
fn a_time_that_has_passed_is_no_time_to_come_back() {
    let mut work = Work::new();
    work.refused(refusal(Some(100)), 100, &settings()).unwrap();
    assert_eq!(work.may_start(100), Err(Some(160)));
}

#[test]
fn the_pm_may_resume_twice_and_a_person_always() {
    // FR-068, AC-050
    let mut work = Work::new();
    let use_up = |work: &mut Work| {
        for _ in 0..3 {
            attempt(work, bad_work(), 0);
            let _ = work.decided();
        }
        assert!(matches!(work.phase(), Phase::NeedsAttention { .. }));
    };
    for _ in 0..2 {
        assert_eq!(work.resume(By::Pm, &settings()), Err(NotNow::OutOfPlace));
        use_up(&mut work);
        assert_eq!(work.resume(By::Pm, &settings()), Ok(()));
        assert_eq!(work.attempts(), 0);
    }
    use_up(&mut work);
    let before = work.clone();
    assert_eq!(work.resume(By::Pm, &settings()), Err(NotNow::OnlyAPerson));
    assert_eq!(work, before);

    // Saving and loading does not clear the count.
    let saved = serde_json::to_string(&work).unwrap();
    let mut work: Work = serde_json::from_str(&saved).unwrap();
    assert_eq!(work, before);
    assert_eq!(work.resume(By::Pm, &settings()), Err(NotNow::OnlyAPerson));
    assert_eq!(work.resume(By::Person, &settings()), Ok(()));
    use_up(&mut work);
    assert_eq!(work.resume(By::Pm, &settings()), Ok(()));
}

#[test]
fn the_saved_form_stays_readable() {
    // Records written by one version are read by the next ones.
    let mut work = Work::new();
    work.refused(refusal(Some(9)), 1, &settings()).unwrap();
    assert_eq!(
        serde_json::to_string(&work).unwrap(),
        r#"{"phase":{"start_wait":{"refusal":{"account":"claude","reason":"weekly limit","until":9},"at":9,"tries":0}},"attempts":0,"pm_resumes":0}"#
    );
}

/// Every order of events up to a length, from every state they lead to.
#[test]
fn no_order_of_events_breaks_the_rules() {
    type Step = fn(&mut Work, Moment) -> Result<(), NotNow>;
    let steps: [(&str, Step); 9] = [
        ("start", |work, now| work.started(now).map(drop)),
        ("refuse", |work, now| {
            work.refused(refusal(None), now, &settings()).map(drop)
        }),
        ("limit", |work, now| {
            work.failed(limit(Some(now + 7)), now, &settings())
                .map(drop)
        }),
        ("gone", |work, now| {
            work.failed(gone(), now, &settings()).map(drop)
        }),
        ("link", |work, now| {
            work.failed(broken_link(), now, &settings()).map(drop)
        }),
        ("bad", |work, now| {
            work.failed(bad_work(), now, &settings()).map(drop)
        }),
        ("decide", |work, _| work.decided()),
        ("pm", |work, _| work.resume(By::Pm, &settings())),
        ("person", |work, _| work.resume(By::Person, &settings())),
    ];
    // Time only matters through the pauses, so one step is one long hour.
    const HOUR: Moment = 3600;
    let mut seen = HashSet::new();
    let mut edge = vec![Work::new()];
    let mut now = 0;
    while !edge.is_empty() && now < 40 * HOUR {
        now += HOUR;
        let mut next = Vec::new();
        for work in edge {
            let mut moved = false;
            for (name, step) in &steps {
                let mut after = work.clone();
                if let Err(refused) = step(&mut after, now) {
                    assert_eq!(after, work, "{name} was refused with {refused:?}");
                    continue;
                }
                moved = true;
                assert!(after.attempts() <= 3 && after.pm_resumes() <= 2);
                assert_eq!(
                    after.attempts() == 3,
                    matches!(after.phase(), Phase::NeedsAttention { .. })
                );
                if *name == "bad" {
                    assert_eq!(after.may_start(Moment::MAX), Err(None));
                }
                if matches!(*name, "refuse" | "limit") {
                    assert_eq!(after.attempts(), work.attempts());
                }
                if work.phase() == &Phase::WithPm {
                    assert_eq!(*name, "decide");
                }
                if matches!(work.phase(), Phase::NeedsAttention { .. }) {
                    assert!(matches!(*name, "pm" | "person"));
                }
                // Moments differ in every round and mean nothing here.
                let kind = std::mem::discriminant(after.phase());
                if seen.insert((kind, after.attempts(), after.pm_resumes())) {
                    next.push(after);
                }
            }
            assert!(moved, "nothing leads out of {work:?}");
        }
        edge = next;
    }
    // 3 counts of resumes; per count: queued, running, refused with 0 to 2
    // failures, retry and with the PM with 1 to 2, attention with 3.
    assert_eq!(seen.len(), 3 * (3 * 3 + 2 * 2 + 1));
}

fn queued(issue: Issue, work: &Work) -> Candidate<'_> {
    Candidate {
        issue,
        work,
        after: &[],
        held: None,
    }
}

#[test]
fn the_front_of_the_queue_starts_first_and_only_as_many_as_there_is_room_for() {
    // FR-003, AC-003
    let work = Work::new();
    let queue = [30, 10, 20].map(|issue| queued(issue, &work));
    let (picked, waiting) = pick(&queue, &BTreeSet::new(), 2, 0);
    let issues: Vec<_> = picked.iter().map(|picked| picked.issue).collect();
    assert_eq!(issues, [30, 10]);
    assert!(picked.iter().all(|picked| picked.overtook.is_empty()));
    assert_eq!(waiting, [(20, vec![Why::NoRoom])]);
    assert_eq!(pick(&queue, &BTreeSet::new(), 0, 0).0, []);
}

#[test]
fn a_later_issue_may_overtake_and_says_whom() {
    // FR-003: whoever is running or with the PM was not overtaken.
    let fresh = Work::new();
    let mut retry = Work::new();
    attempt(&mut retry, gone(), 0);
    let mut running = Work::new();
    running.started(0).unwrap();
    let mut with_pm = Work::new();
    attempt(&mut with_pm, bad_work(), 0);
    let queue = [
        queued(1, &running),
        queued(2, &with_pm),
        queued(3, &retry),
        Candidate {
            held: Some("the desk is taken"),
            ..queued(4, &fresh)
        },
        queued(5, &fresh),
    ];
    let (picked, waiting) = pick(&queue, &BTreeSet::new(), 5, 30);
    assert_eq!(picked.len(), 1);
    assert_eq!((picked[0].issue, &picked[0].overtook[..]), (5, &[3, 4][..]));
    assert_eq!(
        waiting,
        [
            (1, vec![Why::NotQueued]),
            (2, vec![Why::NotQueued]),
            (3, vec![Why::NotBefore(60)]),
            (4, vec![Why::Held("the desk is taken".into())]),
        ]
    );
}

#[test]
fn an_issue_waits_for_what_comes_before_it_and_then_starts_by_itself() {
    // FR-004, AC-004
    let work = Work::new();
    let queue = [Candidate {
        after: &[7, 8, 9],
        ..queued(9, &work)
    }];
    let mut done = BTreeSet::from([7]);
    // 8 is open, or nothing is known about it. Both hold the Issue back.
    let (picked, waiting) = pick(&queue, &done, 1, 0);
    assert_eq!(picked, []);
    assert_eq!(waiting, [(9, vec![Why::After(vec![8])])]);
    done.insert(8);
    assert_eq!(pick(&queue, &done, 1, 0).0.len(), 1);
}

#[test]
fn every_reason_that_applies_is_given() {
    // FR-072
    let mut work = Work::new();
    work.refused(refusal(Some(50)), 0, &settings()).unwrap();
    let queue = [Candidate {
        after: &[1],
        held: Some("paused"),
        ..queued(2, &work)
    }];
    let (_, waiting) = pick(&queue, &BTreeSet::new(), 0, 0);
    let why = vec![
        Why::Held("paused".into()),
        Why::After(vec![1]),
        Why::NotBefore(50),
    ];
    assert_eq!(waiting, [(2, why)]);
}

#[test]
fn start_waits_are_shown_once_per_account() {
    // FR-045, AC-035
    let wait = |account: &str, until| {
        let mut work = Work::new();
        let refusal = Refusal {
            account: account.into(),
            ..refusal(Some(until))
        };
        work.refused(refusal, 0, &settings()).unwrap();
        work
    };
    let works = [
        wait("claude", 90),
        wait("codex", 70),
        wait("claude", 80),
        Work::new(),
    ];
    let waits = start_waits((1..).zip(&works));
    assert_eq!(waits.len(), 2);
    assert_eq!(
        (waits["claude"].at, &waits["claude"].issues[..]),
        (80, &[1, 3][..])
    );
    assert_eq!(
        (waits["codex"].at, &waits["codex"].issues[..]),
        (70, &[2][..])
    );
}
