use std::{
    path::Path,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

use gwt_core::{
    coordination::{
        self, AuthorKind, BoardDiscussionAct, BoardEntryDraft, BoardEntryKind, Introduction,
        PersonQuestion,
    },
    test_support::{fixture_git_command, ScopedGwtHome},
};
use tokio::net::UdpSocket;

use super::*;
use crate::{direct_talk::seal::ComputerId, request_task_sharing::questions};

const REPOSITORY: &str = "R_7";

struct Loopback {
    stands: AtomicBool,
    sockets: AtomicUsize,
}

impl Place for Arc<Loopback> {
    async fn sockets(&self) -> io::Result<(HostSockets, Vec<Candidate>, Vec<IpAddr>)> {
        self.sockets.fetch_add(1, Ordering::Relaxed);
        let socket = UdpSocket::bind("127.0.0.1:0").await?;
        let at = socket.local_addr()?;
        let candidate = Candidate::host(at, "udp").unwrap();
        Ok((socket.into(), vec![candidate], vec![at.ip()]))
    }

    async fn keep_open(&self, _: &HostSockets) {}

    fn reachable(&self, sdp: &str, _: &[IpAddr]) -> String {
        sdp.into()
    }

    fn stands(&self, _: &str) -> Result<bool, String> {
        Ok(self.stands.load(Ordering::Relaxed))
    }
}

struct Computer {
    directory: tempfile::TempDir,
    keyring: Keyring,
    place: Arc<Loopback>,
    line: Line<Arc<Loopback>>,
    account: &'static str,
}

impl Computer {
    fn new(account: &'static str, remote: &Path) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        let place = Arc::new(Loopback {
            stands: true.into(),
            sockets: 0.into(),
        });
        let letters = LetterBox::new(directory.path().join("letters"), remote.to_str().unwrap());
        Self {
            keyring: Keyring::open(&directory.path().join("home"), "project").unwrap(),
            line: Line::new(
                root,
                account.into(),
                REPOSITORY.into(),
                letters,
                Arc::new(place.clone()),
            ),
            place,
            directory,
            account,
        }
    }

    fn root(&self) -> &Path {
        &self.line.root
    }

    fn agrees_to(&self, other: &Self) {
        self.agrees_to_key(other.account, other.keyring.key.id());
    }

    fn agrees_to_key(&self, account: &str, key: ComputerId) {
        questions::set_person(self.root(), account, true).unwrap();
        agreement::set_wanted(self.root(), account, true, UtcTimestamp::now()).unwrap();
        let introduction = Introduction {
            version: Introduction::VERSION,
            repository: REPOSITORY.into(),
            account: account.into(),
            computer: key.into(),
            name: "laptop".into(),
            gone: false,
        };
        agreement::introduced(
            self.root(),
            REPOSITORY,
            account,
            &introduction,
            "DC_1",
            UtcTimestamp::now(),
        )
        .unwrap();
    }

    fn other(&self) -> Other {
        agreement::computers(self.root(), UtcTimestamp::now())
            .unwrap()
            .remove(0)
    }

    fn of(&self, account: &str) -> Other {
        let others = agreement::computers(self.root(), UtcTimestamp::now()).unwrap();
        others
            .into_iter()
            .find(|other| other.account == account)
            .unwrap()
    }

    fn asks(&self, text: &str) -> Uuid {
        let kind = BoardEntryKind::Question;
        let draft = BoardEntryDraft::new(AuthorKind::Agent, "Claude", kind, text);
        let mut entry = draft.finalize().unwrap();
        entry.discussion = Some(BoardDiscussionAct::AskQuestion);
        let other = self.other();
        entry.person_question = Some(PersonQuestion {
            question_id: entry.id.clone(),
            to: Some(other.account.clone()),
            introduces: None,
        });
        let id = entry.id.parse().unwrap();
        store::say(self.root(), &other, entry).unwrap();
        id
    }

    fn has(&self, id: Uuid) -> bool {
        coordination::load_board_entry(self.root(), &id.to_string())
            .unwrap()
            .is_some()
    }

    async fn turn(&mut self) -> Duration {
        self.line.turn(&mut self.keyring).await.unwrap()
    }
}

struct World {
    _home: ScopedGwtHome,
    directory: tempfile::TempDir,
}

impl World {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let world = Self {
            _home: ScopedGwtHome::set(directory.path().join("home")),
            directory,
        };
        std::fs::create_dir_all(world.remote()).unwrap();
        world.git(&["init", "--bare", "--quiet", "."]);
        world.git(&["config", "uploadpack.allowFilter", "true"]);
        world
    }

    fn remote(&self) -> PathBuf {
        self.directory.path().join("remote.git")
    }

    fn git(&self, args: &[&str]) -> String {
        let output = fixture_git_command(&self.remote())
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap()
    }

    fn two(&self) -> (Computer, Computer) {
        let (akio, mio) = (
            Computer::new("akio", &self.remote()),
            Computer::new("mio", &self.remote()),
        );
        akio.agrees_to(&mio);
        mio.agrees_to(&akio);
        (akio, mio)
    }
}

/// Let both look in turn until `done`.
async fn go_on(
    akio: &mut Computer,
    mio: &mut Computer,
    done: impl Fn(&Computer, &Computer) -> bool,
) {
    for _ in 0..100 {
        akio.turn().await;
        mio.turn().await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        if done(akio, mio) {
            return;
        }
    }
    panic!("it did not come to that");
}

fn run(test: impl Future<Output = ()>) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    tokio::task::LocalSet::new().block_on(&runtime, test);
}

