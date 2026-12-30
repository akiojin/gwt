use super::super::{questions::QuestionsView, tests::Fixture, view};
use super::*;

fn read_on(fixture: &Fixture, machine: &str) -> QuestionsView {
    fixture.on(machine, |project| {
        questions::read(project, || None).unwrap().for_the_pm()
    })
}

fn wakes(fixture: &Fixture, machine: &str) -> usize {
    fixture.on(machine, |project| {
        questions::waiting_for_the_pm(project).len()
    })
}

fn act_on(fixture: &Fixture, machine: &str, action: &QuestionAction) -> Result<String, String> {
    fixture.on(machine, |project| {
        match questions::act(project, Default::default(), action, None)? {
            questions::Said::Sent(id) => Ok(id),
            // Both sides are the same person, in a private place.
            shown @ questions::Said::Shown(_) => panic!("{shown:?}"),
        }
    })
}

/// Desk and laptop know each other.
fn connected() -> (Fixture, String) {
    let fixture = Fixture::new();
    fixture.track("desk", "report");
    fixture.sync("desk");
    fixture.sync("laptop");
    fixture.sync("desk");
    fixture.track("laptop", "guide");
    fixture.sync("laptop");
    fixture.sync("desk");
    let names = read_on(&fixture, "desk").own_computers;
    let [name] = names.as_slice() else {
        panic!("{names:?}");
    };
    let name = name.clone();
    (fixture, name)
}

fn ask(computer: &str, text: &str) -> QuestionAction {
    QuestionAction::AskComputer {
        computer: computer.into(),
        text: text.into(),
        issue: Some(7),
    }
}

fn answer(question: &str, text: &str) -> QuestionAction {
    QuestionAction::Answer {
        question: question.into(),
        text: text.into(),
    }
}

fn close(question: &str, ending: QuestionEnding) -> QuestionAction {
    QuestionAction::Close {
        question: question.into(),
        ending,
        text: "Used".into(),
    }
}

/// FR-033 to FR-035, AC-018: nothing is agreed first, the PM of the other
/// computer wakes, and the answer wakes the one that asked.
#[test]
fn the_pms_of_two_own_computers_ask_and_answer_through_the_private_place() {
    let (fixture, laptop) = connected();
    let refused = act_on(&fixture, "desk", &ask("phone", "?")).unwrap_err();
    assert!(refused.contains(&laptop), "{refused}");
    let id = act_on(&fixture, "desk", &ask(&laptop, "Is the port 8080?")).unwrap();
    assert!(!read_on(&fixture, "desk").questions[0].waits_for_this_side);
    assert_eq!(wakes(&fixture, "desk"), 0);
    fixture.sync("desk");
    fixture.sync("laptop");

    let there = read_on(&fixture, "laptop");
    let [question] = there.questions.as_slice() else {
        panic!("{there:?}");
    };
    assert_eq!(
        (question.issue, &*question.text),
        (Some(7), "Is the port 8080?")
    );
    assert!(question.own_computers && question.waits_for_this_side);
    assert_eq!((question.to_this_person, question.held), (Some(true), None));
    assert_eq!(wakes(&fixture, "laptop"), 1);
    let refused = act_on(&fixture, "laptop", &close(&id, QuestionEnding::Resolved)).unwrap_err();
    assert!(refused.contains("side that asked"), "{refused}");
    act_on(&fixture, "laptop", &answer(&id, "8081")).unwrap();
    assert_eq!(wakes(&fixture, "laptop"), 0);
    // Exchanging again repeats nothing.
    fixture.sync("laptop");
    fixture.sync("laptop");
    fixture.sync("desk");
    fixture.sync("desk");
    let here = read_on(&fixture, "desk");
    let [question] = here.questions.as_slice() else {
        panic!("{here:?}");
    };
    assert_eq!(question.replies.len(), 1);
    assert_eq!(question.replies[0].text, "8081");
    assert!(question.waits_for_this_side);
    assert_eq!(wakes(&fixture, "desk"), 1);

    act_on(&fixture, "desk", &close(&id, QuestionEnding::Resolved)).unwrap();
    fixture.sync("desk");
    fixture.sync("laptop");
    for machine in ["desk", "laptop"] {
        assert!(read_on(&fixture, machine).questions.is_empty());
        assert_eq!(wakes(&fixture, machine), 0);
        let acts = fixture.on(machine, |project| {
            let mut entries = record(project).unwrap();
            entries.sort_by_key(|entry| entry.at);
            entries
                .into_iter()
                .map(|entry| (entry.act, entry.by.is_none()))
                .collect::<Vec<_>>()
        });
        let desk = machine == "desk";
        assert_eq!(
            acts,
            [
                (Act::Asked, desk),
                (Act::Answered, !desk),
                (Act::Closed, desk)
            ]
        );
    }
    assert!(act_on(&fixture, "laptop", &answer(&id, "late"))
        .unwrap_err()
        .contains("closed"));
    // The rest of what the computers share is untouched.
    let shared = fixture.on("desk", |project| view(project).unwrap());
    assert_eq!(shared.machines[0].tasks.len(), 1);
}

