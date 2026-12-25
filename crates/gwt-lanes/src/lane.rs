use std::any::Any;
use std::collections::{BTreeMap, VecDeque};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{mpsc, Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use crate::errand::Sender;
use crate::host::Shared;
use crate::reply::Slip;
use crate::work::{EndOf, Request, TagOf};
use crate::{Decider, End, Errand, Event, Keeper, Note, Notice, Outbox, Outcome, Reply, What};

type KeyOf<D> = <<D as Decider>::Notice as Notice>::Key;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    /// Reading the saved records. Orders are accepted and wait.
    Loading,
    Running,
    /// Not serving until [`Lane::resume`]. The records are untouched.
    Halted(String),
    /// Closed for good. No thread of this lane can write any more.
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaneStatus {
    pub lane: String,
    pub phase: Phase,
    /// Goes up each time the lane starts over from its records.
    pub generation: u64,
    pub orders_waiting: usize,
    pub jobs_waiting: usize,
    /// Errands under way, and errands in line for a place.
    pub errands_out: usize,
    pub errands_waiting: usize,
    /// Whether an event is being decided (or freshly loaded records are being
    /// taken over), and whether a job runs, at this moment.
    pub deciding: bool,
    pub storing: bool,
    pub storage_stalled: bool,
}

/// An order that was not accepted, given back to the sender.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused<O> {
    /// Too much is waiting already. Try again later.
    Busy(O),
    StorageStalled(O),
    Halted(O, String),
    Stopped(O),
}

enum Slot<D: Decider> {
    Order(D::Order, Reply<D::Answer>),
    /// The value is in `State::notices`, so a newer one replaces it in place.
    Notice(KeyOf<D>),
    Done(D::Done),
    Back(TagOf<D>, EndOf<D>),
    Stopping,
}

enum Task<J> {
    Load,
    Run(J),
}

struct Busy {
    since: Instant,
    noted: bool,
}

impl Busy {
    fn new(since: Instant) -> Self {
        Self {
            since,
            noted: false,
        }
    }
}

/// One errand from the moment it was asked for until it is back or given up.
/// Whoever removes it from `State::errands` reports its end, exactly once.
enum Trip<E: Errand> {
    Waiting(Request<E>),
    Out { tag: E::Tag, give_up_at: Instant },
}

struct Timer<N> {
    due: Instant,
    notice: N,
}

struct State<D: Decider> {
    phase: Phase,
    generation: u64,
    inbox: VecDeque<Slot<D>>,
    notices: BTreeMap<KeyOf<D>, D::Notice>,
    timers: BTreeMap<KeyOf<D>, Timer<D::Notice>>,
    orders_waiting: usize,
    /// Orders the decisions looked at and may still answer.
    taken: Vec<Arc<Slip<D::Answer>>>,
    tasks: VecDeque<Task<D::Job>>,
    errands: BTreeMap<u64, Trip<D::Errand>>,
    next_errand: u64,
    /// Freshly loaded decisions, waiting for the decision thread to take them.
    loaded: Option<D>,
    deciding: Option<Busy>,
    storing: Option<Busy>,
    storage_stalled: bool,
    faults: VecDeque<Instant>,
    /// `stop` was called: accept nothing new.
    stopping: bool,
    /// The decider has handled `Event::Stopping`, or never will.
    wound_up: bool,
}

/// What a lane lets go of under its lock. Settled outside it, because that runs
/// the senders' code.
struct Leftovers<D: Decider> {
    slots: Vec<Slot<D>>,
    taken: Vec<Arc<Slip<D::Answer>>>,
    errands: Vec<Trip<D::Errand>>,
}

impl<D: Decider> Leftovers<D> {
    fn none() -> Self {
        Self {
            slots: Vec::new(),
            taken: Vec::new(),
            errands: Vec::new(),
        }
    }

    fn settle(self) {
        for slip in &self.taken {
            slip.give_up();
        }
        drop(self.slots);
        drop(self.errands);
    }
}

