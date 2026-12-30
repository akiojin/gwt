use gwt_core::{
    coordination::{self, AuthorKind, BoardEntry, BoardEntryDraft, BoardEntryKind, PersonQuestion},
    test_support::ScopedGwtHome,
};

use super::*;
use crate::{
    board_discussions,
    request_task_sharing::questions::{self, Held, QuestionAction, Writer},
};

/// Sota's computer, with Sota's own home.
struct Sota {
    _home_dir: tempfile::TempDir,
    _home: ScopedGwtHome,
    project: tempfile::TempDir,
}

impl Sota {
    fn new() -> Self {
        let home_dir = tempfile::tempdir().unwrap();
        let home = ScopedGwtHome::set(home_dir.path());
        let project = tempfile::tempdir().unwrap();
        board_discussions::turn_on_for_test(project.path());
        Self {
            _home_dir: home_dir,
            _home: home,
            project,
        }
    }

    fn root(&self) -> &Path {
        self.project.path()
    }

    /// Mio's PM asks, or says more in the thread of `about`.
    fn hears_from_mio(&self, text: &str, about: Option<&BoardEntry>) -> BoardEntry {
        let kind = if about.is_some() {
            BoardEntryKind::Decision
        } else {
            BoardEntryKind::Question
        };
        let mut draft = BoardEntryDraft::new(AuthorKind::Agent, "Claude", kind, text);
        draft.related_owners = vec!["7".into()];
        draft.parent_id = about.map(|entry| entry.id.clone());
        let mut entry = draft.finalize().unwrap();
        entry.person_question = Some(PersonQuestion {
            question_id: about.map_or(&entry.id, |entry| &entry.id).clone(),
            to: about.is_none().then(|| "sota".into()),
        });
        board_discussions::receive_for_test(self.root(), &entry, "Mio");
        entry
    }

    fn round(&self) {
        questions::ask_about_new_people(self.root(), || Some("sota".into()));
    }

    fn cards(&self) -> Vec<DecisionItem> {
        queue::list(self.root(), None, true).unwrap()
    }

    fn presses(&self, answer: &str) {
        let open = queue::list(self.root(), None, false).unwrap();
        let [card] = open.as_slice() else {
            panic!("{open:?}");
        };
        queue::answer(self.root(), &card.id, answer, AnsweredBy::User).unwrap();
    }

    fn pm_reads(&self) -> questions::QuestionsView {
        questions::read(self.root(), || None).unwrap().for_the_pm()
    }

    fn answers(&self, question: &BoardEntry) -> Result<(), String> {
        let writer = Writer {
            name: "Claude".into(),
            ..Writer::default()
        };
        let action = QuestionAction::Answer {
            question: question.id.clone(),
            text: "8080".into(),
        };
        questions::act(self.root(), writer, &action, Some("sota")).map(|_| ())
    }
}

#[test]
fn nothing_of_a_new_person_reaches_the_pm_before_one_press() {
    let sota = Sota::new();
    let question = sota.hears_from_mio("Which port does the relay use?", None);
    // Even before the round has asked anybody.
    assert!(questions::waiting_for_the_pm(sota.root()).is_empty());
    assert!(questions::is_held(sota.root(), &question));

    sota.round();
    sota.round();
    let cards = sota.cards();
    let [card] = cards.as_slice() else {
        panic!("one card for one person: {cards:?}");
    };
    assert_eq!(card.options, [TALK, NOT_NOW]);
    assert_eq!(card.issue, Some(7));
    assert!(card.question.contains("Mio's PM asks yours"), "{card:?}");
    assert!(card.materials.contains("Which port does the relay use?"));
    assert_eq!(talk(sota.root(), "mio"), Talk::Asked);

    let seen = &sota.pm_reads().questions[0];
    assert_eq!(seen.held, Some(Held::NotAgreed));
    assert_eq!(seen.text, "");
    assert!(!seen.waits_for_this_side);
    let mut listed = card.clone();
    hide_the_questions(&mut listed);
    assert!(!listed.materials.contains("port"));
    let mut entries = coordination::load_snapshot(sota.root())
        .unwrap()
        .board
        .entries;
    let hidden = questions::hide_held(sota.root(), &mut entries);
    assert_eq!(hidden.len(), 1);
    assert!(entries.iter().all(|entry| !entry.body.contains("port")));
    let refused = sota.answers(&question).unwrap_err();
    assert!(refused.contains("has not agreed"), "{refused}");

    sota.presses(TALK);
    assert_eq!(talk(sota.root(), "MIO"), Talk::Agreed);
    assert!(!questions::is_held(sota.root(), &question));
    let waiting = questions::waiting_for_the_pm(sota.root());
    assert_eq!(waiting, [format!("question:{0}:{0}", question.id)]);
    let seen = &sota.pm_reads().questions[0];
    assert_eq!(
        (seen.held, &*seen.text),
        (None, "Which port does the relay use?")
    );
    sota.answers(&question).unwrap();
    assert!(questions::waiting_for_the_pm(sota.root()).is_empty());

    // The next word wakes the PM again, and no second question asks anything.
    let more = sota.hears_from_mio("And on Windows?", Some(&question));
    let waiting = questions::waiting_for_the_pm(sota.root());
    assert_eq!(waiting, [format!("question:{}:{}", question.id, more.id)]);
    sota.hears_from_mio("Where is the log?", None);
    sota.round();
    assert_eq!(sota.cards().len(), 1);
    assert_eq!(questions::waiting_for_the_pm(sota.root()).len(), 2);
}

