//! Brings the computers of two people together, for one project.
//!
//! Nothing here waits at a door. A socket is opened only to call a computer
//! that the person agreed to, or after such a computer sent a letter that
//! nobody else can have written.

use std::{
    cell::Cell,
    collections::HashMap,
    future::Future,
    io,
    net::IpAddr,
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use gwt_core::{sharing::git_mailbox::letters::LetterBox, timestamp::UtcTimestamp};
use str0m::Candidate;
use tokio::task::JoinHandle;
use uuid::Uuid;

use super::{
    addresses::only_reachable,
    agreement,
    connection::{Connection, Side},
    keyring::Keyring,
    letter::{Call, Called, LetterError, Pair, LETTER_BYTES},
    store::{self, Other},
    talk::{carry, Between, End},
};
use crate::{
    mobile_connection::HostBinding,
    mobile_host::{
        sockets::HostSockets,
        transport::{Calling, HostWebRtcPeer},
    },
};

/// How often the letters are looked at. A letter counts for two minutes.
const LOOK: Duration = Duration::from_secs(45);
/// The same while an answer is expected.
const LOOK_FOR_ANSWER: Duration = Duration::from_secs(3);
/// How long a call waits for its answer.
const ANSWERED_WITHIN: Duration = Duration::from_secs(100);
/// A router forgets an address that nothing was sent from for some time.
const KEEP_OPEN: Duration = Duration::from_secs(20);
const CONNECTED_WITHIN: Duration = Duration::from_secs(30);
const FIRST_PAUSE: Duration = Duration::from_secs(60);
const LONGEST_PAUSE: Duration = Duration::from_secs(30 * 60);
/// How often GitHub is asked whether the introduction behind an open
/// connection still stands.
const CHECK: Duration = Duration::from_secs(60 * 60);
/// A computer that sent what does not belong here is left alone for longer.
const AFTER_REFUSAL: Duration = Duration::from_secs(10 * 60);
/// Letters of one computer that are opened in a minute.
const LETTERS_IN_A_MINUTE: usize = 4;

const CALL: &str = "call";
const ANSWER: &str = "answer";

/// What a line needs from the computer it is on.
pub trait Place: Send + Sync + 'static {
    /// Fresh sockets, where they can be reached, and this computer's own
    /// addresses.
    fn sockets(
        &self,
    ) -> impl Future<Output = io::Result<(HostSockets, Vec<Candidate>, Vec<IpAddr>)>> + Send;
    /// Keep the way in open for an answer that is on its way.
    fn keep_open(&self, sockets: &HostSockets) -> impl Future<Output = ()>;
    /// The SDP of another computer with only the addresses to try.
    fn reachable(&self, sdp: &str, here: &[IpAddr]) -> String {
        only_reachable(sdp, here)
    }
    /// Whether the comment that introduced a computer still stands on GitHub
    /// as its author wrote it. Blocks.
    fn stands(&self, comment: &str) -> Result<bool, String>;
}

pub struct Line<P> {
    pub root: PathBuf,
    /// The account of this person.
    pub me: String,
    /// GitHub's id of the repository.
    pub repository: String,
    pub letters: Arc<LetterBox>,
    pub place: Arc<P>,
    others: HashMap<Other, With>,
}

/// Where this computer stands with another one.
struct With {
    state: State,
    /// It is not called again before that.
    after: Instant,
    pause: Duration,
    /// It asked to be connected, in a letter that came too late.
    wants: bool,
    /// The two computers reached each other in the open connection.
    reached: Rc<Cell<bool>>,
    /// So one of the two clocks may be wrong.
    came_late: bool,
    /// Letters that were opened in the minute since.
    opened: (Instant, usize),
    /// Its letters are not looked at before that.
    unheard_until: Instant,
    /// When GitHub last said that it may be connected.
    checked: Instant,
}

impl Drop for With {
    fn drop(&mut self) {
        // The connection does not outlast whoever would end it.
        if let State::Open(task) = &self.state {
            task.abort();
        }
    }
}

enum State {
    Quiet,
    Calling(Box<Waits>),
    Open(JoinHandle<End>),
}

struct Waits {
    calling: Calling,
    sockets: HostSockets,
    here: Vec<IpAddr>,
    called: Called,
    until: Instant,
    kept_open: Instant,
}

impl With {
    fn new() -> Self {
        Self {
            state: State::Quiet,
            after: Instant::now(),
            pause: FIRST_PAUSE,
            wants: false,
            reached: Rc::default(),
            came_late: false,
            opened: (Instant::now(), 0),
            unheard_until: Instant::now(),
            checked: Instant::now(),
        }
    }

