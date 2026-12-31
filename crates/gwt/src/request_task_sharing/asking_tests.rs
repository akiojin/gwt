use gwt_core::{coordination::QuestionEnding, test_support::ScopedGwtHome};

use super::*;
use crate::{
    board_discussions,
    request_task_sharing::questions::{act, QuestionAction, Said, Writer},
};

/// Mio's computer, with Mio's own home.
struct Mio {
    _home_dir: tempfile::TempDir,
    _home: ScopedGwtHome,
    project: tempfile::TempDir,
}

impl Mio {
    fn new(visibility: &str) -> Self {
        let home_dir = tempfile::tempdir().unwrap();
        let home = ScopedGwtHome::set(home_dir.path());
        let project = tempfile::tempdir().unwrap();
        board_discussions::turn_on_for_test(project.path());
        board_discussions::seen_by_for_test(project.path(), visibility);
        Self {
            _home_dir: home_dir,
            _home: home,
            project,
        }
    }

    fn root(&self) -> &Path {
        self.project.path()
    }

    fn pm(&self, action: &QuestionAction) -> Result<Said, String> {
        let writer = Writer {
            name: "Claude".into(),
            ..Writer::default()
        };
        act(self.root(), writer, action, Some("mio"))
    }

    fn asks(&self, text: &str) -> Result<Said, String> {
        self.pm(&QuestionAction::Ask {
            to: "sota".into(),
            text: text.into(),
            issue: Some(7),
        })
    }

    fn cards(&self) -> Vec<DecisionItem> {
        queue::list(self.root(), None, false).unwrap()
    }

    fn presses(&self, answer: &str, by: AnsweredBy) {
        let cards = self.cards();
        let [card] = cards.as_slice() else {
            panic!("{cards:?}");
        };
        queue::answer(self.root(), &card.id, answer, by).unwrap();
        send_agreed(self.root()).unwrap();
    }

    /// What is on the Board, and so on its way.
    fn sent(&self) -> Vec<String> {
        let board = coordination::load_snapshot(self.root()).unwrap().board;
        board.entries.into_iter().map(|entry| entry.body).collect()
    }
}

/// FR-043, FR-044: nothing of the first question exists before the press, and
/// after it the two PMs go on by themselves in a private repository.
#[test]
fn the_first_question_goes_when_the_person_presses_ask() {
    let mio = Mio::new("PRIVATE");
    let Said::Shown(id) = mio.asks("Which port?").unwrap() else {
        panic!("it must be shown first");
    };
    assert!(mio.sent().is_empty());
    let card = &mio.cards()[0];
    assert_eq!(card.question, "Ask sota's PM this?");
    assert_eq!(
        (card.materials.as_str(), card.issue),
        ("Which port?", Some(7))
    );
    assert_eq!(card.options, ["Ask", DO_NOT_SEND]);
    assert!(card.reason.as_ref().unwrap().contains("two PMs talk"));
    let view = questions::read(mio.root(), || None).unwrap();
    assert_eq!(view.unsent.len(), 1);
    assert_eq!((&view.unsent[0].question, view.questions.len()), (&id, 0));
    // The PM repeats itself, and a tick comes before the press.
    assert!(mio
        .asks("Which port?")
        .unwrap_err()
        .contains("already waits"));
    send_agreed(mio.root()).unwrap();
    assert!(mio.sent().is_empty());

    mio.presses("Ask", AnsweredBy::User);
    send_agreed(mio.root()).unwrap();
    assert_eq!(mio.sent(), ["Which port?"], "once");
    assert_eq!(people::talk(mio.root(), "Sota"), Talk::Agreed);
    assert!(unsent(mio.root()).unwrap().is_empty());
    assert!(matches!(mio.asks("And on Windows?"), Ok(Said::Sent(_))));
    assert!(mio.cards().is_empty());
}

#[test]
fn nothing_goes_without_the_persons_own_yes() {
    let mio = Mio::new("PRIVATE");
    for (answer, by) in [
        (DO_NOT_SEND, AnsweredBy::User),
        ("Ask them something else", AnsweredBy::User),
        ("Ask", AnsweredBy::Pm),
        ("Ask", AnsweredBy::Cli),
    ] {
        mio.asks("Which port?").unwrap();
        mio.presses(answer, by);
        assert!(mio.sent().is_empty(), "{answer} by {by:?}");
        assert!(unsent(mio.root()).unwrap().is_empty(), "it is over");
        assert_eq!(people::talk(mio.root(), "sota"), Talk::NotAgreed);
    }
}