/// FR-036, AC-019.
#[test]
fn six_posts_three_open_questions_and_a_stop_hold_between_own_computers_too() {
    let (fixture, laptop) = connected();
    let first = act_on(&fixture, "desk", &ask(&laptop, "one?")).unwrap();
    for _ in 0..PERSON_QUESTION_REPLIES {
        act_on(&fixture, "desk", &answer(&first, "and?")).unwrap();
    }
    let refused = act_on(&fixture, "desk", &answer(&first, "and?")).unwrap_err();
    assert!(refused.contains("tell the person"), "{refused}");
    act_on(&fixture, "desk", &ask(&laptop, "two?")).unwrap();
    act_on(&fixture, "desk", &ask(&laptop, "three?")).unwrap();
    let refused = act_on(&fixture, "desk", &ask(&laptop, "four?")).unwrap_err();
    assert!(refused.contains("still open"), "{refused}");
    act_on(&fixture, "desk", &close(&first, QuestionEnding::Withdrawn)).unwrap();
    fixture.sync("desk");

    act_on(&fixture, "desk", &ask(&laptop, "four?")).unwrap();
    let stop = |stopped| {
        fixture.on("desk", |project| {
            questions::set_stopped(project, stopped).unwrap();
        });
    };
    stop(true);
    fixture.sync("desk");
    fixture.sync("laptop");
    let texts = || -> Vec<String> {
        let questions = read_on(&fixture, "laptop").questions;
        questions
            .into_iter()
            .map(|question| question.text)
            .collect()
    };
    assert_eq!(texts(), ["two?", "three?"], "what was not sent yet stays");
    let refused = act_on(&fixture, "desk", &ask(&laptop, "five?")).unwrap_err();
    assert!(refused.contains("stopped"), "{refused}");
    assert_eq!(wakes(&fixture, "desk"), 0);
    stop(false);
    fixture.sync("desk");
    fixture.sync("laptop");
    assert_eq!(texts(), ["two?", "three?", "four?"]);
}

/// FR-037: what is over is dropped after two weeks, by each side for itself.
#[test]
fn an_ended_question_stops_travelling_after_two_weeks() {
    let (fixture, laptop) = connected();
    let done = act_on(&fixture, "desk", &ask(&laptop, "done?")).unwrap();
    act_on(&fixture, "desk", &ask(&laptop, "open?")).unwrap();
    for machine in ["desk", "laptop"] {
        fixture.sync(machine);
    }
    act_on(&fixture, "laptop", &answer(&done, "yes")).unwrap();
    for machine in ["laptop", "desk"] {
        fixture.sync(machine);
    }
    act_on(&fixture, "desk", &close(&done, QuestionEnding::Resolved)).unwrap();
    fixture.on("desk", |project| {
        let (mut state, me) = known(project).unwrap().unwrap();
        let mut said_at = |days: i64| {
            let mut document = state.published.clone().unwrap();
            document.at = UtcTimestamp::now() + time::Duration::days(days);
            tell(&mut state, &me, false, &mut document);
            let texts: Vec<&str> = document.lines.iter().map(|line| &*line.text).collect();
            (texts.join(" "), document.schema_version)
        };
        assert_eq!(said_at(KEPT_DAYS - 1), ("done? open? Used".into(), 3));
        assert_eq!(said_at(KEPT_DAYS + 1), ("open?".into(), 3));
    });
}

