use super::*;
use MonitorInboxState as Row;

/// Every state of the queue. The `match` has no wildcard, so that a new one
/// has to get its line in [`TABLE`].
const ROWS: [Row; 16] = {
    use Row::*;
    [
        Queued,
        NotReady,
        SourceExcluded,
        AwaitingMeasurement,
        AwaitingVerification,
        Launching,
        Launched,
        Merged,
        Released,
        LaunchFailed,
        AgentFailed,
        BlockedByClaim,
        BlockedByDependency,
        BundledWith,
        Skipped,
        NeedsHuman,
    ]
};

fn place(state: Row) -> usize {
    match state {
        Row::Queued => 0,
        Row::NotReady => 1,
        Row::SourceExcluded => 2,
        Row::AwaitingMeasurement => 3,
        Row::AwaitingVerification => 4,
        Row::Launching => 5,
        Row::Launched => 6,
        Row::Merged => 7,
        Row::Released => 8,
        Row::LaunchFailed => 9,
        Row::AgentFailed => 10,
        Row::BlockedByClaim => 11,
        Row::BlockedByDependency => 12,
        Row::BundledWith => 13,
        Row::Skipped => 14,
        Row::NeedsHuman => 15,
    }
}

/// What is there beside the state of the queue. All of it is from today.
const BESIDE: [&str; 8] = [
    "nobody", "works", "idle", "waits", "failed", "broke", "asks", "decision",
];

/// AC-1 of Issue #9167: the state in the queue, and what the task is shown as
/// for each of [`BESIDE`]. `failed` is an agent that ended with an error, and
/// `broke` one that is still open with it. `idle`: running, with nothing to do.
/// `waits`: stuck, and gwt goes on by itself.
const TABLE: &str = "
queued                 queued      running idle     waits queued   error needs_you needs_you
not_ready              not_queued  running idle     waits error    error needs_you needs_you
source_excluded        not_queued  running idle     waits error    error needs_you needs_you
awaiting_measurement   stuck       running idle     waits stuck    error needs_you needs_you
awaiting_verification  stuck       running idle     waits stuck    error needs_you needs_you
launching              not_queued  running idle     waits error    error needs_you needs_you
launched               not_queued  running idle     waits error    error needs_you needs_you
merged                 finished    running finished waits finished finished needs_you finished
released               finished    running finished waits finished finished needs_you finished
launch_failed          error       running idle     waits error    error needs_you needs_you
agent_failed           error       running idle     waits error    error needs_you needs_you
blocked_by_claim       stuck       running idle     waits stuck    error needs_you needs_you
blocked_by_dependency  stuck       running idle     waits stuck    error needs_you needs_you
bundled_with           not_queued  running idle     waits error    error needs_you needs_you
skipped                not_queued  running idle     waits error    error needs_you needs_you
needs_human            stuck       running stuck    waits stuck    error needs_you needs_you
";

fn wire(value: impl Serialize) -> String {
    let value = serde_json::to_value(value).unwrap();
    value.as_str().unwrap().to_owned()
}

fn row(state: Row) -> TaskRow<'static> {
    TaskRow {
        state,
        closed: false,
        message: None,
        stuck: None,
        own_checks: 0,
    }
}

fn agent(status: WindowProcessStatus, live: bool) -> TaskAgent<'static> {
    TaskAgent::new(status, live, true, None)
}

fn agents_of(beside: &str) -> Vec<TaskAgent<'static>> {
    use WindowProcessStatus as Status;
    match beside {
        "nobody" | "decision" => Vec::new(),
        "works" => vec![agent(Status::Running, true)],
        "idle" => vec![agent(Status::Idle, true)],
        "asks" => vec![agent(Status::Waiting, true)],
        "failed" => vec![agent(Status::Error, false)],
        "broke" => vec![agent(Status::Error, true)],
        "waits" => {
            let limit = "claude usage limit reached \u{2014} resumes after 2026-12-27T08:17:00Z";
            vec![TaskAgent::new(Status::Waiting, true, true, Some(limit))]
        }
        _ => unreachable!("{beside}"),
    }
}

