//! The seat host process: one PTY, its screen, and the sockets serving them.

use std::{
    cell::Cell,
    collections::VecDeque,
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::{
        fd::AsRawFd,
        unix::{
            fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
            net::{UnixListener, UnixStream},
        },
    },
    path::Path,
    sync::{atomic::AtomicBool, Arc, Condvar, Mutex, MutexGuard, PoisonError},
    thread,
    time::{Duration, Instant, SystemTime},
};

use super::protocol::{
    read_frame, read_json, write_frame, write_json, ControlReply, ControlRequest, Hello,
    LaunchReply, LaunchRequest, Reply, Role, SeatExit, SeatRecord, Welcome, FRAME_DATA, FRAME_EOF,
    LAUNCH_REPLY_PREFIX, MAX_DATA_FRAME, SEAT_HOST_PROTOCOL,
};
use crate::{pane::OWNER_QUERY_PREFIX_MAX_BYTES, Pane, PtyHandle};

/// Output one reader may leave unread before it is switched to a snapshot.
const MAX_QUEUED_OUTPUT: usize = 4 * 1024 * 1024;
/// How long a full reader may hold the seat's output back. This keeps the
/// stream lossless for an owner that is merely slow, and keeps the agent
/// running past an owner that is stuck.
const SLOW_READER_GRACE: Duration = Duration::from_secs(2);
const HELLO_TIMEOUT: Duration = Duration::from_secs(5);
/// Shorter than the time an owner waits for the acknowledgement.
const HANDOVER_TIMEOUT: Duration = Duration::from_secs(1);
/// Time for readers to take the last output once the owner released the seat.
const FINAL_DRAIN: Duration = Duration::from_secs(5);
const TREE_EXIT_TIMEOUT: Duration = Duration::from_secs(10);
/// A finished seat keeps its exit status this long for a returning owner.
const EXIT_RETENTION: Duration = Duration::from_secs(24 * 60 * 60);

/// Returns a reader to a blank terminal from any parser state: cancel an
/// unfinished sequence, then reset.
const SCREEN_RESET: &[u8] = b"\x18\x1bc";

struct Subscriber {
    id: u64,
    queue: VecDeque<Arc<[u8]>>,
    queued: usize,
    /// Send the current screen instead of the queue.
    needs_snapshot: bool,
    /// The queue collects output for the first reader before it connects.
    attached: bool,
}

struct SeatState {
    pane: Pane,
    subscribers: Vec<Subscriber>,
    next_subscriber: u64,
    exit: Option<SeatExit>,
    exited_at: Option<Instant>,
    output_ended: bool,
    /// Owner ids holding a control connection.
    owners: Vec<String>,
    unowned_since: Option<Instant>,
    released_at: Option<Instant>,
    /// An owner ordered the end, so nobody will come back for the exit.
    ending: bool,
    note: Option<String>,
}

struct Seat {
    request: LaunchRequest,
    host_pid: u32,
    child_pid: u32,
    state: Mutex<SeatState>,
    changed: Condvar,
    pty: Arc<PtyHandle>,
}

/// Run a seat host described on standard input. Returns when the seat ended.
pub fn run_from_stdin() -> Result<(), String> {
    let mut input = Vec::new();
    io::stdin()
        .read_to_end(&mut input)
        .map_err(|error| format!("read seat launch request: {error}"))?;
    let attempted = Cell::new(false);
    let started = serde_json::from_slice::<LaunchRequest>(&input)
        .map_err(|error| format!("decode seat launch request: {error}"))
        .and_then(|request| start(request, &attempted));
    // The request carries the agent's environment.
    input.fill(0);
    drop(input);
    let reply = match &started {
        Ok((seat, _)) => LaunchReply::Ready {
            host_pid: seat.host_pid,
            child_pid: seat.child_pid,
        },
        Err(reason) => LaunchReply::Failed {
            reason: reason.clone(),
            attempted: attempted.get(),
        },
    };
    let mut line = LAUNCH_REPLY_PREFIX.as_bytes().to_vec();
    serde_json::to_writer(&mut line, &reply).map_err(|error| error.to_string())?;
    line.push(b'\n');
    // An owner that vanished meanwhile is handled like any other lost owner.
    let _ = io::stdout()
        .write_all(&line)
        .and_then(|()| io::stdout().flush());
    let (seat, listener) = started?;
    detach_standard_streams(&seat.request.dir);
    serve(&seat, listener);
    remove_seat_files(&seat.request.dir, &seat.request.socket);
    Ok(())
}