    fn rest(&mut self) {
        self.state = State::Quiet;
        self.after = Instant::now() + self.pause;
        self.pause = (self.pause * 2).min(LONGEST_PAUSE);
    }

    fn may_open(&mut self) -> bool {
        if self.opened.0.elapsed() > Duration::from_secs(60) {
            self.opened = (Instant::now(), 0);
        }
        self.opened.1 += 1;
        self.opened.1 <= LETTERS_IN_A_MINUTE
    }
}

fn name(to: &Other, from: &Other, kind: &str) -> String {
    format!("{}/{}/{kind}", to.place(), from.place())
}

fn seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_secs())
}

/// The part of a connection that phones use to name their PC. Two computers
/// know each other by their keys instead.
fn nobody() -> HostBinding {
    HostBinding::new(&Uuid::new_v4().to_string(), "https://gwt.invalid").expect("a valid address")
}

impl<P: Place> Line<P> {
    pub fn new(
        root: PathBuf,
        me: String,
        repository: String,
        letters: LetterBox,
        place: Arc<P>,
    ) -> Self {
        Self {
            root,
            me,
            repository,
            letters: Arc::new(letters),
            place,
            others: HashMap::new(),
        }
    }

    /// Look once. Gives how long to wait before the next look.
    pub async fn turn(&mut self, keyring: &mut Keyring) -> io::Result<Duration> {
        let known = agreement::computers(&self.root, UtcTimestamp::now())?;
        // Dropping one that calls closes its socket. One that talks asks for
        // itself, and says goodbye.
        self.others
            .retain(|other, with| matches!(with.state, State::Open(_)) || known.contains(other));
        for other in &known {
            self.with(other);
        }
        self.note_the_ended().await;
        self.keep_ways_open().await;
        self.check_the_open(&known).await;
        self.read_letters(keyring, &known).await;
        for other in &known {
            self.call_when_needed(keyring, other).await;
        }
        let expects = |with: &With| matches!(with.state, State::Calling(_));
        Ok(if self.others.values().any(expects) {
            LOOK_FOR_ANSWER
        } else {
            LOOK
        })
    }

    async fn note_the_ended(&mut self) {
        for with in self.others.values_mut() {
            match &mut with.state {
                State::Open(task) if task.is_finished() => {
                    if with.reached.get() {
                        with.pause = FIRST_PAUSE;
                    }
                    match task.await {
                        Ok(End::Silence) => {
                            // The next word may follow at once.
                            with.state = State::Quiet;
                            continue;
                        }
                        Ok(End::Refused(refused)) => {
                            tracing::warn!(%refused, "a direct connection was cut");
                            with.pause = AFTER_REFUSAL;
                        }
                        Ok(end) => tracing::info!(%end, "a direct connection ended"),
                        Err(error) => tracing::warn!(%error, "a direct connection broke off"),
                    }
                    with.rest();
                }
                State::Calling(waits) if Instant::now() > waits.until => with.rest(),
                _ => {}
            }
        }
    }

    async fn keep_ways_open(&mut self) {
        for with in self.others.values_mut() {
            if let State::Calling(waits) = &mut with.state {
                if waits.kept_open.elapsed() > KEEP_OPEN {
                    self.place.keep_open(&waits.sockets).await;
                    waits.kept_open = Instant::now();
                }
            }
        }
    }

    async fn check_the_open(&mut self, known: &[Other]) {
        for other in known {
            let with = self.with(other);
            if !matches!(with.state, State::Open(_)) || with.checked.elapsed() < CHECK {
                continue;
            }
            if let Err(error) = self.still_stands(other).await {
                tracing::info!(%error, "a direct connection was ended");
                let with = self.with(other);
                if let State::Open(task) = &with.state {
                    task.abort();
                }
                with.rest();
            }
        }
    }

