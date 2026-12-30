use gwt_core::{coordination::QuestionEnding, test_support::ScopedGwtHome};

use super::*;
use crate::direct_talk::seal::ComputerKey;

/// Sota's computer, with Mio's on the other side.
struct Sota {
    _home_dir: tempfile::TempDir,
    _home: ScopedGwtHome,
    project: tempfile::TempDir,
    mio: Other,
}

fn other(account: &str) -> Other {
    Other {
        account: account.into(),
        computer: ComputerKey::generate().unwrap().0.id(),
    }
}

impl Sota {
    fn new() -> Self {
        let home_dir = tempfile::tempdir().unwrap();
        Self {
            _home: ScopedGwtHome::set(home_dir.path()),
            _home_dir: home_dir,
            project: tempfile::tempdir().unwrap(),
            mio: other("Mio"),
        }
    }

    fn root(&self) -> &Path {
        self.project.path()
    }

    fn hears(&self, from: &Other, post: &Post) -> Result<Frame, HearError> {
        hear(self.root(), "sota", from, post, UtcTimestamp::now())
    }

    fn on_board(&self, id: Uuid) -> Option<BoardEntry> {
        coordination::load_board_entry(self.root(), &id.to_string()).unwrap()
    }

    /// Sota's PM says it, in the question of `about`.
    fn says(&self, text: &str, about: Option<Uuid>) -> Uuid {
        self.writes(text, about, None).unwrap()
    }

    fn writes(
        &self,
        text: &str,
        about: Option<Uuid>,
        ending: Option<QuestionEnding>,
    ) -> io::Result<Uuid> {
        let kind = BoardEntryKind::Question;
        let draft = BoardEntryDraft::new(AuthorKind::Agent, "Claude", kind, text);
        let mut entry = draft.finalize().unwrap();
        entry.origin_session_id = Some("session-1".into());
        entry.related_owners = vec!["12".into()];
        entry.discussion = match ending {
            Some(ending) => Some(BoardDiscussionAct::CloseQuestion {
                question_id: about.unwrap().to_string(),
                ending,
                evidence: Vec::new(),
            }),
            None => about.is_none().then_some(BoardDiscussionAct::AskQuestion),
        };
        entry.parent_id = about.map(|about| about.to_string());
        entry.person_question = Some(PersonQuestion {
            question_id: about.map_or(entry.id.clone(), |about| about.to_string()),
            to: about.is_none().then(|| "Mio".into()),
            introduces: None,
        });
        let id = entry.id.parse().unwrap();
        say(self.root(), &self.mio, entry).map(|()| id)
    }

    fn waits(&self) -> Option<Uuid> {
        next(self.root(), &self.mio).unwrap().map(|post| post.id)
    }
}

fn question() -> Post {
    let id = Uuid::new_v4();
    Post {
        id,
        question: id,
        issue: Some(12),
        text: "where are you with it?".into(),
        ending: None,
    }
}

fn answer(question: Uuid) -> Post {
    Post {
        id: Uuid::new_v4(),
        question,
        ..self::question()
    }
}

#[test]
fn a_question_stands_on_the_board_under_the_account_of_the_key() {
    let sota = Sota::new();
    let asked = question();
    let more = answer(asked.id);
    let end = Post {
        ending: Some(QuestionEnding::Withdrawn),
        ..answer(asked.id)
    };
    for post in [&asked, &more] {
        let heard = sota.hears(&sota.mio, post).unwrap();
        assert_eq!(heard, Frame::Heard { id: post.id });
    }

    let entry = sota.on_board(asked.id).unwrap();
    assert_eq!(
        (entry.author.as_str(), &entry.author_kind),
        ("Mio", &AuthorKind::Agent)
    );
    assert_eq!(entry.origin_session_id, None);
    let store = coordination::load_discussion_store(sota.root()).unwrap();
    let id = asked.id.to_string();
    let stands = store.question(&id).unwrap();
    let thread = stands.person.as_ref().unwrap();
    assert_eq!((thread.to.as_str(), thread.agent_replies), ("sota", 1));
    let whose = whose(sota.root()).unwrap();
    let theirs = Whose::Theirs {
        account: "Mio".into(),
    };
    assert_eq!(whose(&id), Some(theirs));
    assert_eq!(whose(&Uuid::new_v4().to_string()), None);

    sota.hears(&sota.mio, &end).unwrap();
    let store = coordination::load_discussion_store(sota.root()).unwrap();
    assert!(store.question(&id).unwrap().closing.is_some());
}

