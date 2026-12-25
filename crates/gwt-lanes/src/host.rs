use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::errand::Desk;
use crate::lane::Watched;
use crate::{Keeper, Lane, LaneStatus, Note, Phase};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// Orders a lane holds before it answers `Busy`.
    pub orders_waiting: usize,
    /// Storage jobs a lane may have waiting before it answers `Busy`.
    pub jobs_waiting: usize,
    pub slow_after: Duration,
    pub stuck_after: Duration,
    /// This many faults within `fault_window` halt the lane.
    pub faults_to_halt: usize,
    pub fault_window: Duration,
    /// Errands one lane, and all lanes together, may have out at once.
    pub errands_per_lane: usize,
    pub errands_at_once: usize,
    /// Errands a lane may have in line before one comes back `NotStarted`.
    pub errands_waiting: usize,
    /// No errand gets a longer limit than this.
    pub errand_longest: Duration,
    /// What an errand gets beyond its limit to end what it started.
    pub errand_grace: Duration,
    /// This many threads given up, over all lanes, call for a restart of the
    /// process.
    pub given_up_to_restart: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            orders_waiting: 256,
            jobs_waiting: 256,
            slow_after: Duration::from_secs(5),
            stuck_after: Duration::from_secs(30),
            faults_to_halt: 2,
            fault_window: Duration::from_secs(600),
            errands_per_lane: 2,
            errands_at_once: 8,
            errands_waiting: 64,
            errand_longest: Duration::from_secs(600),
            errand_grace: Duration::from_secs(5),
            given_up_to_restart: 3,
        }
    }
}

const NOTHING_DUE: u64 = u64::MAX;

/// What every lane may reach of the host. Lanes never reach each other.
pub(crate) struct Shared {
    pub(crate) settings: Settings,
    pub(crate) desk: Desk,
    on_note: Box<dyn Fn(Note) + Send + Sync>,
    given_up: AtomicUsize,
    started: Instant,
    /// When the watch must look again, in milliseconds after `started`.
    next_look: AtomicU64,
    watch: Mutex<Option<thread::Thread>>,
    closed: AtomicBool,
}

impl Shared {
    pub(crate) fn note(&self, note: Note) {
        // The owner's code must not take a lane down with it.
        let _ = catch_unwind(AssertUnwindSafe(|| (self.on_note)(note)));
    }

    /// Asks the watch to look no later than `at`. Wakes it only if it would
    /// otherwise look later, so steady work causes one wake-up per
    /// `slow_after`, not one per event.
    pub(crate) fn look_at(&self, at: Instant) {
        // Rounded up, so that the watch never arrives just before it is due.
        let millis = at.saturating_duration_since(self.started).as_millis() as u64 + 1;
        if self.next_look.fetch_min(millis, Ordering::SeqCst) > millis {
            self.wake();
        }
    }

    fn wake(&self) {
        if let Some(watch) = lock(&self.watch).as_ref() {
            watch.unpark();
        }
    }

    /// Counts one thread that cannot be ended. True exactly once, when
    /// the limit is reached.
    pub(crate) fn gave_up_a_thread(&self) -> bool {
        self.given_up.fetch_add(1, Ordering::SeqCst) + 1 == self.settings.given_up_to_restart
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

type Lanes = Arc<Mutex<Vec<Arc<dyn Watched>>>>;

#[derive(Debug)]
pub enum OpenError {
    /// A lane with this name still exists. It may still be writing.
    AlreadyOpen,
    Thread(std::io::Error),
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AlreadyOpen => f.write_str("a lane with this name is still open"),
            Self::Thread(error) => write!(f, "could not start a thread: {error}"),
        }
    }
}

impl std::error::Error for OpenError {}

/// Owns the lanes of one process and the thread that watches them.
pub struct Host {
    shared: Arc<Shared>,
    lanes: Lanes,
    watch: Option<JoinHandle<()>>,
}