/// What a row of the queue is shown as, with what is there beside it.
fn standing(row: TaskRow<'static>, beside: &str) -> TaskStanding<'static> {
    let agents = agents_of(beside);
    TaskStanding::of(&TaskFacts {
        row: Some(row),
        in_line: row.state == Row::Queued,
        agents: &agents,
        decision: beside == "decision",
        ended_lately: true,
        ..Default::default()
    })
    .into_owned()
}

fn word(standing: &TaskStanding<'_>) -> String {
    match standing.pause {
        Some(TaskPause::Idle) => "idle".into(),
        Some(TaskPause::Waits) => "waits".into(),
        Some(TaskPause::Stopped) => "stopped".into(),
        None => wire(standing.state),
    }
}

#[test]
fn every_state_of_the_queue_is_one_of_the_words() {
    let lines: Vec<&str> = TABLE.trim().lines().collect();
    assert_eq!(lines.len(), ROWS.len());
    for (index, (state, line)) in ROWS.into_iter().zip(lines).enumerate() {
        assert_eq!(place(state), index);
        let mut words = line.split_whitespace();
        assert_eq!(words.next(), Some(wire(state).as_str()));
        let words: Vec<_> = words.collect();
        let shown = BESIDE.map(|beside| word(&standing(row(state), beside)));
        assert_eq!(shown.to_vec(), words, "{state:?}: {BESIDE:?}");
    }
}

/// AC-4 of Issue #9167, whatever the queue recorded.
#[test]
fn what_is_stuck_failed_or_waits_for_the_person_says_why() {
    let nothing = StuckReason {
        kind: None,
        reason: " ".into(),
    };
    let nothing: &'static StuckReason = Box::leak(Box::new(nothing));
    for state in ROWS {
        for beside in BESIDE {
            for (message, stuck) in [
                (None, None),
                (Some(""), None),
                (Some("stopped: "), Some(nothing)),
                (Some("It broke."), Some(nothing)),
            ] {
                for own_checks in [0, 1] {
                    let row = TaskRow {
                        message,
                        stuck,
                        own_checks,
                        ..row(state)
                    };
                    let standing = standing(row, beside);
                    let asks = matches!(
                        standing.state,
                        TaskState::NeedsYou | TaskState::Error | TaskState::Stuck
                    );
                    let reason = standing.reason.as_deref().map(str::trim);
                    assert_eq!(asks, reason.is_some(), "{state:?} {beside}: {standing:?}");
                    assert_ne!(reason, Some(""), "{state:?} {beside} {message:?}");
                    if asks || standing.state == TaskState::Running {
                        assert!(standing.next.is_some(), "{state:?} {beside}");
                    }
                }
            }
        }
    }
}

#[test]
fn a_reason_is_the_one_that_was_given() {
    let dependency = StuckReason::new(StuckKind::Dependency, "Waits for #12.");
    let failed = TaskAgent::new(
        WindowProcessStatus::Error,
        false,
        true,
        Some("login failed"),
    );
    let facts = |row: TaskRow<'static>| TaskFacts {
        row: Some(row),
        ended_lately: true,
        ..Default::default()
    };
    let told = |facts: &TaskFacts| {
        let standing = TaskStanding::of(facts);
        let reason = standing.reason.as_deref().unwrap_or_default().to_owned();
        (word(&standing), reason, standing.next)
    };
    let with = |state, message| TaskRow {
        message: Some(message),
        ..row(state)
    };
    assert_eq!(
        told(&facts(with(Row::NeedsHuman, "stopped: not now"))),
        ("stopped".into(), "not now".into(), Some(NextMove::Person)),
        "somebody stopped it, and it goes on when they say so"
    );
    assert_eq!(
        told(&facts(with(Row::AgentFailed, "exit 1"))),
        ("error".into(), "exit 1".into(), Some(NextMove::Pm))
    );
    let blocked = TaskFacts {
        blocked: Some(&dependency),
        ..facts(row(Row::Launched))
    };
    assert_eq!(
        told(&blocked),
        ("stuck".into(), "Waits for #12.".into(), Some(NextMove::Gwt)),
        "what its agent said, while nobody answered"
    );
    let again = TaskFacts {
        in_line: true,
        ..blocked
    };
    assert_eq!(told(&again).0, "queued", "its turn comes all the same");
    let idle = [agent(WindowProcessStatus::Idle, true)];
    let beside = |agents| TaskFacts { agents, ..blocked };
    assert_eq!(told(&beside(&idle)).0, "stuck", "that is why it is idle");
    let works = [agent(WindowProcessStatus::Running, true)];
    assert_eq!(told(&beside(&works)).0, "running", "it goes on again");
    let agents = [failed];
    let alone = TaskFacts {
        agents: &agents,
        ..Default::default()
    };
    assert_eq!(
        told(&alone),
        ("error".into(), "login failed".into(), Some(NextMove::Pm)),
        "a task that the queue does not have"
    );
}

