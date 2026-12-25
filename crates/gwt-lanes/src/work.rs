use std::time::Duration;

use crate::{End, Errand, Reply};

pub(crate) type TagOf<D> = <<D as Decider>::Errand as Errand>::Tag;
pub(crate) type EndOf<D> = End<<<D as Decider>::Errand as Errand>::Report>;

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
    /// Work outside the process. [`NoErrand`](crate::NoErrand) if there is none.
    type Errand: Errand;

    fn decide(&mut self, event: Event<Self>, out: &mut Outbox<Self>);
}

/// Everything that can reach a [`Decider`].
pub enum Event<D: Decider> {
    /// First event after the records were loaded, also after a restart. Then
    /// `still_out` names the errands an earlier generation sent; their ends
    /// arrive like any other.
    Started {
        still_out: Vec<TagOf<D>>,
    },
    Order(D::Order, Reply<D::Answer>),
    Notice(D::Notice),
    Done(D::Done),
    Back(TagOf<D>, EndOf<D>),
    /// The lane closes. Jobs sent from here still run, errands do not. Ends of
    /// jobs and errands may still follow.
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
    pub(crate) errands: Vec<Request<D::Errand>>,
}

pub(crate) struct Request<E: Errand> {
    pub(crate) tag: E::Tag,
    pub(crate) limit: Duration,
    pub(crate) errand: E,
}

impl<D: Decider> Outbox<D> {
    pub(crate) fn new() -> Self {
        Self {
            jobs: Vec::new(),
            timers: Vec::new(),
            errands: Vec::new(),
        }
    }

    /// Hands work to the storage thread. Jobs run one at a time, in order.
    pub fn job(&mut self, job: D::Job) {
        self.jobs.push(job);
    }

    /// Sends someone out. Errands run side by side and end in any order. Each
    /// one comes back exactly once, as [`Event::Back`], unless the lane starts
    /// over before it began, or it is asked for after [`Event::Stopping`].
    pub fn errand(&mut self, errand: D::Errand) {
        self.errands.push(Request {
            tag: errand.tag(),
            limit: errand.limit(),
            errand,
        });
    }

    /// Delivers `notice` to this lane later. A later call with the same key
    /// replaces it.
    pub fn notify_after(&mut self, delay: Duration, notice: D::Notice) {
        self.timers.push((delay, notice));
    }
}