fn start(
    mut request: LaunchRequest,
    attempted: &Cell<bool>,
) -> Result<(Arc<Seat>, UnixListener), String> {
    if request.protocol != SEAT_HOST_PROTOCOL {
        return Err(format!(
            "seat host protocol {SEAT_HOST_PROTOCOL} cannot serve a protocol {} launch",
            request.protocol
        ));
    }
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&request.dir)
        .and_then(|()| {
            std::fs::set_permissions(&request.dir, std::fs::Permissions::from_mode(0o700))
        })
        .map_err(|error| format!("create seat directory: {error}"))?;
    // The host must not pin the directory it was started from, but the child
    // still inherits that directory when the launch names none.
    if request.config.cwd.is_none() {
        request.config.cwd = std::env::current_dir().ok();
    }
    let listener = bind(&request.socket).map_err(|error| format!("bind seat socket: {error}"))?;
    let launched = (|| {
        let pane = Pane::new_with_spawn_config_and_attempt_observer(
            request.seat_id.clone(),
            request.config.clone(),
            || attempted.set(true),
        )
        .map_err(|error| match error {
            crate::TerminalError::PtyCreationFailed { reason } => reason,
            other => other.to_string(),
        })?;
        let pty = pane.shared_pty();
        let child_pid = pty
            .process_id()
            .ok_or("seat child has no process id".to_string())?;
        let host_pid = std::process::id();
        write_record(&request, host_pid, child_pid)
            .map_err(|error| format!("write seat record: {error}"))?;
        Ok::<_, String>((pane, pty, host_pid, child_pid))
    })();
    let (pane, pty, host_pid, child_pid) = match launched {
        Ok(launched) => launched,
        Err(error) => {
            remove_seat_files(&request.dir, &request.socket);
            return Err(error);
        }
    };
    // Only the running child needs the environment from here on.
    request.config.env.clear();
    let _ = std::env::set_current_dir("/");
    let seat = Arc::new(Seat {
        request,
        host_pid,
        child_pid,
        state: Mutex::new(SeatState {
            pane,
            subscribers: vec![Subscriber {
                id: 0,
                queue: VecDeque::new(),
                queued: 0,
                needs_snapshot: false,
                attached: false,
            }],
            next_subscriber: 1,
            exit: None,
            exited_at: None,
            output_ended: false,
            owners: Vec::new(),
            unowned_since: Some(Instant::now()),
            released_at: None,
            ending: false,
            note: None,
        }),
        changed: Condvar::new(),
        pty,
    });
    Ok((seat, listener))
}

fn bind(socket: &Path) -> io::Result<UnixListener> {
    match std::fs::remove_file(socket) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let listener = UnixListener::bind(socket)?;
    std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

fn write_record(request: &LaunchRequest, host_pid: u32, child_pid: u32) -> io::Result<()> {
    let record = SeatRecord {
        protocol: SEAT_HOST_PROTOCOL,
        version: env!("CARGO_PKG_VERSION").to_string(),
        seat_id: request.seat_id.clone(),
        socket: request.socket.clone(),
        token: request.token.clone(),
        host_pid,
        child_pid,
        started_at_ms: SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |at| u64::try_from(at.as_millis()).unwrap_or(u64::MAX)),
        labels: request.labels.clone(),
    };
    let staged = request.dir.join("seat.json.tmp");
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&staged)?;
    file.write_all(&serde_json::to_vec(&record).map_err(io::Error::other)?)?;
    file.sync_all()?;
    std::fs::rename(staged, request.dir.join(SeatRecord::FILE_NAME))
}

