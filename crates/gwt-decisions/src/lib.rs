//! What the task scheduler decides, apart from how it finds out and how it
//! acts (spec `scheduler-decisions`; the rules are those of spec `scheduler`).
//!
//! Nothing here reads a file, asks the network, looks at a clock or waits. What
//! happened and what time it is come in as values. The answer is a new state,
//! or a refusal that leaves the state as it was. So every rule can be tried out
//! in a test, and the old and the new gwt can be compared on the same input.

#![forbid(unsafe_code)]

mod failure;
mod pick;
mod work;

pub use failure::{Cause, Ending, Refusal};
pub use pick::{pick, start_waits, Candidate, Picked, StartWait, Why};
pub use work::{By, NotNow, Phase, Settings, Tell, Work};

/// The number of an Issue.
pub type Issue = u64;

/// Seconds since 1970, as given by whoever asks.
pub type Moment = u64;