pub(crate) struct Inner<D: Decider> {
    name: String,
    shared: Arc<Shared>,
    state: Mutex<State<D>>,
    decision_ready: Condvar,
    storage_ready: Condvar,
    stopped: Condvar,
}

/// A handle to one lane. Clones refer to the same lane.
pub struct Lane<D: Decider> {
    inner: Arc<Inner<D>>,
}

impl<D: Decider> Clone for Lane<D> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

/// What the host sees of a lane, whatever its decisions are about.
pub(crate) trait Watched: Send + Sync {
    /// Fires due timers and looks for stuck threads. Returns when to look
    /// again, or `None` if nothing is due.
    fn check(self: Arc<Self>, now: Instant) -> Option<Instant>;
    fn status(&self) -> LaneStatus;
    fn stop(&self);
    fn wait_stopped(&self, until: Instant) -> bool;
}

impl<D: Decider> Lane<D> {
    pub(crate) fn start<K>(
        name: &str,
        keeper: K,
        shared: Arc<Shared>,
    ) -> std::io::Result<(Self, Arc<dyn Watched>)>
    where
        K: Keeper<Decider = D>,
    {
        let inner = Arc::new(Inner {
            name: name.to_owned(),
            shared,
            state: Mutex::new(State {
                phase: Phase::Loading,
                generation: 1,
                inbox: VecDeque::new(),
                notices: BTreeMap::new(),
                timers: BTreeMap::new(),
                orders_waiting: 0,
                taken: Vec::new(),
                tasks: VecDeque::from([Task::Load]),
                errands: BTreeMap::new(),
                next_errand: 0,
                loaded: None,
                deciding: None,
                storing: None,
                storage_stalled: false,
                faults: VecDeque::new(),
                stopping: false,
                wound_up: false,
            }),
            decision_ready: Condvar::new(),
            storage_ready: Condvar::new(),
            stopped: Condvar::new(),
        });
        spawn_decisions(&inner, 1)?;
        let storage = Arc::clone(&inner);
        let spawned = thread::Builder::new()
            .name("lane-storage".into())
            .spawn(move || storage.run_storage(keeper));
        if let Err(error) = spawned {
            inner.close_now();
            return Err(error);
        }
        let watched: Arc<dyn Watched> = inner.clone();
        Ok((Self { inner }, watched))
    }

    /// Sends an order. `receiver` is called exactly once if this returns `Ok`,
    /// on one of the host's threads, so it must not wait: it should only put the
    /// outcome into someone's inbox.
    pub fn ask(
        &self,
        order: D::Order,
        receiver: impl FnOnce(Outcome<D::Answer>) + Send + 'static,
    ) -> Result<(), Refused<D::Order>> {
        let settings = &self.inner.shared.settings;
        let mut state = self.inner.lock();
        if state.stopping || state.phase == Phase::Stopped {
            return Err(Refused::Stopped(order));
        }
        if let Phase::Halted(reason) = &state.phase {
            let reason = reason.clone();
            return Err(Refused::Halted(order, reason));
        }
        if state.storage_stalled {
            return Err(Refused::StorageStalled(order));
        }
        if state.orders_waiting >= settings.orders_waiting
            || state.tasks.len() >= settings.jobs_waiting
        {
            return Err(Refused::Busy(order));
        }
        state.orders_waiting += 1;
        state
            .inbox
            .push_back(Slot::Order(order, Reply::new(receiver)));
        self.inner.decision_ready.notify_all();
        Ok(())
    }

    /// Sends an order and waits for its outcome. Never call this from a
    /// [`Decider`]. `None` means no outcome within `limit`; the order may
    /// still take effect later.
    pub fn ask_and_wait(
        &self,
        order: D::Order,
        limit: Duration,
    ) -> Result<Option<Outcome<D::Answer>>, Refused<D::Order>> {
        let (sender, receiver) = mpsc::channel();
        self.ask(order, move |outcome| {
            let _ = sender.send(outcome);
        })?;
        Ok(receiver.recv_timeout(limit).ok())
    }