/// Remove only what this host created. A directory that holds anything else
/// stays.
pub(super) fn remove_seat_files(dir: &Path, socket: &Path) {
    for path in [
        &dir.join(SeatRecord::FILE_NAME),
        &dir.join("seat.json.tmp"),
        socket,
        &dir.join(HOST_LOG),
    ] {
        let _ = std::fs::remove_file(path);
    }
    let _ = std::fs::remove_dir(dir);
}

const HOST_LOG: &str = "host.log";

fn detach_standard_streams(dir: &Path) {
    let null = OpenOptions::new().read(true).write(true).open("/dev/null");
    let log = OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(dir.join(HOST_LOG));
    let replace = |file: &File, target: i32| {
        // SAFETY: both descriptors are open; dup2 atomically replaces target.
        unsafe { libc::dup2(file.as_raw_fd(), target) };
    };
    if let Ok(null) = &null {
        replace(null, 0);
        replace(null, 1);
    }
    if let Some(log) = log.as_ref().ok().or(null.as_ref().ok()) {
        replace(log, 2);
    }
}

fn serve(seat: &Arc<Seat>, listener: UnixListener) {
    let reader = seat.pty.reader();
    let output = Arc::clone(seat);
    thread::spawn(move || match reader {
        Ok(reader) => output.pump_output(reader),
        Err(error) => {
            eprintln!("seat output reader is unavailable: {error}");
            output.end_output();
        }
    });
    let child = Arc::clone(seat);
    thread::spawn(move || child.observe_exit());
    let accept = Arc::clone(seat);
    thread::spawn(move || {
        for stream in listener.incoming() {
            match stream {
                Ok(stream) => {
                    let seat = Arc::clone(&accept);
                    thread::spawn(move || {
                        if let Err(error) = seat.serve_connection(stream) {
                            // A leaving owner ends its connections this way.
                            if error.kind() == io::ErrorKind::PermissionDenied {
                                eprintln!("refused seat connection: {error}");
                            }
                        }
                    });
                }
                Err(error) => {
                    eprintln!("accept seat connection: {error}");
                    thread::sleep(Duration::from_millis(100));
                }
            }
        }
    });
    seat.supervise();
}

