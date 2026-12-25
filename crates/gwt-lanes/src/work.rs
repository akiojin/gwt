use std::time::Duration;

use crate::Reply;

/// A statement about the present that replaces an earlier one with the same
/// key, so a lane that falls behind sees only the latest.
pub trait Notice: Send + 'static {
    type Key: Ord + Clone + Send + 'static;
    fn key(&self) -> Self::Key;
}

/// A project's decisions. `decide` must not wait for anything: no files, no
/// network, no commands, no other thread's answer.
pub trait Decider: Send + Sized + 'static {
    /// A request that must not be lost silently.
    type Order: Send + 'static;
    type Answer: Send + 'static;
    type Notice: Notice;
    /// Work for the storage thread, and what comes back from it.
    type Job: Send + 'static;
    type Done: Send + 'static;

    fn decide(&mut self, event: Event<Self>, out: &mut Outbox<Self>);
}

/// Everything that can reach a [`Decider`].
pub enum Event<D: Decider> {
    /// First event after the records were loaded, also after a restart.
    Started,
    Order(D::Order, Reply<D::Answer>),
    Notice(D::Notice),
    Done(D::Done),
    /// Last event before the lane closes. Jobs sent from here still run.
    Stopping,
}

/// The project's records. Runs on the storage thread, so it may wait.
pub trait Keeper: Send + 'static {
    type Decider: Decider;

    /// Reads the saved records. Called at the start and after every restart.
    fn load(&mut self) -> Result<Self::Decider, String>;

    fn run(&mut self, job: <Self::Decider as Decider>::Job) -> <Self::Decider as Decider>::Done;
}

/// What one decision asks for. Nothing in it takes effect until `decide`
/// returns, and nothing at all if the lane was replaced meanwhile.
pub struct Outbox<D: Decider> {
    pub(crate) jobs: Vec<D::Job>,
    pub(crate) timers: Vec<(Duration, D::Notice)>,
}

impl<D: Decider> Outbox<D> {
    pub(crate) fn new() -> Self {
        Self {
            jobs: Vec::new(),
            timers: Vec::new(),
        }
    }

    /// Hands work to the storage thread. Jobs run one at a time, in order.
    pub fn job(&mut self, job: D::Job) {
        self.jobs.push(job);
    }

    /// Delivers `notice` to this lane later. A later call with the same key
    /// replaces it.
    pub fn notify_after(&mut self, delay: Duration, notice: D::Notice) {
        self.timers.push((delay, notice));
    }
}