    async fn read_letters(&mut self, keyring: &mut Keyring, known: &[Other]) {
        let me = self.here(keyring);
        let mut names = Vec::new();
        for other in known {
            let with = &self.others[other];
            if Instant::now() < with.unheard_until {
                continue;
            }
            if !matches!(with.state, State::Open(_)) {
                names.push(name(&me, other, CALL));
            }
            if matches!(with.state, State::Calling(_)) {
                names.push(name(&me, other, ANSWER));
            }
        }
        let letters = self.letters.clone();
        let waiting = match blocking(move || letters.look(&names)).await {
            Ok(waiting) => waiting,
            Err(error) => {
                tracing::info!(%error, "the letters could not be looked at");
                return;
            }
        };
        for letter in waiting {
            let from = known.iter().find_map(|other| {
                [CALL, ANSWER]
                    .into_iter()
                    .find(|kind| name(&me, other, kind) == letter.name)
                    .map(|kind| (other, kind))
            });
            let Some((other, kind)) = from else { continue };
            if !self.with(other).may_open() {
                continue;
            }
            let letters = self.letters.clone();
            let read = blocking(move || {
                let text = letters.read(&letter, LETTER_BYTES);
                // Read or not, it is of no use to anybody any more.
                letters.remove(&letter.name).and(text)
            });
            match read.await {
                Ok(Some(text)) if kind == CALL => self.read_call(keyring, other, &text).await,
                Ok(Some(text)) => self.read_answer(keyring, other, &text).await,
                Ok(None) => {
                    // gwt writes them all alike. Git cannot tell how long one
                    // is before it has it, so the next ones are not fetched.
                    tracing::warn!("something that is no letter was put in place of one");
                    self.with(other).unheard_until = Instant::now() + AFTER_REFUSAL;
                    let letters = self.letters.clone();
                    if let Err(error) = blocking(move || letters.empty()).await {
                        tracing::warn!(%error, "the letters could not be cleared");
                    }
                }
                Err(error) => tracing::info!(%error, "a letter could not be read"),
            }
        }
    }

    fn here(&self, keyring: &Keyring) -> Other {
        Other {
            account: self.me.clone(),
            computer: keyring.key.id(),
        }
    }