    /// Reports a present state. A halted lane keeps the latest one per key and
    /// sees it after it is resumed.
    pub fn notify(&self, notice: D::Notice) {
        let key = notice.key();
        let mut state = self.inner.lock();
        if state.stopping || state.phase == Phase::Stopped {
            return;
        }
        state.put_notice(key, notice);
        self.inner.decision_ready.notify_all();
    }

    pub fn status(&self) -> LaneStatus {
        self.inner.status()
    }

    /// Lets a halted lane start over from its records. Returns whether it was
    /// halted.
    pub fn resume(&self) -> bool {
        let mut state = self.inner.lock();
        if state.stopping || !matches!(state.phase, Phase::Halted(_)) {
            return false;
        }
        state.faults.clear();
        state.generation += 1;
        let spawned = spawn_decisions(&self.inner, state.generation);
        if let Err(error) = spawned {
            state.phase = Phase::Halted(format!("could not start a thread: {error}"));
            return false;
        }
        state.phase = Phase::Loading;
        state.tasks.push_back(Task::Load);
        self.inner.decision_ready.notify_all();
        self.inner.storage_ready.notify_all();
        true
    }

    /// Accepts nothing new, handles what was accepted, runs the remaining jobs
    /// and closes. Does not wait; see [`Lane::wait_stopped`].
    pub fn stop(&self) {
        self.inner.stop();
    }

    /// Whether the lane closed within `limit`.
    pub fn wait_stopped(&self, limit: Duration) -> bool {
        self.inner.wait_stopped(Instant::now() + limit)
    }
}

impl<D: Decider> State<D> {
    fn put_notice(&mut self, key: KeyOf<D>, notice: D::Notice) {
        if self.notices.insert(key.clone(), notice).is_none() {
            self.inbox.push_back(Slot::Notice(key));
        }
    }

    /// Ends this generation: its results, timers, unstarted jobs and unstarted
    /// errands are void. Orders not yet looked at, the latest notices and the
    /// errands that are out carry over.
    fn end_generation(&mut self) -> Leftovers<D> {
        self.generation += 1;
        self.loaded = None;
        self.deciding = None;
        self.timers.clear();
        self.tasks.clear();
        Leftovers {
            slots: self.take_slots(|slot| matches!(slot, Slot::Done(_))),
            taken: std::mem::take(&mut self.taken),
            errands: self.unsent(),
        }
    }

    /// Takes the errands that are still in line. The caller clears the line.
    fn unsent(&mut self) -> Vec<Trip<D::Errand>> {
        let (unsent, out) = std::mem::take(&mut self.errands)
            .into_iter()
            .partition(|(_, trip)| matches!(trip, Trip::Waiting(_)));
        self.errands = out;
        let unsent: BTreeMap<u64, _> = unsent;
        unsent.into_values().collect()
    }

    /// Errands whose end the decisions have not heard yet.
    fn still_out(&self) -> Vec<TagOf<D>> {
        let back = self.inbox.iter().filter_map(|slot| match slot {
            Slot::Back(tag, _) => Some(tag.clone()),
            _ => None,
        });
        let out = self.errands.values().filter_map(|trip| match trip {
            Trip::Out { tag, .. } => Some(tag.clone()),
            Trip::Waiting(_) => None,
        });
        back.chain(out).collect()
    }

    fn remember_taken(&mut self, slip: Arc<Slip<D::Answer>>) {
        if self.taken.len() == self.taken.capacity() {
            self.taken.retain(|slip| slip.is_open());
        }
        self.taken.push(slip);
    }

    fn halt(&mut self, reason: String) -> Vec<Slot<D>> {
        self.phase = Phase::Halted(reason);
        let leftovers = self.take_slots(|slot| matches!(slot, Slot::Order(..)));
        self.orders_waiting = 0;
        if self.stopping {
            self.wound_up = true;
        }
        leftovers
    }

