//! A small process that owns one seat's PTY outside the daemon (Issue #9051).
//!
//! Today the daemon that spawns an agent also holds its PTY master, so every
//! update or crash of the daemon hangs up the agent. A seat host is a separate
//! process, one per seat, that owns the PTY, keeps the parsed screen and
//! answers terminal queries. The daemon reaches it through a private socket
//! and can go away without taking the seat with it.
//!
//! The daemon keeps using [`crate::PtyHandle`] and [`crate::Pane`]: the client
//! implements the `portable_pty` traits, so input ordering, protected
//! transactions and termination stay in one place for both kinds of seat.
//!
//! The boundary is deliberately narrow (open, read, screen, write, resize,
//! stop, exit status, version) so another implementation can replace it.

pub mod protocol;

#[cfg(unix)]
mod client;
#[cfg(unix)]
mod server;

use std::{path::PathBuf, time::Duration};

#[cfg(unix)]
pub(crate) use client::SeatLink;
#[cfg(unix)]
pub use client::{SeatHostConnection, SeatHostError};
pub use protocol::{SeatRecord, SEAT_HOST_PROTOCOL};
#[cfg(unix)]
pub use server::run_from_stdin;

/// Hidden first argument that selects the seat host role of a gwt binary.
pub const SEAT_HOST_ARG: &str = "__gwt-seat-host";

/// Whether this platform can host seats outside the daemon.
pub const SUPPORTED: bool = cfg!(unix);

/// How to start the host of one new seat.
#[derive(Debug, Clone)]
pub struct SeatHostLaunch {
    /// Executable providing the [`SEAT_HOST_ARG`] role.
    pub program: PathBuf,
    /// Arguments selecting that role. Tests replace them with a harness entry.
    pub args: Vec<String>,
    /// Private directory for this seat's record, socket and log.
    pub dir: PathBuf,
    pub seat_id: String,
    /// Facts the owner needs to recognize the seat after a restart. The host
    /// stores them without reading them.
    pub labels: std::collections::BTreeMap<String, String>,
    /// How long the seat outlives its last owner connection. `None` keeps it
    /// until an owner stops it.
    pub orphan_grace: Option<Duration>,
}
