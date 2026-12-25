use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

/// Work outside the process, such as a command or a network call. It runs on a
/// thread of its own, so it may wait, but it must not touch the records.
pub trait Errand: Send + 'static {
    /// Tells the decisions which errand came back.
    type Tag: Clone + Send + 'static;
    type Report: Send + 'static;

    fn tag(&self) -> Self::Tag;

    /// The longest it may take once it has started.
    fn limit(&self) -> Duration;

    /// Must end by `until`, and end everything it started with it. A thread
    /// cannot be ended from outside, so one that stays longer is given up.
    fn run(self, until: Instant) -> Self::Report;
}

/// How an errand ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End<R> {
    Report(R),
    /// It never ran. Asking again later is safe.
    NotStarted,
    /// It ran and gave no report. It may or may not have taken effect, so
    /// check before asking again.
    Lost,
}

/// For decisions that send nobody out.
pub enum NoErrand {}

impl Errand for NoErrand {
    type Tag = ();
    type Report = ();

    fn tag(&self) {
        match *self {}
    }

    fn limit(&self) -> Duration {
        match *self {}
    }

    fn run(self, _: Instant) {
        match self {}
    }
}

/// How long to leave a failing errand alone: twice as long after each failure
/// in a row.
#[derive(Debug, Clone)]
pub struct Backoff {
    first: Duration,
    longest: Duration,
    next: Duration,
}

impl Backoff {
    pub fn new(first: Duration, longest: Duration) -> Self {
        Self {
            first,
            longest,
            next: first.min(longest),
        }
    }

    /// The pause to keep after this failure.
    pub fn failed(&mut self) -> Duration {
        let pause = self.next;
        self.next = pause.saturating_mul(2).min(self.longest);
        pause
    }

    pub fn worked(&mut self) {
        self.next = self.first.min(self.longest);
    }
}

/// A lane, as seen by the desk that hands out the places.
pub(crate) trait Sender: Send + Sync {
    /// Runs one errand to its end, on a thread of its own.
    fn send_out(self: Arc<Self>, id: u64);
    fn could_not_start(&self, id: u64);
}

#[derive(Default)]
struct Queue {
    running: usize,
    waiting: VecDeque<(Arc<dyn Sender>, u64)>,
    /// When this lane last got a place, so that equals take turns.
    served: u64,
}

#[derive(Default)]
struct Places {
    running: usize,
    served: u64,
    lanes: BTreeMap<String, Queue>,
}

/// Hands out the places for errands. The only thing lanes share: it is held
/// for a few steps at a time, and no project's code runs meanwhile.
pub(crate) struct Desk {
    per_lane: usize,
    at_once: usize,
    waiting: usize,
    places: Mutex<Places>,
}

impl Desk {
    pub(crate) fn new(per_lane: usize, at_once: usize, waiting: usize) -> Self {
        Self {
            per_lane,
            at_once,
            waiting,
            places: Mutex::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Places> {
        self.places
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Puts an errand in line. False if the lane's line is full.
    pub(crate) fn line_up(&self, lane: &str, sender: Arc<dyn Sender>, id: u64) -> bool {
        let mut places = self.lock();
        let queue = places.lanes.entry(lane.to_owned()).or_default();
        if queue.waiting.len() >= self.waiting {
            return false;
        }
        queue.waiting.push_back((sender, id));
        true
    }

    /// Takes a lane's waiting errands out of the line.
    pub(crate) fn clear(&self, lane: &str) {
        let mut places = self.lock();
        let dropped = places
            .lanes
            .get_mut(lane)
            .map(|queue| std::mem::take(&mut queue.waiting));
        places.forget_if_idle(lane);
        drop(places);
        drop(dropped);
    }

    pub(crate) fn give_back(&self, lane: &str) {
        let mut places = self.lock();
        places.running -= 1;
        if let Some(queue) = places.lanes.get_mut(lane) {
            queue.running -= 1;
        }
        places.forget_if_idle(lane);
    }

    /// Starts as many waiting errands as there are places. Call it without
    /// holding a lane's lock.
    pub(crate) fn dispatch(&self) {
        while let Some((lane, sender, id)) = self.next() {
            let runner = Arc::clone(&sender);
            let spawned = thread::Builder::new()
                .name("lane-errand".into())
                .spawn(move || runner.send_out(id));
            if spawned.is_err() {
                self.give_back(&lane);
                sender.could_not_start(id);
            }
        }
    }

    fn next(&self) -> Option<(String, Arc<dyn Sender>, u64)> {
        let mut places = self.lock();
        if places.running >= self.at_once {
            return None;
        }
        // Whoever has the fewest out goes first, so one busy project cannot
        // keep the others waiting.
        let lane = places
            .lanes
            .iter()
            .filter(|(_, queue)| !queue.waiting.is_empty() && queue.running < self.per_lane)
            .min_by_key(|(_, queue)| (queue.running, queue.served))
            .map(|(lane, _)| lane.clone())?;
        places.served += 1;
        let served = places.served;
        let queue = places.lanes.get_mut(&lane)?;
        let (sender, id) = queue.waiting.pop_front()?;
        queue.running += 1;
        queue.served = served;
        places.running += 1;
        Some((lane, sender, id))
    }
}

impl Places {
    fn forget_if_idle(&mut self, lane: &str) {
        if self
            .lanes
            .get(lane)
            .is_some_and(|queue| queue.running == 0 && queue.waiting.is_empty())
        {
            self.lanes.remove(lane);
        }
    }
}
