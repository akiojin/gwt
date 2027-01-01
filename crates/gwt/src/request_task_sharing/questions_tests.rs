use std::collections::HashMap;

use super::*;

/// One machine's Board and the accounts behind the posts that came to it.
struct Machine {
    dir: tempfile::TempDir,
    me: &'static str,
    accounts: HashMap<String, String>,
    talk: Talk,
}

impl Machine {
    fn of(me: &'static str) -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            me,
            accounts: HashMap::new(),
            talk: Talk::Agreed,
        }
    }

    fn act(&self, action: &QuestionAction) -> Result<BoardEntry, String> {
        let entry = write(
            self.dir.path(),
            Writer {
                name: "Claude".into(),
                ..Writer::default()
            },
            action,
            &|id| self.accounts.get(id).cloned(),
            Some(self.me),
            &|_| self.talk,
        )?;
        coordination::post_entry(self.dir.path(), entry.clone()).unwrap();
        Ok(entry)
    }

    fn receive(&mut self, entry: &BoardEntry, account: &str) {
        self.accounts.insert(entry.id.clone(), account.into());
        coordination::import_remote_entries(self.dir.path(), vec![entry.clone()]).unwrap();
    }

    fn open(&self) -> Vec<QuestionView> {
        open_questions(
            self.dir.path(),
            &|id| self.accounts.get(id).cloned(),
            || Some(self.me.into()),
            &|_| self.talk,
        )
        .unwrap()
    }
}

fn ask(to: &str) -> QuestionAction {
    QuestionAction::Ask {
        to: to.into(),
        text: "Which port does the relay use?".into(),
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
        text: "Taken into the design".into(),
    }
}

#[test]
fn a_question_goes_to_one_person_and_comes_back_answered() {
    let (mut mio, mut sota, mut rei) =
        (Machine::of("mio"), Machine::of("sota"), Machine::of("rei"));
    let question = mio.act(&ask("@Sota")).unwrap();
    sota.receive(&question, "mio");
    rei.receive(&question, "mio");

    assert!(rei.open().is_empty(), "it is not Rei's to handle");
    let there = &sota.open()[0];
    assert_eq!((there.issue, there.from.as_deref()), (Some(7), Some("mio")));
    assert_eq!(there.to_this_person, Some(true));
    assert!(there.waits_for_this_side);
    assert!(!mio.open()[0].waits_for_this_side);

    let said = sota.act(&answer(&question.id, "8080")).unwrap();
    assert!(!sota.open()[0].waits_for_this_side);
    mio.receive(&said, "sota");
    let here = &mio.open()[0];
    assert!(here.waits_for_this_side);
    assert_eq!(here.replies[0].text, "8080");
    assert_eq!(here.replies[0].from.as_deref(), Some("sota"));

    // Only the side that asked knows whether the answer was enough.
    let refused = sota.act(&close(&question.id, QuestionEnding::Resolved));
    assert!(refused.unwrap_err().contains("side that asked"));
    let end = mio
        .act(&close(&question.id, QuestionEnding::Resolved))
        .unwrap();
    sota.receive(&end, "mio");
    assert!(mio.open().is_empty() && sota.open().is_empty());
    assert!(sota
        .act(&answer(&question.id, "late"))
        .unwrap_err()
        .contains("closed"));
}

#[test]
fn agents_stop_after_six_posts_until_a_person_writes() {
    let (mio, mut sota) = (Machine::of("mio"), Machine::of("sota"));
    let question = mio.act(&ask("sota")).unwrap();
    sota.receive(&question, "mio");
    for _ in 0..PERSON_QUESTION_REPLIES {
        sota.act(&answer(&question.id, "and then?")).unwrap();
    }
    assert_eq!(sota.open()[0].agent_replies_left, 0);
    let refused = sota.act(&answer(&question.id, "once more")).unwrap_err();
    assert!(refused.contains("without a person"), "{refused}");

    let mut comment = BoardEntry::new(
        AuthorKind::User,
        "mio",
        BoardEntryKind::Decision,
        "Go on, please.",
        None,
        Some(question.id.clone()),
        vec![],
        vec![],
    );
    comment.id = "github-discussion-comment:1".into();
    sota.receive(&comment, "mio");
    let shown = &sota.open()[0];
    assert_eq!(shown.agent_replies_left, PERSON_QUESTION_REPLIES);
    assert!(shown.replies.last().unwrap().by_person);
    sota.act(&answer(&question.id, "8080")).unwrap();
}