#[test]
fn not_now_stands_until_something_new_is_asked() {
    let sota = Sota::new();
    let question = sota.hears_from_mio("Which port?", None);
    sota.round();
    sota.presses(NOT_NOW);
    sota.round();
    assert_eq!(
        sota.cards().len(),
        1,
        "the same question asks no second time"
    );
    assert_eq!(talk(sota.root(), "mio"), Talk::NotAgreed);
    assert!(sota.answers(&question).is_err());
    assert!(questions::waiting_for_the_pm(sota.root()).is_empty());

    sota.hears_from_mio("Is the port still open?", None);
    sota.round();
    let open = queue::list(sota.root(), None, false).unwrap();
    assert_eq!(open.len(), 1);
    assert!(open[0].materials.contains("still open"));
    assert!(!open[0].materials.contains("Which port"));
}

/// Only the person's own press counts: not an answer the PM or a call gave.
#[test]
fn nobody_else_can_agree() {
    let sota = Sota::new();
    sota.hears_from_mio("Which port?", None);
    for by in [AnsweredBy::Pm, AnsweredBy::Cli] {
        sota.round();
        let open = queue::list(sota.root(), None, false).unwrap();
        if let Some(card) = open.first() {
            queue::answer(sota.root(), &card.id, TALK, by).unwrap();
        }
        assert_eq!(talk(sota.root(), "mio"), Talk::NotAgreed);
    }
    // A card that an agent wrote with the same target is no agreement either.
    let forged = OperationScope {
        operation: "pm.other".into(),
        params_sha256: "0".into(),
    };
    let item = queue::register_start_question(
        sota.root(),
        &StartQuestion {
            scope: &forged,
            issue: None,
            target: &target("mio"),
            question: "?",
            materials: "-",
            options: &[TALK, NOT_NOW],
            reason: "-",
        },
    )
    .unwrap();
    queue::answer(sota.root(), &item.id, TALK, AnsweredBy::User).unwrap();
    assert_eq!(talk(sota.root(), "mio"), Talk::NotAgreed);
}

#[test]
fn one_person_can_be_stopped_and_let_in_again_on_the_screen() {
    let sota = Sota::new();
    let question = sota.hears_from_mio("Which port?", None);
    sota.round();
    questions::set_person(sota.root(), "Mio", true).unwrap();
    assert!(
        queue::list(sota.root(), None, false).unwrap().is_empty(),
        "the card is answered with it"
    );
    assert_eq!(questions::waiting_for_the_pm(sota.root()).len(), 1);

    questions::set_person(sota.root(), "mio", false).unwrap();
    assert_eq!(talk(sota.root(), "Mio"), Talk::Stopped);
    assert!(questions::waiting_for_the_pm(sota.root()).is_empty());
    assert_eq!(sota.pm_reads().questions[0].held, Some(Held::Stopped));
    assert!(sota.answers(&question).unwrap_err().contains("stopped"));
    sota.round();
    assert_eq!(sota.cards().len(), 1, "a stopped person raises no card");
    let shown = questions::people(sota.root(), &sota.pm_reads().questions);
    assert_eq!(
        shown.len(),
        1,
        "one row however the account is written: {shown:?}"
    );
    assert_eq!(shown[0].talk, Talk::Stopped);

    questions::set_person(sota.root(), "mio", true).unwrap();
    sota.answers(&question).unwrap();
    assert!(questions::set_person(sota.root(), "not an account", true).is_err());
}

#[test]
fn what_cannot_be_read_lets_nobody_talk() {
    let sota = Sota::new();
    questions::set_person(sota.root(), "mio", true).unwrap();
    assert_eq!(talk(sota.root(), "mio"), Talk::Agreed);
    std::fs::write(path(sota.root()), b"{").unwrap();
    assert_eq!(talk(sota.root(), "mio"), Talk::NotAgreed);
    std::fs::write(path(sota.root()), br#"{"schema_version": 2}"#).unwrap();
    assert_eq!(talk(sota.root(), "mio"), Talk::NotAgreed);
    assert!(questions::set_person(sota.root(), "mio", true).is_err());
}
