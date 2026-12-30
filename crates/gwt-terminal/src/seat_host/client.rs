//! The owner's side of a seat host, shaped as a `portable_pty` PTY.

use std::{
    fmt,
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::{net::UnixStream, process::CommandExt},
    path::Path,
    process::Stdio,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Condvar, Mutex, PoisonError,
    },
    thread,
    time::{Duration, Instant},
};

use portable_pty::{ChildKiller, ExitStatus, MasterPty, PtySize};

use super::{
    protocol::{
        read_frame, read_json, write_frame, write_json, ControlReply, ControlRequest, Hello,
        LaunchReply, LaunchRequest, Reply, Role, SeatExit, SeatRecord, Welcome, FRAME_DATA,
        FRAME_EOF, LAUNCH_REPLY_PREFIX, MAX_DATA_FRAME, SEAT_HOST_PROTOCOL,
    },
    SeatHostLaunch,
};
use crate::pty::{ProcessGroup, SpawnConfig};

/// A control request must never hold its caller, the project's event loop,
/// for long. A host that misses this is treated as failing.
const CONTROL_TIMEOUT: Duration = Duration::from_secs(2);
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(15);
const LOST_TREE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, thiserror::Error)]
pub enum SeatHostError {
    /// No child was started, so the caller may open the PTY itself.
    #[error("seat host is unavailable: {0}")]
    Unavailable(String),
    /// The host refused the command.
    #[error("{reason}")]
    Refused { reason: String, attempted: bool },
    /// The seat was refused or failed after its host started.
    #[error("{0}")]
    Failed(String),
}

/// An owner's connection to one live seat host.
pub struct SeatHostConnection {
    link: Arc<Link>,
}

struct Link {
    record: SeatRecord,
    owner: String,
    control: Mutex<UnixStream>,
    next_request: AtomicU64,
    size: Mutex<PtySize>,
    exit: Arc<ExitCell>,
    /// Leave the seat running when this connection ends.
    detached: AtomicBool,
    /// What the previous owner left for this one.
    note: Option<String>,
}

#[derive(Default)]
struct ExitCell {
    status: Mutex<Option<ExitStatus>>,
    changed: Condvar,
    /// The connection is being closed from this side.
    closing: AtomicBool,
}

impl ExitCell {
    fn publish(&self, status: ExitStatus) {
        *self.status.lock().unwrap_or_else(PoisonError::into_inner) = Some(status);
        self.changed.notify_all();
    }