#[test]
fn what_cannot_be_asked_or_closed_is_refused_with_its_reason() {
    let (mio, mut rei) = (Machine::of("mio"), Machine::of("rei"));
    assert!(mio.act(&ask("so ta")).unwrap_err().contains("account"));
    assert!(mio.act(&ask("Mio")).unwrap_err().contains("this person"));
    let question = mio.act(&ask("sota")).unwrap();
    rei.receive(&question, "mio");
    assert!(rei
        .act(&answer(&question.id, "8080"))
        .unwrap_err()
        .contains("sota"));
    let refused = mio.act(&close(&question.id, QuestionEnding::Resolved));
    assert!(refused.unwrap_err().contains("nobody answered"));
    // The Board's own way of closing would leave it open for Sota.
    let mut draft = BoardEntryDraft::new(AuthorKind::Agent, "x", BoardEntryKind::Status, "x");
    let act = BoardDiscussionAct::CloseQuestion {
        question_id: question.id.clone(),
        ending: QuestionEnding::Withdrawn,
        evidence: vec![],
    };
    let refused = crate::board_discussion_view::attach(mio.dir.path(), &mut draft, act);
    assert!(refused.unwrap_err().contains("pm.team_question.change"));
    mio.act(&close(&question.id, QuestionEnding::Withdrawn))
        .unwrap();
    assert!(mio.open().is_empty());
}

/// FR-040: the six posts of a question do not bound how many there are.
#[test]
fn a_person_is_not_flooded_with_questions() {
    let mio = Machine::of("mio");
    let mut asked = Vec::new();
    for _ in 0..OPEN_FOR_A_PERSON {
        asked.push(mio.act(&ask("sota")).unwrap().id);
    }
    let refused = mio.act(&ask("SOTA")).unwrap_err();
    assert!(refused.contains("still open"), "{refused}");
    // Somebody else has their own count.
    mio.act(&ask("rei")).unwrap();
    for turn in OPEN_FOR_A_PERSON + 1..ASKED_IN_A_DAY {
        let done = asked.remove(0);
        mio.act(&close(&done, QuestionEnding::Withdrawn)).unwrap();
        asked.push(
            mio.act(&ask("sota"))
                .unwrap_or_else(|error| panic!("{turn}: {error}"))
                .id,
        );
    }
    let refused = mio.act(&ask("ken")).unwrap_err();
    assert!(refused.contains("24 hours"), "{refused}");
}

/// FR-037, FR-039: what this side asked needs no word of the person; a stop
/// holds both ways.
#[test]
fn only_what_others_ask_waits_for_the_person() {
    let (mut mio, mut sota) = (Machine::of("mio"), Machine::of("sota"));
    mio.talk = Talk::NotAgreed;
    let question = mio.act(&ask("sota")).unwrap();
    sota.receive(&question, "mio");
    let said = sota.act(&answer(&question.id, "8080")).unwrap();
    mio.receive(&said, "sota");
    assert_eq!(mio.open()[0].held, None);
    mio.act(&answer(&question.id, "On Windows too?")).unwrap();

    mio.talk = Talk::Stopped;
    assert_eq!(mio.open()[0].held, Some(Held::Stopped));
    assert!(mio.act(&ask("sota")).unwrap_err().contains("stopped"));
    let more = mio.act(&answer(&question.id, "And?")).unwrap_err();
    assert!(more.contains("sota"), "{more}");
}

/// FR-018: an answer counts only from the two sides, whoever writes one.
#[test]
fn a_third_pm_does_not_answer_a_question_between_two() {
    let (mut mio, mut sota, mut rei) =
        (Machine::of("mio"), Machine::of("sota"), Machine::of("rei"));
    let question = mio.act(&ask("Sota")).unwrap();
    sota.receive(&question, "mio");
    // Rei's gwt would refuse this; one that does not is still not heard.
    rei.receive(&question, "mio");
    rei.me = "sota";
    let forged = rei.act(&answer(&question.id, "Use port 1")).unwrap();
    mio.receive(&forged, "rei");
    assert!(mio.open()[0].replies.is_empty());
    assert!(!mio.open()[0].waits_for_this_side);
    let said = sota.act(&answer(&question.id, "8080")).unwrap();
    mio.receive(&said, "SOTA");
    assert_eq!(mio.open()[0].replies.len(), 1);
}