    fn take_slots(&mut self, wanted: impl Fn(&Slot<D>) -> bool) -> Vec<Slot<D>> {
        let (taken, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.inbox)
            .into_iter()
            .partition(wanted);
        self.inbox = kept.into();
        taken
    }

    fn finished(&self) -> bool {
        self.wound_up
            && self.tasks.is_empty()
            && self.storing.is_none()
            && self.deciding.is_none()
            && self.errands.is_empty()
            && (matches!(self.phase, Phase::Halted(_))
                || !self
                    .inbox
                    .iter()
                    .any(|slot| matches!(slot, Slot::Done(_) | Slot::Back(..))))
    }
}

fn spawn_decisions<D: Decider>(inner: &Arc<Inner<D>>, generation: u64) -> std::io::Result<()> {
    let inner = Arc::clone(inner);
    thread::Builder::new()
        .name("lane-decisions".into())
        .spawn(move || inner.run_decisions(generation))
        .map(drop)
}

fn panic_text(panic: Box<dyn Any + Send>) -> String {
    panic
        .downcast_ref::<&str>()
        .map(|text| (*text).to_owned())
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "panic without a message".to_owned())
}

impl<D: Decider> Inner<D> {
    fn lock(&self) -> MutexGuard<'_, State<D>> {
        // No project code runs under this lock, so the state behind a poisoned
        // one is still whole.
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn note(&self, what: What) {
        self.shared.note(Note {
            lane: self.name.clone(),
            what,
        });
    }

    fn run_decisions(self: Arc<Self>, generation: u64) {
        let mut decider: Option<D> = None;
        loop {
            let mut state = self.lock();
            let event = loop {
                if state.generation != generation || state.phase == Phase::Stopped {
                    return;
                }
                if decider.is_none() {
                    if let Some(loaded) = state.loaded.take() {
                        decider = Some(loaded);
                        break Event::Started {
                            still_out: state.still_out(),
                        };
                    }
                } else if let Some(slot) = state.inbox.pop_front() {
                    break match slot {
                        Slot::Order(order, mut reply) => {
                            state.orders_waiting -= 1;
                            state.remember_taken(reply.take());
                            Event::Order(order, reply)
                        }
                        Slot::Notice(key) => match state.notices.remove(&key) {
                            Some(notice) => Event::Notice(notice),
                            None => continue,
                        },
                        Slot::Done(done) => Event::Done(done),
                        Slot::Back(tag, end) => Event::Back(tag, end),
                        Slot::Stopping => Event::Stopping,
                    };
                }
                state = self
                    .decision_ready
                    .wait(state)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            };
            let started = Instant::now();
            state.deciding = Some(Busy::new(started));
            drop(state);
            self.shared
                .look_at(started + self.shared.settings.slow_after);

            let was_last = matches!(event, Event::Stopping);
            let mut out = Outbox::new();
            let decided = decider
                .as_mut()
                .map(|decider| catch_unwind(AssertUnwindSafe(|| decider.decide(event, &mut out))));
            if let Some(Err(panic)) = decided {
                self.start_over(generation, What::Panicked(panic_text(panic)));
                return;
            }

            let now = Instant::now();
            let mut state = self.lock();
            if state.generation != generation {
                return;
            }
            state.deciding = None;
            let mut next_timer = None;
            if !state.stopping {
                for (delay, notice) in out.timers {
                    let due = now + delay;
                    next_timer = Some(next_timer.map_or(due, |next: Instant| next.min(due)));
                    state.timers.insert(notice.key(), Timer { due, notice });
                }
            }
            if !out.jobs.is_empty() {
                state.tasks.extend(out.jobs.into_iter().map(Task::Run));
                self.storage_ready.notify_all();
            }
            if was_last {
                state.wound_up = true;
            }
            let errands = !out.errands.is_empty();
            let mut unwanted = Vec::new();
            for request in out.errands {
                unwanted.extend(self.line_up(&mut state, request));
            }
            self.close_if_finished(&mut state);
            drop(state);
            drop(unwanted);
            if let Some(due) = next_timer {
                self.shared.look_at(due);
            }
            if errands {
                self.shared.desk.dispatch();
            }
        }
    }