    fn get(&self) -> Option<ExitStatus> {
        self.status
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// End a seat that started although its launch is reported as failed. Nobody
/// will see its agent, and its host would keep the exit status for an owner
/// that never comes. The folder can already belong to the next launch.
fn end_unseen_seat(dir: &Path, host_pid: u32, child_pid: u32) {
    let ended = SeatRecord::load(dir)
        .ok()
        .filter(|record| record.host_pid == host_pid)
        .is_some_and(|record| super::end_unusable_seat(dir, &record).is_ok());
    if !ended {
        // Dropping the captured group ends it.
        drop(ProcessGroup::attach(child_pid));
    }
}

impl SeatHostConnection {
    /// Start a host for a new seat and attach to it.
    pub fn launch(launch: &SeatHostLaunch, config: SpawnConfig) -> Result<Self, SeatHostError> {
        Self::launch_within(launch, config, LAUNCH_TIMEOUT)
    }

    /// [`Self::launch`] with the time the host has to answer.
    #[doc(hidden)]
    pub fn launch_within(
        launch: &SeatHostLaunch,
        config: SpawnConfig,
        timeout: Duration,
    ) -> Result<Self, SeatHostError> {
        let unavailable = |error: String| SeatHostError::Unavailable(error);
        let socket =
            gwt_core::daemon::resolve_daemon_socket_path(&launch.dir.join(SeatRecord::FILE_NAME))
                .map_err(|error| unavailable(error.to_string()))?
                .path;
        let request = LaunchRequest {
            protocol: SEAT_HOST_PROTOCOL,
            seat_id: launch.seat_id.clone(),
            dir: launch.dir.clone(),
            socket,
            token: uuid::Uuid::new_v4().simple().to_string(),
            labels: launch.labels.clone(),
            orphan_grace_ms: launch
                .orphan_grace
                .map(|grace| u64::try_from(grace.as_millis()).unwrap_or(u64::MAX)),
            config,
        };
        let body = serde_json::to_vec(&request).map_err(|error| unavailable(error.to_string()))?;
        // Unix only, with an absolute program. The agent must inherit the same
        // environment as under a local PTY, which a hidden command would scrub.
        #[allow(clippy::disallowed_methods)]
        let mut command = std::process::Command::new(&launch.program);
        command
            .args(&launch.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        // SAFETY: only async-signal-safe calls run between fork and exec. The
        // host gets its own session, and the intermediate process ends at
        // once so that no owner ever has to reap the host.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(io::Error::last_os_error());
                }
                match libc::fork() {
                    -1 => Err(io::Error::last_os_error()),
                    0 => Ok(()),
                    _ => libc::_exit(0),
                }
            });
        }
        let mut starter = command
            .spawn()
            .map_err(|error| unavailable(format!("start {}: {error}", launch.program.display())))?;
        let stdin = starter.stdin.take();
        let stdout = starter.stdout.take();
        let _ = starter.wait();
        let (Some(mut stdin), Some(stdout)) = (stdin, stdout) else {
            return Err(unavailable("seat host has no launch pipes".into()));
        };
        stdin
            .write_all(&body)
            .map_err(|error| unavailable(format!("send seat launch request: {error}")))?;
        drop(stdin);
        // The pipe has no read timeout. A helper keeps the caller bounded.
        // Set by whichever comes first: the reply, or the caller giving up. A
        // seat that starts after that has nobody to see it, so it is ended.
        let settled = Arc::new(AtomicBool::new(false));
        let answered = Arc::clone(&settled);
        let dir = launch.dir.clone();
        let (sender, receiver) = std::sync::mpsc::channel();
        thread::spawn(move || {
            let reply = BufReader::new(stdout).lines().find_map(|line| match line {
                Ok(line) => line
                    .strip_prefix(LAUNCH_REPLY_PREFIX)
                    .map(|reply| Ok(reply.to_string())),
                Err(error) => Some(Err(error)),
            });
            if !answered.swap(true, Ordering::SeqCst) {
                let _ = sender.send(reply.transpose());
            } else if let Some(Ok(line)) = reply {
                if let Ok(LaunchReply::Ready {
                    host_pid,
                    child_pid,
                }) = serde_json::from_str(&line)
                {
                    end_unseen_seat(&dir, host_pid, child_pid);
                }
            }
        });
        let line = match receiver.recv_timeout(timeout) {
            Ok(line) => Some(line),
            Err(_) if settled.swap(true, Ordering::SeqCst) => receiver.recv().ok(),
            Err(_) => None,
        };
        let line = line
            .ok_or_else(|| SeatHostError::Failed("seat host did not report its start".into()))?
            .map_err(|error| SeatHostError::Failed(format!("read seat host start: {error}")))?;
        let Some(line) = line else {
            return Err(unavailable("seat host ended before its start".into()));
        };
        match serde_json::from_str(&line) {
            Ok(LaunchReply::Ready {
                host_pid,
                child_pid,
            }) => Self::attach(&launch.dir).inspect_err(|_| {
                // The caller will treat this launch as failed.
                end_unseen_seat(&launch.dir, host_pid, child_pid);
            }),
            Ok(LaunchReply::Failed { reason, attempted }) => {
                Err(SeatHostError::Refused { reason, attempted })
            }
            Err(error) => Err(SeatHostError::Failed(format!(
                "decode seat host start: {error}"
            ))),
        }
    }

    /// Attach to the seat recorded in `dir`.
    pub fn attach(dir: &Path) -> Result<Self, SeatHostError> {
        let record = SeatRecord::load(dir)
            .map_err(|error| SeatHostError::Failed(format!("read seat record: {error}")))?;
        let owner = uuid::Uuid::new_v4().simple().to_string();
        let failed = |error: io::Error| SeatHostError::Failed(format!("attach to seat: {error}"));
        let (mut control, welcome) = connect(&record, Role::Control, &owner).map_err(failed)?;
        control
            .set_read_timeout(Some(CONTROL_TIMEOUT))
            .and_then(|()| control.set_write_timeout(Some(CONTROL_TIMEOUT)))
            .map_err(failed)?;
        let note = read_json::<ControlReply>(&mut control)
            .map_err(failed)?
            .note;
        let (watch, _) = connect(&record, Role::Watch, &owner).map_err(failed)?;
        let exit = Arc::new(ExitCell::default());
        let observed = Arc::clone(&exit);
        let child_pid = record.child_pid;
        let (captured, capture) = std::sync::mpsc::channel();
        thread::Builder::new()
            .name("seat-watch".into())
            .spawn(move || {
                // Capture the tree while the host lives: this is the only
                // authority left over the seat's processes once it is gone.
                // Only this thread holds it, because dropping it ends them.
                match ProcessGroup::attach(child_pid) {
                    Ok(group) => {
                        let _ = captured.send(Ok(()));
                        watch_exit(watch, &observed, group);
                    }
                    Err(error) => {
                        let _ = captured.send(Err(error));
                    }
                }
            })
            .map_err(failed)?;
        capture
            .recv()
            .map_err(|_| SeatHostError::Failed("seat watcher ended early".into()))?
            .map_err(|error| SeatHostError::Failed(format!("capture seat processes: {error}")))?;
        Ok(Self {
            link: Arc::new(Link {
                record,
                owner,
                control: Mutex::new(control),
                next_request: AtomicU64::new(1),
                size: Mutex::new(PtySize {
                    rows: welcome.rows,
                    cols: welcome.cols,
                    pixel_width: 0,
                    pixel_height: 0,
                }),
                exit,
                detached: AtomicBool::new(false),
                note,
            }),
        })
    }

    /// What the previous owner recorded with [`crate::PtyHandle::note_seat`].
    pub fn note(&self) -> Option<&str> {
        self.link.note.as_deref()
    }

    /// The exit status of a seat that ended while it had no owner.
    pub fn exit(&self) -> Option<ExitStatus> {
        self.link.exit.get()
    }

    /// End a seat that cannot be taken over.
    pub fn end(self) -> io::Result<()> {
        self.link.request(|id| ControlRequest::Release { id })
    }

    pub fn record(&self) -> &SeatRecord {
        &self.link.record
    }

    /// Size of the live PTY.
    pub fn size(&self) -> PtySize {
        *self
            .link
            .size
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn seat(&self) -> SeatLink {
        SeatLink(Arc::clone(&self.link))
    }

    pub(crate) fn into_parts(
        self,
    ) -> (
        Box<dyn MasterPty + Send>,
        Box<dyn portable_pty::Child + Send>,
    ) {
        (
            Box::new(RemoteMaster(Arc::clone(&self.link))),
            Box::new(RemoteChild(self.link)),
        )
    }
}