/// project-per-browser-tab FR-051.
#[test]
fn a_failure_that_nothing_goes_on_with_only_stands_still() {
    for state in [Row::LaunchFailed, Row::AgentFailed, Row::NeedsHuman] {
        for (ended_lately, starts_tasks, goes_on) in [
            (false, false, false),
            (true, false, true),
            (false, true, true),
        ] {
            let standing = TaskStanding::of(&TaskFacts {
                row: Some(row(state)),
                ended_lately,
                starts_tasks,
                ..Default::default()
            });
            assert_eq!(standing.pause, (!goes_on).then_some(TaskPause::Stopped));
            let next = if goes_on {
                NextMove::Pm
            } else {
                NextMove::Person
            };
            assert_eq!(standing.next, Some(next));
        }
    }
}

#[test]
fn a_closed_task_is_finished_once_its_agents_are_gone() {
    for state in ROWS {
        let closed = TaskRow {
            closed: true,
            ..row(state)
        };
        for beside in ["nobody", "failed", "decision"] {
            assert_eq!(standing(closed, beside).state, TaskState::Finished);
        }
        assert_eq!(standing(closed, "works").state, TaskState::Running);
    }
}

/// issue-completion-settlement FR-034.
#[test]
fn checks_only_the_person_makes_wait_for_them() {
    for beside in ["nobody", "idle", "failed"] {
        let row = TaskRow {
            own_checks: 2,
            ..row(Row::AwaitingVerification)
        };
        assert_eq!(standing(row, beside).state, TaskState::NeedsYou);
    }
}

/// What the tests of the pages take for the answer of gwt, so that they do not
/// keep a second decision: `[state][beside]`.
fn table_for_the_pages() -> String {
    let mut table = BTreeMap::new();
    for state in ROWS {
        let mut line = BTreeMap::new();
        for beside in BESIDE {
            line.insert(beside, standing(row(state), beside));
        }
        for (name, changed) in [
            (
                "own_checks",
                TaskRow {
                    own_checks: 1,
                    ..row(state)
                },
            ),
            (
                "stopped",
                TaskRow {
                    message: Some("stopped: not now"),
                    ..row(state)
                },
            ),
        ] {
            line.insert(name, standing(changed, "nobody"));
        }
        table.insert(wire(state), line);
    }
    serde_json::to_string_pretty(&table).unwrap() + "\n"
}

const PAGES_TABLE: &str = "web/__tests__/fixtures/task-states.json";

#[test]
fn the_tests_of_the_pages_have_the_same_table() {
    let kept = include_str!("../../web/__tests__/fixtures/task-states.json");
    assert!(
        kept == table_for_the_pages(),
        "{PAGES_TABLE} is stale; regenerate with \
         `cargo test -p gwt --lib regenerate_task_states_json -- --ignored`"
    );
}

#[test]
#[ignore = "writes web/__tests__/fixtures/task-states.json; run explicitly to regenerate"]
fn regenerate_task_states_json() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(PAGES_TABLE);
    std::fs::write(path, table_for_the_pages()).unwrap();
}