    /// Puts an errand in line, or sends it straight back. Returns an errand that
    /// will not run, to be dropped outside the lock.
    fn line_up(
        self: &Arc<Self>,
        state: &mut State<D>,
        request: Request<D::Errand>,
    ) -> Option<Request<D::Errand>> {
        if state.wound_up {
            return Some(request);
        }
        let id = state.next_errand;
        let sender: Arc<dyn Sender> = self.clone();
        if state.stopping || !self.shared.desk.line_up(&self.name, sender, id) {
            state
                .inbox
                .push_back(Slot::Back(request.tag.clone(), End::NotStarted));
            return Some(request);
        }
        state.next_errand += 1;
        state.errands.insert(id, Trip::Waiting(request));
        None
    }

    fn run_storage<K>(self: Arc<Self>, mut keeper: K)
    where
        K: Keeper<Decider = D>,
    {
        loop {
            let mut state = self.lock();
            let (generation, task) = loop {
                if state.phase == Phase::Stopped {
                    return;
                }
                if let Some(task) = state.tasks.pop_front() {
                    break (state.generation, task);
                }
                state = self
                    .storage_ready
                    .wait(state)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            };
            let started = Instant::now();
            state.storing = Some(Busy::new(started));
            drop(state);
            self.shared
                .look_at(started + self.shared.settings.slow_after);

            enum Result<D: Decider> {
                Loaded(std::result::Result<D, String>),
                Ran(D::Done),
            }
            let result = catch_unwind(AssertUnwindSafe(|| match task {
                Task::Load => Result::Loaded(keeper.load()),
                Task::Run(job) => Result::<D>::Ran(keeper.run(job)),
            }));

            let mut state = self.lock();
            state.storing = None;
            let recovered = std::mem::take(&mut state.storage_stalled);
            let current = state.generation == generation;
            let mut leftovers = Leftovers::none();
            let mut halted = None;
            let mut panicked = None;
            match result {
                Ok(Result::Loaded(Ok(loaded))) if current => {
                    state.loaded = Some(loaded);
                    state.phase = Phase::Running;
                }
                Ok(Result::Loaded(Err(reason))) if current => {
                    leftovers.slots = state.halt(reason.clone());
                    halted = Some(reason);
                }
                Ok(Result::Ran(done)) if current => state.inbox.push_back(Slot::Done(done)),
                Err(panic) => panicked = Some(panic_text(panic)),
                // A replaced decision asked for this. The work itself is done,
                // and the new generation reads the records after it.
                Ok(_) => {}
            }
            self.decision_ready.notify_all();
            self.close_if_finished(&mut state);
            drop(state);
            leftovers.settle();
            if recovered {
                self.note(What::StorageRecovered);
            }
            if let Some(reason) = halted {
                self.note(What::Halted(reason));
            }
            if let Some(text) = panicked {
                self.start_over(generation, What::Panicked(text));
            }
        }
    }

    /// Replaces `generation` after a fault, or halts the lane if faults keep
    /// coming. Does nothing if that generation is already gone.
    fn start_over(self: &Arc<Self>, generation: u64, why: What) {
        let settings = &self.shared.settings;
        let now = Instant::now();
        let mut halted = None;
        let mut state = self.lock();
        if state.generation != generation || state.phase == Phase::Stopped {
            return;
        }
        let mut leftovers = state.end_generation();
        self.shared.desk.clear(&self.name);
        state.faults.push_back(now);
        while state
            .faults
            .front()
            .is_some_and(|at| now.duration_since(*at) > settings.fault_window)
        {
            state.faults.pop_front();
        }
        let reason = match &why {
            What::Panicked(text) => format!("panicked: {text}"),
            _ => "a decision did not finish".to_owned(),
        };
        if state.stopping {
            halted = Some(format!("{reason} (while stopping)"));
        } else if state.faults.len() >= settings.faults_to_halt {
            halted = Some(format!("{reason} ({} times)", state.faults.len()));
        } else if let Err(error) = spawn_decisions(self, state.generation) {
            halted = Some(format!("could not start a thread: {error}"));
        } else {
            state.phase = Phase::Loading;
            state.tasks.push_back(Task::Load);
        }
        if let Some(reason) = &halted {
            leftovers.slots.extend(state.halt(reason.clone()));
        }
        self.decision_ready.notify_all();
        self.storage_ready.notify_all();
        self.close_if_finished(&mut state);
        drop(state);
        leftovers.settle();
        self.note(why);
        if let Some(reason) = halted {
            self.note(What::Halted(reason));
        }
    }