#[test]
fn a_repeated_post_is_confirmed_and_kept_once_also_when_the_board_missed_it() {
    let sota = Sota::new();
    let asked = question();
    // gwt ended between the two writes.
    change(sota.root(), |saved| -> io::Result<()> {
        saved.posts.push(Kept {
            post: asked.clone(),
            with: sota.mio.clone(),
            way: Way::Received,
            left: false,
            at: UtcTimestamp::now(),
        });
        Ok(())
    })
    .unwrap();
    assert!(sota.on_board(asked.id).is_none());
    for _ in 0..2 {
        sota.hears(&sota.mio, &asked).unwrap();
    }
    assert!(sota.on_board(asked.id).is_some());
    assert_eq!(load(sota.root()).unwrap().posts.len(), 1);
}

#[test]
fn nobody_writes_into_the_talk_of_another() {
    let sota = Sota::new();
    let (rin, new_computer) = (other("rin"), other("Mio"));
    let asked = question();
    sota.hears(&sota.mio, &asked).unwrap();
    let mine = sota.says("which port?", None);

    // A question of this machine that never went directly.
    let kind = BoardEntryKind::Question;
    let draft = BoardEntryDraft::new(AuthorKind::Agent, "Claude", kind, "over GitHub");
    let entry = draft.finalize().unwrap();
    let elsewhere: Uuid = entry.id.parse().unwrap();
    coordination::post_entry(sota.root(), entry).unwrap();

    for from in [&rin, &new_computer] {
        for post in [
            answer(asked.id),
            answer(mine),
            answer(elsewhere),
            Post {
                text: "other".into(),
                ..asked.clone()
            },
            asked.clone(),
        ] {
            let heard = sota.hears(from, &post);
            assert!(matches!(heard, Err(HearError::Refused(_))), "{post:?}");
        }
    }
    let taken = Post {
        id: elsewhere,
        question: elsewhere,
        ..question()
    };
    assert!(sota.hears(&sota.mio, &taken).is_err());
    assert!(sota.hears(&sota.mio, &answer(mine)).is_ok());
}