impl Seat {
    fn lock(&self) -> MutexGuard<'_, SeatState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait<'a>(
        &self,
        state: MutexGuard<'a, SeatState>,
        timeout: Option<Duration>,
    ) -> MutexGuard<'a, SeatState> {
        match timeout {
            Some(timeout) => {
                self.changed
                    .wait_timeout(state, timeout)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0
            }
            None => self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner),
        }
    }

    fn pump_output(&self, mut reader: Box<dyn Read + Send>) {
        // A withheld query prefix can join the next chunk.
        let mut buffer = [0u8; MAX_DATA_FRAME - OWNER_QUERY_PREFIX_MAX_BYTES];
        let active = AtomicBool::new(true);
        loop {
            let read = match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(read) => read,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => {
                    eprintln!("read seat output: {error}");
                    break;
                }
            };
            let replies = {
                let mut state = self.lock();
                let output = state.pane.process_owner_output(&buffer[..read]);
                state.publish(&output.data);
                self.changed.notify_all();
                output.replies
            };
            for reply in replies {
                if let Err(error) = self.pty.write_terminal_reply(reply, &active) {
                    eprintln!("answer terminal query: {error}");
                }
            }
            self.hold_back_for_slow_readers();
        }
        self.end_output();
    }

    fn end_output(&self) {
        let mut state = self.lock();
        let tail = state.pane.finish_owner_output();
        state.publish(&tail);
        state.output_ended = true;
        self.changed.notify_all();
    }

    fn hold_back_for_slow_readers(&self) {
        let deadline = Instant::now() + SLOW_READER_GRACE;
        let mut state = self.lock();
        while state.subscribers.iter().any(Subscriber::is_full) {
            let now = Instant::now();
            if now >= deadline {
                for subscriber in &mut state.subscribers {
                    if subscriber.is_full() {
                        subscriber.fall_back_to_snapshot();
                    }
                }
                self.changed.notify_all();
                return;
            }
            state = self.wait(state, Some(deadline - now));
        }
    }

    fn observe_exit(&self) {
        let exit = match self.pty.wait() {
            Ok(status) => SeatExit {
                code: status.exit_code(),
                signal: status.signal().map(str::to_string),
                error: None,
            },
            Err(error) => SeatExit {
                code: 1,
                signal: None,
                error: Some(error.to_string()),
            },
        };
        let mut state = self.lock();
        state.exit = Some(exit);
        state.exited_at = Some(Instant::now());
        self.changed.notify_all();
    }

    fn serve_connection(&self, mut stream: UnixStream) -> io::Result<()> {
        if !peer_is_same_user(&stream)? {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "peer belongs to another user",
            ));
        }
        stream.set_read_timeout(Some(HELLO_TIMEOUT))?;
        let hello: Hello = read_json(&mut stream)?;
        let refused = if !same_token(&hello.token, &self.request.token) {
            Some("seat token does not match".to_string())
        } else if hello.protocol != SEAT_HOST_PROTOCOL {
            Some(format!(
                "seat host speaks protocol {SEAT_HOST_PROTOCOL}, not {}",
                hello.protocol
            ))
        } else {
            None
        };
        let (rows, cols) = self.lock().pane.screen().size();
        write_json(
            &mut stream,
            &Welcome {
                protocol: SEAT_HOST_PROTOCOL,
                version: env!("CARGO_PKG_VERSION").to_string(),
                seat_id: self.request.seat_id.clone(),
                host_pid: self.host_pid,
                child_pid: self.child_pid,
                cols,
                rows,
                refused: refused.clone(),
            },
        )?;
        if let Some(reason) = refused {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, reason));
        }
        stream.set_read_timeout(None)?;
        match hello.role {
            Role::Control => self.serve_control(stream, hello.owner),
            Role::Input => self.serve_input(stream),
            Role::Output => self.serve_output(stream, &hello.owner),
            Role::Watch => self.serve_watch(stream, &hello.owner),
        }
    }

    fn serve_control(&self, mut stream: UnixStream, owner: String) -> io::Result<()> {
        {
            let mut state = self.lock();
            state.owners.push(owner.clone());
            state.unowned_since = None;
            self.changed.notify_all();
            // What a previous owner sent before it left may still be unread,
            // and its last note is what this owner takes the seat over with.
            let deadline = Instant::now() + HANDOVER_TIMEOUT;
            while state.owners.iter().any(|current| *current != owner) {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                state = self.wait(state, Some(left));
            }
        }
        let result = self.control_requests(&mut stream);
        let mut state = self.lock();
        if let Some(index) = state.owners.iter().position(|current| *current == owner) {
            state.owners.swap_remove(index);
        }
        if state.owners.is_empty() {
            state.unowned_since = Some(Instant::now());
        }
        self.changed.notify_all();
        result
    }

    fn control_requests(&self, stream: &mut UnixStream) -> io::Result<()> {
        // The owner's other connections wait for this acknowledgement: until
        // it arrives they could be taken for those of an owner that left.
        let note = self.lock().note.clone();
        write_json(
            stream,
            &ControlReply {
                note,
                ..Default::default()
            },
        )?;
        loop {
            let request: ControlRequest = read_json(stream)?;
            let (id, error) = match request {
                ControlRequest::Resize { id, cols, rows } => (
                    id,
                    self.lock()
                        .pane
                        .resize(cols, rows)
                        .err()
                        .map(|error| error.to_string()),
                ),
                ControlRequest::End { id } => {
                    self.lock().ending = true;
                    self.changed.notify_all();
                    (id, None)
                }
                ControlRequest::Release { id } => {
                    let mut state = self.lock();
                    state.released_at.get_or_insert_with(Instant::now);
                    self.changed.notify_all();
                    (id, None)
                }
                ControlRequest::Note { note } => {
                    self.lock().note = Some(note);
                    continue;
                }
            };
            write_json(
                stream,
                &ControlReply {
                    id,
                    error,
                    note: None,
                },
            )?;
        }
    }

    fn serve_input(&self, mut stream: UnixStream) -> io::Result<()> {
        loop {
            let (kind, body) = read_frame(&mut stream)?;
            if kind != FRAME_DATA {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unexpected seat input frame {kind}"),
                ));
            }
            let error = self
                .pty
                .write_machine_input(&body)
                .err()
                .map(|error| error.to_string());
            write_json(&mut stream, &Reply { error })?;
        }
    }

    fn serve_output(&self, mut stream: UnixStream, owner: &str) -> io::Result<()> {
        let id = {
            let mut state = self.lock();
            // The first reader receives the output exactly as the PTY sent it.
            // Later readers start from the current screen.
            if let Some(first) = state
                .subscribers
                .iter_mut()
                .find(|subscriber| !subscriber.attached)
            {
                first.attached = true;
                first.id
            } else {
                let id = state.next_subscriber;
                state.next_subscriber += 1;
                state.subscribers.push(Subscriber {
                    id,
                    queue: VecDeque::new(),
                    queued: 0,
                    needs_snapshot: true,
                    attached: true,
                });
                id
            }
        };
        let result = self.stream_output(&mut stream, id, owner);
        let mut state = self.lock();
        state.subscribers.retain(|subscriber| subscriber.id != id);
        self.changed.notify_all();
        result
    }

    fn stream_output(&self, stream: &mut UnixStream, id: u64, owner: &str) -> io::Result<()> {
        loop {
            let chunks = {
                let mut state = self.lock();
                loop {
                    let ended = state.output_ended;
                    let left = !state.owners.iter().any(|current| current == owner);
                    let SeatState {
                        pane, subscribers, ..
                    } = &mut *state;
                    let Some(subscriber) = subscribers.iter_mut().find(|entry| entry.id == id)
                    else {
                        return Ok(());
                    };
                    if subscriber.needs_snapshot {
                        subscriber.needs_snapshot = false;
                        subscriber.queue.clear();
                        subscriber.queued = 0;
                        let mut screen = SCREEN_RESET.to_vec();
                        screen.extend_from_slice(&pane.snapshot_bytes());
                        break vec![Arc::from(screen)];
                    }
                    if !subscriber.queue.is_empty() {
                        subscriber.queued = 0;
                        let chunks = subscriber.queue.drain(..).collect();
                        self.changed.notify_all();
                        break chunks;
                    }
                    if ended {
                        drop(state);
                        return write_frame(stream, FRAME_EOF, &[]);
                    }
                    if left {
                        return Ok(());
                    }
                    state = self.wait(state, None);
                }
            };
            for chunk in chunks {
                for part in chunk.chunks(MAX_DATA_FRAME) {
                    write_frame(stream, FRAME_DATA, part)?;
                }
            }
        }
    }

    fn serve_watch(&self, mut stream: UnixStream, owner: &str) -> io::Result<()> {
        let mut state = self.lock();
        loop {
            if let Some(exit) = state.exit.clone() {
                drop(state);
                return write_json(&mut stream, &exit);
            }
            if !state.owners.iter().any(|current| current == owner) {
                return Ok(());
            }
            state = self.wait(state, None);
        }
    }

    /// Decide when the seat ends. Everything else only reports facts.
    fn supervise(&self) {
        let grace = self.request.orphan_grace_ms.map(Duration::from_millis);
        let mut state = self.lock();
        let mut swept = false;
        loop {
            // Descendants can keep the PTY open after the direct child ended.
            // An owner ends them itself; without one nobody else would.
            if state.exit.is_some() && state.owners.is_empty() && !swept {
                swept = true;
                drop(state);
                if let Err(error) = self.pty.kill() {
                    eprintln!("terminate seat descendants: {error}");
                }
                state = self.lock();
                continue;
            }
            let now = Instant::now();
            let mut deadline: Option<Instant> = None;
            let mut reached = |at: Instant| {
                deadline = Some(deadline.map_or(at, |current| current.min(at)));
                now >= at
            };
            if let Some(released) = state.released_at {
                let drained = state.exit.is_some()
                    && state.output_ended
                    && !state.subscribers.iter().any(|entry| entry.attached);
                // A release of a live seat is a request to end it.
                if state.exit.is_none() || drained || reached(released + FINAL_DRAIN) {
                    break;
                }
            } else if let Some(unowned) = state.unowned_since {
                if state.exit.is_none() {
                    if grace.is_some_and(|grace| reached(unowned + grace)) {
                        eprintln!("no owner returned within the orphan grace");
                        break;
                    }
                } else if state.ending
                    || state
                        .exited_at
                        .is_some_and(|at| reached(at + grace.unwrap_or(EXIT_RETENTION)))
                {
                    break;
                }
            }
            let timeout = deadline.map(|at| at.saturating_duration_since(now));
            state = self.wait(state, timeout);
        }
        drop(state);
        match self.pty.terminate_and_wait_for_tree(TREE_EXIT_TIMEOUT) {
            Ok(true) => {}
            Ok(false) => eprintln!("seat processes were still running at the end"),
            Err(error) => eprintln!("terminate seat processes: {error}"),
        }
        // Let the watcher deliver an exit caused by this termination.
        let deadline = Instant::now() + Duration::from_secs(1);
        let mut state = self.lock();
        while (state.exit.is_none() || state.subscribers.iter().any(|entry| entry.attached))
            && Instant::now() < deadline
        {
            state = self.wait(state, Some(Duration::from_millis(50)));
        }
    }
}

