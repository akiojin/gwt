use gwt_core::{coordination::BoardDiscussionAct, test_support::ScopedGwtHome};

use super::*;
use crate::direct_talk::{seal::ComputerKey, store::Other};

/// Sota's computer. Sota agreed that Mio's PM may talk with theirs.
struct Sota {
    _home_dir: tempfile::TempDir,
    _home: ScopedGwtHome,
    project: tempfile::TempDir,
}

fn key() -> ComputerId {
    ComputerKey::generate().unwrap().0.id()
}

impl Sota {
    fn new() -> Self {
        let home_dir = tempfile::tempdir().unwrap();
        let sota = Self {
            _home: ScopedGwtHome::set(home_dir.path()),
            _home_dir: home_dir,
            project: tempfile::tempdir().unwrap(),
        };
        let root = sota.root();
        board_discussions::turn_on_for_test(root);
        board_discussions::seen_by_for_test(root, "PRIVATE");
        people::remember_me(root, "sota");
        questions::set_person(root, "mio", true).unwrap();
        sota
    }

    fn root(&self) -> &Path {
        self.project.path()
    }

    fn here(&self) -> Here {
        here(self.root()).unwrap()
    }

    fn mio_offers(&self, computer: ComputerId) {
        let introduction = Introduction {
            version: Introduction::VERSION,
            repository: "R_7".into(),
            account: "Mio".into(),
            computer: computer.into(),
            name: agreement::KINDS[0].into(),
            gone: false,
        };
        let now = UtcTimestamp::now();
        agreement::introduced(self.root(), "R_7", "Mio", &introduction, "DC_1", now).unwrap();
    }

    fn mio_asks(&self) -> String {
        let kind = BoardEntryKind::Question;
        let mut draft = BoardEntryDraft::new(AuthorKind::Agent, "Claude", kind, "which port?");
        draft.discussion = Some(BoardDiscussionAct::AskQuestion);
        let mut entry = draft.finalize().unwrap();
        entry.person_question = Some(PersonQuestion {
            question_id: entry.id.clone(),
            to: Some("sota".into()),
            introduces: None,
        });
        board_discussions::receive_for_test(self.root(), &entry, "Mio");
        entry.id
    }

    fn cards(&self) -> Vec<DecisionItem> {
        settle(self.root()).unwrap();
        queue::list(self.root(), None, true).unwrap()
    }

    fn answers(&self, card: &DecisionItem, answer: &str, by: AnsweredBy) {
        queue::answer(self.root(), &card.id, answer, by).unwrap();
        settle(self.root()).unwrap();
    }

    fn connected(&self) -> Vec<ComputerId> {
        let computers = agreement::computers(self.root(), UtcTimestamp::now()).unwrap();
        computers.into_iter().map(|other| other.computer).collect()
    }

    fn wants_mio(&self, wanted: bool) {
        agreement::set_wanted(self.root(), "mio", wanted, UtcTimestamp::now()).unwrap();
    }

    /// What this computer wrote for GitHub about computers.
    fn introduced(&self) -> Vec<(String, Introduction)> {
        let entries = coordination::load_entries_since(self.root(), UtcTimestamp::MIN).unwrap();
        entries
            .into_iter()
            .filter_map(|entry| {
                let part = entry.person_question?;
                Some((part.question_id, part.introduces?))
            })
            .collect()
    }
}

#[test]
fn a_computer_of_the_other_person_waits_for_a_press() {
    let sota = Sota::new();
    assert!(sota.cards().is_empty());
    let first = key();
    sota.mio_offers(first);
    let cards = sota.cards();
    assert_eq!(cards.len(), 1);
    assert!(cards[0].materials.contains(&number(&first)));
    assert_eq!(sota.cards().len(), 1, "asked once");
    assert!(sota.connected().is_empty());

    sota.answers(&cards[0], TALK_DIRECTLY, AnsweredBy::User);
    assert_eq!(sota.connected(), [first]);

    let second = key();
    sota.mio_offers(second);
    let card = &sota.cards()[1];
    assert!(card.question.contains("new computer"), "{}", card.question);
    assert!(card.materials.contains("in person or by phone"));
    sota.answers(card, NOT_NOW, AnsweredBy::User);
    assert_eq!(sota.cards().len(), 2, "a no is not asked about again");
    assert_eq!(sota.connected(), [first]);
}

/// Whoever has Mio's account could offer any number of them.
#[test]
fn one_computer_of_a_person_is_asked_about_at_a_time() {
    let sota = Sota::new();
    let open = || {
        let cards = sota.cards();
        cards
            .into_iter()
            .filter(|card| card.status == DecisionStatus::Open)
            .collect::<Vec<_>>()
    };
    for _ in 0..3 {
        sota.mio_offers(key());
    }
    for _ in 0..3 {
        let [card] = &open()[..] else {
            panic!("{:?}", open());
        };
        sota.answers(card, NOT_NOW, AnsweredBy::User);
    }
    assert!(open().is_empty());
    assert_eq!(sota.cards().len(), 3);
}