/// FR-045: in a public repository, and in one that did not say who reads it,
/// every post is shown, whoever it goes to.
#[test]
fn a_public_repository_shows_every_post_first() {
    let mio = Mio::new("PUBLIC");
    people::set(mio.root(), "sota", true).unwrap();
    let Ok(Said::Shown(id)) = mio.asks("Which port?") else {
        panic!("public");
    };
    let reason = mio.cards()[0].reason.clone().unwrap();
    assert!(reason.contains("everybody can read it"), "{reason}");
    assert!(!reason.contains("also agree"), "{reason}");
    mio.presses("Ask", AnsweredBy::User);
    assert_eq!(mio.sent().len(), 1);
    let close = QuestionAction::Close {
        question: id.clone(),
        ending: QuestionEnding::Withdrawn,
        text: "Found it".into(),
    };
    let more = QuestionAction::Answer {
        question: id,
        text: "On Windows too?".into(),
    };
    assert!(matches!(mio.pm(&more), Ok(Said::Shown(_))));
    // One post of a thread waits at a time, so they go in order.
    assert!(mio.pm(&close).unwrap_err().contains("already waits"));
    mio.presses("Send", AnsweredBy::User);
    assert!(matches!(mio.pm(&close), Ok(Said::Shown(_))));
    mio.presses("Send", AnsweredBy::User);
    assert_eq!(mio.sent().len(), 3);
    assert!(questions::read(mio.root(), || None)
        .unwrap()
        .questions
        .is_empty());

    assert!(needs_a_press(false, Talk::Agreed, None));
    assert!(!needs_a_press(false, Talk::NotAgreed, Some("INTERNAL")));
}

#[test]
fn a_stop_and_the_limits_hold_for_what_waits_too() {
    let mio = Mio::new("PRIVATE");
    for text in ["one", "two", "three"] {
        mio.asks(text).unwrap();
    }
    assert!(mio.asks("four").unwrap_err().contains("still open"));
    questions::set_stopped(mio.root(), true).unwrap();
    for card in mio.cards() {
        queue::answer(mio.root(), &card.id, "Ask", AnsweredBy::User).unwrap();
    }
    send_agreed(mio.root()).unwrap();
    assert!(mio.sent().is_empty(), "the stop holds it");
    questions::set_stopped(mio.root(), false).unwrap();
    // The person stops this one after they said yes.
    people::set(mio.root(), "sota", false).unwrap();
    send_agreed(mio.root()).unwrap();
    assert!(mio.sent().is_empty());
    assert!(unsent(mio.root()).unwrap().is_empty());
    let told =
        std::fs::read_to_string(project_store(mio.root()).join("project-state/team-record.jsonl"));
    let told = told.unwrap().matches("not_sent").count();
    assert_eq!(told, 3, "the person finds out");
}

/// gwt ended after it kept the post and before its card was there.
#[test]
fn a_post_without_its_card_is_dropped_and_can_be_written_again() {
    let mio = Mio::new("PRIVATE");
    mio.asks("Which port?").unwrap();
    let kept = std::fs::read(path(mio.root())).unwrap();
    mio.presses(DO_NOT_SEND, AnsweredBy::User);
    let mut kept: Vec<Waiting> = serde_json::from_slice(&kept).unwrap();
    kept[0].entry.id = uuid::Uuid::new_v4().to_string();
    save(mio.root(), &kept).unwrap();
    send_agreed(mio.root()).unwrap();
    assert!(unsent(mio.root()).unwrap().is_empty());
    assert!(mio.sent().is_empty());
    assert!(matches!(mio.asks("Which port?"), Ok(Said::Shown(_))));
}

#[test]
fn what_waits_goes_only_while_the_board_is_shared() {
    let mio = Mio::new("PRIVATE");
    mio.asks("Which port?").unwrap();
    let config = gwt_config::Settings::global_config_path().unwrap();
    let on = std::fs::read(&config).unwrap();
    std::fs::write(&config, "[board.discussions]\nenabled = false\n").unwrap();
    mio.presses("Ask", AnsweredBy::User);
    assert!(mio.sent().is_empty());
    std::fs::write(&config, on).unwrap();
    send_agreed(mio.root()).unwrap();
    assert_eq!(mio.sent(), ["Which port?"]);
}