/// request-task: what goes from computer to computer is never on GitHub, not
/// even when it cannot arrive.
#[test]
fn a_question_goes_directly_once_the_two_people_agreed() {
    use crate::direct_talk::{exchange::Post, seal::ComputerKey, store::Other};
    use gwt_core::{coordination::Introduction, test_support::ScopedGwtHome};

    let home = tempfile::tempdir().unwrap();
    let _home = ScopedGwtHome::set(home.path());
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    board_discussions::turn_on_for_test(root);
    board_discussions::seen_by_for_test(root, "PUBLIC");
    set_person(root, "mio", true).unwrap();
    let act = |action| act(root, Writer::default(), &action, Some("sota"));
    let on_github = || {
        let waiting = board_discussions::sharing(root).unwrap().waiting;
        waiting.len() + asking::unsent(root).unwrap().len()
    };

    // Before that, a public repository shows it to the person first.
    assert!(matches!(act(ask("mio")), Ok(Said::Shown(_))));
    assert_eq!(on_github(), 1);

    let now = UtcTimestamp::now();
    agreement::set_wanted(root, "mio", true, now).unwrap();
    let mio = Other {
        account: "mio".into(),
        computer: ComputerKey::generate().unwrap().0.id(),
    };
    let introduction = Introduction {
        version: Introduction::VERSION,
        repository: "R_7".into(),
        account: "mio".into(),
        computer: mio.computer.into(),
        name: String::new(),
        gone: false,
    };
    agreement::introduced(root, "R_7", "mio", &introduction, "DC_1", now).unwrap();
    let Ok(Said::Sent(question)) = act(ask("mio")) else {
        panic!("it needs no press");
    };
    assert_eq!(on_github(), 1);
    let waiting = direct_talk::next(root, &mio).unwrap().unwrap();
    assert_eq!(waiting.id.to_string(), question);
    let turns = || waiting_for_the_pm(root).len();
    assert_eq!(turns(), 0);
    direct_talk::arrived(root, &mio, waiting.id).unwrap();

    let theirs = Post {
        id: uuid::Uuid::new_v4(),
        question: waiting.id,
        issue: None,
        text: "8080, or 9090?".into(),
        ending: None,
    };
    direct_talk::hear(root, "sota", &mio, &theirs, now).unwrap();
    let shown = &read(root, || Some("sota".into())).unwrap().questions[0];
    assert_eq!(
        (shown.direct, shown.waits_for_this_side),
        (Some(Way::Arrived), true)
    );
    assert_eq!(shown.replies[0].direct, Some(Way::Received));
    assert_eq!(shown.replies[0].from.as_deref(), Some("mio"));
    assert_eq!(waiting_for_the_pm(root).len(), 1);

    assert!(matches!(act(answer(&question, "8080")), Ok(Said::Sent(_))));
    let shown = &read(root, || Some("sota".into())).unwrap().questions[0];
    assert_eq!(shown.replies[1].direct, Some(Way::Waiting));

    // The PM hears that nobody there answers what was not taken.
    let Ok(Said::Sent(another)) = act(ask("mio")) else {
        panic!("it needs no press");
    };
    assert_eq!(turns(), 0);
    let another = uuid::Uuid::parse_str(&another).unwrap();
    direct_talk::refused(root, &mio, another).unwrap();
    assert_eq!(turns(), 1);

    // It ends where it began, also when nobody can be reached there.
    agreement::take_back(root, "mio", &mio.computer).unwrap();
    let refused = act(answer(&question, "9090")).unwrap_err();
    assert!(refused.contains("cannot be reached directly"), "{refused}");
    let shown = &read(root, || Some("sota".into())).unwrap().questions[0];
    assert_eq!(shown.replies[1].direct, Some(Way::Dropped));
    assert_eq!(on_github(), 1);
}