#[test]
fn without_a_private_place_nothing_is_read_and_the_reason_is_given() {
    let home = tempfile::tempdir().unwrap();
    let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
    let project = tempfile::tempdir().unwrap();
    let view = questions::read(project.path(), || None).unwrap();
    assert!(view.own_computers.is_empty() && view.questions.is_empty());
    let refused = questions::act(
        project.path(),
        Default::default(),
        &ask("laptop", "?"),
        None,
    );
    assert!(refused.unwrap_err().contains("not connected"));
}

/// FR-037: a question nobody answered leaves nothing behind, so an older gwt
/// reads this computer again.
#[test]
fn a_question_taken_back_unanswered_stops_travelling_at_once() {
    let (fixture, laptop) = connected();
    let id = act_on(&fixture, "desk", &ask(&laptop, "Which port?")).unwrap();
    let said = || {
        fixture.sync("desk");
        fixture.sync("laptop");
        fixture.on("desk", |project| {
            let (state, _) = known(project).unwrap().unwrap();
            let document = state.published.unwrap();
            (document.lines.len(), document.schema_version)
        })
    };
    assert_eq!(said(), (1, 3));
    assert_eq!(wakes(&fixture, "laptop"), 1);
    act_on(&fixture, "desk", &close(&id, QuestionEnding::Withdrawn)).unwrap();
    assert_eq!(said(), (0, 2));
    assert!(read_on(&fixture, "laptop").questions.is_empty());
    let kept = fixture.on("desk", |project| record(project).unwrap().len());
    assert_eq!(kept, 2, "the record here still says what was asked");
}

/// FR-039, AC-022: nothing goes out that would stop the sharing with a
/// computer whose gwt cannot read it, and the person sees which one that is.
#[test]
fn an_older_gwt_is_named_before_anything_is_said() {
    let (fixture, laptop) = connected();
    let older = |machine: &str| -> Vec<bool> {
        fixture.on(machine, |project| {
            let request = super::super::own_machines::Request::Status;
            let shown = super::super::own_machines::answer(project, &request);
            shown.computers.iter().map(|it| it.older_gwt).collect()
        })
    };
    assert_eq!(older("desk"), [false]);
    // As the versions before lines wrote it.
    fixture.on("desk", |project| {
        let (state, _) = known(project).unwrap().unwrap();
        let copy = format!("refs/copies/machines/{}", state.others[0].machine);
        let git = |args: &[&str]| {
            let repository = root().join("mailbox.git");
            let output = gwt_core::test_support::fixture_git_command(&repository)
                .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            String::from_utf8(output.stdout).unwrap().trim().to_string()
        };
        let tree = format!("{copy}^{{tree}}");
        let commit = git(&["commit-tree", &tree, "-m", "gwt shared state"]);
        git(&["update-ref", &copy, &commit]);
    });
    assert_eq!(older("desk"), [true]);
    let refused = act_on(&fixture, "desk", &ask(&laptop, "Which port?")).unwrap_err();
    assert!(
        refused.contains(&laptop) && refused.contains("update gwt there"),
        "{refused}"
    );
    // Once it is updated.
    fixture.sync("desk");
    assert_eq!(older("desk"), [false]);
    act_on(&fixture, "desk", &ask(&laptop, "Which port?")).unwrap();
}