#[test]
fn what_cannot_be_recorded_does_not_reach_the_board() {
    let sota = Sota::new();
    let asked = question();
    std::fs::create_dir_all(path(sota.root())).unwrap();
    let heard = sota.hears(&sota.mio, &asked);
    assert!(matches!(heard, Err(HearError::Storage(_))));
    assert!(sota.on_board(asked.id).is_none());

    std::fs::remove_dir(path(sota.root())).unwrap();
    std::fs::write(path(sota.root()), r#"{"schema_version":2,"posts":[]}"#).unwrap();
    assert!(sota.hears(&sota.mio, &asked).is_err());
    assert!(sota.on_board(asked.id).is_none());
}

#[test]
fn posts_wait_in_order_until_each_arrived() {
    let sota = Sota::new();
    let first = sota.says("which port?", None);
    let second = sota.says("the one of the relay", Some(first));
    let waits = || next(sota.root(), &sota.mio).unwrap().map(|post| post.id);

    assert_eq!(waits(), Some(first));
    assert_eq!(waits(), Some(first));
    arrived(sota.root(), &sota.mio, first).unwrap();
    // Its confirmation came twice.
    arrived(sota.root(), &sota.mio, first).unwrap();
    assert_eq!(waits(), Some(second));
    arrived(sota.root(), &sota.mio, second).unwrap();
    assert_eq!(waits(), None);
    assert_eq!(next(sota.root(), &other("Mio")).unwrap(), None);
}

#[test]
fn only_the_other_side_of_a_post_confirms_it() {
    let sota = Sota::new();
    let mine = sota.says("which port?", None);
    let theirs = question();
    sota.hears(&sota.mio, &theirs).unwrap();
    assert!(arrived(sota.root(), &other("rin"), mine).is_err());
    assert!(arrived(sota.root(), &sota.mio, theirs.id).is_err());
    assert!(arrived(sota.root(), &sota.mio, Uuid::new_v4()).is_err());
    assert!(next(sota.root(), &sota.mio).unwrap().is_some());
}

#[test]
fn what_waits_for_somebody_who_was_stopped_never_leaves() {
    let sota = Sota::new();
    let mine = sota.says("which port?", None);
    drop_waiting(sota.root(), "rin", None).unwrap();
    let another = other("mio").computer;
    drop_waiting(sota.root(), "mio", Some(&another)).unwrap();
    assert!(next(sota.root(), &sota.mio).unwrap().is_some());
    drop_waiting(sota.root(), "mio", None).unwrap();
    assert_eq!(next(sota.root(), &sota.mio).unwrap(), None);
    let whose = whose(sota.root()).unwrap();
    let dropped = Whose::Mine {
        to: "Mio".into(),
        way: Way::Dropped,
    };
    assert_eq!(whose(&mine.to_string()), Some(dropped));
    assert!(sota.on_board(mine).is_some());
}

/// Every stop of the person, not only the end of the direct talk.
#[test]
fn a_later_start_does_not_send_what_waited_at_the_stop() {
    use crate::request_task_sharing::questions;

    let sota = Sota::new();
    let stops: [fn(&Path, bool); 3] = [
        |root, on| questions::set_person(root, "mio", on).unwrap(),
        |root, on| questions::set_stopped(root, !on).unwrap(),
        |_, on| questions::set_all_stopped(!on).unwrap(),
    ];
    for stop in stops {
        let before = sota.says("which port?", None);
        assert_eq!(sota.waits(), Some(before));
        stop(sota.root(), false);
        stop(sota.root(), true);
        assert_eq!(sota.waits(), None);
        let after = sota.says("which host?", None);
        assert_eq!(sota.waits(), Some(after));
        arrived(sota.root(), &sota.mio, after).unwrap();
    }
}

/// It would stay open there for ever, and count.
#[test]
fn the_end_of_a_question_goes_also_after_a_stop() {
    let sota = Sota::new();
    let ending = Some(QuestionEnding::Withdrawn);
    let there = sota.says("which port?", None);
    arrived(sota.root(), &sota.mio, there).unwrap();
    sota.says("the one of the relay", Some(there));
    let end = sota.writes("never mind", Some(there), ending).unwrap();
    let asked = sota.says("which host?", None);
    sota.writes("never mind", Some(asked), ending).unwrap();
    drop_waiting(sota.root(), "mio", None).unwrap();
    assert_eq!(sota.waits(), Some(end));
    let post = next(sota.root(), &sota.mio).unwrap().unwrap();
    assert_eq!((post.text.as_str(), post.ending), (CLOSED, ending));
    assert_eq!(sota.on_board(end).unwrap().body, "never mind");
    arrived(sota.root(), &sota.mio, end).unwrap();
    assert_eq!(sota.waits(), None, "the other side never had that one");
}

#[test]
fn a_question_that_never_arrived_can_only_end_and_only_here() {
    let sota = Sota::new();
    let asked = sota.says("which port?", None);
    drop_waiting(sota.root(), "mio", None).unwrap();
    assert!(sota.writes("hello?", Some(asked), None).is_err());
    let ending = Some(QuestionEnding::Withdrawn);
    let end = sota.writes("never mind", Some(asked), ending).unwrap();
    assert_eq!(sota.waits(), None);
    assert!(sota.on_board(end).is_some());
}

/// The stop can come between the question and the word that confirms it.
#[test]
fn a_question_that_was_sent_and_not_confirmed_is_closed_there_too() {
    let sota = Sota::new();
    let asked = sota.says("which port?", None);
    assert!(leaves(sota.root(), &sota.mio, asked, UtcTimestamp::now()).unwrap());
    drop_waiting(sota.root(), "mio", None).unwrap();
    assert_eq!(sota.waits(), None);
    assert!(sota.writes("hello?", Some(asked), None).is_err());
    let ending = Some(QuestionEnding::Withdrawn);
    let end = sota.writes("never mind", Some(asked), ending).unwrap();
    assert_eq!(sota.waits(), Some(end));
    // It is not there after all.
    refused(sota.root(), &sota.mio, end).unwrap();
    assert_eq!(sota.waits(), None);
}

#[test]
fn what_the_other_side_does_not_take_is_not_sent_again() {
    let sota = Sota::new();
    let first = sota.says("which port?", None);
    sota.says("the one of the relay", Some(first));
    let next = sota.says("which host?", None);
    refused(sota.root(), &other("rin"), first).unwrap();
    assert_eq!(sota.waits(), Some(first));
    refused(sota.root(), &sota.mio, first).unwrap();
    assert_eq!(sota.waits(), Some(next));
}

/// The other side would refuse it.
#[test]
fn a_text_that_is_too_long_to_send_is_refused_here() {
    let sota = Sota::new();
    for text in [
        // Each becomes longer when it is masked.
        "a@b.co ".repeat(570),
        // Each takes six letters on the way.
        "\u{1}".repeat(4_000),
    ] {
        assert!(text.chars().count() <= MAX_TEXT_CHARS);
        assert!(sota.writes(&text, None, None).is_err());
        assert_eq!(sota.waits(), None);
    }
    sota.says(&"\"".repeat(4_000), None);
    assert!(sota.waits().is_some());
}

#[test]
fn a_secret_does_not_leave_with_a_post() {
    let sota = Sota::new();
    let mine = sota.says("ask sota@example.com", None);
    let post = next(sota.root(), &sota.mio).unwrap().unwrap();
    assert!(!post.text.contains("sota@example.com"), "{}", post.text);
    assert_eq!((post.id, post.issue), (mine, Some(12)));
    assert_eq!(sota.on_board(mine).unwrap().body, "ask sota@example.com");
}

#[test]
fn a_question_that_ended_long_ago_is_forgotten() {
    let sota = Sota::new();
    let asked = question();
    let end = Post {
        ending: Some(QuestionEnding::Withdrawn),
        ..answer(asked.id)
    };
    sota.hears(&sota.mio, &asked).unwrap();
    sota.hears(&sota.mio, &end).unwrap();
    let open = question();
    sota.hears(&sota.mio, &open).unwrap();
    let mut saved = load(sota.root()).unwrap();
    saved.forget_old(UtcTimestamp::now() + time::Duration::days(KEPT_DAYS - 1));
    let words = |saved: &Saved| -> Vec<Uuid> {
        let kept = saved.posts.iter();
        kept.filter(|kept| !kept.post.text.is_empty())
            .map(|kept| kept.post.id)
            .collect()
    };
    assert_eq!(words(&saved), [asked.id, end.id, open.id]);
    saved.posts[1].way = Way::Waiting;
    saved.forget_old(UtcTimestamp::now() + time::Duration::days(KEPT_DAYS + 1));
    assert_eq!(words(&saved), [end.id, open.id], "what waits still goes");
    assert_eq!(
        saved.posts.len(),
        3,
        "it stays known that they went directly"
    );
}

#[test]
fn an_answer_is_no_question() {
    let sota = Sota::new();
    let asked = question();
    let more = answer(asked.id);
    sota.hears(&sota.mio, &asked).unwrap();
    sota.hears(&sota.mio, &more).unwrap();
    let heard = sota.hears(&sota.mio, &answer(more.id));
    assert!(matches!(heard, Err(HearError::Refused(_))), "{heard:?}");
}

/// The PM was told that it failed, or gwt ended before anybody knew of it.
#[test]
fn a_post_that_is_not_on_the_board_does_not_leave() {
    let sota = Sota::new();
    let post = question();
    change(sota.root(), |saved| -> io::Result<()> {
        saved.posts.push(Kept {
            post: post.clone(),
            with: sota.mio.clone(),
            way: Way::Waiting,
            left: false,
            at: UtcTimestamp::now(),
        });
        Ok(())
    })
    .unwrap();
    let goes = |now| leaves(sota.root(), &sota.mio, post.id, now).unwrap();
    assert!(!goes(UtcTimestamp::now()));
    assert_eq!(sota.waits(), Some(post.id), "it can be about to come");
    assert!(!goes(UtcTimestamp::now() + time::Duration::minutes(2)));
    assert_eq!(sota.waits(), None);
}

/// A question over a direct connection stands under the same rules as one that
/// came over GitHub.
#[test]
fn the_pm_reads_it_only_after_the_person_agreed() {
    use crate::{
        board_discussions,
        request_task_sharing::questions::{self, Held},
    };

    let sota = Sota::new();
    board_discussions::turn_on_for_test(sota.root());
    let asked = question();
    sota.hears(&sota.mio, &asked).unwrap();
    let reads = || {
        let view = questions::read(sota.root(), || Some("sota".into())).unwrap();
        let [question] = view.questions.as_slice() else {
            panic!("{:?}", view.questions);
        };
        question.clone()
    };
    let before = reads();
    assert_eq!(before.from.as_deref(), Some("Mio"));
    assert_eq!(
        (before.held, before.to_this_person),
        (Some(Held::NotAgreed), Some(true))
    );
    assert_eq!(questions::waiting_for_the_pm(sota.root()).len(), 0);

    questions::set_person(sota.root(), "Mio", true).unwrap();
    let after = reads();
    assert_eq!((after.held, after.waits_for_this_side), (None, true));
    assert_eq!(questions::waiting_for_the_pm(sota.root()).len(), 1);
}

#[test]
fn nothing_of_a_direct_talk_goes_to_github() {
    use crate::{board_discussions, request_task_sharing::questions::may_not_leave};

    let sota = Sota::new();
    let theirs = question();
    sota.hears(&sota.mio, &theirs).unwrap();
    let mine = sota.says("which port?", None);
    let leaves = |entry: &BoardEntry| {
        let accounts = board_discussions::accounts(sota.root());
        !may_not_leave(sota.root(), entry, &accounts)
    };
    let beside = |parent: Option<Uuid>| {
        let kind = BoardEntryKind::Status;
        let mut draft = BoardEntryDraft::new(AuthorKind::Agent, "Claude", kind, "mio said so");
        draft.parent_id = parent.map(|id| id.to_string());
        draft.finalize().unwrap()
    };
    // Under a post that stands under one.
    let between = beside(Some(mine));
    let below = beside(Some(between.id.parse().unwrap()));
    coordination::post_entry(sota.root(), between).unwrap();
    assert!(!leaves(&below));
    assert!(leaves(&beside(None)));
    assert!(leaves(&beside(Some(Uuid::new_v4()))));
    for id in [theirs.id, mine] {
        assert!(!leaves(&sota.on_board(id).unwrap()));
        assert!(!leaves(&beside(Some(id))));
    }
    std::fs::write(path(sota.root()), "torn").unwrap();
    assert!(!leaves(&beside(Some(mine))));
}