    fn pair<'a>(&'a self, keyring: &'a Keyring, other: &'a Other) -> Pair<'a> {
        Pair {
            key: &keyring.key,
            me: &self.me,
            other,
            repository: &self.repository,
        }
    }

    async fn read_call(&mut self, keyring: &mut Keyring, other: &Other, letter: &[u8]) {
        let pair = Pair {
            key: &keyring.key,
            me: &self.me,
            other,
            repository: &self.repository,
        };
        let called = match pair.read_call(letter, &mut keyring.seen, seconds()) {
            Ok(called) => called,
            Err(error) => {
                if error == LetterError::Expired {
                    // It was written while this computer was away, or one of
                    // the clocks is wrong. Calling back settles both.
                    let with = self.with(other);
                    with.wants = true;
                    with.came_late = true;
                }
                tracing::info!(%error, "a call was not taken");
                return;
            }
        };
        // Both called at once: the one with the smaller number goes on.
        let mine_goes_on = self.here(keyring).place() < other.place();
        if matches!(self.with(other).state, State::Calling(_)) && mine_goes_on {
            return;
        }
        if let Err(error) = self.answer(keyring, other, &called).await {
            tracing::info!(%error, "a call was not answered");
            self.with(other).rest();
        }
    }

    async fn answer(
        &mut self,
        keyring: &Keyring,
        other: &Other,
        called: &Called,
    ) -> Result<(), String> {
        keyring.keep_seen().map_err(text)?;
        self.still_stands(other).await?;
        let (sockets, at, here) = self.place.sockets().await.map_err(text)?;
        let call = &called.call;
        let sdp = self.place.reachable(&call.sdp, &here);
        let now = Instant::now();
        let (peer, sdp) =
            HostWebRtcPeer::accept_offer_at(nobody(), call.connection_id, &sdp, at, now)
                .map_err(text)?;
        let peer = Box::new(peer);
        let (letter, pass) = self
            .pair(keyring, other)
            .write_answer(called, &sdp)
            .map_err(text)?;
        self.put(name(other, &self.here(keyring), ANSWER), letter)
            .await?;
        self.talk(other, peer, sockets, Side::Called(pass));
        Ok(())
    }

    async fn read_answer(&mut self, keyring: &Keyring, other: &Other, letter: &[u8]) {
        let state = std::mem::replace(&mut self.with(other).state, State::Quiet);
        let State::Calling(waits) = state else {
            self.with(other).state = state;
            return;
        };
        let answer = match self.pair(keyring, other).read_answer(&waits.called, letter) {
            Ok(answer) => answer,
            Err(error) => {
                // Somebody else can put a letter there. The real one may come.
                tracing::info!(%error, "an answer was not taken");
                self.with(other).state = State::Calling(waits);
                return;
            }
        };
        let sdp = self.place.reachable(&answer.sdp, &waits.here);
        match waits.calling.answered(&sdp, Instant::now()) {
            Ok(peer) => {
                let side = Side::Caller(answer.pass);
                self.talk(other, Box::new(peer), waits.sockets, side);
            }
            Err(error) => {
                tracing::info!(%error, "an answer was not usable");
                self.with(other).rest();
            }
        }
    }

    async fn call_when_needed(&mut self, keyring: &Keyring, other: &Other) {
        let with = self.with(other);
        let is_time = matches!(with.state, State::Quiet) && Instant::now() >= with.after;
        let wants = with.wants;
        let has_words = || matches!(store::next(&self.root, other), Ok(Some(_)));
        if !is_time || !(wants || has_words()) {
            return;
        }
        if let Err(error) = self.call(keyring, other).await {
            tracing::info!(%error, "another computer was not called");
            self.with(other).rest();
        }
    }

    async fn call(&mut self, keyring: &Keyring, other: &Other) -> Result<(), String> {
        self.still_stands(other).await?;
        let (sockets, at, here) = self.place.sockets().await.map_err(text)?;
        let connection_id = Uuid::new_v4();
        let (calling, sdp) =
            HostWebRtcPeer::call(nobody(), connection_id, at, Instant::now()).map_err(text)?;
        let call = Call {
            connection_id,
            at: seconds(),
            sdp,
        };
        let (letter, called) = self.pair(keyring, other).write_call(call).map_err(text)?;
        let waits = Box::new(Waits {
            calling,
            sockets,
            here,
            called,
            until: Instant::now() + ANSWERED_WITHIN,
            kept_open: Instant::now(),
        });
        self.put(name(other, &self.here(keyring), CALL), letter)
            .await?;
        let with = self.with(other);
        with.wants = false;
        with.state = State::Calling(waits);
        Ok(())
    }

    /// GitHub can end what the person agreed to, and never begin it.
    async fn still_stands(&mut self, other: &Other) -> Result<(), String> {
        let person = agreement::person(&self.root, &other.account).map_err(text)?;
        let computers = person.computers.into_iter();
        let known = computers
            .filter(|computer| computer.id == other.computer)
            .map(|computer| computer.comment)
            .next()
            .ok_or("the computer is not known any more")?;
        let place = self.place.clone();
        if blocking(move || place.stands(&known)).await? {
            self.with(other).checked = Instant::now();
            return Ok(());
        }
        agreement::take_back(&self.root, &other.account, &other.computer).map_err(text)?;
        Err("its introduction was edited or removed".into())
    }

    async fn put(&self, name: String, letter: Vec<u8>) -> Result<(), String> {
        let letters = self.letters.clone();
        blocking(move || letters.put(&name, &letter))
            .await
            .map_err(text)
    }

    fn with(&mut self, other: &Other) -> &mut With {
        self.others.entry(other.clone()).or_insert_with(With::new)
    }

    fn talk(&mut self, other: &Other, peer: Box<HostWebRtcPeer>, sockets: HostSockets, side: Side) {
        let between = Between {
            root: self.root.clone(),
            me: self.me.clone(),
            other: other.clone(),
        };
        let reached = Rc::<Cell<bool>>::default();
        let there = reached.clone();
        let task = tokio::task::spawn_local(async move {
            let deadline = Instant::now() + CONNECTED_WITHIN;
            let connection = match Connection::open(peer, sockets, side, deadline).await {
                Ok(connection) => connection,
                Err(error) => return error.into(),
            };
            there.set(true);
            if let Err(error) = agreement::used(&between.root, &between.other, UtcTimestamp::now())
            {
                return error.into();
            }
            carry(connection, &between).await
        });
        let with = self.with(other);
        with.came_late = false;
        with.reached = reached;
        with.state = State::Open(task);
    }

    /// Whether something waits for a computer that could be called now.
    pub fn has_words(&self) -> bool {
        let can_be_called =
            |with: &With| matches!(with.state, State::Quiet) && Instant::now() >= with.after;
        self.others.values().any(can_be_called)
            && agreement::computers(&self.root, UtcTimestamp::now()).is_ok_and(|known| {
                known.iter().any(|other| {
                    self.others.get(other).is_some_and(can_be_called)
                        && matches!(store::next(&self.root, other), Ok(Some(_)))
                })
            })
    }

    pub fn connected(&self) -> Vec<Other> {
        self.which(|with| {
            with.reached.get() && matches!(&with.state, State::Open(task) if !task.is_finished())
        })
    }

    pub fn clocks_differ(&self) -> Vec<Other> {
        self.which(|with| with.came_late)
    }

    fn which(&self, is: impl Fn(&With) -> bool) -> Vec<Other> {
        let others = self.others.iter();
        others
            .filter(|(_, with)| is(with))
            .map(|(other, _)| other.clone())
            .collect()
    }
}

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// Git and GitHub answer when they do, and connections go on meanwhile.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    tokio::task::spawn_blocking(work)
        .await
        .expect("the work does not panic")
}

#[cfg(test)]
#[path = "line_tests.rs"]
mod tests;
