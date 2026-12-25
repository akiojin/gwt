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

/// Every seat recorded under `seats`, the parent of the seat directories.
/// A record whose host was killed remains, so attaching to it can fail.
pub fn recorded_seats(seats: &std::path::Path) -> Vec<(PathBuf, SeatRecord)> {
    let Ok(entries) = std::fs::read_dir(seats) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let dir = entry.path();
            let record = SeatRecord::load(&dir).ok()?;
            Some((dir, record))
        })
        .collect()
}

/// Remove the record of a seat whose host was killed and could not clean up.
/// Returns false, and keeps everything, while the host may still run.
#[cfg(unix)]
pub fn forget_lost_seat(dir: &std::path::Path, record: &SeatRecord) -> bool {
    let pid = nix::unistd::Pid::from_raw(record.host_pid as i32);
    let gone = nix::sys::signal::kill(pid, None) == Err(nix::errno::Errno::ESRCH);
    // A reused PID can hide the end of a host, but nobody listens for it.
    let refused = || {
        std::os::unix::net::UnixStream::connect(&record.socket)
            .is_err_and(|error| error.kind() == std::io::ErrorKind::ConnectionRefused)
    };
    if !gone && !refused() {
        return false;
    }
    server::remove_seat_files(dir, &record.socket);
    true
}

/// End a running seat that does not serve this program, because its host
/// speaks another protocol or hangs. The recorded host is stopped only while
/// it is the process that listens on the seat's socket.
#[cfg(unix)]
pub fn end_unusable_seat(dir: &std::path::Path, record: &SeatRecord) -> std::io::Result<()> {
    use std::io::Error;
    let host = std::os::unix::net::UnixStream::connect(&record.socket)?;
    if server::peer_pid(&host)? != record.host_pid {
        return Err(Error::other("another process listens for this seat"));
    }
    let mut seat = crate::pty::ProcessGroup::attach(record.child_pid)
        .map_err(|error| Error::other(error.to_string()))?;
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(record.host_pid as i32),
        nix::sys::signal::Signal::SIGKILL,
    )?;
    let ended = seat
        .terminate_and_wait(Duration::from_secs(5))
        .map_err(|error| Error::other(error.to_string()))?;
    server::remove_seat_files(dir, &record.socket);
    ended
        .then_some(())
        .ok_or_else(|| Error::other("processes of the seat are still running"))
}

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