impl SeatState {
    fn publish(&mut self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        let chunk: Arc<[u8]> = Arc::from(data);
        for subscriber in &mut self.subscribers {
            // A pending snapshot already covers this chunk.
            if subscriber.needs_snapshot {
                continue;
            }
            subscriber.queued += chunk.len();
            subscriber.queue.push_back(Arc::clone(&chunk));
            // Nobody reads yet, so waiting for the reader would stop the seat.
            if !subscriber.attached && subscriber.is_full() {
                subscriber.fall_back_to_snapshot();
            }
        }
    }
}

impl Subscriber {
    fn is_full(&self) -> bool {
        self.queued > MAX_QUEUED_OUTPUT
    }

    fn fall_back_to_snapshot(&mut self) {
        self.queue.clear();
        self.queued = 0;
        self.needs_snapshot = true;
    }
}

fn same_token(left: &str, right: &str) -> bool {
    left.len() == right.len()
        && left
            .bytes()
            .zip(right.bytes())
            .fold(0u8, |difference, (left, right)| difference | (left ^ right))
            == 0
}

#[cfg(target_os = "linux")]
fn peer_credentials(stream: &UnixStream) -> io::Result<libc::ucred> {
    // SAFETY: ucred is plain data and its exact size is passed with it.
    let mut credentials: libc::ucred = unsafe { std::mem::zeroed() };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let result = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            std::ptr::from_mut(&mut credentials).cast(),
            &mut len,
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(credentials)
}

