use gwt_core::{
    coordination::{
        self, AuthorKind, BoardDiscussionAct, BoardEntryDraft, BoardEntryKind, Introduction,
        PersonQuestion,
    },
    test_support::ScopedGwtHome,
};
use uuid::Uuid;

use super::*;
use crate::{
    direct_talk::{connection::tests::connected, exchange::Post, seal::ComputerKey},
    request_task_sharing::questions,
};

const REPOSITORY: &str = "R_7";

/// One computer, which agreed to talk with `other`.
struct Side {
    project: tempfile::TempDir,
    between: Between,
}

impl Side {
    fn new(me: &str, other: &str) -> Self {
        let project = tempfile::tempdir().unwrap();
        let root = project.path().to_path_buf();
        let computer = ComputerKey::generate().unwrap().0.id();
        questions::set_person(&root, other, true).unwrap();
        agreement::set_wanted(&root, other, true, UtcTimestamp::now()).unwrap();
        let introduction = Introduction {
            version: Introduction::VERSION,
            repository: REPOSITORY.into(),
            account: other.into(),
            computer: computer.into(),
            name: "laptop".into(),
            gone: false,
        };
        let now = UtcTimestamp::now();
        agreement::introduced(&root, REPOSITORY, other, &introduction, "DC_1", now).unwrap();
        Self {
            project,
            between: Between {
                root,
                me: me.into(),
                other: Other {
                    account: other.into(),
                    computer,
                },
            },
        }
    }

    fn root(&self) -> &Path {
        self.project.path()
    }

    fn says(&self, text: &str, about: Option<Uuid>) -> Uuid {
        let kind = BoardEntryKind::Question;
        let draft = BoardEntryDraft::new(AuthorKind::Agent, "Claude", kind, text);
        let mut entry = draft.finalize().unwrap();
        entry.origin_session_id = Some("session-1".into());
        entry.discussion = about.is_none().then_some(BoardDiscussionAct::AskQuestion);
        entry.parent_id = about.map(|about| about.to_string());
        entry.person_question = Some(PersonQuestion {
            question_id: about.map_or(entry.id.clone(), |about| about.to_string()),
            to: about.is_none().then(|| self.between.other.account.clone()),
            introduces: None,
        });
        let id = entry.id.parse().unwrap();
        store::say(self.root(), &self.between.other, entry).unwrap();
        id
    }

    fn body(&self, id: Uuid) -> Option<String> {
        let entry = coordination::load_board_entry(self.root(), &id.to_string()).unwrap();
        entry.map(|entry| entry.body)
    }

    fn waits(&self) -> bool {
        store::next(self.root(), &self.between.other)
            .unwrap()
            .is_some()
    }
}

struct Home {
    _directory: tempfile::TempDir,
    _home: ScopedGwtHome,
}

fn home() -> Home {
    let directory = tempfile::tempdir().unwrap();
    Home {
        _home: ScopedGwtHome::set(directory.path()),
        _directory: directory,
    }
}