#[test]
fn a_question_goes_from_one_computer_to_the_other_through_two_letters() {
    run(async {
        let world = World::new();
        let (mut akio, mut mio) = world.two();
        assert_eq!(akio.turn().await, LOOK);
        assert_eq!(akio.place.sockets.load(Ordering::Relaxed), 0);

        let question = akio.asks("which port?");
        assert_eq!(akio.turn().await, LOOK_FOR_ANSWER);
        let refs = world.git(&["for-each-ref", "--format=%(refname)"]);
        assert!(refs.trim_end().ends_with("/call"), "{refs}");
        go_on(&mut akio, &mut mio, |_, mio| mio.has(question)).await;
        assert_eq!(world.git(&["for-each-ref"]), "", "no letter stays");
        let (here, there) = (mio.other(), akio.other());
        assert_eq!(
            (akio.line.connected(), mio.line.connected()),
            (vec![there], vec![here])
        );

        // The connection stands, so this one needs no letter.
        let more = mio.asks("and which host?");
        go_on(&mut akio, &mut mio, |akio, _| akio.has(more)).await;
        assert_eq!(akio.place.sockets.load(Ordering::Relaxed), 1);
        drop(akio.directory);
    });
}

#[test]
fn both_may_call_at_once() {
    run(async {
        let world = World::new();
        let (mut akio, mut mio) = world.two();
        let (one, other) = (akio.asks("which port?"), mio.asks("which host?"));
        akio.turn().await;
        // Before it has read the call of the first one.
        let to_akio = mio.other();
        mio.line.call(&mio.keyring, &to_akio).await.unwrap();
        go_on(&mut akio, &mut mio, |akio, mio| {
            mio.has(one) && akio.has(other)
        })
        .await;
    });
}

#[test]
fn nobody_answers_a_computer_that_the_person_did_not_agree_to() {
    run(async {
        let world = World::new();
        let (mut akio, mut mio) = world.two();
        akio.asks("which port?");
        agreement::set_wanted(mio.root(), "akio", false, UtcTimestamp::now()).unwrap();
        akio.turn().await;
        for _ in 0..3 {
            mio.turn().await;
        }
        assert_eq!(mio.place.sockets.load(Ordering::Relaxed), 0);
        let refs = world.git(&["for-each-ref", "--format=%(refname)"]);
        assert_eq!(refs.lines().count(), 1, "only the call: {refs}");
    });
}

#[test]
fn an_introduction_that_was_edited_ends_it_before_any_socket_opens() {
    run(async {
        let world = World::new();
        let (mut akio, mut mio) = world.two();
        akio.asks("which port?");
        mio.place.stands.store(false, Ordering::Relaxed);
        akio.turn().await;
        mio.turn().await;
        assert_eq!(mio.place.sockets.load(Ordering::Relaxed), 0);
        let person = agreement::person(mio.root(), "akio").unwrap();
        assert_eq!((person.computers.len(), person.gone.len()), (0, 1));

        akio.place.stands.store(false, Ordering::Relaxed);
        akio.line.others.clear();
        akio.turn().await;
        assert!(agreement::computers(akio.root(), UtcTimestamp::now())
            .unwrap()
            .is_empty());
    });
}

/// Everybody can read the key of Mio's computer, so Bea can say it is hers.
#[test]
fn a_key_that_somebody_else_claims_brings_no_words_under_their_name() {
    run(async {
        let world = World::new();
        let (mut akio, mut mio) = world.two();
        akio.agrees_to_key("bea", mio.keyring.key.id());
        let said = mio.asks("which port?");
        go_on(&mut akio, &mut mio, |akio, _| akio.has(said)).await;
        let whose = store::whose(akio.root()).unwrap();
        let theirs = store::Whose::Theirs {
            account: "mio".into(),
        };
        assert_eq!(whose(&said.to_string()), Some(theirs));
        assert_eq!(akio.line.connected(), [akio.of("mio")]);
    });
}

#[test]
fn nothing_for_bea_goes_to_the_computer_that_she_claims() {
    run(async {
        let world = World::new();
        let mut akio = Computer::new("akio", &world.remote());
        let mut mio = Computer::new("mio", &world.remote());
        akio.agrees_to_key("bea", mio.keyring.key.id());
        mio.agrees_to(&akio);
        let asked = akio.asks("which port?");
        for _ in 0..20 {
            akio.turn().await;
            mio.turn().await;
        }
        assert!(!mio.has(asked));
        assert_eq!(mio.place.sockets.load(Ordering::Relaxed), 0);
    });
}

#[test]
fn something_else_in_place_of_a_letter_is_fetched_once() {
    run(async {
        let world = World::new();
        let (akio, mut mio) = world.two();
        let there = LetterBox::new(
            world.directory.path().join("somebody"),
            world.remote().to_str().unwrap(),
        );
        let call = name(&akio.other(), &mio.other(), CALL);
        there.put(&call, &[7; LETTER_BYTES + 1]).unwrap();
        mio.turn().await;
        let kept = mio.directory.path().join("letters/mailbox.git");
        assert!(!kept.exists(), "nothing of it stays here");
        for _ in 0..3 {
            mio.turn().await;
        }
        let with = &mio.line.others[&mio.other()];
        assert!(with.unheard_until > Instant::now() + AFTER_REFUSAL / 2);
        assert!(!mio.directory.path().join("letters/mailbox.git").exists());
    });
}

#[test]
fn a_computer_that_does_not_answer_is_called_less_and_less() {
    let mut with = With::new();
    let mut pauses = Vec::new();
    for _ in 0..7 {
        with.rest();
        pauses.push((with.after - Instant::now()).as_secs().div_ceil(60));
    }
    assert_eq!(pauses, [1, 2, 4, 8, 16, 30, 30]);
    let mut with = With::new();
    let opened = (0..10).filter(|_| with.may_open()).count();
    assert_eq!(opened, LETTERS_IN_A_MINUTE);
}