/// Keeps the ability to leave the seat running, without owning its PTY.
#[derive(Clone)]
pub(crate) struct SeatLink(Arc<Link>);

impl SeatLink {
    /// Whether the seat goes on running when its last handle is dropped.
    pub(crate) fn set_detached(&self, detached: bool) {
        self.0.detached.store(detached, Ordering::Release);
    }

    /// Leave the seat running and give up every connection to it, so that the
    /// host does not wait for this owner's readers.
    pub(crate) fn leave(&self) {
        self.set_detached(true);
        self.0.exit.closing.store(true, Ordering::Release);
        let control = self
            .0
            .control
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let _ = control.shutdown(std::net::Shutdown::Both);
    }

    /// Tell the host that its seat is being ended on purpose.
    pub(crate) fn announce_end(&self) {
        if let Err(error) = self.0.post(|id| ControlRequest::End { id }) {
            tracing::debug!(target: "gwt::pty", %error, "seat host was already gone at its end");
        }
    }

    pub(crate) fn record(&self) -> &SeatRecord {
        &self.0.record
    }

    pub(crate) fn note(&self, note: String) -> io::Result<()> {
        self.0.post(|_| ControlRequest::Note { note })
    }
}

fn connect(record: &SeatRecord, role: Role, owner: &str) -> io::Result<(UnixStream, Welcome)> {
    let mut stream = UnixStream::connect(&record.socket)?;
    stream.set_read_timeout(Some(CONTROL_TIMEOUT))?;
    write_json(
        &mut stream,
        &Hello {
            protocol: SEAT_HOST_PROTOCOL,
            token: record.token.clone(),
            role,
            owner: owner.to_string(),
        },
    )?;
    let welcome: Welcome = read_json(&mut stream)?;
    if let Some(reason) = welcome.refused {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, reason));
    }
    if welcome.seat_id != record.seat_id || welcome.child_pid != record.child_pid {
        return Err(io::Error::other("the socket belongs to another seat"));
    }
    stream.set_read_timeout(None)?;
    Ok((stream, welcome))
}