    fn close_if_finished(&self, state: &mut State<D>) {
        if state.finished() {
            state.phase = Phase::Stopped;
            state.inbox.clear();
            state.notices.clear();
            self.decision_ready.notify_all();
            self.storage_ready.notify_all();
            self.stopped.notify_all();
        }
    }

    fn close_now(&self) {
        let mut state = self.lock();
        state.stopping = true;
        state.phase = Phase::Stopped;
        self.decision_ready.notify_all();
        self.storage_ready.notify_all();
        self.stopped.notify_all();
    }
}

impl<D: Decider> Sender for Inner<D> {
    fn send_out(self: Arc<Self>, id: u64) {
        let desk = &self.shared.desk;
        let mut state = self.lock();
        // Gone if the lane started over or is closing since this got a place.
        let Some(Trip::Waiting(request)) = state.errands.remove(&id) else {
            drop(state);
            desk.give_back(&self.name);
            desk.dispatch();
            return;
        };
        let settings = &self.shared.settings;
        let until = Instant::now() + request.limit.min(settings.errand_longest);
        let give_up_at = until + settings.errand_grace;
        let tag = request.tag;
        state.errands.insert(
            id,
            Trip::Out {
                tag: tag.clone(),
                give_up_at,
            },
        );
        drop(state);
        self.shared.look_at(give_up_at);

        let errand = request.errand;
        let ran = catch_unwind(AssertUnwindSafe(|| errand.run(until)));

        let mut state = self.lock();
        if state.errands.remove(&id).is_none() {
            // Given up. Its place and its end are already dealt with.
            return;
        }
        let (end, panicked) = match ran {
            Ok(report) => (End::Report(report), None),
            Err(panic) => (End::Lost, Some(panic_text(panic))),
        };
        state.inbox.push_back(Slot::Back(tag, end));
        self.decision_ready.notify_all();
        self.close_if_finished(&mut state);
        drop(state);
        if let Some(text) = panicked {
            self.note(What::ErrandPanicked(text));
        }
        desk.give_back(&self.name);
        desk.dispatch();
    }

    fn could_not_start(&self, id: u64) {
        let mut state = self.lock();
        if let Some(Trip::Waiting(request)) = state.errands.remove(&id) {
            state
                .inbox
                .push_back(Slot::Back(request.tag, End::NotStarted));
            self.decision_ready.notify_all();
        }
    }
}

