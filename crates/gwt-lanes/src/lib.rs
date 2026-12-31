//! Lanes: how one resident process serves many projects without letting one of
//! them stop the others (spec `project-lanes`, Issue #9051).
//!
//! A lane is one project's corner of the process. It has two threads and
//! shares nothing with other lanes:
//!
//! * the **decision thread** runs a [`Decider`]. It takes one event at a time
//!   and never waits: work that takes time leaves as a job, and the result
//!   comes back later as another event.
//! * the **storage thread** runs a [`Keeper`]. It is the only thing that reads
//!   and writes the project's records.
//!
//! Work outside the process goes out as an [`Errand`], each on a thread of its
//! own and with a time limit. The host limits how many are out at once.
//!
//! One further thread, shared by all lanes, fires timers and watches for a
//! lane that stopped moving. It sleeps while nothing is due and nothing is
//! being handled, so idle lanes cost no wake-ups.
//!
//! The host process must be built with `panic = "unwind"` for a lane to
//! survive its own panic. It calls [`abort_outside_lanes`] first, so that any
//! other panic ends it.

#![forbid(unsafe_code)]

mod errand;
mod host;
mod lane;
mod panic;
mod reply;
mod work;

pub use errand::{Backoff, End, Errand, NoErrand};
pub use host::{Host, OpenError, Settings};
pub use lane::{Lane, LaneStatus, Phase, Refused};
pub use panic::abort_outside_lanes;
pub use reply::{Outcome, Reply};
pub use work::{Decider, Event, Keeper, Notice, Outbox};

/// Something the owner of the [`Host`] should record or act on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub lane: String,
    pub what: What,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum What {
    /// One event has been in the decision thread for longer than `slow_after`.
    DecisionSlow,
    /// The decision thread was given up and replaced.
    DecisionReplaced,
    /// One storage job has been running for longer than `slow_after`.
    StorageSlow,
    /// Storage stopped answering. The lane waits; no second writer is started.
    StorageStalled,
    /// Storage answered again after a stall.
    StorageRecovered,
    /// The lane's own code panicked and the lane started over.
    Panicked(String),
    /// The lane stopped until someone resumes it.
    Halted(String),
    /// An errand stayed out past its limit and was given up.
    ErrandLost,
    /// An errand panicked. The lane itself goes on.
    ErrandPanicked(String),
    /// Too many threads were given up. They cannot be ended from
    /// outside, so the process itself should be restarted.
    RestartHost,
}