/// Blocks for the whole life of the seat, without polling.
fn watch_exit(mut watch: UnixStream, exit: &ExitCell, mut group: ProcessGroup) {
    match read_json::<SeatExit>(&mut watch) {
        Ok(reported) => {
            group.disarm_termination();
            if let Some(error) = &reported.error {
                tracing::warn!(target: "gwt::pty", %error, "seat host could not observe the exit");
            }
            exit.publish(match reported.signal {
                Some(signal) => ExitStatus::with_signal(&signal),
                None => ExitStatus::with_exit_code(reported.code),
            });
        }
        Err(_) if exit.closing.load(Ordering::Acquire) => group.disarm_termination(),
        Err(error) => {
            // The PTY went away with its host. Nothing can drive this seat any
            // more, so end what is left instead of reporting it as running.
            tracing::error!(target: "gwt::pty", %error, "seat host was lost; ending its seat");
            match group.terminate_and_wait(LOST_TREE_TIMEOUT) {
                Ok(true) => {}
                result => {
                    tracing::error!(target: "gwt::pty", ?result, "seat processes outlived their host")
                }
            }
            exit.publish(ExitStatus::with_signal("seat host lost"));
        }
    }
}

impl Link {
    /// Send without waiting, for callers that must not depend on the host.
    fn post(&self, build: impl FnOnce(u64) -> ControlRequest) -> io::Result<()> {
        let id = self.next_request.fetch_add(1, Ordering::Relaxed);
        let mut control = self.control.lock().unwrap_or_else(PoisonError::into_inner);
        write_json(&mut *control, &build(id))
    }

    fn request(&self, build: impl FnOnce(u64) -> ControlRequest) -> io::Result<()> {
        let id = self.next_request.fetch_add(1, Ordering::Relaxed);
        let mut control = self.control.lock().unwrap_or_else(PoisonError::into_inner);
        write_json(&mut *control, &build(id))?;
        let deadline = Instant::now() + CONTROL_TIMEOUT;
        loop {
            let reply: ControlReply = read_json(&mut *control)?;
            // Skip answers nobody waited for.
            if reply.id == id {
                return reply
                    .error
                    .map_or(Ok(()), |error| Err(io::Error::other(error)));
            }
            if Instant::now() >= deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
        }
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.exit.closing.store(true, Ordering::Release);
    }
}

struct RemoteMaster(Arc<Link>);

impl MasterPty for RemoteMaster {
    fn resize(&self, size: PtySize) -> Result<(), anyhow::Error> {
        self.0.request(|id| ControlRequest::Resize {
            id,
            cols: size.cols,
            rows: size.rows,
        })?;
        *self.0.size.lock().unwrap_or_else(PoisonError::into_inner) = size;
        Ok(())
    }