impl<D: Decider> Watched for Inner<D> {
    fn check(self: Arc<Self>, now: Instant) -> Option<Instant> {
        let settings = &self.shared.settings;
        let mut notes = Vec::new();
        let mut give_up = None;
        let mut next: Option<Instant> = None;
        let mut look_at = |at: Instant| next = Some(next.map_or(at, |next| next.min(at)));

        let mut state = self.lock();
        let due: Vec<_> = state
            .timers
            .iter()
            .filter(|(_, timer)| timer.due <= now)
            .map(|(key, _)| key.clone())
            .collect();
        for key in due {
            if let Some(timer) = state.timers.remove(&key) {
                state.put_notice(key, timer.notice);
                self.decision_ready.notify_all();
            }
        }
        for timer in state.timers.values() {
            look_at(timer.due);
        }

        let generation = state.generation;
        if let Some(busy) = &mut state.deciding {
            let spent = now.saturating_duration_since(busy.since);
            if spent >= settings.stuck_after {
                give_up = Some(generation);
            } else if spent >= settings.slow_after {
                if !busy.noted {
                    busy.noted = true;
                    notes.push(What::DecisionSlow);
                }
                look_at(busy.since + settings.stuck_after);
            } else {
                look_at(busy.since + settings.slow_after);
            }
        }
        let mut stalled = false;
        if let Some(busy) = &mut state.storing {
            let spent = now.saturating_duration_since(busy.since);
            if spent >= settings.stuck_after {
                stalled = true;
            } else if spent >= settings.slow_after {
                if !busy.noted {
                    busy.noted = true;
                    notes.push(What::StorageSlow);
                }
                look_at(busy.since + settings.stuck_after);
            } else {
                look_at(busy.since + settings.slow_after);
            }
        }
        if stalled && !state.storage_stalled {
            state.storage_stalled = true;
            notes.push(What::StorageStalled);
        }

        let mut lost = Vec::new();
        for (id, trip) in &state.errands {
            if let Trip::Out { give_up_at, .. } = trip {
                if *give_up_at <= now {
                    lost.push(*id);
                } else {
                    look_at(*give_up_at);
                }
            }
        }
        for id in &lost {
            if let Some(Trip::Out { tag, .. }) = state.errands.remove(id) {
                state.inbox.push_back(Slot::Back(tag, End::Lost));
            }
        }
        if !lost.is_empty() {
            self.decision_ready.notify_all();
            self.close_if_finished(&mut state);
        }
        drop(state);

        for _ in &lost {
            self.shared.desk.give_back(&self.name);
            self.note(What::ErrandLost);
            if self.shared.gave_up_a_thread() {
                self.note(What::RestartHost);
            }
        }
        if !lost.is_empty() {
            self.shared.desk.dispatch();
        }

        for what in notes {
            self.note(what);
        }
        if let Some(generation) = give_up {
            self.start_over(generation, What::DecisionReplaced);
            if self.shared.gave_up_a_thread() {
                self.note(What::RestartHost);
            }
        }
        next
    }

    fn status(&self) -> LaneStatus {
        let state = self.lock();
        let errands_waiting = state
            .errands
            .values()
            .filter(|trip| matches!(trip, Trip::Waiting(_)))
            .count();
        LaneStatus {
            lane: self.name.clone(),
            phase: state.phase.clone(),
            generation: state.generation,
            orders_waiting: state.orders_waiting,
            jobs_waiting: state.tasks.len(),
            errands_out: state.errands.len() - errands_waiting,
            errands_waiting,
            deciding: state.deciding.is_some() || state.loaded.is_some(),
            storing: state.storing.is_some(),
            storage_stalled: state.storage_stalled,
        }
    }

    fn stop(&self) {
        let mut state = self.lock();
        if state.stopping {
            return;
        }
        state.stopping = true;
        state.timers.clear();
        // Closing starts nothing new outside.
        self.shared.desk.clear(&self.name);
        let mut unwanted = Vec::new();
        for trip in state.unsent() {
            if let Trip::Waiting(request) = trip {
                state
                    .inbox
                    .push_back(Slot::Back(request.tag, End::NotStarted));
                unwanted.push(request.errand);
            }
        }
        if matches!(state.phase, Phase::Halted(_)) {
            state.wound_up = true;
        } else {
            state.inbox.push_back(Slot::Stopping);
        }
        self.decision_ready.notify_all();
        self.close_if_finished(&mut state);
        drop(state);
        drop(unwanted);
    }

    fn wait_stopped(&self, until: Instant) -> bool {
        let mut state = self.lock();
        while state.phase != Phase::Stopped {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            state = self
                .stopped
                .wait_timeout(state, left)
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .0;
        }
        true
    }
}