async fn until(done: impl Fn() -> bool) {
    while !done() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn two_pms_talk_until_one_side_is_stopped() {
    let _home = home();
    let (akio, mio) = (Side::new("akio", "mio"), Side::new("mio", "akio"));
    let (one, other) = connected().await;

    // Written before the connection, and while it stands.
    let question = akio.says("which port?", None);
    let script = async {
        until(|| mio.body(question).is_some() && !akio.waits()).await;
        let answer = mio.says("8080", Some(question));
        until(|| akio.body(answer).is_some() && !mio.waits()).await;
        questions::set_stopped(mio.root(), true).unwrap();
        answer
    };
    let (here, there, answer) = tokio::join!(
        carry(one, &akio.between),
        carry(other, &mio.between),
        script
    );
    assert_eq!(mio.body(question).as_deref(), Some("which port?"));
    assert_eq!(akio.body(answer).as_deref(), Some("8080"));
    assert!(matches!(there, End::No(No::Stopped)), "{there:?}");
    assert!(matches!(here, End::StoppedThere), "{here:?}");
}

/// The other side sends `texts` by hand. Gives how this one ended.
async fn hears(side: &Side, texts: Vec<String>) -> End {
    let (one, mut other) = connected().await;
    let sends = async {
        for text in texts {
            other.send(text).unwrap();
        }
        while other.next(Instant::now() + TURN).await.is_ok() {}
    };
    tokio::join!(carry(one, &side.between), sends).0
}

fn question(text: &str) -> Post {
    let id = Uuid::new_v4();
    Post {
        id,
        question: id,
        issue: None,
        text: text.into(),
        ending: None,
    }
}

/// The two do not have the same questions any more after an end or a loss.
#[tokio::test]
async fn a_post_that_the_other_side_cannot_take_does_not_hold_up_the_next() {
    let _home = home();
    let (akio, mio) = (Side::new("akio", "mio"), Side::new("mio", "akio"));
    let (one, other) = connected().await;
    let question = akio.says("which port?", None);
    let script = async {
        until(|| !akio.waits()).await;
        // Mio's computer lost what it had.
        let store = crate::board_read_receipts::project_store(mio.root());
        std::fs::remove_file(store.join("project-state/direct-talk.json")).unwrap();
        let more = akio.says("the one of the relay", Some(question));
        let next = akio.says("which host?", None);
        until(|| mio.body(next).is_some() && !akio.waits()).await;
        questions::set_stopped(mio.root(), true).unwrap();
        more
    };
    let (_, there, more) = tokio::join!(
        carry(one, &akio.between),
        carry(other, &mio.between),
        script
    );
    assert!(matches!(there, End::No(No::Stopped)), "{there:?}");
    assert_eq!(mio.body(more), None);
    let whose = store::whose(akio.root()).unwrap();
    let Some(store::Whose::Mine { way, .. }) = whose(&more.to_string()) else {
        panic!("it is of this side");
    };
    assert_eq!(way, store::Way::Refused);
}

#[tokio::test]
async fn what_does_not_belong_here_ends_the_connection() {
    let _home = home();
    let akio = Side::new("akio", "mio");
    let end = hears(&akio, vec![r#"{"frame":"run","command":"ls"}"#.into()]).await;
    assert!(matches!(end, End::Refused(_)), "{end:?}");

    let same = Frame::Said {
        post: question("again"),
    };
    let many = vec![same.write(); FRAMES_IN_A_MINUTE + 1];
    let end = hears(&akio, many).await;
    assert!(matches!(end, End::Refused(_)), "{end:?}");
}

#[tokio::test]
async fn nothing_is_taken_from_somebody_who_was_stopped_meanwhile() {
    let _home = home();
    let akio = Side::new("akio", "mio");
    agreement::take_back(akio.root(), "mio", &akio.between.other.computer).unwrap();
    let post = question("late");
    let id = post.id;
    let end = hears(&akio, vec![Frame::Said { post }.write()]).await;
    assert!(matches!(end, End::No(No::Gone)), "{end:?}");
    assert_eq!(akio.body(id), None);
}

#[tokio::test]
async fn a_post_that_cannot_be_stored_is_not_confirmed() {
    let _home = home();
    let akio = Side::new("akio", "mio");
    let store = crate::board_read_receipts::project_store(akio.root());
    // What is there can be read, and nothing can be added.
    std::fs::create_dir_all(store.join("project-state/direct-talk.lock")).unwrap();
    assert!(!akio.waits());
    let (one, mut other) = connected().await;
    let asks = async {
        let post = question("x");
        other.send(Frame::Said { post }.write()).unwrap();
        let mut answers = Vec::new();
        while let Ok(answer) = other.next(Instant::now() + TURN).await {
            answers.extend(answer);
        }
        answers
    };
    let (end, answers) = tokio::join!(carry(one, &akio.between), asks);
    assert!(matches!(end, End::Storage(_)), "{end:?}");
    assert!(
        answers.iter().all(|answer| !answer.contains("heard")),
        "{answers:?}"
    );
}