    fn get_size(&self) -> Result<PtySize, anyhow::Error> {
        Ok(*self.0.size.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn try_clone_reader(&self) -> Result<Box<dyn Read + Send>, anyhow::Error> {
        let (stream, _) = connect(&self.0.record, Role::Output, &self.0.owner)?;
        Ok(Box::new(RemoteReader {
            stream,
            chunk: Vec::new(),
            offset: 0,
            ended: false,
            _link: Arc::clone(&self.0),
        }))
    }

    fn take_writer(&self) -> Result<Box<dyn Write + Send>, anyhow::Error> {
        let (stream, _) = connect(&self.0.record, Role::Input, &self.0.owner)?;
        Ok(Box::new(RemoteWriter {
            stream,
            _link: Arc::clone(&self.0),
        }))
    }

    fn process_group_leader(&self) -> Option<libc::pid_t> {
        None
    }

    fn as_raw_fd(&self) -> Option<std::os::fd::RawFd> {
        None
    }

    fn tty_name(&self) -> Option<std::path::PathBuf> {
        None
    }
}

struct RemoteReader {
    stream: UnixStream,
    chunk: Vec<u8>,
    offset: usize,
    ended: bool,
    _link: Arc<Link>,
}

impl Read for RemoteReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        while self.offset == self.chunk.len() {
            if self.ended {
                return Ok(0);
            }
            match read_frame(&mut self.stream) {
                Ok((FRAME_DATA, chunk)) => {
                    self.chunk = chunk;
                    self.offset = 0;
                }
                Ok((FRAME_EOF, _)) => self.ended = true,
                Ok((kind, _)) => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("unexpected seat output frame {kind}"),
                    ))
                }
                // A lost host closed the PTY, which a local PTY reports as EOF.
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset
                    ) =>
                {
                    self.ended = true;
                }
                Err(error) => return Err(error),
            }
        }
        let read = buffer.len().min(self.chunk.len() - self.offset);
        buffer[..read].copy_from_slice(&self.chunk[self.offset..self.offset + read]);
        self.offset += read;
        Ok(read)
    }
}

struct RemoteWriter {
    stream: UnixStream,
    _link: Arc<Link>,
}

impl Write for RemoteWriter {
    /// Returns once the PTY accepted the bytes, like a write to a local PTY.
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.is_empty() {
            return Ok(0);
        }
        let part = &data[..data.len().min(MAX_DATA_FRAME)];
        write_frame(&mut self.stream, FRAME_DATA, part)?;
        let reply: Reply = read_json(&mut self.stream)?;
        match reply.error {
            Some(error) => Err(io::Error::other(error)),
            None => Ok(part.len()),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct RemoteChild(Arc<Link>);

impl fmt::Debug for RemoteChild {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RemoteChild")
            .field("seat_id", &self.0.record.seat_id)
            .field("pid", &self.0.record.child_pid)
            .finish()
    }
}

impl portable_pty::Child for RemoteChild {
    fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        Ok(self.0.exit.get())
    }

    fn wait(&mut self) -> io::Result<ExitStatus> {
        let exit = &self.0.exit;
        let mut status = exit.status.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(status) = &*status {
                return Ok(status.clone());
            }
            status = exit
                .changed
                .wait(status)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn process_id(&self) -> Option<u32> {
        Some(self.0.record.child_pid)
    }
}

impl ChildKiller for RemoteChild {
    fn kill(&mut self) -> io::Result<()> {
        RemoteKiller(Arc::clone(&self.0)).kill()
    }

    fn clone_killer(&self) -> Box<dyn ChildKiller + Send + Sync> {
        Box::new(RemoteKiller(Arc::clone(&self.0)))
    }
}

/// Ends the host once the owner is done with the seat. The exit status and any
/// remaining output were delivered before the last handle went away.
impl Drop for RemoteChild {
    fn drop(&mut self) {
        if self.0.detached.load(Ordering::Acquire) {
            return;
        }
        if let Err(error) = self.0.request(|id| ControlRequest::Release { id }) {
            tracing::debug!(target: "gwt::pty", %error, "seat host was already gone at release");
        }
    }
}

struct RemoteKiller(Arc<Link>);

impl fmt::Debug for RemoteKiller {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_tuple("RemoteKiller")
            .field(&self.0.record.seat_id)
            .finish()
    }
}

impl ChildKiller for RemoteKiller {
    fn kill(&mut self) -> io::Result<()> {
        self.0.request(|id| ControlRequest::Release { id })
    }

    fn clone_killer(&self) -> Box<dyn ChildKiller + Send + Sync> {
        Box::new(RemoteKiller(Arc::clone(&self.0)))
    }
}