impl Host {
    /// `on_note` is called on lane threads and must not wait.
    pub fn new(
        settings: Settings,
        on_note: impl Fn(Note) + Send + Sync + 'static,
    ) -> std::io::Result<Self> {
        let shared = Arc::new(Shared {
            desk: Desk::new(
                settings.errands_per_lane,
                settings.errands_at_once,
                settings.errands_waiting,
            ),
            settings,
            on_note: Box::new(on_note),
            given_up: AtomicUsize::new(0),
            started: Instant::now(),
            next_look: AtomicU64::new(NOTHING_DUE),
            watch: Mutex::new(None),
            closed: AtomicBool::new(false),
        });
        let lanes = Lanes::default();
        let watch = {
            let shared = Arc::clone(&shared);
            let lanes = Arc::clone(&lanes);
            thread::Builder::new()
                .name("lane-watch".into())
                .spawn(move || run_watch(&shared, &lanes))?
        };
        *lock(&shared.watch) = Some(watch.thread().clone());
        Ok(Self {
            shared,
            lanes,
            watch: Some(watch),
        })
    }

    /// Opens a lane. Refuses a name whose earlier lane has not closed, so two
    /// writers can never work on the same records.
    pub fn open<K: Keeper>(&self, name: &str, keeper: K) -> Result<Lane<K::Decider>, OpenError> {
        let mut lanes = lock(&self.lanes);
        lanes.retain(|lane| lane.status().phase != Phase::Stopped);
        if lanes.iter().any(|lane| lane.status().lane == name) {
            return Err(OpenError::AlreadyOpen);
        }
        let (lane, watched) =
            Lane::start(name, keeper, Arc::clone(&self.shared)).map_err(OpenError::Thread)?;
        lanes.push(watched);
        Ok(lane)
    }

    pub fn status(&self) -> Vec<LaneStatus> {
        self.all().iter().map(|lane| lane.status()).collect()
    }

    /// Stops every lane at the same time. Returns the ones that did not close
    /// within `limit`.
    pub fn stop_all(&self, limit: Duration) -> Vec<LaneStatus> {
        let until = Instant::now() + limit;
        let lanes = self.all();
        for lane in &lanes {
            lane.stop();
        }
        lanes
            .iter()
            .filter(|lane| !lane.wait_stopped(until))
            .map(|lane| lane.status())
            .collect()
    }

    /// Looks at every lane as if it were `now`, as the watch thread does.
    #[doc(hidden)]
    pub fn check_at(&self, now: Instant) -> Option<Instant> {
        check(&self.lanes, now)
    }

    fn all(&self) -> Vec<Arc<dyn Watched>> {
        lock(&self.lanes).clone()
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        for lane in self.all() {
            lane.stop();
        }
        self.shared.closed.store(true, Ordering::SeqCst);
        self.shared.wake();
        if let Some(watch) = self.watch.take() {
            let _ = watch.join();
        }
    }
}

fn check(lanes: &Lanes, now: Instant) -> Option<Instant> {
    let lanes = lock(lanes).clone();
    lanes.into_iter().filter_map(|lane| lane.check(now)).min()
}

fn run_watch(shared: &Shared, lanes: &Lanes) {
    while !shared.closed.load(Ordering::SeqCst) {
        let next = shared.next_look.load(Ordering::SeqCst);
        if next == NOTHING_DUE {
            thread::park();
            continue;
        }
        let due = shared.started + Duration::from_millis(next);
        let left = due.saturating_duration_since(Instant::now());
        if !left.is_zero() {
            thread::park_timeout(left);
            continue;
        }
        // Reset before looking: a lane that becomes busy during the look is
        // either seen by it or asks for a new one.
        shared.next_look.store(NOTHING_DUE, Ordering::SeqCst);
        if let Some(at) = check(lanes, Instant::now()) {
            shared.look_at(at);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_watch_sleeps_again_after_looking() {
        let host = Host::new(Settings::default(), |_| {}).unwrap();
        host.shared.look_at(Instant::now());
        while host.shared.next_look.load(Ordering::SeqCst) != NOTHING_DUE {
            thread::yield_now();
        }
    }
}
