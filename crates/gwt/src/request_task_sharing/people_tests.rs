use gwt_core::{
    coordination::{self, AuthorKind, BoardEntry, BoardEntryDraft, BoardEntryKind, PersonQuestion},
    test_support::ScopedGwtHome,
};

use super::*;
use crate::{
    board_discussions,
    request_task_sharing::{
        asking,
        questions::{self, Held, QuestionAction, Writer},
    },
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
        board_discussions::seen_by_for_test(project.path(), "PRIVATE");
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
            introduces: None,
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
    assert!(questions::holds(sota.root())(&question));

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
    assert!(!questions::holds(sota.root())(&question));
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
    assert_eq!(talk(sota.root(), "mio"), Talk::Stopped);
    std::fs::write(path(sota.root()), br#"{"schema_version": 2}"#).unwrap();
    assert_eq!(talk(sota.root(), "mio"), Talk::Stopped);
    assert!(questions::set_person(sota.root(), "mio", true).is_err());
}

fn shown(sota: &Sota) -> String {
    let mut entries = coordination::load_snapshot(sota.root())
        .unwrap()
        .board
        .entries;
    questions::hide_held(sota.root(), &mut entries);
    entries.into_iter().map(|entry| entry.body + "|").collect()
}

fn switch_off() {
    let config = gwt_config::Settings::global_config_path().unwrap();
    std::fs::write(config, "[board.discussions]\nenabled = false\n").unwrap();
}

#[test]
fn the_board_switched_off_keeps_it_hidden() {
    let sota = Sota::new();
    sota.hears_from_mio("Which port?", None);
    assert!(!shown(&sota).contains("port"));
    switch_off();
    let seen = sota.pm_reads();
    let board = shown(&sota);
    assert!(
        !board.contains("port") && seen.questions.iter().all(|q| q.text.is_empty()),
        "board: {board} pm: {seen:?}"
    );
}

#[test]
fn a_post_nobody_is_known_for_is_hidden() {
    let sota = Sota::new();
    let mut entry = BoardEntryDraft::new(
        AuthorKind::Agent,
        "Claude",
        BoardEntryKind::Question,
        "Which port?",
    )
    .finalize()
    .unwrap();
    entry.person_question = Some(PersonQuestion {
        question_id: entry.id.clone(),
        to: Some("sota".into()),
        introduces: None,
    });
    coordination::import_remote_entries(sota.root(), vec![entry]).unwrap();
    assert!(!shown(&sota).contains("port"));
}

#[test]
fn a_comment_typed_under_a_held_question_is_hidden_with_it() {
    let sota = Sota::new();
    let question = sota.hears_from_mio("Which port?", None);
    let mut draft = BoardEntryDraft::new(
        AuthorKind::User,
        "Mio",
        BoardEntryKind::Decision,
        "typed by hand",
    );
    draft.parent_id = Some(question.id.clone());
    let entry = draft.finalize().unwrap();
    board_discussions::receive_for_test(sota.root(), &entry, "Mio");
    assert!(!shown(&sota).contains("typed"), "{}", shown(&sota));
}

#[test]
fn only_the_asked_person_is_heard_under_a_question_of_this_side() {
    let sota = Sota::new();
    let writer = Writer {
        name: "Claude".into(),
        ..Writer::default()
    };
    let action = QuestionAction::Ask {
        to: "bob".into(),
        text: "mine?".into(),
        issue: None,
    };
    let asked = questions::act(sota.root(), writer, &action, Some("sota")).unwrap();
    let questions::Said::Shown(id) = asked else {
        panic!("{asked:?}");
    };
    sota.presses("Ask");
    asking::send_agreed(sota.root()).unwrap();
    let mine = coordination::load_board_entry(sota.root(), &id)
        .unwrap()
        .unwrap();
    sota.hears_from_mio("words of a third", Some(&mine));
    let mut typed = BoardEntryDraft::new(
        AuthorKind::User,
        "Mio",
        BoardEntryKind::Decision,
        "a third types",
    );
    typed.parent_id = Some(id);
    let typed = typed.finalize().unwrap();
    board_discussions::receive_for_test(sota.root(), &typed, "Mio");
    assert!(!shown(&sota).contains("third"), "{}", shown(&sota));
    // The person sees on the screen what the PM does not.
    let read = || questions::read(sota.root(), || Some("sota".into())).unwrap();
    assert_eq!(read().questions[0].replies.len(), 1);
    assert!(sota.pm_reads().questions[0].replies.is_empty());
    assert!(questions::waiting_for_the_pm(sota.root()).is_empty());
    assert!(shown(&sota).contains("mine?"), "what is ours is read");

    let mut answer = mine.clone();
    answer.id = "answer".into();
    answer.body = "8080".into();
    answer.discussion = None;
    answer.kind = BoardEntryKind::Decision;
    answer.person_question = Some(PersonQuestion {
        question_id: mine.id.clone(),
        to: None,
        introduces: None,
    });
    board_discussions::receive_for_test(sota.root(), &answer, "Bob");
    assert!(shown(&sota).contains("8080"), "they were asked");
    questions::set_person(sota.root(), "bob", false).unwrap();
    assert!(!shown(&sota).contains("8080"), "until they are stopped");
}

#[test]
fn a_stop_that_cannot_be_read_still_holds_what_goes_out() {
    let sota = Sota::new();
    questions::set_person(sota.root(), "bob", false).unwrap();
    let ask = || {
        let writer = Writer {
            name: "Claude".into(),
            ..Writer::default()
        };
        let action = QuestionAction::Ask {
            to: "bob".into(),
            text: "mine?".into(),
            issue: None,
        };
        questions::act(sota.root(), writer, &action, Some("sota"))
    };
    assert!(ask().is_err());
    std::fs::write(path(sota.root()), br#"{"schema_version": 2}"#).unwrap();
    let asked = ask();
    assert!(asked.is_err(), "{asked:?}");
}

/// The index forgets a question some time after it closed; the Board does not.
#[test]
fn a_question_that_ended_long_ago_stays_hidden() {
    let sota = Sota::new();
    let question = sota.hears_from_mio("Which port?", None);
    let mut typed = BoardEntryDraft::new(
        AuthorKind::User,
        "Mio",
        BoardEntryKind::Decision,
        "typed by hand",
    );
    typed.parent_id = Some(question.id);
    let typed = typed.finalize().unwrap();
    board_discussions::receive_for_test(sota.root(), &typed, "Mio");
    let index = coordination::coordination_discussion_index_path(sota.root());
    let empty = coordination::BoardDiscussionStore::from_entries(&[]);
    std::fs::write(index, serde_json::to_vec(&empty).unwrap()).unwrap();
    let hidden = shown(&sota);
    assert!(
        !hidden.contains("port") && !hidden.contains("typed"),
        "{hidden}"
    );
    questions::set_person(sota.root(), "mio", true).unwrap();
    assert!(shown(&sota).contains("typed by hand"));
}

/// FR-038, AC-026: what comes out where an agent reads, not only the check.
#[test]
fn no_operation_gives_an_agent_the_text_before_the_person_agreed() {
    let sota = Sota::new();
    let whole = gwt_core::test_support::fixture_git_command(sota.root())
        .args(["init", "--quiet"])
        .status();
    assert!(whole.unwrap().success());
    let question = sota.hears_from_mio("Which walrus?", None);
    let mut typed = BoardEntryDraft::new(
        AuthorKind::User,
        "Mio",
        BoardEntryKind::Decision,
        "walrus typed by hand",
    );
    typed.parent_id = Some(question.id.clone());
    typed.related_owners = vec!["7".into()];
    let typed = typed.finalize().unwrap();
    board_discussions::receive_for_test(sota.root(), &typed, "Mio");
    sota.round();

    let _lock = crate::env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let id = "11111111-1111-4111-8111-111111111111";
    let _session =
        gwt_core::test_support::ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, id);
    let mut session =
        gwt_agent::Session::new(sota.root(), "work/issue-7", gwt_agent::AgentId::ClaudeCode);
    session.id = id.into();
    session.linked_issue_number = Some(7);
    session.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
    let texts = || {
        let mut texts: Vec<(String, String)> = [
            ("board.show", serde_json::json!({"all": true})),
            ("board.show", serde_json::json!({"unread": true})),
            ("board.show", serde_json::json!({"discussion": true})),
            ("pm.team_question", serde_json::json!({})),
            ("decision.list", serde_json::json!({"include_closed": true})),
        ]
        .into_iter()
        .map(|(operation, params)| {
            let output = crate::cli::decision::operate_for_test(sota.root(), operation, &params);
            (format!("{operation} {params}"), output)
        })
        .collect();
        for event in ["SessionStart", "UserPromptSubmit"] {
            let plan = crate::cli::hook::board_reminder::compute_plan(
                event,
                &session,
                UtcTimestamp::now(),
            );
            let output = plan.unwrap().unwrap().output;
            texts.push((event.into(), format!("{output:?}")));
        }
        texts
    };
    for (from, text) in texts() {
        assert!(!text.contains("walrus"), "{from}: {text}");
    }
    questions::set_person(sota.root(), "mio", true).unwrap();
    let read = |(_, text): &(String, String)| text.contains("walrus typed by hand");
    let shown: Vec<bool> = texts().iter().map(read).collect();
    assert!(shown[0] && shown[3], "{shown:?}");
    assert!(shown[5], "the records of the Issue have it: {shown:?}");
}

mod ordinary_posts {
    use super::*;

    fn post(text: &str, person: bool, parent: Option<&str>) -> BoardEntry {
        let (author, kind) = if person {
            (AuthorKind::User, BoardEntryKind::Decision)
        } else {
            (AuthorKind::Agent, BoardEntryKind::Question)
        };
        let mut draft = BoardEntryDraft::new(author, "Somebody", kind, text);
        draft.parent_id = parent.map(str::to_string);
        draft.related_owners = vec!["7".into()];
        draft.finalize().unwrap()
    }

    #[test]
    fn ordinary_posts_stay_readable() {
        let sota = Sota::new();
        let held = sota.hears_from_mio("held", None);
        let plain = post("ordinary-1", false, None);
        board_discussions::receive_for_test(sota.root(), &plain, "Mio");
        let reply = post("ordinary-2", false, Some(&plain.id));
        board_discussions::receive_for_test(sota.root(), &reply, "Mio");
        let typed = post("ordinary-3", true, Some(&plain.id));
        board_discussions::receive_for_test(sota.root(), &typed, "Mio");
        let below = post("ordinary-4", true, Some(&typed.id));
        board_discussions::receive_for_test(sota.root(), &below, "carol");
        let lost_parent = post(
            "ordinary-5",
            true,
            Some("00000000-0000-4000-8000-000000000000"),
        );
        board_discussions::receive_for_test(sota.root(), &lost_parent, "carol");
        for (text, parent) in [
            ("ordinary-6", None),
            ("ordinary-7", Some(plain.id.as_str())),
        ] {
            coordination::post_entry(sota.root(), post(text, true, parent)).unwrap();
        }
        let _ = held;
        let check = |when: &str| {
            let seen = shown(&sota);
            for number in 1..=7 {
                assert!(
                    seen.contains(&format!("ordinary-{number}")),
                    "{when} {number}: {seen}"
                );
            }
            assert!(!seen.contains("held|"), "{when}: {seen}");
        };
        check("me unknown");
        super::super::remember_me(sota.root(), "sota");
        check("me known");
        std::fs::write(path(sota.root()), b"{").unwrap();
        check("people unreadable");
        let config = gwt_config::Settings::global_config_path().unwrap();
        std::fs::write(config, "[board.discussions]\nenabled = false\n").unwrap();
        check("switched off");
        std::fs::write(sota.root().join(".git/config"), "").unwrap();
        check("no origin");
    }

    #[test]
    fn a_reply_is_held_while_the_board_cannot_tell_what_it_stands_under() {
        let sota = Sota::new();
        let plain = post("ordinary", false, None);
        board_discussions::receive_for_test(sota.root(), &plain, "Mio");
        let reply = post("typed", true, Some(&plain.id));
        board_discussions::receive_for_test(sota.root(), &reply, "carol");
        assert!(!questions::holds(sota.root())(&reply));
        let segments = coordination::coordination_events_segments_dir(sota.root());
        for file in std::fs::read_dir(segments).unwrap() {
            let file = file.unwrap().path();
            std::fs::remove_file(&file).unwrap();
            std::fs::create_dir(&file).unwrap();
        }
        assert!(questions::holds(sota.root())(&reply));
        assert!(!questions::holds(sota.root())(&plain));
    }
}