#[test]
fn an_old_yes_does_not_count_after_the_person_ended_it() {
    let sota = Sota::new();
    let mio = key();
    sota.mio_offers(mio);
    sota.answers(&sota.cards()[0], TALK_DIRECTLY, AnsweredBy::User);
    sota.wants_mio(false);
    assert_eq!(sota.cards().len(), 1);
    assert!(sota.connected().is_empty());
    // Somebody who comes now is not taken for the first one.
    sota.mio_offers(key());
    assert!(sota.cards()[1].question.contains("new computer"));
}

#[test]
fn a_yes_that_was_not_read_before_the_end_does_not_count_either() {
    let sota = Sota::new();
    sota.wants_mio(true);
    let (first, second) = (key(), key());
    sota.mio_offers(first);
    sota.mio_offers(second);
    let card = &sota.cards()[0];
    queue::answer(sota.root(), &card.id, TALK_DIRECTLY, AnsweredBy::User).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(2));
    sota.wants_mio(false);
    settle(sota.root()).unwrap();
    assert!(sota.connected().is_empty());
}

#[test]
fn only_the_person_can_say_yes() {
    let sota = Sota::new();
    sota.mio_offers(key());
    let card = &sota.cards()[0];
    let _ = queue::answer(sota.root(), &card.id, TALK_DIRECTLY, AnsweredBy::Pm);
    settle(sota.root()).unwrap();
    assert!(sota.connected().is_empty());
}

#[test]
fn nobody_is_asked_about_somebody_whose_pm_may_not_talk() {
    let sota = Sota::new();
    questions::set_person(sota.root(), "mio", false).unwrap();
    sota.mio_offers(key());
    assert!(sota.cards().is_empty());
}

#[test]
fn the_other_side_is_told_once_where_the_two_talk_already() {
    let sota = Sota::new();
    let (here, mine) = (sota.here(), key());
    let tells = |key| tell(sota.root(), &here, key).unwrap();
    tells(&mine);
    sota.wants_mio(true);
    tells(&mine);
    assert!(sota.introduced().is_empty(), "there is no question yet");

    let direct = {
        let kind = BoardEntryKind::Question;
        let mut draft = BoardEntryDraft::new(AuthorKind::Agent, "Claude", kind, "direct");
        draft.discussion = Some(BoardDiscussionAct::AskQuestion);
        let mut entry = draft.finalize().unwrap();
        entry.person_question = Some(PersonQuestion {
            question_id: entry.id.clone(),
            to: Some("mio".into()),
            introduces: None,
        });
        entry
    };
    let mio = Other {
        account: "mio".into(),
        computer: key(),
    };
    store::say(sota.root(), &mio, direct).unwrap();
    tells(&mine);
    assert!(sota.introduced().is_empty(), "that one is not on GitHub");

    let question = sota.mio_asks();
    tells(&mine);
    tells(&mine);
    let [(place, introduction)] = sota.introduced().try_into().unwrap();
    assert_eq!(place, question);
    assert_eq!(introduction.computer, String::from(mine));
    assert_eq!(
        (introduction.account.as_str(), introduction.gone),
        ("sota", false)
    );
    assert!(agreement::KINDS.contains(&introduction.name.as_str()));

    // Another key is another computer.
    tells(&key());
    assert_eq!(sota.introduced().len(), 2);
}

#[test]
fn a_lost_computer_is_taken_back_for_everybody() {
    let sota = Sota::new();
    let lost = key();
    assert!(take_back_own(sota.root(), &sota.here(), &lost).is_err());
    let question = sota.mio_asks();
    // Nothing says that it is done before GitHub can hear of it.
    let outbox = coordination::coordination_dir(sota.root()).join("discussions/outbox");
    let _ = std::fs::remove_dir_all(&outbox);
    std::fs::write(&outbox, "").unwrap();
    assert!(take_back_own(sota.root(), &sota.here(), &lost).is_err());
    assert!(agreement::own(sota.root()).unwrap().1.is_empty());
    std::fs::remove_file(&outbox).unwrap();
    take_back_own(sota.root(), &sota.here(), &lost).unwrap();
    let [(place, introduction)] = sota.introduced().try_into().unwrap();
    assert_eq!((place, introduction.gone), (question, true));
    assert_eq!(introduction.computer, String::from(lost));
    assert_eq!(agreement::own(sota.root()).unwrap().1, [lost]);
}