#[cfg(target_os = "linux")]
fn peer_is_same_user(stream: &UnixStream) -> io::Result<bool> {
    // SAFETY: geteuid has no preconditions.
    Ok(peer_credentials(stream)?.uid == unsafe { libc::geteuid() })
}

/// The process that listens on the other end.
#[cfg(target_os = "linux")]
pub(super) fn peer_pid(stream: &UnixStream) -> io::Result<u32> {
    Ok(peer_credentials(stream)?.pid as u32)
}

#[cfg(target_os = "macos")]
pub(super) fn peer_pid(stream: &UnixStream) -> io::Result<u32> {
    let mut pid: libc::pid_t = 0;
    let mut len = std::mem::size_of::<libc::pid_t>() as libc::socklen_t;
    // SAFETY: the descriptor is open and the output has the size passed.
    let result = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_LOCAL,
            libc::LOCAL_PEERPID,
            std::ptr::from_mut(&mut pid).cast(),
            &mut len,
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(pid as u32)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(super) fn peer_pid(_stream: &UnixStream) -> io::Result<u32> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(not(target_os = "linux"))]
fn peer_is_same_user(stream: &UnixStream) -> io::Result<bool> {
    let (mut uid, mut gid) = (0, 0);
    // SAFETY: the descriptor is open and both outputs are writable.
    if unsafe { libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: geteuid has no preconditions.
    Ok(uid == unsafe { libc::geteuid() })
}
