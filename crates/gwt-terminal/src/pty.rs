//! Cross-platform PTY handle: spawn, I/O, resize, kill.

use std::{
    collections::{HashMap, VecDeque},
    io::{Read, Write},
    net::{Shutdown, TcpListener, TcpStream},
    path::PathBuf,
    process::Command,
    sync::{
        atomic::{AtomicBool, AtomicU8, Ordering},
        Arc, Condvar, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

#[cfg(not(windows))]
use std::path::Path;

use portable_pty::{native_pty_system, CommandBuilder, ExitStatus, MasterPty, PtySize};
use tracing::instrument;

use crate::{
    seat_host::SeatHostLaunch,
    submit::{LeftBehind, TypedText, A_WAKE_WENT_FIRST, ENTER_IS_NOT_FOR_THE_TEXT, WORDS_WAIT},
    TerminalError,
};

#[cfg(target_os = "macos")]
use std::sync::{atomic::AtomicUsize, TryLockError};

/// Only a terminating, currently unread PTY may discard output. Sharing the
/// locks also lets the existing background reaper drain without owning a pane.
#[cfg(target_os = "macos")]
#[derive(Clone)]
struct UnreadPtyOutput {
    master: Arc<Mutex<Option<Box<dyn MasterPty + Send>>>>,
    writer: Arc<Mutex<Option<Box<dyn Write + Send>>>>,
    readers: Arc<AtomicUsize>,
}

#[cfg(target_os = "macos")]
impl UnreadPtyOutput {
    fn drain(&self) -> std::io::Result<usize> {
        // Descriptor release takes writer before master. Never reverse that
        // order or wait behind a live writer during non-blocking teardown.
        let _writer = match self.writer.try_lock() {
            Ok(writer) => writer,
            Err(TryLockError::WouldBlock) => return Ok(0),
            Err(error) => return Err(std::io::Error::other(error.to_string())),
        };
        let master = match self.master.try_lock() {
            Ok(master) => master,
            Err(TryLockError::WouldBlock) => return Ok(0),
            Err(error) => return Err(std::io::Error::other(error.to_string())),
        };
        if self.readers.load(Ordering::Acquire) != 0 {
            return Ok(0);
        }
        let Some(fd) = master.as_ref().and_then(|master| master.as_raw_fd()) else {
            return Ok(0);
        };
        // SAFETY: master keeps fd alive. There are no registered readers and
        // writer is locked, so no dup user observes the temporary shared flag.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if flags == -1 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } == -1
        {
            return Err(std::io::Error::last_os_error());
        }
        let mut buffer = [0u8; 4096];
        // SAFETY: buffer is writable for its full length and fd remains owned.
        let read = unsafe { libc::read(fd, buffer.as_mut_ptr().cast(), buffer.len()) };
        let error = (read == -1).then(std::io::Error::last_os_error);
        // Restore even when read fails; the writer shares this open description.
        // SAFETY: fd and flags came from the locked, live master above.
        if unsafe { libc::fcntl(fd, libc::F_SETFL, flags) } == -1 {
            return Err(std::io::Error::last_os_error());
        }
        match error {
            // portable-pty normalizes EIO to EOF after the slave closes.
            Some(error) if matches!(error.raw_os_error(), Some(libc::EAGAIN | libc::EIO)) => Ok(0),
            Some(error) => Err(error),
            None => Ok(read as usize),
        }
    }

    fn has_readable_output(&self) -> std::io::Result<bool> {
        let master = self
            .master
            .try_lock()
            .map_err(|error| std::io::Error::other(error.to_string()))?;
        let Some(fd) = master.as_ref().and_then(|master| master.as_raw_fd()) else {
            return Ok(false);
        };
        // FIONREAD reports zero for macOS PTY masters even with unread output.
        // Poll observes readiness without taking bytes from an existing reader.
        let mut poll = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: master keeps fd alive and poll is one writable pollfd.
        if unsafe { libc::poll(&mut poll, 1, 0) } == -1 {
            return Err(std::io::Error::last_os_error());
        }
        if poll.revents & libc::POLLNVAL != 0 {
            return Err(std::io::Error::from_raw_os_error(libc::EBADF));
        }
        Ok(poll.revents & libc::POLLIN != 0)
    }
}

#[cfg(target_os = "macos")]
struct RegisteredPtyReader {
    reader: Box<dyn Read + Send>,
    readers: Arc<AtomicUsize>,
}

#[cfg(target_os = "macos")]
impl Read for RegisteredPtyReader {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        self.reader.read(buffer)
    }
}

#[cfg(target_os = "macos")]
impl Drop for RegisteredPtyReader {
    fn drop(&mut self) {
        self.readers.fetch_sub(1, Ordering::Release);
    }
}

/// Phase C5 threshold (ms) above which a successful PTY resize is logged at
/// `warn` instead of `info`. Windows ConPTY's `ResizePseudoConsole` should
/// complete in single-digit milliseconds; anything north of 250 ms is a
/// strong signal of OS-level contention (Defender real-time scanning,
/// stalled child process, etc.) and worth surfacing in `~/.gwt/logs/`
/// without having to hand-correlate elapsed-time fields.
pub const SLOW_RESIZE_WARN_MS: u64 = 250;

mod process_group;
#[cfg(any(windows, test))]
mod windows_spawn;

pub(crate) use process_group::ProcessGroup;

/// Configuration for spawning a PTY process.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct SpawnConfig {
    /// Command to execute.
    pub command: String,
    /// Command arguments.
    pub args: Vec<String>,
    /// Initial terminal size.
    pub cols: u16,
    /// Initial terminal rows.
    pub rows: u16,
    /// Environment variables to set.
    pub env: HashMap<String, String>,
    /// Inherited environment variable names to remove before applying `env`.
    pub remove_env: Vec<String>,
    /// Working directory.
    pub cwd: Option<PathBuf>,
}

/// A PTY command and, when set, the separate process that should own its PTY.
#[derive(Clone)]
pub struct PtySpawn {
    pub config: SpawnConfig,
    pub seat_host: Option<SeatHostLaunch>,
}

impl From<SpawnConfig> for PtySpawn {
    fn from(config: SpawnConfig) -> Self {
        Self {
            config,
            seat_host: None,
        }
    }
}

/// Scheduling priority of a gated PTY process tree relative to the gwt
/// process (SPEC #1921 Phase 86, Issue #3813).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessPriority {
    Normal,
    BelowNormal,
    Idle,
}

impl ProcessPriority {
    /// Unix nice value. Descendants inherit it across fork/exec.
    pub fn unix_nice(self) -> i32 {
        match self {
            Self::Normal => 0,
            Self::BelowNormal => 10,
            Self::Idle => 19,
        }
    }

    /// Windows process priority class. Children created without an explicit
    /// class inherit BELOW_NORMAL / IDLE from their parent.
    #[cfg(windows)]
    pub fn windows_priority_class(self) -> gwt_core::process_tree::ProcessPriorityClass {
        use gwt_core::process_tree::ProcessPriorityClass;
        match self {
            Self::Normal => ProcessPriorityClass::Normal,
            Self::BelowNormal => ProcessPriorityClass::BelowNormal,
            Self::Idle => ProcessPriorityClass::Idle,
        }
    }
}

/// Resource policy applied to a pending PTY tree before its target runs.
///
/// `cpu_limit_percent` is enforced through the Windows Job Object hard cap;
/// Unix has no equivalent tree-wide cap and relies on the nice value alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessPolicy {
    pub priority: ProcessPriority,
    pub cpu_limit_percent: Option<u8>,
}

/// Reported when PTY I/O is attempted after
/// [`PtyHandle::release_descriptors`] dropped the master and writer.
const RELEASED_DESCRIPTORS: &str = "PTY descriptors were released after the child exited";

/// Tell the kernel that a character can take several bytes. Without it, a
/// Backspace in a program that leaves editing to the terminal (`cat`, `read`)
/// removes one byte of a Japanese character and leaves the rest.
#[cfg(unix)]
fn erase_whole_characters(master: &dyn MasterPty) -> std::io::Result<()> {
    let fd = master
        .as_raw_fd()
        .ok_or_else(|| std::io::Error::other("PTY master has no descriptor"))?;
    // SAFETY: `fd` belongs to `master`; termios is plain data, filled in by the
    // first call before the second one reads it.
    unsafe {
        let mut settings: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(fd, &mut settings) == -1 {
            return Err(std::io::Error::last_os_error());
        }
        settings.c_iflag |= libc::IUTF8;
        if libc::tcsetattr(fd, libc::TCSANOW, &settings) == -1 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

/// What a start says of a computer whose terminals are all in use.
pub const NO_TERMINAL_LEFT: &str = "this computer has no terminal left";

/// Issue #4142 AC-5: descriptor exhaustion is a process-wide budget failure,
/// not a fault of the pane that happened to ask next. The bare OS message
/// ("Too many open files") names neither how many descriptors are open nor
/// what the ceiling is, so an operator reading `errors.list` cannot tell a
/// leak from a limit that is simply too low. Attach both.
fn describe_pty_creation_failure(reason: impl Into<String>) -> String {
    let reason = reason.into();
    if reason_is_pty_exhaustion(&reason) {
        let open = open_pty_count().map_or(String::new(), |open| format!(" ({open} are open)"));
        return format!(
            "{reason} [{NO_TERMINAL_LEFT}{open}: close terminals you do not use, then try again]"
        );
    }
    if !reason_is_fd_exhaustion(&reason) {
        return reason;
    }
    match gwt_core::fd_limit::describe_fd_budget() {
        Some(budget) => format!("{reason} [{budget}]"),
        None => reason,
    }
}

fn reason_is_fd_exhaustion(reason: &str) -> bool {
    let lowered = reason.to_ascii_lowercase();
    lowered.contains("too many open files") || lowered.contains("os error 24")
}

/// The whole computer has a fixed number of terminals. Once they are used up,
/// macOS answers that the device is not configured, and Linux that no space is
/// left.
fn reason_is_pty_exhaustion(reason: &str) -> bool {
    let lowered = reason.to_ascii_lowercase();
    lowered.contains("openpty")
        && (lowered.contains("device not configured")
            || lowered.contains("no space left on device"))
}

/// How many terminals are open on this computer, where the system tells.
fn open_pty_count() -> Option<usize> {
    if cfg!(target_os = "linux") {
        let open = std::fs::read_to_string("/proc/sys/kernel/pty/nr").ok()?;
        return open.trim().parse().ok();
    }
    if !cfg!(target_os = "macos") {
        return None;
    }
    let devices = std::fs::read_dir("/dev").ok()?;
    let open = devices.flatten().filter(|device| {
        let name = device.file_name();
        let number = name.to_str().and_then(|name| name.strip_prefix("ttys"));
        // `ttys0` to `ttysf` are names of an older kind that always exist.
        number.is_some_and(|number| number.len() >= 3 && number.parse::<u32>().is_ok())
    });
    Some(open.count())
}

const START_GATE_ENDPOINT_ENV: &str = "GWT_INTERNAL_PTY_GATE_ENDPOINT";
const START_GATE_NONCE_ENV: &str = "GWT_INTERNAL_PTY_GATE_NONCE";
const START_GATE_TARGET_ENV: &str = "GWT_INTERNAL_PTY_GATE_TARGET";
const START_GATE_HELLO: u8 = 1;
const START_GATE_RELEASE: u8 = 2;
/// Sent by the helper instead of `START_GATE_HELLO` when the encoded target
/// cannot be executed at all, so the owner reports a pre-spawn failure.
const START_GATE_TARGET_MISSING: u8 = 3;
/// `CSI 1 ; 1 R` — the reply Windows ConPTY waits for before it lets a console
/// client finish attaching.
#[cfg(windows)]
const CURSOR_POSITION_REPORT: &[u8] = b"\x1b[1;1R";

/// A PTY child that has completed its private start-gate handshake but whose
/// real target has not begun executing.
pub struct PendingPty {
    handle: Option<PtyHandle>,
    gate: Option<TcpStream>,
}

impl PendingPty {
    /// Return the gate helper's process id. The helper preserves this identity
    /// when it replaces itself with the target on Unix.
    pub fn process_id(&self) -> Option<u32> {
        self.handle.as_ref().and_then(PtyHandle::process_id)
    }

    /// Apply a resource policy to the blocked gate helper. The target and
    /// every descendant inherit it once [`Self::release`] runs, so no child
    /// can exist outside the policy. Failure leaves the target unreleased.
    pub fn apply_policy(&self, policy: ProcessPolicy) -> Result<(), TerminalError> {
        let handle = self
            .handle
            .as_ref()
            .ok_or_else(|| TerminalError::PtyIoError {
                details: "PTY start gate is unavailable".to_string(),
            })?;
        handle.apply_process_policy(policy)
    }

    /// Release the helper to execute the target and return the live PTY.
    pub fn release(mut self) -> Result<PtyHandle, TerminalError> {
        let mut gate = self.gate.take().ok_or_else(|| TerminalError::PtyIoError {
            details: "PTY start gate is unavailable".to_string(),
        })?;
        if let Err(error) = gate
            .write_all(&[START_GATE_RELEASE])
            .and_then(|()| gate.flush())
        {
            let _ = self.abort_inner();
            return Err(TerminalError::PtyIoError {
                details: format!("release PTY start gate: {error}"),
            });
        }
        drop(gate);
        Ok(self.handle.take().expect("pending PTY owns its handle"))
    }

    /// Abort the pending launch without allowing the target to execute.
    pub fn abort(mut self) -> Result<(), TerminalError> {
        self.abort_inner()
    }

    fn abort_inner(&mut self) -> Result<(), TerminalError> {
        if let Some(gate) = self.gate.take() {
            let _ = gate.shutdown(Shutdown::Both);
        }
        self.handle.take().map_or(Ok(()), |handle| handle.kill())
    }
}

impl Drop for PendingPty {
    fn drop(&mut self) {
        let _ = self.abort_inner();
    }
}

struct SpawnedChildGuard {
    child: Option<Box<dyn portable_pty::Child + Send>>,
    process_group: Option<ProcessGroup>,
}

impl SpawnedChildGuard {
    fn new(child: Box<dyn portable_pty::Child + Send>) -> Self {
        Self {
            child: Some(child),
            process_group: None,
        }
    }

    fn terminate(&mut self) {
        if let Some(group) = self.process_group.as_mut() {
            let _ = group.terminate();
        }
        let Some(mut child) = self.child.take() else {
            return;
        };
        if child.try_wait().ok().flatten().is_some() {
            return;
        }
        #[cfg(unix)]
        if let Some(pid) = child.process_id() {
            let _ = nix::sys::signal::kill(
                nix::unistd::Pid::from_raw(pid as i32),
                nix::sys::signal::Signal::SIGKILL,
            );
        }
        #[cfg(not(unix))]
        {
            let _ = child.kill();
        }
        if child.try_wait().ok().flatten().is_none() {
            reap_child_in_background(
                Arc::new(PtyChild::new(child)),
                #[cfg(target_os = "macos")]
                None,
            );
        }
    }

    fn into_parts(mut self) -> (Box<dyn portable_pty::Child + Send>, ProcessGroup) {
        (
            self.child.take().expect("spawn guard owns its child"),
            self.process_group.take().unwrap_or_default(),
        )
    }
}

impl Drop for SpawnedChildGuard {
    fn drop(&mut self) {
        self.terminate();
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SpawnTestFailure {
    None,
    TakeWriter,
    ProcessGroupAttach,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SpawnDiagnostic {
    path_entry_count: usize,
    command_resolved_from_env_path: bool,
}

/// Handle to a spawned PTY process.
///
/// Provides methods for I/O, resize, and process lifecycle management.
/// Dropping a `PtyHandle` terminates the child and any descendants that were
/// attached to its process group / Job Object.
#[derive(Default)]
struct PtyInputState {
    protected: bool,
    ordinary_input_revision: u64,
    last_human_input_at: Option<Instant>,
    /// Any key of a person, also one that leaves the prompt as it is.
    last_human_key_at: Option<Instant>,
    protected_transaction_revision: u64,
    queued: VecDeque<Arc<[u8]>>,
    /// Ordinary (unprotected) keystrokes that have not been submitted or
    /// cleared. Used so PM wake injection can wait instead of splicing a
    /// `[gwt]` prompt into a live TUI composer.
    unsent_user_input: bool,
    /// How many letters of it are left, while its keys tell.
    draft: Draft,
    /// A person pressed a key that can bring earlier words back into the input
    /// line, and neither sent nor cleared it since.
    may_have_recalled: Arc<AtomicBool>,
    /// The last key was a backslash, which makes a new line of the next Enter.
    after_backslash: bool,
    /// The screen asked to choose one of its numbered rows at the last key.
    choice_open: bool,
    /// The same in any tool, whatever marks its row, as of the last key.
    menu_open: bool,
    /// The same for a menu without numbers.
    points_at_a_choice: bool,
    /// Whether a text that gwt typed can still stand in the input line.
    text_of_gwt: bool,
    raw_framing: RawInputFraming,
    input_line: Arc<InputLine>,
}

/// What a person typed since the input line was last empty.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Draft {
    /// Nothing, as far as the keys tell.
    #[default]
    None,
    Letters(usize),
    /// All of it went away again with Backspace: `exactly` that, or maybe some of
    /// what stood there before.
    Deleted {
        exactly: bool,
    },
    /// Ctrl+C or Ctrl+U. A tool at work stops its turn instead and can keep it,
    /// and Ctrl+U takes one line of several: only the screen tells.
    Cleared,
    /// Another key, or a paste, was among it.
    Unknown,
}

/// Whether one Backspace takes this and nothing else away. Others can join with
/// what is before them, as an accent or the parts of an emoji do.
fn is_one_letter(key: char) -> bool {
    matches!(key,
        ' '..='~'
        | '\u{a1}'..='\u{24f}'
        | '\u{370}'..='\u{482}'
        | '\u{48a}'..='\u{52f}'
        | '\u{3000}'..='\u{3029}'
        | '\u{3041}'..='\u{3096}'
        | '\u{309b}'..='\u{30ff}'
        | '\u{3400}'..='\u{9fff}'
        | '\u{ac00}'..='\u{d7a3}'
        | '\u{ff01}'..='\u{ff9d}')
}

/// The input line on the screen, read only while a person took away what they
/// typed there. Whoever reads the screen must never wait for `input_state`.
#[derive(Debug, Default)]
struct InputLine {
    is_watched: AtomicBool,
    is_empty: AtomicBool,
    /// Ctrl+C or Ctrl+U took it away, and not one key for each letter.
    was_cleared: AtomicBool,
    /// Words of a person can stand there.
    has_draft: AtomicBool,
    /// gwt found the line on the screen at least once. Until then no screen can
    /// tell that it is empty, and the keys are all there is.
    was_seen: AtomicBool,
    /// A key was pressed since somebody was told what the screen shows of it.
    is_untold: AtomicBool,
    /// What stands there came back, and gwt typed all of it.
    holds_text_of_gwt: AtomicBool,
    /// The last output left no words in it.
    was_shown_empty: AtomicBool,
}

/// Only bracketed-paste framing is retained; this is not a composer model.
#[derive(Clone, Copy, Default)]
struct RawInputFraming {
    paste: bool,
    prefix: usize,
}

impl RawInputFraming {
    fn observe(&mut self, data: &[u8]) -> bool {
        let mut confirms = false;
        for &byte in data {
            let marker = if self.paste {
                b"\x1b[201~"
            } else {
                b"\x1b[200~"
            };
            if byte == marker[self.prefix] {
                self.prefix += 1;
                if self.prefix == marker.len() {
                    confirms |= self.paste;
                    self.paste = !self.paste;
                    self.prefix = 0;
                }
                continue;
            }
            self.prefix = usize::from(byte == 0x1b);
            if !self.paste && matches!(byte, b'\r' | b'\n') {
                confirms = true;
            }
        }
        confirms
    }
}

enum ChildState {
    Available(Box<dyn portable_pty::Child + Send>),
    Waiting,
    Finished(Result<ExitStatus, String>),
}

/// A blocking waiter owns the OS child outside the state mutex. Process
/// control and nonblocking status probes remain available while it waits.
struct PtyChild {
    state: Mutex<ChildState>,
    finished: Condvar,
    pid: Option<u32>,
    /// False for a child of a seat host. Only its parent can wait for the
    /// process, and its PID may be reused as soon as that parent did.
    #[cfg(unix)]
    is_own_child: bool,
    #[cfg(not(unix))]
    killer: Mutex<Box<dyn portable_pty::ChildKiller + Send + Sync>>,
}

impl PtyChild {
    fn new(child: Box<dyn portable_pty::Child + Send>) -> Self {
        Self {
            pid: child.process_id(),
            #[cfg(unix)]
            is_own_child: true,
            #[cfg(not(unix))]
            killer: Mutex::new(child.clone_killer()),
            state: Mutex::new(ChildState::Available(child)),
            finished: Condvar::new(),
        }
    }

    #[cfg(unix)]
    fn of_seat_host(child: Box<dyn portable_pty::Child + Send>) -> Self {
        Self {
            is_own_child: false,
            ..Self::new(child)
        }
    }

    fn try_wait(&self) -> Result<Option<ExitStatus>, TerminalError> {
        let mut state = self
            .state
            .lock()
            .map_err(|error| TerminalError::PtyIoError {
                details: format!("lock poisoned: {error}"),
            })?;
        match &mut *state {
            ChildState::Available(child) => {
                let status = child
                    .try_wait()
                    .map_err(|error| TerminalError::PtyIoError {
                        details: error.to_string(),
                    })?;
                if let Some(status) = &status {
                    *state = ChildState::Finished(Ok(status.clone()));
                    self.finished.notify_all();
                }
                Ok(status)
            }
            ChildState::Waiting => Ok(None),
            ChildState::Finished(result) => result
                .clone()
                .map(Some)
                .map_err(|details| TerminalError::PtyIoError { details }),
        }
    }

    fn wait(&self) -> Result<ExitStatus, TerminalError> {
        let mut state = self
            .state
            .lock()
            .map_err(|error| TerminalError::PtyIoError {
                details: format!("lock poisoned: {error}"),
            })?;
        loop {
            match &*state {
                ChildState::Finished(result) => {
                    return result
                        .clone()
                        .map_err(|details| TerminalError::PtyIoError { details });
                }
                ChildState::Waiting => {
                    state =
                        self.finished
                            .wait(state)
                            .map_err(|error| TerminalError::PtyIoError {
                                details: format!("lock poisoned: {error}"),
                            })?;
                }
                ChildState::Available(_) => break,
            }
        }
        let ChildState::Available(mut child) = std::mem::replace(&mut *state, ChildState::Waiting)
        else {
            unreachable!("only an available child starts the OS wait");
        };
        drop(state);

        #[cfg(unix)]
        if let Some(pid) = self.pid.filter(|_| self.is_own_child) {
            // Keep the zombie waitable until the state mutex excludes kill.
            // Reaping outside it would leave Waiting with a recyclable PID.
            // Waiting also prevents another try_wait from reaping before the
            // waitid syscall starts, so it cannot target a replacement child.
            let ready = wait_for_child_exit(pid);
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let result = ready.and_then(|()| {
                child
                    .try_wait()
                    .map_err(|error| error.to_string())?
                    .ok_or_else(|| "child exit notification had no exit status".to_string())
            });
            *state = ChildState::Finished(result.clone());
            self.finished.notify_all();
            return result.map_err(|details| TerminalError::PtyIoError { details });
        }

        let result = child.wait().map_err(|error| error.to_string());
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *state = ChildState::Finished(result.clone());
        self.finished.notify_all();
        result.map_err(|details| TerminalError::PtyIoError { details })
    }

    /// Return whether the child was already reaped before signalling it.
    fn kill(&self) -> Result<bool, TerminalError> {
        let mut state = self
            .state
            .lock()
            .map_err(|error| TerminalError::PtyIoError {
                details: format!("lock poisoned: {error}"),
            })?;
        if let ChildState::Available(child) = &mut *state {
            if let Some(status) = child
                .try_wait()
                .map_err(|error| TerminalError::PtyIoError {
                    details: error.to_string(),
                })?
            {
                *state = ChildState::Finished(Ok(status));
                self.finished.notify_all();
                return Ok(true);
            }
        }
        if let ChildState::Finished(result) = &*state {
            return result
                .clone()
                .map(|_| true)
                .map_err(|details| TerminalError::PtyIoError { details });
        }
        // The captured process group already covers a seat host's child.
        #[cfg(unix)]
        if let Some(pid) = self.pid.filter(|_| self.is_own_child) {
            match nix::sys::signal::kill(
                nix::unistd::Pid::from_raw(pid as i32),
                nix::sys::signal::Signal::SIGKILL,
            ) {
                Ok(()) | Err(nix::errno::Errno::ESRCH) => {}
                Err(error) => tracing::debug!(pid, %error, "direct SIGKILL failed"),
            }
        }
        #[cfg(not(unix))]
        {
            let mut killer = self
                .killer
                .lock()
                .map_err(|error| TerminalError::PtyIoError {
                    details: format!("lock poisoned: {error}"),
                })?;
            let _ = killer.kill();
        }
        Ok(false)
    }
}

#[cfg(unix)]
fn wait_for_child_exit(pid: u32) -> Result<(), String> {
    loop {
        // SAFETY: siginfo is writable, pid identifies our unreaped child, and
        // WNOWAIT leaves reaping to the state-mutex-protected try_wait above.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let result = unsafe {
            libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOWAIT,
            )
        };
        if result == 0 {
            return Ok(());
        }
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::Interrupted {
            return Err(format!("wait for child exit: {error}"));
        }
    }
}

/// A cursor report produced by the terminal parser for an observed DSR.
/// Coordinates are private so this path cannot carry arbitrary input bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CursorPositionReport {
    row: u16,
    col: u16,
}

impl CursorPositionReport {
    pub(crate) fn from_screen_position(row: u16, col: u16) -> Self {
        Self {
            row: row.saturating_add(1),
            col: col.saturating_add(1),
        }
    }
}

/// Replies to queries recognized by the owner-side terminal parser.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalReply {
    CursorPosition(CursorPositionReport),
    PrimaryDeviceAttributes,
    SecondaryDeviceAttributes,
    DeviceStatus,
    SynchronizedOutputMode,
    ForegroundColor,
    BackgroundColor,
}

#[derive(Debug, Clone, Copy)]
#[repr(u8)]
pub(crate) enum GrokPromptReadiness {
    Unknown,
    Visible,
    // Visual evidence only: an owning operation must still authorize CR.
    HiddenSubmit,
}

pub struct PtyHandle {
    /// `None` once [`PtyHandle::release_descriptors`] has run. The master and
    /// the writer clone `portable-pty` dups out of it are two of the three
    /// `/dev/ptmx` descriptors a pane costs, and neither is usable after the
    /// child exits — dropping them there is what keeps a long-lived process
    /// from carrying a dead pane's descriptors to the `RLIMIT_NOFILE` ceiling
    /// (Issue #4142).
    master: Arc<Mutex<Option<Box<dyn MasterPty + Send>>>>,
    child: Arc<PtyChild>,
    writer: Arc<Mutex<Option<Box<dyn Write + Send>>>>,
    /// Serialize ordinary chunks without making input observations wait for I/O.
    ordinary_input_order: Mutex<()>,
    input_state: Mutex<PtyInputState>,
    generation_active: AtomicBool,
    // The existing Windows start gate answers ConPTY before its reader can
    // start. Consume that same native query once when the parser observes it.
    startup_cursor_report_sent: AtomicBool,
    /// Issue #4909: the child has bracketed-paste mode on (`CSI ? 2004 h`
    /// seen, no `CSI ? 2004 l` since). Published by the pane's output parser,
    /// read by prompt injection off any thread that holds the handle, so a
    /// delivery worker never needs the pane lock to know how to write a body.
    bracketed_paste: AtomicBool,
    /// Issue #5839: published by the parsed active screen. Protected prompt
    /// injection must not feed Codex's Transcript/Find input surface.
    transcript_overlay: AtomicBool,
    /// Issue #9052: published by the parsed active screen. An automated
    /// prompt ends with Enter, which would accept the selected choice.
    usage_credits_choice: AtomicBool,
    /// The text that gwt typed last, for the Enter after it.
    typed_text: Mutex<TypedText>,
    awaits_typed_text: AtomicBool,
    /// What the input line shows before its cursor, whoever typed it.
    words_before_cursor: Mutex<WordsBeforeCursor>,
    /// Apart from `input_state`, which a protected write may hold: whoever
    /// reads the screen must never wait for it.
    menu_open: AtomicBool,
    choice_open: AtomicBool,
    /// Whether the lowest pointer was last seen on something to choose.
    points_at_a_choice: AtomicBool,
    /// The one of `input_state`, for whoever reads the screen.
    may_have_recalled: Arc<AtomicBool>,
    /// Whether the input line showed words since then.
    recalled_words: AtomicBool,
    input_line: Arc<InputLine>,
    /// Positive evidence from the current parsed screen, consulted only for
    /// Grok PM delivery. Unknown and blocking surfaces are never prompt-ready.
    grok_prompt_readiness: AtomicU8,
    /// Published only after bounded confirmation that the captured tree exited.
    tree_exit_confirmed: AtomicBool,
    finalizer_stop_requested: AtomicBool,
    /// Set under the process group lock after relinquishing termination authority.
    termination_disarmed: AtomicBool,
    /// The seat host that owns the PTY, unless this process does.
    #[cfg(unix)]
    seat: Option<crate::seat_host::SeatLink>,
    #[cfg(target_os = "macos")]
    reap_requested: AtomicBool,
    #[cfg(target_os = "macos")]
    output_readers: Arc<AtomicUsize>,
    // Wrapped so `kill` (which takes `&self`) can synchronously terminate the
    // group without waiting for `Drop`. Declared last so that when `Drop` runs
    // the direct child has already been signaled above.
    process_group: Mutex<ProcessGroup>,
}

impl PtyHandle {
    /// Spawn a child process with a PTY.
    pub fn spawn(config: impl Into<PtySpawn>) -> Result<Self, TerminalError> {
        Self::spawn_with_attempt_observer(config, || {})
    }

    /// Observe the exact OS child-spawn boundary, after all PTY preparation.
    pub fn spawn_with_attempt_observer(
        spawn: impl Into<PtySpawn>,
        on_attempt: impl FnOnce(),
    ) -> Result<Self, TerminalError> {
        Self::spawn_observed(spawn.into(), on_attempt)
    }

    #[instrument(name = "spawn", skip_all, fields(cmd = %spawn.config.command))]
    fn spawn_observed(spawn: PtySpawn, on_attempt: impl FnOnce()) -> Result<Self, TerminalError> {
        let PtySpawn { config, seat_host } = spawn;
        match seat_host {
            Some(launch) => Self::spawn_in_seat_host(config, &launch, on_attempt),
            None => Self::spawn_inner(config, SpawnTestFailure::None, None, on_attempt),
        }
    }

    #[cfg(not(unix))]
    fn spawn_in_seat_host(
        config: SpawnConfig,
        _launch: &SeatHostLaunch,
        on_attempt: impl FnOnce(),
    ) -> Result<Self, TerminalError> {
        tracing::warn!(target: "gwt::pty", "seat hosts are not supported on this platform yet");
        Self::spawn_inner(config, SpawnTestFailure::None, None, on_attempt)
    }

    /// Open the PTY in its own process. A host that cannot start costs the
    /// seat its protection from daemon restarts, not its launch.
    #[cfg(unix)]
    fn spawn_in_seat_host(
        config: SpawnConfig,
        launch: &SeatHostLaunch,
        on_attempt: impl FnOnce(),
    ) -> Result<Self, TerminalError> {
        use crate::seat_host::{SeatHostConnection, SeatHostError};

        let mut on_attempt = Some(on_attempt);
        match SeatHostConnection::launch(launch, config.clone()) {
            Ok(connection) => {
                on_attempt.take().expect("one spawn attempt")();
                Self::over_seat_host(connection)
            }
            Err(SeatHostError::Unavailable(reason)) => {
                tracing::error!(
                    target: "gwt::pty",
                    seat_id = %launch.seat_id,
                    %reason,
                    "seat host is unavailable; the daemon owns this PTY"
                );
                Self::spawn_inner(
                    config,
                    SpawnTestFailure::None,
                    None,
                    on_attempt.take().expect("one spawn attempt"),
                )
            }
            Err(SeatHostError::Refused { reason, attempted }) => {
                if attempted {
                    on_attempt.take().expect("one spawn attempt")();
                }
                tracing::error!(
                    target: "gwt::pty",
                    seat_id = %launch.seat_id,
                    %reason,
                    "seat host could not start the PTY command"
                );
                Err(TerminalError::PtyCreationFailed { reason })
            }
            Err(SeatHostError::Failed(reason)) => {
                on_attempt.take().expect("one spawn attempt")();
                tracing::error!(
                    target: "gwt::pty",
                    seat_id = %launch.seat_id,
                    %reason,
                    "seat host started but cannot be reached"
                );
                Err(TerminalError::PtyCreationFailed { reason })
            }
        }
    }

    /// Drive a PTY owned by a seat host. Dropping the handle ends the seat,
    /// as for a local PTY, unless [`Self::leave_seat_running`] was called.
    #[cfg(unix)]
    pub(crate) fn over_seat_host(
        connection: crate::seat_host::SeatHostConnection,
    ) -> Result<Self, TerminalError> {
        let seat = connection.seat();
        let (master, child) = connection.into_parts();
        let failed = |reason: String| TerminalError::PtyCreationFailed { reason };
        let process_group = child
            .process_id()
            .ok_or_else(|| "seat child has no process id".to_string())
            .and_then(ProcessGroup::attach)
            .map_err(|reason| failed(format!("process group attach: {reason}")))?;
        let writer = match master.take_writer() {
            Ok(writer) => writer,
            Err(error) => {
                let mut process_group = process_group;
                // The seat link, not this local copy, decides its fate.
                process_group.disarm_termination();
                return Err(failed(format!("take_writer: {error}")));
            }
        };
        Ok(Self::assemble(
            master,
            PtyChild::of_seat_host(child),
            writer,
            process_group,
            Some(seat),
        ))
    }

    /// Take over a seat that is already running. A failure leaves it running.
    #[cfg(unix)]
    pub(crate) fn adopt_seat(
        connection: crate::seat_host::SeatHostConnection,
    ) -> Result<Self, TerminalError> {
        let seat = connection.seat();
        seat.set_detached(true);
        let handle = Self::over_seat_host(connection)?;
        seat.set_detached(false);
        Ok(handle)
    }

    /// Let the seat outlive this handle. Returns false for a PTY that this
    /// process owns, which cannot outlive it.
    pub fn leave_seat_running(&self) -> bool {
        #[cfg(unix)]
        if let Some(seat) = &self.seat {
            if self.disarm_termination().is_err() {
                return false;
            }
            seat.leave();
            return true;
        }
        false
    }

    /// Leave the next owner what it needs to take this seat over. Returns
    /// false for a PTY that this process owns.
    pub fn note_seat(&self, note: String) -> std::io::Result<bool> {
        #[cfg(unix)]
        if let Some(seat) = &self.seat {
            return seat.note(note).map(|()| true);
        }
        let _ = note;
        Ok(false)
    }

    /// Whether another process owns this PTY and can outlive this one.
    pub fn is_hosted(&self) -> bool {
        #[cfg(unix)]
        return self.seat.is_some();
        #[cfg(not(unix))]
        false
    }

    /// The seat host that owns this PTY, if any.
    #[cfg(unix)]
    pub fn seat_record(&self) -> Option<&crate::seat_host::SeatRecord> {
        self.seat.as_ref().map(crate::seat_host::SeatLink::record)
    }

    /// Spawn a trusted gate helper in the PTY and wait until it proves that it
    /// is blocking before returning. `gate_args_prefix` precedes the private
    /// environment-carried gate parameters, allowing binaries and test
    /// harnesses to select their hidden helper entrypoint.
    pub fn spawn_pending(
        config: impl Into<PtySpawn>,
        gate_program: PathBuf,
        gate_args_prefix: Vec<String>,
        nonce: impl Into<String>,
    ) -> Result<PendingPty, TerminalError> {
        Self::spawn_pending_with_attempt_observer(
            config,
            gate_program,
            gate_args_prefix,
            nonce,
            || {},
        )
    }

    /// Observe the gate's OS spawn attempt without treating preparation errors
    /// or unconfirmed cleanup as evidence that a child was never created.
    pub fn spawn_pending_with_attempt_observer(
        spawn: impl Into<PtySpawn>,
        gate_program: PathBuf,
        gate_args_prefix: Vec<String>,
        nonce: impl Into<String>,
        on_attempt: impl FnOnce(),
    ) -> Result<PendingPty, TerminalError> {
        let PtySpawn { config, seat_host } = spawn.into();
        let config =
            normalize_spawn_config(config).map_err(|reason| TerminalError::PtyCreationFailed {
                reason: reason.to_string(),
            })?;
        #[cfg(windows)]
        windows_spawn::check_command_line_length(&config, true)?;
        let nonce = nonce.into();
        if nonce.is_empty() {
            return Err(TerminalError::PtyCreationFailed {
                reason: "PTY start-gate nonce must not be empty".to_string(),
            });
        }
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).map_err(|error| {
            let reason = describe_pty_creation_failure(format!("bind PTY start gate: {error}"));
            // Issue #8121: gate setup failures are PTY creation failures too;
            // log them so an exhausted descriptor budget is visible in Logs.
            tracing::error!(
                target: "gwt::pty",
                reason = %reason,
                "PTY creation failed"
            );
            TerminalError::PtyCreationFailed { reason }
        })?;
        listener
            .set_nonblocking(false)
            .map_err(|error| TerminalError::PtyCreationFailed {
                reason: describe_pty_creation_failure(format!("configure PTY start gate: {error}")),
            })?;
        let endpoint = listener
            .local_addr()
            .map_err(|error| TerminalError::PtyCreationFailed {
                reason: format!("resolve PTY start-gate endpoint: {error}"),
            })?;
        let target = encode_start_gate_target(&config.command, &config.args);
        let mut gate_config = SpawnConfig {
            command: gate_program.to_string_lossy().into_owned(),
            args: gate_args_prefix,
            cols: config.cols,
            rows: config.rows,
            env: config.env,
            remove_env: config.remove_env,
            cwd: config.cwd,
        };
        gate_config
            .env
            .insert(START_GATE_ENDPOINT_ENV.to_string(), endpoint.to_string());
        gate_config
            .env
            .insert(START_GATE_NONCE_ENV.to_string(), nonce.clone());
        gate_config
            .env
            .insert(START_GATE_TARGET_ENV.to_string(), target);

        let handle = Self::spawn_with_attempt_observer(
            PtySpawn {
                config: gate_config,
                seat_host,
            },
            on_attempt,
        )?;
        // Windows ConPTY parks a freshly attached console client inside its
        // startup handshake until the terminal answers the cursor-position
        // query the pseudoconsole emitted on creation. A gated launch only
        // installs its pane — and therefore its frontend terminal — after
        // release, so the gate helper would never reach the handshake below.
        // Answering here is what a real terminal does anyway; conhost consumes
        // the report instead of forwarding it to the released target.
        #[cfg(windows)]
        if handle.write_input(CURSOR_POSITION_REPORT).is_ok() {
            handle
                .startup_cursor_report_sent
                .store(true, Ordering::Release);
        }
        if handle.process_id().is_none() {
            return Err(pending_spawn_error(
                handle,
                "PTY start-gate helper has no process id".to_string(),
            ));
        }
        if let Err(error) = listener.set_nonblocking(true) {
            return Err(pending_spawn_error(
                handle,
                format!("configure accept: {error}"),
            ));
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut handle = Some(handle);
        loop {
            match listener.accept() {
                Ok((mut gate, peer)) if peer.ip().is_loopback() => {
                    // Windows hands out accepted sockets in the listener's
                    // non-blocking mode; the handshake read below must block
                    // (bounded by the timeout) until the helper's HELLO
                    // arrives instead of failing with WSAEWOULDBLOCK.
                    gate.set_nonblocking(false)
                        .and_then(|()| gate.set_read_timeout(Some(Duration::from_secs(2))))
                        .map_err(|error| {
                            pending_spawn_error(
                                handle.take().expect("pending handle"),
                                format!("configure handshake: {error}"),
                            )
                        })?;
                    let mut hello = vec![0_u8; 1 + nonce.len()];
                    if let Err(error) = gate.read_exact(&mut hello) {
                        return Err(pending_spawn_error(
                            handle.take().expect("pending handle"),
                            format!("read PTY start-gate handshake: {error}"),
                        ));
                    }
                    if hello[0] == START_GATE_TARGET_MISSING && hello[1..] == *nonce.as_bytes() {
                        return Err(pending_spawn_error(
                            handle.take().expect("pending handle"),
                            format!("PTY start-gate target not found: {}", config.command),
                        ));
                    }
                    if hello[0] != START_GATE_HELLO || hello[1..] != *nonce.as_bytes() {
                        return Err(pending_spawn_error(
                            handle.take().expect("pending handle"),
                            "PTY start-gate nonce mismatch".to_string(),
                        ));
                    }
                    gate.set_read_timeout(None).map_err(|error| {
                        pending_spawn_error(
                            handle.take().expect("pending handle"),
                            format!("finalize handshake: {error}"),
                        )
                    })?;
                    return Ok(PendingPty {
                        handle,
                        gate: Some(gate),
                    });
                }
                Ok((_gate, _)) => continue,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    if Instant::now() >= deadline {
                        return Err(pending_spawn_error(
                            handle.take().expect("pending handle"),
                            "PTY start-gate handshake timed out".to_string(),
                        ));
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(error) => {
                    return Err(pending_spawn_error(
                        handle.take().expect("pending handle"),
                        format!("accept PTY start-gate handshake: {error}"),
                    ));
                }
            }
        }
    }

    fn spawn_inner(
        config: SpawnConfig,
        failure: SpawnTestFailure,
        observe_pid: Option<&mut dyn FnMut(u32)>,
        on_attempt: impl FnOnce(),
    ) -> Result<Self, TerminalError> {
        let config =
            normalize_spawn_config(config).map_err(|reason| TerminalError::PtyCreationFailed {
                reason: reason.to_string(),
            })?;
        #[cfg(windows)]
        windows_spawn::check_command_line_length(&config, false)?;
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows: config.rows,
                cols: config.cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| {
                let reason = describe_pty_creation_failure(e.to_string());
                // Issue #8121: an exhausted PTY pool must be findable in the
                // daemon log; this failure previously returned silently,
                // unlike the spawn-command failure logged below.
                tracing::error!(
                    target: "gwt::pty",
                    reason = %reason,
                    "PTY creation failed"
                );
                TerminalError::PtyCreationFailed { reason }
            })?;
        #[cfg(unix)]
        if let Err(error) = erase_whole_characters(&*pair.master) {
            tracing::warn!(target: "gwt::pty", %error, "PTY line editing stays byte-wise");
        }

        let mut cmd = CommandBuilder::new(&config.command);
        cmd.args(&config.args);
        if let Some(ref cwd) = config.cwd {
            cmd.cwd(cwd);
        }
        for key in &config.remove_env {
            cmd.env_remove(key);
        }
        for (key, value) in &config.env {
            cmd.env(key, value);
        }

        on_attempt();
        let child = match pair.slave.spawn_command(cmd) {
            Ok(child) => child,
            Err(error) => {
                let diagnostic = spawn_diagnostic(&config);
                let cwd = config
                    .cwd
                    .as_ref()
                    .map(|path| path.display().to_string())
                    .unwrap_or_else(|| "none".to_string());
                tracing::error!(
                    target: "gwt::pty",
                    command = %config.command,
                    cwd = %cwd,
                    path_entry_count = diagnostic.path_entry_count,
                    command_resolved_from_env_path = diagnostic.command_resolved_from_env_path,
                    env_path = %env_path_for_log(&config.env),
                    error = %error,
                    "PTY spawn command failed"
                );
                return Err(TerminalError::PtyCreationFailed {
                    reason: describe_pty_creation_failure(error.to_string()),
                });
            }
        };

        let mut child = SpawnedChildGuard::new(child);
        let child_pid = child.child.as_ref().and_then(|child| child.process_id());
        if let (Some(pid), Some(observe)) = (child_pid, observe_pid) {
            observe(pid);
        }
        if failure == SpawnTestFailure::TakeWriter {
            return Err(TerminalError::PtyCreationFailed {
                reason: "take_writer: injected test failure".to_string(),
            });
        }
        if failure == SpawnTestFailure::ProcessGroupAttach {
            return Err(TerminalError::PtyCreationFailed {
                reason: "process group attach: injected test failure".to_string(),
            });
        }
        let process_group = match child_pid {
            Some(pid) => Some(ProcessGroup::attach(pid).map_err(|reason| {
                child.terminate();
                TerminalError::PtyCreationFailed {
                    reason: format!("process group attach: {reason}"),
                }
            })?),
            None => None,
        };
        child.process_group = process_group;
        let writer = pair.master.take_writer().map_err(|e| {
            child.terminate();
            TerminalError::PtyCreationFailed {
                reason: describe_pty_creation_failure(format!("take_writer: {e}")),
            }
        })?;
        let (child, process_group) = child.into_parts();

        Ok(Self::assemble(
            pair.master,
            PtyChild::new(child),
            writer,
            process_group,
            #[cfg(unix)]
            None,
        ))
    }

    fn assemble(
        master: Box<dyn MasterPty + Send>,
        child: PtyChild,
        writer: Box<dyn Write + Send>,
        process_group: ProcessGroup,
        #[cfg(unix)] seat: Option<crate::seat_host::SeatLink>,
    ) -> Self {
        let input_state = PtyInputState::default();
        let may_have_recalled = Arc::clone(&input_state.may_have_recalled);
        let input_line = Arc::clone(&input_state.input_line);
        Self {
            master: Arc::new(Mutex::new(Some(master))),
            child: Arc::new(child),
            writer: Arc::new(Mutex::new(Some(writer))),
            ordinary_input_order: Mutex::new(()),
            input_state: Mutex::new(input_state),
            generation_active: AtomicBool::new(true),
            startup_cursor_report_sent: AtomicBool::new(false),
            bracketed_paste: AtomicBool::new(false),
            transcript_overlay: AtomicBool::new(false),
            usage_credits_choice: AtomicBool::new(false),
            typed_text: Mutex::default(),
            awaits_typed_text: AtomicBool::new(false),
            words_before_cursor: Mutex::default(),
            menu_open: AtomicBool::new(false),
            choice_open: AtomicBool::new(false),
            points_at_a_choice: AtomicBool::new(false),
            may_have_recalled,
            recalled_words: AtomicBool::new(false),
            input_line,
            grok_prompt_readiness: AtomicU8::new(GrokPromptReadiness::Unknown as u8),
            tree_exit_confirmed: AtomicBool::new(false),
            finalizer_stop_requested: AtomicBool::new(false),
            termination_disarmed: AtomicBool::new(false),
            #[cfg(unix)]
            seat,
            #[cfg(target_os = "macos")]
            reap_requested: AtomicBool::new(false),
            #[cfg(target_os = "macos")]
            output_readers: Arc::new(AtomicUsize::new(0)),
            process_group: Mutex::new(process_group),
        }
    }

    /// Issue #4909: whether the child currently has bracketed-paste mode on.
    pub fn bracketed_paste_enabled(&self) -> bool {
        self.bracketed_paste.load(Ordering::Acquire)
    }

    /// Issue #4909: record the child's bracketed-paste mode as the output
    /// parser last saw it.
    pub fn set_bracketed_paste(&self, enabled: bool) {
        self.bracketed_paste.store(enabled, Ordering::Release);
    }

    pub(crate) fn set_transcript_overlay(&self, visible: bool) {
        self.transcript_overlay.store(visible, Ordering::Release);
    }

    pub(crate) fn set_choice_open(&self, open: bool) {
        self.choice_open.store(open, Ordering::Release);
    }

    pub(crate) fn set_usage_credits_choice(&self, visible: bool) {
        self.usage_credits_choice.store(visible, Ordering::Release);
    }

    pub(crate) fn awaits_typed_text(&self) -> bool {
        self.awaits_typed_text.load(Ordering::Acquire)
    }

    pub(crate) fn look_for_typed_text(&self, screen: &vt100::Screen) {
        if let Ok(mut typed) = self.typed_text.lock() {
            let before = (!screen.hide_cursor()).then(|| {
                let (row, col) = screen.cursor_position();
                screen.contents_between(0, 0, row, col)
            });
            typed.look(&screen.contents(), screen.size().1, before.as_deref());
            if typed.is_over() {
                self.awaits_typed_text.store(false, Ordering::Release);
            }
        }
    }

    pub(crate) fn set_words_before_cursor(&self, words: String) {
        if let Ok(mut shown) = self.words_before_cursor.lock() {
            if !(shown.words.is_empty() && words.is_empty()) {
                shown.seen_at = Some(std::time::Instant::now());
            }
            shown.words = words;
        }
    }

    pub(crate) fn set_menu_open(&self, open: bool) {
        self.menu_open.store(open, Ordering::Release);
    }

    /// A key means what the screen asks for when it is pressed.
    fn note_open_menus(&self, state: &mut PtyInputState) {
        state.menu_open = self.menu_open.load(Ordering::Acquire);
        state.choice_open = self.choice_open.load(Ordering::Acquire);
        state.points_at_a_choice = self.points_at_a_choice.load(Ordering::Acquire);
        state.text_of_gwt = self.awaits_typed_text();
    }

    /// Whether a person took away all that they typed into the input line.
    pub(crate) fn may_have_deleted(&self) -> bool {
        self.input_line.is_watched.load(Ordering::Acquire)
    }

    /// Whether they did it with a key that takes all of it at once.
    pub(crate) fn may_have_cleared(&self) -> bool {
        self.input_line.was_cleared.load(Ordering::Acquire)
    }

    /// Whether what the input line shows can be the words of a person.
    pub(crate) fn may_hold_a_draft(&self) -> bool {
        self.input_line.has_draft.load(Ordering::Acquire)
            && !self.input_line.is_empty.load(Ordering::Acquire)
    }

    pub(crate) fn note_input_line_seen(&self) {
        self.input_line.was_seen.store(true, Ordering::Release);
    }

    pub(crate) fn set_input_line_is_empty(&self, is_empty: bool) {
        self.input_line.is_empty.store(is_empty, Ordering::Release);
    }

    /// Whether the screen shows that all of it is gone. No key tells this, so
    /// whoever keeps a copy of `has_unsent_user_input` has to be told.
    pub fn shows_deleted(&self) -> bool {
        self.may_have_deleted() && self.input_line.is_empty.load(Ordering::Acquire)
    }

    /// Whether that is news, also when the same was told before the last key:
    /// the answer to that key said again that something can stand there.
    pub fn shows_deleted_anew(&self) -> bool {
        self.shows_deleted() && self.input_line.is_untold.swap(false, Ordering::AcqRel)
    }

    pub(crate) fn set_input_line_shown_empty(&self, is_empty: bool) {
        self.input_line
            .was_shown_empty
            .store(is_empty, Ordering::Release);
    }

    pub(crate) fn set_holds_text_of_gwt(&self, holds: bool) {
        self.input_line
            .holds_text_of_gwt
            .store(holds, Ordering::Release);
    }

    /// Whether a tool put back just what gwt typed last. That is no draft.
    pub(crate) fn typed_all_of(&self, words: &str) -> bool {
        self.typed_text
            .lock()
            .is_ok_and(|typed| typed.is_all_of(words))
    }

    /// Whether what stands in the input line can have come back with a key.
    fn may_have_come_back(&self) -> bool {
        self.may_have_recalled() || self.may_have_cleared()
    }

    /// Whether a person pressed a key that can bring earlier words back.
    pub(crate) fn may_have_recalled(&self) -> bool {
        self.may_have_recalled.load(Ordering::Acquire)
    }

    pub(crate) fn set_recalled_words(&self, shown: bool) {
        self.recalled_words.store(shown, Ordering::Release);
    }

    pub(crate) fn points_at_a_choice(&self) -> bool {
        self.points_at_a_choice.load(Ordering::Acquire)
    }

    pub(crate) fn set_points_at_a_choice(&self, choice: bool) {
        self.points_at_a_choice.store(choice, Ordering::Release);
    }

    /// Whether what gwt types next is for the input line and not for a menu.
    /// A person may choose anything, also what costs money. gwt never does.
    pub fn ensure_not_for_a_menu(&self, data: &[u8]) -> Result<(), TerminalError> {
        let refused = |details: &str| TerminalError::PtyIoError {
            details: details.into(),
        };
        if data.is_empty() {
            return Ok(());
        }
        self.ensure_no_usage_credits_choice()?;
        let choice_is_open = self.menu_open.load(Ordering::Acquire);
        if !is_submit(data) {
            return if choice_is_open {
                Err(refused(A_CHOICE_IS_OPEN))
            } else {
                Ok(())
            };
        }
        let typed = self
            .typed_text
            .lock()
            .map_err(|error| refused(&format!("lock poisoned: {error}")))?;
        let rests = self.grok_prompt_readiness.load(Ordering::Acquire)
            != GrokPromptReadiness::Unknown as u8;
        // A tool can put them back after gwt found the input line empty.
        if self.may_have_come_back() && typed.is_behind_words() {
            return Err(refused(WORDS_WAIT));
        }
        let choice_is_open = choice_is_open || self.points_at_a_choice.load(Ordering::Acquire);
        if typed.takes_enter(choice_is_open, rests) {
            Ok(())
        } else {
            Err(refused(ENTER_IS_NOT_FOR_THE_TEXT))
        }
    }

    /// What stands in the input line would go out with `next`: a text whose Enter
    /// was refused, or one that a tool put back when a person stopped its turn.
    /// It goes away first if gwt typed all of it, and `next` waits otherwise.
    /// Returns whether `next` stands there already.
    fn make_room_for(&self, next: &[u8]) -> Result<bool, TerminalError> {
        let left_behind = || {
            let keys = self.input_state.lock();
            let wrote = keys.map_or(true, |state| state.has_unsent_input());
            let recalled = self.may_have_come_back() && self.recalled_words.load(Ordering::Acquire);
            self.typed_text.lock().map_or(LeftBehind::Nothing, |typed| {
                typed.left_behind(next, wrote, recalled)
            })
        };
        if next.is_empty() || is_submit(next) {
            return Ok(false);
        }
        self.ensure_not_for_a_menu(next)?;
        let waits = |details: &str| {
            Err(TerminalError::PtyIoError {
                details: details.into(),
            })
        };
        let left = match left_behind() {
            LeftBehind::Nothing => self.wait_for_an_empty_line(next),
            left => left,
        };
        let length = match left {
            LeftBehind::Nothing => return Ok(false),
            LeftBehind::Same => return Ok(true),
            LeftBehind::Mixed => return waits(WORDS_WAIT),
            LeftBehind::Wake => {
                self.ensure_not_for_a_menu(b"\r")?;
                None
            }
            LeftBehind::Other(length) => Some(length),
        };
        {
            let mut writer = self
                .writer
                .lock()
                .map_err(|error| TerminalError::PtyIoError {
                    details: format!("lock poisoned: {error}"),
                })?;
            let Some(writer) = writer.as_mut() else {
                return Ok(false);
            };
            let keys = length.map_or(vec![b'\r'], |length| vec![0x7f; length]);
            if length.is_none() {
                self.note_typed(&keys);
            }
            PtyHandle::write_with_locked_writer(&mut **writer, &keys, 0)?;
        }
        let is_gone = || match length {
            Some(_) => left_behind() == LeftBehind::Nothing,
            None => self.typed_text.lock().is_ok_and(|typed| typed.is_over()),
        };
        let until = std::time::Instant::now() + LEFT_TEXT_GOES_WITHIN;
        while std::time::Instant::now() < until {
            if is_gone() {
                return if length.is_none() && TypedText::new(next).is_wake() {
                    waits(A_WAKE_WENT_FIRST)
                } else {
                    Ok(false)
                };
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        waits(WORDS_WAIT)
    }

    /// Words that gwt knows nothing of can stand there too: somebody typed them
    /// before this gwt opened, or types right now. They stay where they are, and
    /// go out with nothing of gwt. What was sent just now leaves in a moment. If
    /// it does not, its Enter was lost, and it goes first with another.
    fn wait_for_an_empty_line(&self, next: &[u8]) -> LeftBehind {
        let until = std::time::Instant::now() + LEFT_TEXT_GOES_WITHIN;
        loop {
            let words = {
                let shown = self.words_before_cursor.lock();
                let Some(shown) = shown.ok().filter(|shown| shown.may_stand_there()) else {
                    return LeftBehind::Nothing;
                };
                shown.words.clone()
            };
            if std::time::Instant::now() >= until {
                let typed = self.typed_text.lock().ok();
                let left = typed.filter(|typed| !typed.is_over() && typed.is_shown_by(&words));
                return match left {
                    Some(typed) if typed.is_same(next) => LeftBehind::Same,
                    Some(_) => LeftBehind::Wake,
                    None => LeftBehind::Mixed,
                };
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Note what gwt is about to type, at the moment it is typed.
    fn note_typed(&self, data: &[u8]) {
        let Ok(mut typed) = self.typed_text.lock() else {
            return;
        };
        if is_submit(data) {
            typed.enter();
        } else if !data.is_empty() {
            *typed = TypedText::new(data);
            // What the line shows from now on is this text, and no draft. The
            // last answer stands until a person presses a key.
            if self.shows_deleted() {
                self.input_line.is_watched.store(false, Ordering::Release);
            }
            self.awaits_typed_text
                .store(!typed.is_empty(), Ordering::Release);
        }
    }

    pub(crate) fn set_grok_prompt_readiness(&self, readiness: GrokPromptReadiness) {
        self.grok_prompt_readiness
            .store(readiness as u8, Ordering::Release);
    }

    /// Protected Grok delivery must never type into a permission card. Raw
    /// human input deliberately does not use this provider-specific guard.
    pub fn ensure_grok_prompt_input_ready(&self) -> Result<(), TerminalError> {
        self.ensure_grok_prompt_ready(false)
    }

    /// Only an operation owning the staged body may use this for CR, under
    /// its unchanged ordinary-input revision and runtime-generation checks.
    pub fn ensure_grok_prompt_submit_ready(&self) -> Result<(), TerminalError> {
        self.ensure_grok_prompt_ready(true)
    }

    fn ensure_grok_prompt_ready(&self, owned_submit: bool) -> Result<(), TerminalError> {
        let readiness = self.grok_prompt_readiness.load(Ordering::Acquire);
        if readiness != GrokPromptReadiness::Visible as u8
            && !(owned_submit && readiness == GrokPromptReadiness::HiddenSubmit as u8)
        {
            return Err(TerminalError::PtyIoError {
                details:
                    "Grok composer is not confirmed ready; focus the normal prompt before sending"
                        .into(),
            });
        }
        Ok(())
    }

    fn ensure_prompt_input_ready(&self) -> Result<(), TerminalError> {
        if self.transcript_overlay.load(Ordering::Acquire) {
            return Err(TerminalError::PtyIoError {
                details: "Codex Transcript overlay is open; close it before sending a prompt"
                    .to_string(),
            });
        }
        self.ensure_no_usage_credits_choice()
    }

    /// Whether the menu on the screen could spend usage credits.
    pub fn asks_for_usage_credits(&self) -> bool {
        self.usage_credits_choice.load(Ordering::Acquire)
    }

    /// Only a person may agree to spend usage credits (Issue #9052).
    fn ensure_no_usage_credits_choice(&self) -> Result<(), TerminalError> {
        if self.asks_for_usage_credits() {
            return Err(TerminalError::PtyIoError {
                details: CREDITS_ARE_ASKED_FOR.to_string(),
            });
        }
        Ok(())
    }

    // Only the unix reaping tests inject a spawn failure; gating on `test`
    // alone left this dead on Windows, where `-D warnings` then failed a lint
    // CI never runs (its clippy job is Linux-only).
    #[cfg(all(test, unix))]
    fn spawn_with_test_failure(
        config: SpawnConfig,
        failure: SpawnTestFailure,
        mut observe_pid: impl FnMut(u32),
        on_attempt: impl FnOnce(),
    ) -> Result<Self, TerminalError> {
        Self::spawn_inner(config, failure, Some(&mut observe_pid), on_attempt)
    }

    /// Send bytes to the PTY stdin.
    pub fn write_input(&self, data: &[u8]) -> Result<(), TerminalError> {
        self.write_ordinary_input(data, true)
    }

    /// Authorize a raw chunk before recording input facts or queueing bytes.
    /// The flag observes CR/LF outside paste, or a complete paste terminator;
    /// it does not prove provider consumption. Call `commit` at most once.
    /// The callback runs without the input-state or physical-writer lock and
    /// must release its guards before returning, including after `commit`.
    pub fn write_input_with_acceptance(
        &self,
        data: &[u8],
        accept: impl FnOnce(
            bool,
            &mut dyn FnMut() -> Result<(), TerminalError>,
        ) -> Result<(), TerminalError>,
    ) -> Result<(), TerminalError> {
        self.write_ordinary_input_accepting(data, true, true, accept, || Ok(()))
    }

    /// Preserve ordinary input ordering/composer protection without treating
    /// an automated write as human activity.
    pub fn write_machine_input(&self, data: &[u8]) -> Result<(), TerminalError> {
        self.ensure_no_usage_credits_choice()?;
        self.write_ordinary_input(data, false)
    }

    pub(crate) fn discard_startup_cursor_preanswer(&self) {
        self.startup_cursor_report_sent
            .store(false, Ordering::Release);
    }

    /// Answer an observed terminal query in this captured runtime generation.
    /// Protocol replies share the physical writer, but must not wait behind a
    /// prompt reservation whose ACK may itself require this reply. They do not
    /// change ordinary input, composer, human quiet time, or transaction revisions.
    pub fn write_terminal_reply(
        &self,
        reply: TerminalReply,
        current: &AtomicBool,
    ) -> Result<(), TerminalError> {
        let active =
            || current.load(Ordering::Acquire) && self.generation_active.load(Ordering::Acquire);
        if !active() {
            return Err(TerminalError::PtyIoError {
                details: "terminal response generation is no longer active".into(),
            });
        }
        let mut writer = self
            .writer
            .lock()
            .map_err(|error| TerminalError::PtyIoError {
                details: format!("lock poisoned: {error}"),
            })?;
        if !active() {
            return Err(TerminalError::PtyIoError {
                details: "terminal response generation is no longer active".into(),
            });
        }
        let writer = writer.as_mut().ok_or_else(|| TerminalError::PtyIoError {
            details: RELEASED_DESCRIPTORS.into(),
        })?;
        let cursor;
        let bytes = match reply {
            TerminalReply::CursorPosition(report) => {
                // The Windows start gate preanswered only the initial native
                // 1;1 query. Color and device replies cannot consume that slot.
                if self
                    .startup_cursor_report_sent
                    .swap(false, Ordering::AcqRel)
                    && report.row == 1
                    && report.col == 1
                {
                    return Ok(());
                }
                cursor = format!("\x1b[{};{}R", report.row, report.col);
                cursor.as_bytes()
            }
            // Match xterm.js and its fixed XTERM_THEME_DARK palette in app.js
            // (SPEC-2356), which applies in both application themes.
            TerminalReply::PrimaryDeviceAttributes => b"\x1b[?1;2c",
            TerminalReply::SecondaryDeviceAttributes => b"\x1b[>0;276;0c",
            TerminalReply::DeviceStatus => b"\x1b[0n",
            // Known and off: an update is always over by the time it asks.
            TerminalReply::SynchronizedOutputMode => b"\x1b[?2026;2$y",
            TerminalReply::ForegroundColor => b"\x1b]10;rgb:e8e8/eaea/eded\x1b\\",
            TerminalReply::BackgroundColor => b"\x1b]11;rgb:0a0a/0d0d/1212\x1b\\",
        };
        Self::write_with_locked_writer(&mut **writer, bytes, 0)
    }

    fn write_ordinary_input(&self, data: &[u8], human: bool) -> Result<(), TerminalError> {
        self.write_ordinary_input_before_writer(data, human, || Ok(()))
    }

    fn write_ordinary_input_before_writer(
        &self,
        data: &[u8],
        human: bool,
        before_writer: impl FnOnce() -> Result<(), TerminalError>,
    ) -> Result<(), TerminalError> {
        self.write_ordinary_input_accepting(data, human, false, |_, commit| commit(), before_writer)
    }

    fn write_ordinary_input_accepting(
        &self,
        data: &[u8],
        human: bool,
        authorize: bool,
        accept: impl FnOnce(
            bool,
            &mut dyn FnMut() -> Result<(), TerminalError>,
        ) -> Result<(), TerminalError>,
        before_writer: impl FnOnce() -> Result<(), TerminalError>,
    ) -> Result<(), TerminalError> {
        let mut state = self
            .input_state
            .lock()
            .map_err(|error| TerminalError::PtyIoError {
                details: format!("input state lock poisoned: {error}"),
            })?;
        // A protected callback already owns the physical writer. Its ordinary
        // input must queue without waiting for an earlier ordinary writer's
        // ordering guard, or each writer would wait for the other.
        let _order = if state.protected {
            None
        } else {
            drop(state);
            let order =
                self.ordinary_input_order
                    .lock()
                    .map_err(|error| TerminalError::PtyIoError {
                        details: format!("ordinary input order lock poisoned: {error}"),
                    })?;
            state = self
                .input_state
                .lock()
                .map_err(|error| TerminalError::PtyIoError {
                    details: format!("input state lock poisoned: {error}"),
                })?;
            Some(order)
        };
        if !self.generation_active.load(Ordering::Acquire) {
            return Err(TerminalError::PtyIoError {
                details: "PTY input generation is no longer active".to_string(),
            });
        }
        let revision = state.ordinary_input_revision;
        let mut framing = state.raw_framing;
        let confirms = framing.observe(data);
        let pending: Arc<[u8]> = Arc::from(data);
        let discard_pending = || {
            if let Ok(mut state) = self.input_state.lock() {
                state.queued.retain(|entry| !Arc::ptr_eq(entry, &pending));
            }
        };
        let mut accepted = false;
        let mut protected = if authorize {
            false
        } else {
            accepted = true;
            self.note_open_menus(&mut state);
            state.accept_ordinary(data, human, framing, &pending)
        };
        drop(state);
        let result = if authorize {
            accept(confirms, &mut || {
                let mut state =
                    self.input_state
                        .lock()
                        .map_err(|error| TerminalError::PtyIoError {
                            details: format!("input state lock poisoned: {error}"),
                        })?;
                if accepted
                    || !self.generation_active.load(Ordering::Acquire)
                    || state.ordinary_input_revision != revision
                    || (_order.is_none() && !state.protected)
                {
                    return Err(TerminalError::PtyIoError {
                        details: "ordinary input changed before queue acceptance".into(),
                    });
                }
                self.note_open_menus(&mut state);
                protected = state.accept_ordinary(data, human, framing, &pending);
                accepted = true;
                Ok(())
            })
        } else {
            Ok(())
        };
        if let Err(error) = result {
            discard_pending();
            return Err(error);
        }
        if !accepted {
            return Err(TerminalError::PtyIoError {
                details: "ordinary input was not accepted".into(),
            });
        }
        if protected {
            return Ok(());
        }
        // The acceptance callback has released Session/runtime guards before
        // waiting for the physical writer. Never hold input_state over I/O.
        if let Err(error) = before_writer() {
            discard_pending();
            return Err(error);
        }
        let lock_started = Instant::now();
        let mut writer = self.writer.lock().map_err(|error| {
            discard_pending();
            TerminalError::PtyIoError {
                details: format!("lock poisoned: {error}"),
            }
        })?;
        let lock_wait_us = lock_started.elapsed().as_micros() as u64;
        let mut state = self
            .input_state
            .lock()
            .map_err(|error| TerminalError::PtyIoError {
                details: format!("input state lock poisoned: {error}"),
            })?;
        if !self.generation_active.load(Ordering::Acquire) {
            state.queued.retain(|entry| !Arc::ptr_eq(entry, &pending));
            return Err(TerminalError::PtyIoError {
                details: "PTY input generation is no longer active".to_string(),
            });
        }
        // A reservation may have started while we waited. Preserve its atomic
        // body/submit ordering; the ordinary revision was recorded only once.
        if state.protected {
            return Ok(());
        }
        let Some(index) = state
            .queued
            .iter()
            .position(|entry| Arc::ptr_eq(entry, &pending))
        else {
            // The reservation already flushed this exact chunk. Do not write
            // it again after its original caller finally acquires the writer.
            return Ok(());
        };
        // A failed physical write must never leave bytes for a later flush.
        state.queued.remove(index);
        drop(state);

        let writer = writer.as_mut().ok_or_else(|| TerminalError::PtyIoError {
            details: RELEASED_DESCRIPTORS.to_string(),
        })?;
        Self::write_with_locked_writer(&mut **writer, data, lock_wait_us)
    }

    /// Whether the last ordinary keystrokes left unsent prompt content in the
    /// TUI composer. Escape-only navigation and protected injects do not
    /// count; submit (`\r`/`\n`) and composer-clear (Ctrl+C / Ctrl+U) reset it.
    pub fn has_unsent_user_input(&self) -> bool {
        self.input_state
            .lock()
            .map(|state| state.has_unsent_input())
            .unwrap_or(false)
    }

    /// Ordinary input observed through any direct PTY input route.
    pub fn ordinary_input_revision(&self) -> Option<u64> {
        self.input_state
            .lock()
            .ok()
            .map(|state| state.ordinary_input_revision)
    }

    /// Read-only input facts for a remote owner projection, under one input lock.
    /// A clock preceding the last human input is conservatively not quiet.
    pub fn ordinary_input_observation(&self) -> Option<(u64, bool, Option<Duration>)> {
        let state = self.input_state.lock().ok()?;
        Some((
            state.ordinary_input_revision,
            state.has_unsent_input(),
            state.last_human_input_at.map(|at| {
                gwt_core::operation_deadline::now()
                    .checked_duration_since(at)
                    .unwrap_or(Duration::ZERO)
            }),
        ))
    }

    /// How long ago a person pressed a key here. What the terminal sends by
    /// itself is no key.
    pub fn since_human_key(&self) -> Option<Duration> {
        let at = self.input_state.lock().ok()?.last_human_key_at?;
        Some(gwt_core::operation_deadline::now().saturating_duration_since(at))
    }

    /// Atomically observe an empty composer after a full human quiet interval.
    pub fn quiet_ordinary_input_revision(&self, quiet_for: Duration) -> Option<u64> {
        let state = self.input_state.lock().ok()?;
        (!state.has_unsent_input() && state.human_input_is_quiet(quiet_for))
            .then_some(state.ordinary_input_revision)
    }

    /// Reserve pane-wide input ordering across a multi-write submit. Ordinary
    /// key input is queued until the reservation is released.
    pub fn reserve_input_transaction(
        self: &Arc<Self>,
    ) -> Result<PtyInputReservation, TerminalError> {
        self.ensure_prompt_input_ready()?;
        let mut state = self
            .input_state
            .lock()
            .map_err(|error| TerminalError::PtyIoError {
                details: format!("input state lock poisoned: {error}"),
            })?;
        if !self.generation_active.load(Ordering::Acquire) {
            return Err(TerminalError::PtyIoError {
                details: "PTY input generation is no longer active".to_string(),
            });
        }
        if state.protected {
            return Err(TerminalError::PtyIoError {
                details: INPUT_IS_TAKEN.to_string(),
            });
        }
        let previous_transaction_revision = state.protected_transaction_revision;
        let transaction_revision =
            previous_transaction_revision
                .checked_add(1)
                .ok_or_else(|| TerminalError::PtyIoError {
                    details: "protected PTY input transaction revision exhausted".to_string(),
                })?;
        state.protected_transaction_revision = transaction_revision;
        state.protected = true;
        drop(state);
        Ok(PtyInputReservation {
            handle: Arc::clone(self),
            previous_transaction_revision,
            transaction_revision,
        })
    }

    /// Revoke this writer generation without waiting for an in-flight physical
    /// write. New transactions fail immediately; teardown can finish the
    /// physical commit barrier on a background worker.
    pub fn revoke_input_generation(&self) {
        self.generation_active.store(false, Ordering::Release);
    }

    /// Finish invalidating this writer generation at the physical-write commit
    /// point. Logical lifecycle transitions should call
    /// [`Self::revoke_input_generation`] first so new input is rejected without
    /// waiting for an in-flight writer; background teardown then calls this
    /// barrier before releasing the registry entry.
    pub fn invalidate_input_generation(&self) {
        self.revoke_input_generation();
        let _writer = self
            .writer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
    }

    fn write_with_locked_writer(
        writer: &mut dyn Write,
        data: &[u8],
        lock_wait_us: u64,
    ) -> Result<(), TerminalError> {
        let write_started = Instant::now();
        let write_result = writer.write_all(data);
        let write_us = write_started.elapsed().as_micros() as u64;
        write_result.map_err(|e| TerminalError::PtyIoError {
            details: e.to_string(),
        })?;

        let flush_started = Instant::now();
        let flush_result = writer.flush();
        let flush_us = flush_started.elapsed().as_micros() as u64;

        tracing::debug!(
            target: "gwt_input_trace",
            stage = "pty_writer",
            lock_wait_us,
            write_us,
            flush_us,
            ok = flush_result.is_ok(),
            "PTY writer completed write_all + flush"
        );

        flush_result.map_err(|e| TerminalError::PtyIoError {
            details: e.to_string(),
        })?;
        Ok(())
    }

    fn release_protected_input(&self, writer: &mut Option<Box<dyn Write + Send>>) {
        let Some(writer) = writer.as_mut() else {
            if let Ok(mut state) = self.input_state.lock() {
                state.queued.clear();
                state.protected = false;
            }
            return;
        };
        loop {
            let queued = match self.input_state.lock() {
                Ok(mut state)
                    if self.generation_active.load(Ordering::Acquire)
                        && !state.queued.is_empty() =>
                {
                    state.queued.drain(..).collect::<Vec<_>>()
                }
                Ok(mut state) => {
                    state.queued.clear();
                    state.protected = false;
                    return;
                }
                Err(_) => return,
            };
            for bytes in queued {
                if let Err(error) = Self::write_with_locked_writer(&mut *writer, &bytes, 0) {
                    tracing::warn!(%error, "queued PTY input failed after protected submit");
                }
            }
        }
    }

    /// Resize the PTY window.
    ///
    /// Emits an `info` event at `target = gwt::resize::pty` with the resolved
    /// dimensions and total wall time so SPEC-2014 Phase C diagnostics can
    /// pinpoint Windows ConPTY stalls from `~/.gwt/logs/` alone. The lock and
    /// the underlying `MasterPty::resize` are timed separately because the
    /// lock contention pattern differs on Windows vs Unix.
    ///
    /// Phase C5: when `total_elapsed_ms` exceeds [`SLOW_RESIZE_WARN_MS`] the
    /// `info` event is upgraded to a `warn` so slow-path operators (and
    /// `~/.gwt/logs/` greps) can flag Windows ConPTY hangs without having to
    /// hand-correlate the elapsed-time field.
    pub fn resize(&self, cols: u16, rows: u16) -> Result<(), TerminalError> {
        self.resize_and_check_unchanged(cols, rows).map(|_| ())
    }

    /// True only when the live native master confirms the complete requested size.
    pub(crate) fn resize_and_check_unchanged(
        &self,
        cols: u16,
        rows: u16,
    ) -> Result<bool, TerminalError> {
        let started = Instant::now();
        let master = self.master.lock().map_err(|e| TerminalError::PtyIoError {
            details: format!("lock poisoned: {e}"),
        })?;
        let lock_elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        // A released PTY has no window left to resize. Reporting an error here
        // would turn every routine layout pass over a finished pane into a
        // logged failure (Issue #4142).
        let Some(master) = master.as_ref() else {
            return Ok(false);
        };
        let size = PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        };
        // ConPTY repaints even for an unchanged grid. Query the actual master
        // so external size changes are repaired and query errors still resize.
        if master.get_size().is_ok_and(|current| current == size) {
            return Ok(true);
        }
        // The shared handle can resize independently of the pane's parser.
        self.set_grok_prompt_readiness(GrokPromptReadiness::Unknown);
        let resize_started = Instant::now();
        let outcome = master.resize(size);
        let resize_elapsed_ms =
            u64::try_from(resize_started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let total_elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        match outcome {
            Ok(()) => {
                if total_elapsed_ms >= SLOW_RESIZE_WARN_MS {
                    tracing::warn!(
                        target: "gwt::resize::pty",
                        cols = cols,
                        rows = rows,
                        lock_elapsed_ms = lock_elapsed_ms,
                        resize_elapsed_ms = resize_elapsed_ms,
                        total_elapsed_ms = total_elapsed_ms,
                        outcome = "slow",
                        threshold_ms = SLOW_RESIZE_WARN_MS,
                        "PTY resize completed but exceeded slow-path threshold"
                    );
                } else {
                    tracing::info!(
                        target: "gwt::resize::pty",
                        cols = cols,
                        rows = rows,
                        lock_elapsed_ms = lock_elapsed_ms,
                        resize_elapsed_ms = resize_elapsed_ms,
                        total_elapsed_ms = total_elapsed_ms,
                        outcome = "ok",
                        "PTY resize completed"
                    );
                }
                Ok(false)
            }
            Err(e) => {
                let details = e.to_string();
                tracing::warn!(
                    target: "gwt::resize::pty",
                    cols = cols,
                    rows = rows,
                    lock_elapsed_ms = lock_elapsed_ms,
                    resize_elapsed_ms = resize_elapsed_ms,
                    total_elapsed_ms = total_elapsed_ms,
                    outcome = "error",
                    error = %details,
                    "PTY resize failed"
                );
                Err(TerminalError::PtyIoError { details })
            }
        }
    }

    /// Terminate the child process and every descendant in its process group.
    ///
    /// Terminating the group is required so that grandchildren cannot keep
    /// the PTY slave open after the direct child exits. While the slave stays
    /// open the master reader does not observe EOF, which would otherwise
    /// strand the reader thread (and its `Arc<Mutex<Pane>>`) and prevent the
    /// Drop chain from running.
    ///
    /// This must not wait for the child to reap. `portable-pty`'s Unix
    fn apply_process_policy(&self, policy: ProcessPolicy) -> Result<(), TerminalError> {
        let pid = self
            .process_id()
            .ok_or_else(|| TerminalError::PtyCreationFailed {
                reason: "apply process policy: PTY child has no process id".to_string(),
            })?;
        let mut group = match self.process_group.lock() {
            Ok(group) => group,
            Err(poisoned) => poisoned.into_inner(),
        };
        group
            .apply_policy(pid, policy)
            .map_err(|reason| TerminalError::PtyCreationFailed {
                reason: format!("apply process policy: {reason}"),
            })
    }

    /// Lift this tree's CPU cap while it contains any canonical verification
    /// lease holder, and restore it afterwards (Issues #4405 / #5816).
    /// Returns whether the cap changed.
    pub fn relieve_cap_for_lease_holders(
        &self,
        holder_pids: &[u32],
    ) -> Result<bool, TerminalError> {
        let mut group = match self.process_group.lock() {
            Ok(group) => group,
            Err(poisoned) => poisoned.into_inner(),
        };
        group
            .relieve_cap_for_lease_holders(holder_pids)
            .map_err(|details| TerminalError::PtyIoError { details })
    }

    /// `Child::kill` sends SIGHUP and sleeps up to ~200ms; that wait used to
    /// run on the GUI event loop and freeze every `pane.*` operation during
    /// consecutive live-PTY closes (Issue #3705).
    pub fn kill(&self) -> Result<(), TerminalError> {
        let mut group = match self.process_group.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        self.ensure_termination_armed()?;
        #[cfg(unix)]
        if let Some(seat) = &self.seat {
            seat.announce_end();
        }
        let group_result = group
            .terminate()
            .map_err(|details| TerminalError::PtyIoError { details });
        let child_result = self.child.kill();
        drop(group);

        if child_result? {
            return group_result;
        }
        #[cfg(target_os = "macos")]
        self.reap_requested.store(true, Ordering::Release);
        let reaped = self.child.try_wait().ok().flatten().is_some();
        if !reaped {
            // Reap off the caller thread. Immediate try_wait after SIGKILL
            // often misses the exit, and a zombie still looks alive to
            // `kill(pid, 0)` (Issue #3705 / pty lifecycle tests).
            reap_child_in_background(
                Arc::clone(&self.child),
                #[cfg(target_os = "macos")]
                Some(self.unread_output()),
            );
        }
        group_result
    }

    /// Hang up on a shell and give it up to `grace` to save its history and
    /// end by itself. Whatever is left is for [`Self::kill`]. Waits, so never
    /// call it on an event loop. Windows has no such signal.
    pub fn hang_up(&self, grace: Duration) {
        #[cfg(unix)]
        {
            let sent = self.ensure_termination_armed().is_ok()
                && self
                    .process_group
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .hang_up()
                    .is_ok();
            let started = Instant::now();
            while sent && started.elapsed() < grace && matches!(self.child.try_wait(), Ok(None)) {
                std::thread::sleep(Duration::from_millis(100).min(grace));
            }
        }
        #[cfg(not(unix))]
        let _ = grace;
    }

    /// Record a teardown request before signalling the exact captured child.
    pub fn record_finalizer_stop(&self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            self.finalizer_stop_requested.store(true, Ordering::Release);
        }
    }

    /// An exit must agree with the termination requested by the finalizer.
    pub fn stopped_by_finalizer(&self) -> bool {
        if !self.finalizer_stop_requested.load(Ordering::Acquire) {
            return false;
        }
        let Ok(Some(status)) = self.child.try_wait() else {
            return false;
        };
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;

            let killed = ExitStatus::from(std::process::ExitStatus::from_raw(libc::SIGKILL));
            status.signal() == killed.signal()
        }
        #[cfg(not(unix))]
        {
            // The Windows Job and ConPTY child killer both use exit code 1.
            status.exit_code() == 1
        }
    }

    /// Terminate the captured tree and confirm all its members have exited.
    ///
    /// This bounded wait belongs on a background finalizer, never the GUI loop.
    /// Returns false when the timeout expires and propagates OS observation errors.
    pub fn terminate_and_wait_for_tree(&self, timeout: Duration) -> Result<bool, TerminalError> {
        // An already-exited Unix group can reject the initial signal. Only
        // the complete captured-tree proof below can establish its exit.
        let kill_result = self.kill();
        let mut group = match self.process_group.lock() {
            Ok(group) => group,
            Err(poisoned) => poisoned.into_inner(),
        };
        self.ensure_termination_armed()?;
        let exited = group
            .terminate_and_wait(timeout)
            .map_err(|details| TerminalError::PtyIoError { details })?;
        if exited {
            self.tree_exit_confirmed.store(true, Ordering::Release);
        } else {
            kill_result?;
        }
        Ok(exited)
    }

    /// Relinquish the ability to signal the captured tree during owner shutdown.
    /// The caller retains any existing exit proof and PTY descriptors.
    pub fn disarm_termination(&self) -> Result<(), TerminalError> {
        let mut group = self
            .process_group
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        #[cfg(windows)]
        group
            .disarm_termination()
            .map_err(|details| TerminalError::PtyIoError { details })?;
        #[cfg(unix)]
        group.disarm_termination();
        self.termination_disarmed.store(true, Ordering::Release);
        Ok(())
    }

    /// Whether this handle has relinquished process termination authority.
    pub fn termination_disarmed(&self) -> bool {
        self.termination_disarmed.load(Ordering::Acquire)
    }

    fn ensure_termination_armed(&self) -> Result<(), TerminalError> {
        if self.termination_disarmed() {
            return Err(TerminalError::PtyIoError {
                details: "PTY process termination was disarmed".into(),
            });
        }
        Ok(())
    }

    /// Whether the captured tree's exit has been confirmed, beyond leader reap.
    pub fn tree_exit_confirmed(&self) -> bool {
        self.tree_exit_confirmed.load(Ordering::Acquire)
    }

    /// Returns the OS process id of the spawned child, if available.
    pub fn process_id(&self) -> Option<u32> {
        self.child.pid
    }

    /// Returns a reader for the PTY output.
    ///
    /// The reader can be used in a separate thread/task to read output asynchronously.
    pub fn reader(&self) -> Result<Box<dyn Read + Send>, TerminalError> {
        let master = self.master.lock().map_err(|e| TerminalError::PtyIoError {
            details: format!("lock poisoned: {e}"),
        })?;
        match master.as_ref() {
            Some(master) => {
                let reader = master
                    .try_clone_reader()
                    .map_err(|e| TerminalError::PtyIoError {
                        details: e.to_string(),
                    })?;
                #[cfg(target_os = "macos")]
                {
                    // Register under master so a reaper cannot consume between
                    // cloning the reader and publishing its ownership.
                    self.output_readers.fetch_add(1, Ordering::Release);
                    Ok(Box::new(RegisteredPtyReader {
                        reader,
                        readers: Arc::clone(&self.output_readers),
                    }))
                }
                #[cfg(not(target_os = "macos"))]
                Ok(reader)
            }
            // Issue #4142: the descriptors were released after the child was
            // reaped, so there is no stream left to clone. An already-drained
            // reader lets a reader thread that arrives after the release
            // finish on EOF, exactly as it would have on the real PTY, instead
            // of reporting the pane as errored.
            None => Ok(Box::new(std::io::empty())),
        }
    }

    /// Drop the master and writer descriptors while keeping the child handle
    /// and its exit status readable.
    ///
    /// Called once the child has been reaped (Issue #4142). A pane that stays
    /// on screen for recovery diagnostics keeps its vt100 screen, which lives
    /// in `Pane`, not in these descriptors; holding them costs two `/dev/ptmx`
    /// entries per finished pane against a soft `RLIMIT_NOFILE` that the GUI
    /// shares with every other agent. The reader clone handed to the output
    /// thread is unaffected and still drains to EOF.
    pub fn release_descriptors(&self) {
        self.revoke_input_generation();
        if let Ok(mut writer) = self.writer.lock() {
            drop(writer.take());
        }
        if let Ok(mut master) = self.master.lock() {
            drop(master.take());
        }
    }

    /// Try to wait for the child process without blocking.
    ///
    /// Returns `Some(ExitStatus)` if the child has exited, `None` if still running.
    pub fn try_wait(&self) -> Result<Option<ExitStatus>, TerminalError> {
        #[cfg(target_os = "macos")]
        if self.reap_requested.load(Ordering::Acquire) {
            self.unread_output()
                .drain()
                .map_err(|error| TerminalError::PtyIoError {
                    details: format!("output_unconsumed: could not drain PTY output: {error}"),
                })?;
        }
        self.child.try_wait()
    }

    /// Block until the direct child exits, without holding pane, child-state,
    /// input, or descriptor locks. Concurrent callers share the exit result.
    pub fn wait(&self) -> Result<ExitStatus, TerminalError> {
        self.child.wait()
    }

    #[cfg(target_os = "macos")]
    fn unread_output(&self) -> UnreadPtyOutput {
        UnreadPtyOutput {
            master: Arc::clone(&self.master),
            writer: Arc::clone(&self.writer),
            readers: Arc::clone(&self.output_readers),
        }
    }

    /// Explain why the captured child still lacks an exit receipt. This is
    /// diagnostic evidence only; an absent PID never substitutes for try_wait.
    #[cfg(target_os = "macos")]
    pub fn unreaped_child_reason(&self) -> String {
        unreaped_child_reason(self.process_id(), &self.unread_output())
    }
}

#[cfg(target_os = "macos")]
fn unreaped_child_reason(pid: Option<u32>, output: &UnreadPtyOutput) -> String {
    let Some(pid) = pid else {
        return "child_missing: captured child has no process id".into();
    };
    // SAFETY: getpgid only queries the captured process id.
    let pgid = unsafe { libc::getpgid(pid as libc::pid_t) };
    if pgid == -1 {
        let error = std::io::Error::last_os_error();
        return if error.raw_os_error() == Some(libc::ESRCH) {
            format!("child_missing: captured pid {pid} disappeared without an exit receipt")
        } else {
            format!("child_exit_unconfirmed: getpgid({pid}) failed: {error}")
        };
    }
    if pgid != pid as libc::pid_t {
        return format!("child_other_pgid: captured pid {pid} is in pgid {pgid}");
    }
    match output.has_readable_output() {
        Ok(true) => {
            format!("output_unconsumed: captured pid {pid} still has readable PTY output")
        }
        Ok(false) => {
            format!("child_exit_unconfirmed: captured pid {pid} has no readable PTY output")
        }
        Err(error) => format!("output_unconsumed: PTY output state is unavailable: {error}"),
    }
}

fn reap_child_in_background(
    child: Arc<PtyChild>,
    #[cfg(target_os = "macos")] output: Option<UnreadPtyOutput>,
) {
    thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            #[cfg(target_os = "macos")]
            if let Some(output) = output.as_ref() {
                if let Err(error) = output.drain() {
                    tracing::debug!(%error, "background PTY reap could not drain unread output");
                }
            }
            match child.try_wait() {
                Ok(Some(_)) | Err(_) => return,
                Ok(None) => {}
            }
            thread::sleep(Duration::from_millis(10));
        }
    });
}

fn pending_spawn_error(handle: PtyHandle, reason: String) -> TerminalError {
    let _ = handle.kill();
    TerminalError::PtyCreationFailed {
        reason: describe_pty_creation_failure(reason),
    }
}

/// Run the trusted side of a PTY start gate configured by
/// [`PtyHandle::spawn_pending`]. The helper connects and proves it is blocked,
/// then executes the target only after the owning process sends release.
/// Closing the connection before release exits successfully without starting
/// the target.
#[allow(
    clippy::disallowed_methods,
    reason = "the parent already normalized the target before encoding it; Unix must use CommandExt::exec to preserve the gated PID"
)]
pub fn run_start_gate_from_env() -> Result<i32, TerminalError> {
    let endpoint = std::env::var(START_GATE_ENDPOINT_ENV).map_err(|error| {
        TerminalError::PtyCreationFailed {
            reason: format!("missing PTY start-gate endpoint: {error}"),
        }
    })?;
    let nonce =
        std::env::var(START_GATE_NONCE_ENV).map_err(|error| TerminalError::PtyCreationFailed {
            reason: format!("missing PTY start-gate nonce: {error}"),
        })?;
    let target =
        std::env::var(START_GATE_TARGET_ENV).map_err(|error| TerminalError::PtyCreationFailed {
            reason: format!("missing PTY start-gate target: {error}"),
        })?;
    let (command, args) = decode_start_gate_target(&target)?;
    if command.is_empty() || nonce.is_empty() {
        return Err(TerminalError::PtyCreationFailed {
            reason: "PTY start-gate target and nonce must not be empty".to_string(),
        });
    }

    let mut gate =
        TcpStream::connect(&endpoint).map_err(|error| TerminalError::PtyCreationFailed {
            reason: format!("connect PTY start gate at {endpoint}: {error}"),
        })?;
    // SPEC #1921 Phase 86 T518: the helper runs with the target's exact
    // environment, so it is the right place to notice a target that cannot
    // exist. Reporting it through the handshake keeps such launches on the
    // owner's pre-spawn failure path instead of releasing a doomed target.
    let target_missing = !start_gate_target_can_exist(&command);
    let mut hello = Vec::with_capacity(1 + nonce.len());
    hello.push(if target_missing {
        START_GATE_TARGET_MISSING
    } else {
        START_GATE_HELLO
    });
    hello.extend_from_slice(nonce.as_bytes());
    gate.write_all(&hello)
        .and_then(|()| gate.flush())
        .map_err(|error| TerminalError::PtyIoError {
            details: format!("send PTY start-gate handshake: {error}"),
        })?;
    if target_missing {
        drop(gate);
        return Err(TerminalError::PtyCreationFailed {
            reason: format!("PTY start-gate target not found: {command}"),
        });
    }
    let mut release = [0_u8; 1];
    match gate.read_exact(&mut release) {
        Ok(()) if release[0] == START_GATE_RELEASE => {}
        Ok(()) => {
            return Err(TerminalError::PtyIoError {
                details: "invalid PTY start-gate release".to_string(),
            })
        }
        Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(0),
        Err(error) => {
            return Err(TerminalError::PtyIoError {
                details: format!("wait for PTY start-gate release: {error}"),
            })
        }
    }
    drop(gate);

    let mut target = Command::new(command);
    target.args(args);
    for key in [
        START_GATE_ENDPOINT_ENV,
        START_GATE_NONCE_ENV,
        START_GATE_TARGET_ENV,
    ] {
        target.env_remove(key);
    }

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;

        let error = target.exec();
        Err(TerminalError::PtyCreationFailed {
            reason: format!("execute released PTY target: {error}"),
        })
    }
    #[cfg(windows)]
    {
        let status = target
            .status()
            .map_err(|error| TerminalError::PtyCreationFailed {
                reason: format!("execute released PTY target: {error}"),
            })?;
        Ok(status.code().unwrap_or(1))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let status = target
            .status()
            .map_err(|error| TerminalError::PtyCreationFailed {
                reason: format!("execute released PTY target: {error}"),
            })?;
        Ok(status.code().unwrap_or(1))
    }
}

impl PtyInputState {
    fn accept_ordinary(
        &mut self,
        data: &[u8],
        human: bool,
        framing: RawInputFraming,
        pending: &Arc<[u8]>,
    ) -> bool {
        if !data.is_empty() && !is_terminal_report(data) {
            self.ordinary_input_revision = self.ordinary_input_revision.saturating_add(1);
            if human {
                self.last_human_key_at = Some(gwt_core::operation_deadline::now());
            }
        }
        if human
            && (chunk_has_prompt_content(data)
                || data
                    .iter()
                    .any(|byte| matches!(byte, b'\r' | b'\n' | 0x03 | 0x15)))
        {
            self.last_human_input_at = Some(gwt_core::operation_deadline::now());
        }
        self.note_user_input(data);
        self.raw_framing = framing;
        self.queued.push_back(Arc::clone(pending));
        self.protected
    }

    fn human_input_is_quiet(&self, quiet_for: Duration) -> bool {
        self.last_human_input_at.is_none_or(|at| {
            gwt_core::operation_deadline::now()
                .checked_duration_since(at)
                .is_some_and(|elapsed| elapsed >= quiet_for)
        })
    }

    /// Whether the input line can hold words that a person typed and did not send.
    fn has_unsent_input(&self) -> bool {
        let is_gone = matches!(
            self.draft,
            Draft::Deleted { exactly: false } | Draft::Cleared
        ) && self.input_line.is_empty.load(Ordering::Acquire);
        self.unsent_user_input && !is_gone
    }

    fn set_draft(&mut self, draft: Draft) {
        let is_deleted =
            |draft| matches!(draft, Draft::Deleted { exactly: false } | Draft::Cleared);
        self.input_line
            .was_cleared
            .store(draft == Draft::Cleared, Ordering::Release);
        let is_other = draft != self.draft && (is_deleted(draft) || is_deleted(self.draft));
        if is_other || draft == Draft::Cleared {
            // Only a screen that is drawn from now on tells. A tool whose line
            // gwt never found has none that could.
            let is_believed =
                draft == Draft::Cleared && !self.input_line.was_seen.load(Ordering::Acquire);
            self.input_line
                .is_empty
                .store(is_believed, Ordering::Release);
            self.input_line.is_untold.store(true, Ordering::Release);
            self.input_line
                .is_watched
                .store(is_deleted(draft), Ordering::Release);
        }
        self.draft = draft;
    }

    fn next_draft(&self, keys: &[u8]) -> Draft {
        if keys.is_empty() || is_terminal_report(keys) {
            return self.draft;
        }
        let was_empty = !self.may_have_recalled.load(Ordering::Acquire);
        let (mut letters, mut exactly) = match self.draft {
            Draft::Letters(letters) => (letters, true),
            Draft::None if was_empty => (0, true),
            Draft::Deleted { exactly } => (0, exactly || !self.has_unsent_input()),
            // Only a line that is really empty can be counted from.
            Draft::Cleared => (
                0,
                !self.has_unsent_input()
                    && !self.input_line.holds_text_of_gwt.load(Ordering::Acquire),
            ),
            Draft::None | Draft::Unknown => return Draft::Unknown,
        };
        let Ok(keys) = std::str::from_utf8(keys) else {
            return Draft::Unknown;
        };
        for key in keys.chars() {
            match key {
                '\x7f' if letters > 0 => letters -= 1,
                '\x7f' => exactly &= was_empty && !self.text_of_gwt,
                // What is typed behind the rest of something is no count.
                key if !is_one_letter(key) || !exactly => return Draft::Unknown,
                _ => letters += 1,
            }
        }
        if letters > 0 {
            Draft::Letters(letters)
        } else {
            Draft::Deleted { exactly }
        }
    }

    fn note_user_input(&mut self, data: &[u8]) {
        let only_deletes = data.iter().all(|byte| matches!(byte, 0x08 | 0x7f));
        let types = chunk_has_prompt_content(data) && !only_deletes;
        if !is_terminal_report(data) && (types || data.contains(&0x03)) {
            // The last screen says nothing about what comes there now.
            self.input_line
                .was_shown_empty
                .store(false, Ordering::Release);
        }
        self.note_keys(data);
        self.input_line
            .has_draft
            .store(self.unsent_user_input, Ordering::Release);
    }

    /// After a key that cleared the line, only the screen tells what comes back,
    /// also once it showed the line empty. A key that types nothing and sends
    /// nothing does not change that.
    fn leaves_it_to_the_screen(&self, data: &[u8]) -> bool {
        let types_nothing =
            !next_unsent_user_input(false, data) && next_unsent_user_input(true, data);
        let clears_nothing = data == b"\x15" && !self.has_unsent_input();
        let mut framing = self.raw_framing;
        let is_pasted = framing.paste
            || data.iter().any(|&byte| {
                framing.observe(&[byte]);
                framing.paste
            });
        self.draft == Draft::Cleared
            && self.unsent_user_input
            && self.input_line.is_watched.load(Ordering::Acquire)
            && (types_nothing || clears_nothing)
            && !is_pasted
    }

    fn note_keys(&mut self, data: &[u8]) {
        if self.leaves_it_to_the_screen(data) {
            if data == b"\x15" {
                self.may_have_recalled.store(false, Ordering::Release);
            }
            self.note_recalling_key(data);
            return;
        }
        if self.unsent_user_input && !self.has_unsent_input() {
            self.unsent_user_input = false;
            // gwt typed into the line since the screen showed that it is gone.
            if !self.input_line.is_watched.load(Ordering::Acquire) {
                self.set_draft(Draft::None);
            }
        }
        // The number of a row is the whole answer to a choice. No Enter follows
        // it, and it leaves nothing in the composer.
        if self.choice_open && matches!(data, [b'0'..=b'9']) {
            return;
        }
        // Enter makes a new line after a backslash, and so does Ctrl+J.
        let after_backslash = std::mem::replace(&mut self.after_backslash, data.ends_with(b"\\"));
        if self.unsent_user_input && (data == b"\n" || after_backslash && data == b"\r") {
            self.set_draft(Draft::Unknown);
            return;
        }
        let had_words = self.has_unsent_input();
        // No break inside a paste submits it.
        let mut framing = self.raw_framing;
        let mut typed = 0;
        for at in 0..data.len() {
            let was_pasted = framing.paste;
            framing.observe(&data[at..=at]);
            if was_pasted || framing.paste {
                self.unsent_user_input =
                    next_unsent_user_input(self.unsent_user_input, &data[typed..at]);
                self.unsent_user_input |= was_pasted && framing.prefix == 0 && framing.paste;
                typed = at + 1;
            }
        }
        let last = &data[typed..];
        let clears_at = last.iter().rposition(|byte| matches!(byte, 0x03 | 0x15));
        let cleared = clears_at.is_some_and(|at| {
            let (before, after) = (&last[..at], &last[at + 1..]);
            // Ctrl+C can also bring back the words of the turn that it stops.
            let stops = last[at] == 0x03 && !self.menu_open && !self.text_of_gwt;
            let had_words = had_words
                || stops
                || self.may_have_recalled.load(Ordering::Acquire)
                || next_unsent_user_input(self.unsent_user_input, before);
            had_words && next_unsent_user_input(true, after)
        });
        let draft = if cleared {
            Draft::Cleared
        } else if typed > 0 || framing.paste || (framing.prefix > 0 && self.draft != Draft::Cleared)
        {
            Draft::Unknown
        } else {
            self.next_draft(last)
        };
        self.unsent_user_input = cleared || next_unsent_user_input(self.unsent_user_input, last);
        self.unsent_user_input &= draft != (Draft::Deleted { exactly: true });
        let is_over =
            !self.unsent_user_input && matches!(draft, Draft::Letters(_) | Draft::Unknown);
        self.set_draft(if is_over { Draft::None } else { draft });
        // Ctrl+U on an empty line changes nothing, so a tool may draw nothing
        // that tells. Ctrl+C can still bring words back.
        if cleared
            && !last.contains(&0x03)
            && self.input_line.was_shown_empty.load(Ordering::Acquire)
        {
            self.input_line.is_empty.store(true, Ordering::Release);
        }
        if last
            .iter()
            .any(|byte| matches!(byte, b'\r' | b'\n' | 0x03 | 0x15))
        {
            // Enter in a menu can choose an earlier point of the conversation.
            let chose = self.points_at_a_choice && matches!(last, [b'\r' | b'\n']);
            self.may_have_recalled.store(chose, Ordering::Release);
        } else {
            self.note_recalling_key(last);
        }
    }

    fn note_recalling_key(&mut self, key: &[u8]) {
        // The arrows, and Ctrl+N, Ctrl+P, Ctrl+R and Ctrl+Y. Ctrl+V brings a
        // picture. Esc stops a turn, and its words can come back.
        let arrow = matches!(key, [0x1b, b'[' | b'O', .., b'A'..=b'D']);
        // In a menu they only go through its rows.
        let recalls = ((arrow || matches!(key, [0x1b] | [0x1b, 0x1b])) && !self.menu_open)
            || key
                .iter()
                .any(|byte| matches!(byte, 0x0e | 0x10 | 0x12 | 0x16 | 0x19));
        if recalls {
            self.may_have_recalled.store(true, Ordering::Release);
        }
    }
}

/// Issue #3702: classify one ordinary PTY write as leaving, submitting, or
/// clearing unsent composer content. Protected injects never call this.
fn next_unsent_user_input(unsent: bool, data: &[u8]) -> bool {
    if data.is_empty() {
        return unsent;
    }
    if data.iter().any(|&byte| matches!(byte, 0x03 | 0x15)) {
        return false;
    }
    // Enter makes a new line after a backslash, and together with Alt.
    let submits = |at: &usize| {
        matches!(data[*at], b'\r' | b'\n') && (*at == 0 || !matches!(data[*at - 1], b'\\' | 0x1b))
    };
    if let Some(offset) = (0..data.len()).rev().find(submits) {
        return chunk_has_prompt_content(&data[offset + 1..]);
    }
    unsent || chunk_has_prompt_content(data)
}

/// Whether `data` holds nothing but what a terminal sends by itself: focus
/// changes, the pointer passing over it with no button held, and answers to
/// queries. The program asked for these, but nobody typed them, so they must
/// not count as a person's input. Clicks and the wheel do count.
pub fn is_terminal_report(data: &[u8]) -> bool {
    /// "No button", with any of Shift (4), Meta (8), Control (16), moving (32).
    fn passes_over(button: &[u8]) -> bool {
        std::str::from_utf8(button)
            .ok()
            .and_then(|button| button.parse::<u16>().ok())
            .is_some_and(|button| button & !0b1_1100 == 35)
    }
    let mut rest = data;
    while let Some(body) = rest.strip_prefix(b"\x1b[") {
        let Some(end) = body.iter().position(|byte| (0x40..=0x7e).contains(byte)) else {
            return false;
        };
        let report = match (&body[..end], body[end]) {
            ([], b'I' | b'O') => true,
            ([b'<', at @ ..], b'M' | b'm') => at
                .split(|byte| *byte == b';')
                .next()
                .is_some_and(passes_over),
            // F3 with a modifier looks like a cursor report, so `R` counts.
            ([b'?' | b'>', ..], b'c') | (b"0", b'n') | ([b'?', .., b'$'], b'y') => true,
            _ => false,
        };
        if !report {
            return false;
        }
        rest = &body[end + 1..];
    }
    !data.is_empty() && rest.is_empty()
}

fn chunk_has_prompt_content(data: &[u8]) -> bool {
    let mut index = 0;
    while index < data.len() {
        match data[index] {
            0x1b => index = skip_escape_sequence(data, index),
            0x08 | 0x09 | 0x7f => return true,
            0x20..=0x7e => return true,
            byte if byte >= 0x80 => return true,
            _ => index += 1,
        }
    }
    false
}

fn skip_escape_sequence(data: &[u8], start: usize) -> usize {
    let mut index = start + 1;
    if index >= data.len() {
        return index;
    }
    match data[index] {
        b'[' => {
            index += 1;
            while index < data.len() && (0x20..0x40).contains(&data[index]) {
                index += 1;
            }
            if index < data.len() {
                index += 1;
            }
            index
        }
        b']' => {
            index += 1;
            while index < data.len() && data[index] != 0x07 && data[index] != 0x1b {
                index += 1;
            }
            if index < data.len() && data[index] == 0x07 {
                index + 1
            } else if index + 1 < data.len() && data[index] == 0x1b {
                index + 2
            } else {
                index
            }
        }
        // An arrow or F1 to F4, in the mode some tools ask for.
        b'O' => (index + 2).min(data.len()),
        _ => index + 1,
    }
}

/// Conservative existence check for a decoded gate target, evaluated inside
/// the helper with the target's environment. Only clearly impossible targets
/// return `false`: an explicit path that does not exist, or (on Unix) a bare
/// name absent from every `PATH` entry. Bare names on Windows are left to
/// `CreateProcess`, whose search order goes beyond `PATH`.
fn start_gate_target_can_exist(command: &str) -> bool {
    let has_separator = command.contains('/') || (cfg!(windows) && command.contains('\\'));
    if has_separator {
        let path = std::path::Path::new(command);
        if path.is_file() {
            return true;
        }
        if cfg!(windows) && path.extension().is_none() {
            return path.with_extension("exe").is_file();
        }
        return false;
    }
    #[cfg(unix)]
    {
        let Some(path_value) = std::env::var_os("PATH") else {
            return false;
        };
        std::env::split_paths(&path_value).any(|dir| is_executable_file(&dir.join(command)))
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn encode_start_gate_target(command: &str, args: &[String]) -> String {
    let mut encoded = String::new();
    for component in std::iter::once(command).chain(args.iter().map(String::as_str)) {
        encoded.push_str(&component.len().to_string());
        encoded.push(':');
        encoded.push_str(component);
    }
    encoded
}

fn decode_start_gate_target(encoded: &str) -> Result<(String, Vec<String>), TerminalError> {
    let mut remaining = encoded;
    let mut components = Vec::new();
    while !remaining.is_empty() {
        let separator = remaining
            .find(':')
            .ok_or_else(|| TerminalError::PtyCreationFailed {
                reason: "invalid PTY start-gate target length".to_string(),
            })?;
        let length = remaining[..separator].parse::<usize>().map_err(|error| {
            TerminalError::PtyCreationFailed {
                reason: format!("invalid PTY start-gate target length: {error}"),
            }
        })?;
        remaining = &remaining[separator + 1..];
        if length > remaining.len() || !remaining.is_char_boundary(length) {
            return Err(TerminalError::PtyCreationFailed {
                reason: "invalid PTY start-gate target component".to_string(),
            });
        }
        components.push(remaining[..length].to_string());
        remaining = &remaining[length..];
    }
    let mut components = components.into_iter();
    let command = components
        .next()
        .ok_or_else(|| TerminalError::PtyCreationFailed {
            reason: "PTY start-gate target is empty".to_string(),
        })?;
    Ok((command, components.collect()))
}

/// Why nothing is typed for a person who has to agree to spend usage credits.
pub const CREDITS_ARE_ASKED_FOR: &str = "the agent is asking whether to use usage credits; answer it in the terminal before sending a prompt";

/// How long a tool may take to draw that a text is gone.
const LEFT_TEXT_GOES_WITHIN: Duration = Duration::from_secs(1);

/// What the input line shows before its cursor.
#[derive(Default)]
struct WordsBeforeCursor {
    words: String,
    /// The last screen that showed any, or the one after it.
    seen_at: Option<std::time::Instant>,
}

impl WordsBeforeCursor {
    /// A tool draws its screen in pieces, and between two of them the cursor can
    /// be anywhere. So the line is empty once it looked so for a moment.
    fn may_stand_there(&self) -> bool {
        const A_MOMENT: Duration = Duration::from_millis(100);
        !self.words.is_empty() || self.seen_at.is_some_and(|at| at.elapsed() < A_MOMENT)
    }
}

/// Why gwt types nothing while the screen takes the keys for a choice.
pub const A_CHOICE_IS_OPEN: &str =
    "the agent is asking a question on its screen; answer it in the terminal before sending a prompt";

fn is_submit(data: &[u8]) -> bool {
    matches!(data, b"\r" | b"\n" | b"\r\n")
}

/// Why a protected input sequence cannot begin while another one is under way.
pub const INPUT_IS_TAKEN: &str = "another protected PTY input transaction is active";

/// Owned guard for a protected input sequence that may cross a worker delay.
pub struct PtyInputReservation {
    handle: Arc<PtyHandle>,
    previous_transaction_revision: u64,
    transaction_revision: u64,
}

impl PtyInputReservation {
    /// The last protected transaction before this reservation was acquired.
    pub fn previous_transaction_revision(&self) -> u64 {
        self.previous_transaction_revision
    }

    /// The protected transaction assigned to this reservation.
    pub fn transaction_revision(&self) -> u64 {
        self.transaction_revision
    }

    /// Run an immediate body commit while ordinary input remains unchanged.
    /// The callback must not acquire the input state again or wait for authority.
    pub fn with_unchanged_ordinary_input<T>(
        &self,
        expected: u64,
        operation: impl FnOnce() -> Result<T, TerminalError>,
    ) -> Result<T, TerminalError> {
        self.with_quiet_ordinary_input(expected, Duration::ZERO, operation)
    }

    /// Use the same commit fence while reporting the exact input facts on refusal.
    pub fn with_unchanged_ordinary_input_diagnostics<T>(
        &self,
        expected: u64,
        operation: impl FnOnce() -> Result<T, TerminalError>,
    ) -> Result<T, TerminalError> {
        self.with_ordinary_input_fence(expected, Duration::ZERO, true, operation)
    }

    /// Keep revision, composer and quiet-time checks in the same body commit
    /// critical section. The callback must not acquire input state again.
    pub fn with_quiet_ordinary_input<T>(
        &self,
        expected: u64,
        quiet_for: Duration,
        operation: impl FnOnce() -> Result<T, TerminalError>,
    ) -> Result<T, TerminalError> {
        self.with_ordinary_input_fence(expected, quiet_for, false, operation)
    }

    fn with_ordinary_input_fence<T>(
        &self,
        expected: u64,
        quiet_for: Duration,
        diagnostics: bool,
        operation: impl FnOnce() -> Result<T, TerminalError>,
    ) -> Result<T, TerminalError> {
        let state = self
            .handle
            .input_state
            .lock()
            .map_err(|error| TerminalError::PtyIoError {
                details: format!("input state lock poisoned: {error}"),
            })?;
        let current = state.ordinary_input_revision;
        let unsent = state.has_unsent_input();
        if current != expected
            || unsent
            || (!quiet_for.is_zero() && !state.human_input_is_quiet(quiet_for))
        {
            let mut details = "ordinary input changed before protected body commit".to_string();
            if diagnostics {
                details.push_str(&format!(
                    " (expected_revision={expected}, current_revision={current}, unsent_user_input={unsent})"
                ));
            }
            return Err(TerminalError::PtyIoError { details });
        }
        operation()
    }

    /// Issue #4909: see [`PtyHandle::bracketed_paste_enabled`].
    pub fn bracketed_paste_enabled(&self) -> bool {
        self.handle.bracketed_paste_enabled()
    }

    pub fn write_input(&self, data: &[u8]) -> Result<(), TerminalError> {
        self.handle.ensure_prompt_input_ready()?;
        let is_there = self.handle.make_room_for(data)?;
        if !self.handle.generation_active.load(Ordering::Acquire) {
            return Err(TerminalError::PtyIoError {
                details: "PTY input generation is no longer active".to_string(),
            });
        }
        let mut writer = self
            .handle
            .writer
            .lock()
            .map_err(|error| TerminalError::PtyIoError {
                details: format!("lock poisoned: {error}"),
            })?;
        if !self.handle.generation_active.load(Ordering::Acquire) {
            return Err(TerminalError::PtyIoError {
                details: "PTY input generation is no longer active".to_string(),
            });
        }
        let writer = writer.as_mut().ok_or_else(|| TerminalError::PtyIoError {
            details: RELEASED_DESCRIPTORS.to_string(),
        })?;
        self.handle.ensure_prompt_input_ready()?;
        self.handle.ensure_not_for_a_menu(data)?;
        if is_there {
            return Ok(());
        }
        self.handle.note_typed(data);
        PtyHandle::write_with_locked_writer(&mut **writer, data, 0)
    }

    /// Acquire the physical writer first, then let the caller linearize its
    /// revocable authorization around the actual write. This prevents a
    /// writer-lock stall from carrying an authority check past its deadline.
    pub fn write_input_authorized(
        &self,
        data: &[u8],
        authorize_and_commit: impl FnOnce(
            &mut dyn FnMut(&mut dyn FnMut()) -> Result<(), TerminalError>,
        ) -> Result<(), TerminalError>,
    ) -> Result<(), TerminalError> {
        self.write_authorized(data, true, authorize_and_commit)
    }

    /// `by_gwt` tells what gwt types from the keys of a person, which may
    /// answer any menu.
    fn write_authorized(
        &self,
        data: &[u8],
        by_gwt: bool,
        authorize_and_commit: impl FnOnce(
            &mut dyn FnMut(&mut dyn FnMut()) -> Result<(), TerminalError>,
        ) -> Result<(), TerminalError>,
    ) -> Result<(), TerminalError> {
        self.handle.ensure_prompt_input_ready()?;
        let is_there = by_gwt && self.handle.make_room_for(data)?;
        let mut writer = self
            .handle
            .writer
            .lock()
            .map_err(|error| TerminalError::PtyIoError {
                details: format!("lock poisoned: {error}"),
            })?;
        if !self.handle.generation_active.load(Ordering::Acquire) {
            return Err(TerminalError::PtyIoError {
                details: "PTY input generation is no longer active".to_string(),
            });
        }
        self.handle.ensure_prompt_input_ready()?;
        let mut commit = |mark_attempted: &mut dyn FnMut()| {
            if !self.handle.generation_active.load(Ordering::Acquire) {
                return Err(TerminalError::PtyIoError {
                    details: "PTY input generation is no longer active".to_string(),
                });
            }
            let writer = writer.as_mut().ok_or_else(|| TerminalError::PtyIoError {
                details: RELEASED_DESCRIPTORS.to_string(),
            })?;
            self.handle.ensure_prompt_input_ready()?;
            if by_gwt {
                self.handle.ensure_not_for_a_menu(data)?;
                if is_there {
                    mark_attempted();
                    return Ok(());
                }
                self.handle.note_typed(data);
            }
            mark_attempted();
            PtyHandle::write_with_locked_writer(&mut **writer, data, 0)
        };
        authorize_and_commit(&mut commit)
    }

    /// Use the same reserved physical writer for an ordinary human input.
    /// Preparation consumes no ordinary facts; record them only at the actual
    /// write attempt, never when the protected ordinary queue accepts bytes.
    #[doc(hidden)]
    pub fn write_ordinary_input_authorized(
        &self,
        data: &[u8],
        authorize_and_commit: impl FnOnce(
            &mut dyn FnMut(&mut dyn FnMut()) -> Result<(), TerminalError>,
        ) -> Result<(), TerminalError>,
    ) -> Result<(), TerminalError> {
        self.write_authorized(data, false, |commit| {
            authorize_and_commit(&mut |mark_attempted| {
                let state =
                    self.handle
                        .input_state
                        .lock()
                        .map_err(|error| TerminalError::PtyIoError {
                            details: format!("input state lock poisoned: {error}"),
                        })?;
                let mut state = Some(state);
                commit(&mut || {
                    let mut state = state.take().expect("one physical write attempt");
                    if !data.is_empty() && !is_terminal_report(data) {
                        state.ordinary_input_revision =
                            state.ordinary_input_revision.saturating_add(1);
                        state.last_human_key_at = Some(gwt_core::operation_deadline::now());
                    }
                    if chunk_has_prompt_content(data)
                        || data.iter().any(|b| matches!(b, b'\r' | b'\n' | 3 | 21))
                    {
                        state.last_human_input_at = Some(gwt_core::operation_deadline::now());
                    }
                    self.handle.note_open_menus(&mut state);
                    state.note_user_input(data);
                    drop(state);
                    mark_attempted();
                })
            })
        })
    }
}

impl Drop for PtyInputReservation {
    fn drop(&mut self) {
        if let Ok(mut writer) = self.handle.writer.lock() {
            self.handle.release_protected_input(&mut writer);
        } else if let Ok(mut state) = self.handle.input_state.lock() {
            state.queued.clear();
            state.protected = false;
        }
    }
}

fn normalize_spawn_config(config: SpawnConfig) -> Result<SpawnConfig, String> {
    #[cfg(windows)]
    {
        windows_spawn::normalize_spawn_config(config).map_err(|failure| failure.to_string())
    }

    #[cfg(not(windows))]
    {
        let config = normalize_non_windows_spawn_config(config);
        let program = Path::new(&config.command);
        if program.is_absolute()
            && !program.try_exists().map_err(|error| {
                format!("cannot inspect PTY command {}: {error}", program.display())
            })?
        {
            return Err(format!("PTY command does not exist: {}", program.display()));
        }
        Ok(config)
    }
}

/// Pre-spawn guard shared by the direct PTY path and by host-shell launchers
/// (which wrap the resolved command into cmd/PowerShell). Returns `Some(reason)`
/// when `command` resolves to a Windows `.exe`/`.com` that is not a valid PE
/// image (a native-binary placeholder stub or a corrupt file) — the file
/// Windows would otherwise reject with the misleading "unsupported 16-bit
/// application" dialog. Returns `None` on non-Windows and for valid executables
/// or bare command names.
pub fn reject_non_pe_executable(command: &str) -> Option<String> {
    #[cfg(windows)]
    {
        windows_spawn::reject_non_pe_executable(command)
    }

    #[cfg(not(windows))]
    {
        let _ = command;
        None
    }
}

/// Resolve a Windows command exactly as the PTY spawn path would, without
/// applying PTY-specific shell wrappers. Host-shell launchers use this before
/// embedding the command into `cmd.exe` / PowerShell scripts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedWindowsHostShellCommand {
    /// Resolved native program consumed by the outer host shell.
    pub command: String,
    /// Resolver-owned prefix followed by the caller arguments.
    pub args: Vec<String>,
    /// Effective caller environment plus resolver-owned wrapper values.
    pub env: HashMap<String, String>,
}

pub fn normalize_command_for_windows_host_shell(
    command: &str,
    args: &[String],
    env: &HashMap<String, String>,
    remove_env: &[String],
) -> Result<NormalizedWindowsHostShellCommand, String> {
    #[cfg(windows)]
    {
        windows_spawn::normalize_host_shell_command(command, args, env, remove_env)
            .map_err(|failure| failure.to_string())
    }

    #[cfg(not(windows))]
    {
        let _ = remove_env;
        Ok(NormalizedWindowsHostShellCommand {
            command: command.to_string(),
            args: args.to_vec(),
            env: env.clone(),
        })
    }
}

fn spawn_diagnostic(config: &SpawnConfig) -> SpawnDiagnostic {
    SpawnDiagnostic {
        path_entry_count: env_path_value(&config.env)
            .map(|path| std::env::split_paths(path).count())
            .unwrap_or(0),
        command_resolved_from_env_path: command_resolves_from_env_path(config),
    }
}

#[cfg(not(windows))]
fn command_resolves_from_env_path(config: &SpawnConfig) -> bool {
    resolve_command_from_env_path(&config.command, &config.env).is_some()
}

#[cfg(windows)]
fn command_resolves_from_env_path(_config: &SpawnConfig) -> bool {
    false
}

fn env_path_value(env: &HashMap<String, String>) -> Option<&str> {
    env.get("PATH")
        .or_else(|| env.get("Path"))
        .or_else(|| env.get("path"))
        .map(String::as_str)
}

fn env_path_for_log(env: &HashMap<String, String>) -> &str {
    env_path_value(env).unwrap_or("<unset>")
}

#[cfg(not(windows))]
fn normalize_non_windows_spawn_config(mut config: SpawnConfig) -> SpawnConfig {
    if let Some(command) = resolve_command_from_env_path(&config.command, &config.env) {
        config.command = command.display().to_string();
    }
    config
}

#[cfg(not(windows))]
fn resolve_command_from_env_path(command: &str, env: &HashMap<String, String>) -> Option<PathBuf> {
    if command.is_empty() || command.contains('/') {
        return None;
    }
    let path_value = env.get("PATH")?;
    std::env::split_paths(path_value).find_map(|dir| {
        let candidate = dir.join(command);
        is_executable_file(&candidate).then_some(candidate)
    })
}

#[cfg(all(not(windows), unix))]
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;

    path.metadata()
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

#[cfg(all(not(windows), not(unix)))]
fn is_executable_file(path: &Path) -> bool {
    path.is_file()
}

impl Drop for PtyHandle {
    fn drop(&mut self) {
        // Best-effort termination: must never panic from Drop and must not
        // block the caller. Issue #3705: the previous reap loop slept up to
        // 500ms on the GUI event loop when a live PTY was dropped during
        // pane.close. Reuse `kill` so a child whose pgid is not its pid still
        // receives a direct SIGKILL.
        let _ = self.kill();
        // A macOS background reaper shares the master/writer containers, but
        // must not extend their descriptor lifetime beyond this handle's Drop.
        #[cfg(target_os = "macos")]
        self.release_descriptors();
    }
}

#[cfg(test)]
mod tests {
    // `Instant` is only consumed by the Unix reaping tests below.
    #[cfg_attr(windows, allow(unused_imports))]
    use std::{
        sync::{Arc, Mutex},
        time::Duration,
    };

    #[cfg(unix)]
    use std::time::Instant;

    use super::*;
    use crate::test_util::{
        answer_cursor_position_query, echo_command, env_command, lock_pty_test, program_text,
        pwd_command, read_until, read_until_contains, sleep_command, stdin_echo_command,
        success_command, TestCommand,
    };
    use tracing::{
        field::{Field, Visit},
        span::{Attributes, Id, Record},
        Event, Metadata, Subscriber,
    };

    #[derive(Debug, Clone)]
    struct CapturedInputTrace {
        target: String,
        fields: HashMap<String, String>,
    }

    #[derive(Clone)]
    struct CaptureInputTraceSubscriber {
        events: Arc<Mutex<Vec<CapturedInputTrace>>>,
    }

    impl Subscriber for CaptureInputTraceSubscriber {
        fn enabled(&self, _metadata: &Metadata<'_>) -> bool {
            true
        }

        fn new_span(&self, _span: &Attributes<'_>) -> Id {
            Id::from_u64(1)
        }

        fn record(&self, _span: &Id, _values: &Record<'_>) {}

        fn record_follows_from(&self, _span: &Id, _follows: &Id) {}

        fn event(&self, event: &Event<'_>) {
            let mut visitor = CaptureInputTraceVisitor::default();
            event.record(&mut visitor);
            self.events
                .lock()
                .expect("captured input trace events")
                .push(CapturedInputTrace {
                    target: event.metadata().target().to_string(),
                    fields: visitor.fields,
                });
        }

        fn enter(&self, _span: &Id) {}

        fn exit(&self, _span: &Id) {}
    }

    #[derive(Default)]
    struct CaptureInputTraceVisitor {
        fields: HashMap<String, String>,
    }

    impl CaptureInputTraceVisitor {
        fn insert(&mut self, field: &Field, value: impl ToString) {
            self.fields
                .insert(field.name().to_string(), value.to_string());
        }
    }

    impl Visit for CaptureInputTraceVisitor {
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            self.insert(field, format!("{value:?}").trim_matches('"'));
        }

        fn record_str(&mut self, field: &Field, value: &str) {
            self.insert(field, value);
        }

        fn record_u64(&mut self, field: &Field, value: u64) {
            self.insert(field, value);
        }

        fn record_bool(&mut self, field: &Field, value: bool) {
            self.insert(field, value);
        }
    }

    fn capture_input_traces(run: impl FnOnce()) -> Vec<CapturedInputTrace> {
        let events = Arc::new(Mutex::new(Vec::new()));
        let subscriber = CaptureInputTraceSubscriber {
            events: Arc::clone(&events),
        };
        tracing::subscriber::with_default(subscriber, run);
        let captured = events.lock().expect("captured input trace events").clone();
        captured
    }

    fn command_config(command: TestCommand) -> SpawnConfig {
        SpawnConfig {
            command: command.command,
            args: command.args,
            cols: 80,
            rows: 24,
            env: HashMap::new(),
            remove_env: Vec::new(),
            cwd: None,
        }
    }

    fn echo_config(msg: &str) -> SpawnConfig {
        command_config(echo_command(msg))
    }

    fn sleep_config(secs: &str) -> SpawnConfig {
        command_config(sleep_command(secs))
    }

    #[derive(Debug)]
    struct ControlledChild {
        entered: std::sync::mpsc::Sender<()>,
        exit: std::sync::mpsc::Receiver<std::io::Result<ExitStatus>>,
    }

    #[derive(Debug)]
    struct NoopKiller;

    impl portable_pty::ChildKiller for NoopKiller {
        fn kill(&mut self) -> std::io::Result<()> {
            Ok(())
        }

        fn clone_killer(&self) -> Box<dyn portable_pty::ChildKiller + Send + Sync> {
            Box::new(Self)
        }
    }

    impl portable_pty::ChildKiller for ControlledChild {
        fn kill(&mut self) -> std::io::Result<()> {
            Ok(())
        }

        fn clone_killer(&self) -> Box<dyn portable_pty::ChildKiller + Send + Sync> {
            Box::new(NoopKiller)
        }
    }

    impl portable_pty::Child for ControlledChild {
        fn try_wait(&mut self) -> std::io::Result<Option<ExitStatus>> {
            Ok(None)
        }

        fn wait(&mut self) -> std::io::Result<ExitStatus> {
            self.entered.send(()).unwrap();
            self.exit.recv().unwrap()
        }

        fn process_id(&self) -> Option<u32> {
            None
        }

        #[cfg(windows)]
        fn as_raw_handle(&self) -> Option<std::os::windows::io::RawHandle> {
            None
        }
    }

    #[test]
    fn child_wait_keeps_control_available_and_shares_success_or_failure() {
        use std::sync::mpsc;

        for fail_wait in [false, true] {
            let (entered, entered_rx) = mpsc::channel();
            let (exit, exit_rx) = mpsc::channel();
            let child = Arc::new(PtyChild::new(Box::new(ControlledChild {
                entered,
                exit: exit_rx,
            })));
            let (completed, completed_rx) = mpsc::channel();
            let waiters: Vec<_> = (0..2)
                .map(|_| {
                    let child = child.clone();
                    let completed = completed.clone();
                    thread::spawn(move || completed.send(child.wait()).unwrap())
                })
                .collect();
            gwt_core::test_support::recv_event(&entered_rx, "the child to enter its OS wait");

            let (control, control_rx) = mpsc::channel();
            let control_child = child.clone();
            let controller = thread::spawn(move || {
                let status = control_child.try_wait().unwrap();
                let already_exited = control_child.kill().unwrap();
                control.send((status, already_exited)).unwrap();
            });
            // The child explicitly acknowledged OS-wait entry; this probe
            // must complete before the test permits that wait to finish.
            // test-hygiene: allow-wall-clock-deadline Contract under test: control completes while the OS wait is still blocked. A controller stuck behind that wait cannot signal anything, so only expiry reveals it; the wait is released below either way.
            let control_result = control_rx.recv_timeout(Duration::from_secs(5));
            exit.send(if fail_wait {
                Err(std::io::Error::other("controlled wait failure"))
            } else {
                Ok(ExitStatus::with_exit_code(7))
            })
            .unwrap();
            let (status, already_exited) = control_result.expect("wait held the child-state mutex");
            assert!(status.is_none());
            assert!(!already_exited);
            controller.join().unwrap();
            for _ in 0..2 {
                let result = gwt_core::test_support::recv_event(
                    &completed_rx,
                    "a waiter to publish the shared wait result",
                );
                if fail_wait {
                    assert!(result
                        .unwrap_err()
                        .to_string()
                        .contains("controlled wait failure"));
                } else {
                    assert_eq!(result.unwrap().exit_code(), 7);
                }
            }
            for waiter in waiters {
                waiter.join().unwrap();
            }
            assert!(
                entered_rx.try_recv().is_err(),
                "only one caller may own the OS wait"
            );
        }
    }

    #[cfg(unix)]
    fn wait_for_process_exit(pid: u32) -> bool {
        for _ in 0..100 {
            if unsafe { libc::kill(pid as libc::pid_t, 0) } != 0 {
                return true;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        false
    }

    /// Issue #4142 AC-5.
    #[cfg(unix)]
    #[test]
    fn fd_exhaustion_failures_report_the_process_descriptor_budget() {
        let described =
            describe_pty_creation_failure("failed to openpty: Too many open files (os error 24)");
        assert!(
            described.contains("failed to openpty"),
            "the original reason must survive: {described}"
        );
        assert!(
            described.contains("open fds"),
            "the failure must name how many descriptors are open: {described}"
        );
        assert!(
            described.contains("soft RLIMIT_NOFILE"),
            "the failure must name the ceiling it hit: {described}"
        );
    }

    /// Every terminal of the computer is taken. The words of the system say
    /// neither that nor what to do about it.
    #[test]
    fn a_computer_without_free_terminals_says_what_to_close() {
        for reason in [
            r#"failed to openpty: Os { code: 6, kind: Uncategorized, message: "Device not configured" }"#,
            "failed to openpty: No space left on device (os error 28)",
        ] {
            let described = describe_pty_creation_failure(reason);
            assert!(described.starts_with(reason));
            assert!(
                described.contains("close terminals you do not use"),
                "{described}"
            );
            #[cfg(target_os = "linux")]
            assert!(described.contains("are open"), "{described}");
        }
        let other = "write session: No space left on device (os error 28)";
        assert_eq!(describe_pty_creation_failure(other), other);
    }

    #[test]
    fn failures_unrelated_to_descriptors_are_reported_verbatim() {
        let reason = "No such file or directory (os error 2)";
        assert_eq!(describe_pty_creation_failure(reason), reason);
    }

    /// Issue #4142: released descriptors must fail closed for I/O while the
    /// pane keeps reporting its child's exit status.
    #[cfg(unix)]
    #[test]
    fn released_descriptors_reject_io_but_keep_the_exit_status_readable() {
        let _pty_guard = lock_pty_test();
        let handle = PtyHandle::spawn(command_config(success_command())).expect("spawn failed");
        for _ in 0..100 {
            if handle.try_wait().expect("try_wait").is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }

        handle.release_descriptors();

        assert!(handle.write_input(b"x").is_err());
        // A reader thread that arrives after the release must see EOF, not an
        // error that would surface as a failed pane.
        let mut reader = handle.reader().expect("released reader");
        let mut buffer = [0u8; 8];
        assert_eq!(reader.read(&mut buffer).expect("released read"), 0);
        // Resizing a finished pane is a no-op, not a failure.
        assert!(handle.resize(100, 40).is_ok());
        assert!(handle.try_wait().expect("try_wait").is_some());
    }

    #[cfg(unix)]
    #[test]
    fn take_writer_failure_reaps_the_spawned_child() {
        use std::sync::atomic::{AtomicU32, Ordering};

        let _pty_guard = lock_pty_test();
        let observed_pid = Arc::new(AtomicU32::new(0));
        let pid = Arc::clone(&observed_pid);
        let attempted = std::cell::Cell::new(false);
        let error = match PtyHandle::spawn_with_test_failure(
            sleep_config("60"),
            SpawnTestFailure::TakeWriter,
            move |child_pid| pid.store(child_pid, Ordering::SeqCst),
            || attempted.set(true),
        ) {
            Ok(_) => panic!("injected writer failure must fail spawn"),
            Err(error) => error,
        };
        assert!(
            attempted.get(),
            "writer failure follows an OS spawn attempt"
        );
        assert!(error.to_string().contains("take_writer"));

        let pid = observed_pid.load(Ordering::SeqCst);
        assert!(pid > 0, "spawned child pid was not observed");
        assert!(wait_for_process_exit(pid), "writer failure orphaned {pid}");
    }

    #[cfg(unix)]
    #[test]
    fn process_group_attach_failure_reaps_the_spawned_child() {
        use std::sync::atomic::{AtomicU32, Ordering};

        let _pty_guard = lock_pty_test();
        let observed_pid = Arc::new(AtomicU32::new(0));
        let pid = Arc::clone(&observed_pid);
        let attempted = std::cell::Cell::new(false);
        let error = match PtyHandle::spawn_with_test_failure(
            sleep_config("60"),
            SpawnTestFailure::ProcessGroupAttach,
            move |child_pid| pid.store(child_pid, Ordering::SeqCst),
            || attempted.set(true),
        ) {
            Ok(_) => panic!("injected attach failure must fail spawn"),
            Err(error) => error,
        };
        assert!(
            attempted.get(),
            "group attach failure follows an OS spawn attempt"
        );
        assert!(error.to_string().contains("process group"));

        let pid = observed_pid.load(Ordering::SeqCst);
        assert!(pid > 0, "spawned child pid was not observed");
        assert!(wait_for_process_exit(pid), "attach failure orphaned {pid}");
    }

    #[test]
    fn pty_writer_trace_uses_exact_content_free_allowlist() {
        let _pty_guard = lock_pty_test();
        let handle = PtyHandle::spawn(command_config(stdin_echo_command())).expect("spawn failed");
        answer_cursor_position_query(&handle);
        let synthetic_input =
            b"typed_text_SENTINEL credential_SENTINEL env_secret_SENTINEL data_base64_SENTINEL\n";

        let traces = capture_input_traces(|| {
            handle
                .write_input(synthetic_input)
                .expect("synthetic PTY input write");
        });
        let event = traces
            .iter()
            .find(|event| {
                event.target == "gwt_input_trace"
                    && event.fields.get("stage").map(String::as_str) == Some("pty_writer")
            })
            .expect("pty_writer input trace");
        let mut actual = event.fields.keys().map(String::as_str).collect::<Vec<_>>();
        actual.sort_unstable();
        assert_eq!(
            actual,
            [
                "flush_us",
                "lock_wait_us",
                "message",
                "ok",
                "stage",
                "write_us",
            ]
        );
        let rendered = format!("{:?}", event.fields);
        for forbidden in [
            "typed_text_SENTINEL",
            "credential_SENTINEL",
            "env_secret_SENTINEL",
            "data_base64_SENTINEL",
            "data_len",
            "text_len",
            "chunk_len",
            "error",
        ] {
            assert!(!rendered.contains(forbidden), "trace leaked {forbidden}");
        }
    }

    fn cwd_output_matches(text: &str, canonical_cwd: &str) -> bool {
        let normalized_text = text.replace('/', "\\").to_ascii_lowercase();
        let normalized_cwd = canonical_cwd.replace('/', "\\").to_ascii_lowercase();
        if normalized_text.trim().is_empty() {
            return false;
        }
        if normalized_text.contains(&normalized_cwd)
            || normalized_cwd.contains(normalized_text.trim())
        {
            return true;
        }

        #[cfg(windows)]
        {
            let components = std::path::Path::new(canonical_cwd)
                .components()
                .filter_map(|component| match component {
                    std::path::Component::Normal(value) => {
                        Some(value.to_string_lossy().to_ascii_lowercase())
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            if components.len() >= 2 {
                let suffix_len = components.len().min(3);
                let suffix = components[components.len() - suffix_len..].join("\\");
                return normalized_text.contains(&suffix);
            }
        }

        false
    }

    #[cfg(unix)]
    #[test]
    fn normalize_spawn_config_resolves_command_from_config_path() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("tempdir");
        let runner = dir.path().join("gwt-test-runner");
        std::fs::write(&runner, "#!/bin/sh\nexit 0\n").expect("write runner");
        let mut permissions = std::fs::metadata(&runner)
            .expect("runner metadata")
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&runner, permissions).expect("chmod runner");

        let config = SpawnConfig {
            command: "gwt-test-runner".to_string(),
            args: Vec::new(),
            cols: 80,
            rows: 24,
            env: HashMap::from([("PATH".to_string(), dir.path().display().to_string())]),
            remove_env: Vec::new(),
            cwd: None,
        };

        let normalized = normalize_spawn_config(config).expect("normalize spawn config");

        assert_eq!(PathBuf::from(normalized.command), runner);
    }

    #[cfg(unix)]
    #[test]
    fn spawn_diagnostic_reports_config_path_command_resolution() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("tempdir");
        let runner = dir.path().join("gwt-test-runner");
        std::fs::write(&runner, "#!/bin/sh\nexit 0\n").expect("write runner");
        let mut permissions = std::fs::metadata(&runner)
            .expect("runner metadata")
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&runner, permissions).expect("chmod runner");

        let config = SpawnConfig {
            command: "gwt-test-runner".to_string(),
            args: Vec::new(),
            cols: 80,
            rows: 24,
            env: HashMap::from([("PATH".to_string(), dir.path().display().to_string())]),
            remove_env: Vec::new(),
            cwd: None,
        };

        let diagnostic = spawn_diagnostic(&config);

        assert_eq!(diagnostic.path_entry_count, 1);
        assert!(diagnostic.command_resolved_from_env_path);
    }

    #[test]
    fn test_spawn_and_read_output() {
        let _pty_guard = lock_pty_test();
        let handle = PtyHandle::spawn(echo_config("hello")).expect("spawn failed");
        answer_cursor_position_query(&handle);
        let reader = handle.reader().expect("reader failed");
        let output = read_until_contains(reader, "hello").expect("read failed");
        let text = String::from_utf8_lossy(&output);
        assert!(text.contains("hello"), "Expected 'hello' in: {text}");
    }

    #[test]
    fn test_write_input() {
        let _pty_guard = lock_pty_test();
        let config = command_config(stdin_echo_command());
        let handle = PtyHandle::spawn(config).expect("spawn failed");
        answer_cursor_position_query(&handle);
        let reader = handle.reader().expect("reader failed");
        handle.write_input(b"test-input\n").expect("write failed");
        let output = read_until_contains(reader, "test-input").expect("read failed");
        let text = String::from_utf8_lossy(&output);
        assert!(
            text.contains("test-input"),
            "Expected 'test-input' in: {text}"
        );
    }

    #[test]
    fn test_resize() {
        let _pty_guard = lock_pty_test();
        let handle = PtyHandle::spawn(sleep_config("1")).expect("spawn failed");
        let events = capture_input_traces(|| {
            handle.resize(80, 24).expect("initial size should succeed");
            handle.resize(120, 48).expect("resize should succeed");
            handle.resize(120, 48).expect("same size should succeed");
            // A change through the shared native master must still be repaired.
            handle
                .master
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .resize(PtySize {
                    cols: 90,
                    rows: 30,
                    pixel_width: 0,
                    pixel_height: 0,
                })
                .unwrap();
            handle.resize(120, 48).expect("restore actual master size");
        });
        let actual = handle
            .master
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .get_size()
            .unwrap();
        assert_eq!((actual.cols, actual.rows), (120, 48));
        assert_eq!(
            events
                .iter()
                .filter(|event| event.target == "gwt::resize::pty")
                .count(),
            2,
            "only changed native sizes should trigger a resize and ConPTY repaint"
        );
    }

    #[test]
    fn test_kill() {
        let _pty_guard = lock_pty_test();
        let handle = Arc::new(PtyHandle::spawn(sleep_config("60")).expect("spawn failed"));
        let pid = handle.process_id();
        let (exited, exited_rx) = std::sync::mpsc::channel();
        let waiter_handle = handle.clone();
        let waiter = thread::spawn(move || exited.send(waiter_handle.wait()).unwrap());
        handle.kill().expect("kill should succeed");

        // test-hygiene: allow-wall-clock-deadline Contract under test: kill ends the wait. The sleeper exits on its own after 60 seconds, so without the bound a kill that did nothing would still pass.
        let exited = exited_rx.recv_timeout(Duration::from_secs(5));
        exited
            .expect("kill must release the OS waiter")
            .expect("wait after kill");
        waiter.join().unwrap();
        assert!(handle.try_wait().unwrap().is_some());
        assert_eq!(handle.process_id(), pid, "wait must retain child identity");
    }

    #[cfg(target_os = "macos")]
    fn unread_output_handle() -> (PtyHandle, tempfile::TempDir) {
        let temp = tempfile::tempdir().expect("tempdir");
        let ready = temp.path().join("ready");
        let handle = PtyHandle::spawn(SpawnConfig {
            command: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                "printf 'unread teardown output\\n'; printf ready > \"$GWT_TEST_READY\"; exec sleep 60".into(),
            ],
            cols: 80,
            rows: 24,
            env: HashMap::from([("GWT_TEST_READY".into(), ready.display().to_string())]),
            remove_env: Vec::new(),
            cwd: None,
        })
        .expect("spawn");
        // The child always writes the marker after its output, so only the
        // marker ends the wait.
        while !ready.exists() {
            thread::sleep(Duration::from_millis(100));
        }
        (handle, temp)
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn kill_reaps_child_with_unread_output() {
        let _pty_guard = lock_pty_test();
        let (handle, _temp) = unread_output_handle();
        let reason = handle.unreaped_child_reason();
        assert!(reason.starts_with("output_unconsumed:"), "{reason}");
        let output = handle.unread_output();
        let flags = {
            let master = output.master.lock().expect("master");
            let fd = master
                .as_ref()
                .and_then(|master| master.as_raw_fd())
                .unwrap();
            // SAFETY: master keeps the queried descriptor alive.
            unsafe { libc::fcntl(fd, libc::F_GETFL) }
        };
        handle.kill().expect("kill");
        // test-hygiene: allow-wall-clock-deadline Contract under test: kill reaps the child despite its unread output. The sleeper exits on its own after 60 seconds, so without the bound a kill that reaped nothing would still pass.
        let deadline = Instant::now() + Duration::from_secs(2);
        while handle.try_wait().expect("try_wait").is_none() {
            assert!(
                // test-hygiene: allow-wall-clock-deadline Reads the reap bound declared above.
                Instant::now() < deadline,
                "unread output must not prevent reap"
            );
            thread::sleep(Duration::from_millis(100));
        }
        assert!(handle.unreaped_child_reason().starts_with("child_missing:"));
        let master = output.master.lock().expect("master");
        let fd = master
            .as_ref()
            .and_then(|master| master.as_raw_fd())
            .unwrap();
        // SAFETY: master keeps the queried descriptor alive.
        assert_eq!(unsafe { libc::fcntl(fd, libc::F_GETFL) }, flags);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn unreaped_child_reason_identifies_a_different_process_group() {
        let _pty_guard = lock_pty_test();
        let (handle, _temp) = unread_output_handle();
        let mut child = gwt_core::process::resolved_command(
            gwt_core::process::ProcessPlanRequest::new("/bin/sleep").args(["60"]),
        )
        .expect("resolve")
        .spawn()
        .expect("spawn");
        let reason = unreaped_child_reason(Some(child.id()), &handle.unread_output());
        child.kill().expect("kill owned child");
        child.wait().expect("reap owned child");
        assert!(reason.starts_with("child_other_pgid:"), "{reason}");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn kill_preserves_output_for_an_existing_reader() {
        let _pty_guard = lock_pty_test();
        let (handle, _temp) = unread_output_handle();
        let reader = handle.reader().expect("reader");
        handle.kill().expect("kill");
        let output = read_until_contains(reader, "unread teardown output")
            .expect("teardown must leave output to the existing reader");
        assert!(String::from_utf8_lossy(&output).contains("unread teardown output"));
    }

    #[cfg(unix)]
    #[test]
    fn backspace_removes_a_whole_japanese_character() {
        let _pty_guard = lock_pty_test();
        let handle = PtyHandle::spawn(SpawnConfig {
            command: "/bin/sh".to_string(),
            args: vec![
                "-c".to_string(),
                "IFS= read -r line; printf 'read<%s>' \"$line\"; exec /bin/sleep 60".to_string(),
            ],
            cols: 80,
            rows: 24,
            env: HashMap::new(),
            remove_env: Vec::new(),
            cwd: None,
        })
        .expect("spawn failed");
        let reader = handle.reader().expect("reader");
        handle
            .write_input("日本\x7f語\r".as_bytes())
            .expect("type and correct");
        let output = read_until_contains(reader, ">").expect("the line that was read");
        let output = String::from_utf8_lossy(&output);
        assert!(output.contains("read<日語>"), "{output:?}");
        handle.kill().expect("kill");
    }

    /// Issue #3705 AC-2: `portable-pty` waits up to ~200ms after SIGHUP before
    /// SIGKILL. A TUI that installs a SIGHUP handler (Codex at a usage-limit
    /// prompt) made that wait land on the GUI event loop and freeze pane.*.
    ///
    /// A kill that waits out the SIGHUP grace takes at least that long on
    /// every attempt, while load can only make a non-blocking kill slower.
    /// So one attempt returning inside the grace proves the kill does not
    /// wait, and a descheduled attempt is retried instead of failing.
    #[cfg(unix)]
    #[test]
    fn kill_of_sighup_resistant_child_returns_without_blocking() {
        const SIGHUP_GRACE: Duration = Duration::from_millis(200);
        const ATTEMPTS: usize = 5;

        let _pty_guard = lock_pty_test();
        let mut observed = Vec::new();
        for _ in 0..ATTEMPTS {
            let temp = tempfile::tempdir().expect("tempdir");
            let ready = temp.path().join("ready");
            let handle = PtyHandle::spawn(SpawnConfig {
                command: "/bin/sh".to_string(),
                args: vec![
                    "-c".to_string(),
                    "trap '' HUP; printf ready > \"$GWT_TEST_READY\"; exec /bin/sleep 60"
                        .to_string(),
                ],
                cols: 80,
                rows: 24,
                env: HashMap::from([("GWT_TEST_READY".into(), ready.display().to_string())]),
                remove_env: Vec::new(),
                cwd: None,
            })
            .expect("spawn failed");
            // The trap is installed before the marker is written, so the kill
            // below always meets a child that ignores SIGHUP.
            let mut trapped = false;
            for _ in 0..100 {
                if ready.exists() {
                    trapped = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            assert!(trapped, "child must install its SIGHUP trap");

            let started = Instant::now();
            handle.kill().expect("kill should succeed");
            let elapsed = started.elapsed();

            let mut exited = false;
            for _ in 0..50 {
                if let Ok(Some(_)) = handle.try_wait() {
                    exited = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            assert!(
                exited,
                "SIGHUP-resistant child must still be reaped after non-blocking kill"
            );

            // test-hygiene: allow-wall-clock-deadline the SIGHUP grace is the contract under test; any one attempt inside it proves kill does not wait
            if elapsed < SIGHUP_GRACE {
                return;
            }
            observed.push(elapsed);
        }
        panic!(
            "PtyHandle::kill took {observed:?} on every attempt; live PTY close must not wait for SIGHUP reap"
        );
    }

    /// Issue #4014: on Windows the ConPTY output pipe stays open after the
    /// child exits, so a reader only observes EOF once the pseudoconsole is
    /// closed. Pane teardown relies on that to join the reader thread.
    #[test]
    fn releasing_descriptors_ends_a_blocked_reader_after_the_child_is_reaped() {
        use std::io::Read as _;

        let _pty_guard = lock_pty_test();
        let handle = PtyHandle::spawn(sleep_config("60")).expect("spawn failed");
        let mut reader = handle.reader().expect("reader");
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut buffer = [0u8; 4096];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
            let _ = done_tx.send(());
        });
        handle.kill().expect("kill should succeed");
        let mut reaped = false;
        for _ in 0..50 {
            if let Ok(Some(_)) = handle.try_wait() {
                reaped = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(reaped, "killed child must be reaped");
        handle.release_descriptors();
        gwt_core::test_support::recv_event(
            &done_rx,
            "the reader to observe EOF once the master is closed",
        );
        // Issue #4142 hands a released handle an already-drained reader rather
        // than an error, so a reader thread that arrives after the release
        // still finishes on EOF instead of reporting the pane as errored.
        let mut late = handle
            .reader()
            .expect("released handle still hands out a reader");
        let mut buffer = [0u8; 16];
        assert_eq!(
            late.read(&mut buffer).expect("drained reader read"),
            0,
            "a released master hands out an already-drained reader"
        );
    }

    #[test]
    fn test_try_wait_running() {
        let _pty_guard = lock_pty_test();
        let handle = PtyHandle::spawn(sleep_config("60")).expect("spawn failed");
        let result = handle.try_wait().expect("try_wait failed");
        assert!(result.is_none(), "Process should still be running");
        handle.kill().ok();
    }

    #[test]
    fn test_try_wait_completed() {
        let _pty_guard = lock_pty_test();
        let handle = PtyHandle::spawn(echo_config("done")).expect("spawn failed");
        answer_cursor_position_query(&handle);
        let mut exited = false;
        for _ in 0..50 {
            if let Ok(Some(status)) = handle.try_wait() {
                assert!(status.success());
                exited = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(exited, "Process should have completed");
    }

    #[test]
    fn test_spawn_with_env() {
        let _pty_guard = lock_pty_test();
        let mut env = HashMap::new();
        env.insert("GWT_TEST_VAR".to_string(), "test_value".to_string());
        let command = env_command();
        let config = SpawnConfig {
            command: command.command,
            args: command.args,
            cols: 80,
            rows: 24,
            env,
            remove_env: Vec::new(),
            cwd: None,
        };
        let handle = PtyHandle::spawn(config).expect("spawn failed");
        answer_cursor_position_query(&handle);
        let reader = handle.reader().expect("reader failed");
        let output = read_until_contains(reader, "GWT_TEST_VAR=test_value").expect("read failed");
        let text = String::from_utf8_lossy(&output);
        assert!(
            text.contains("GWT_TEST_VAR=test_value"),
            "Expected env var in: {text}"
        );
    }

    #[test]
    fn test_spawn_with_cwd() {
        let _pty_guard = lock_pty_test();
        let temp = std::env::temp_dir();
        let command = pwd_command();
        let config = SpawnConfig {
            command: command.command,
            args: command.args,
            cols: 80,
            rows: 24,
            env: HashMap::new(),
            remove_env: Vec::new(),
            cwd: Some(temp.clone()),
        };
        // The output should be the canonical path of the temp dir.
        // On macOS, /tmp -> /private/tmp or /var -> /private/var.
        let canonical_temp = std::fs::canonicalize(&temp)
            .unwrap_or(temp)
            .display()
            .to_string();
        let canonical_temp = canonical_temp
            .strip_prefix(r"\\?\")
            .unwrap_or(&canonical_temp)
            .to_string();
        let handle = PtyHandle::spawn(config).expect("spawn failed");
        answer_cursor_position_query(&handle);
        let reader = handle.reader().expect("reader failed");
        let output = read_until(reader, |text| {
            cwd_output_matches(text.trim(), &canonical_temp)
        })
        .expect("read failed");
        let text = program_text(&output).trim().to_string();
        assert!(
            cwd_output_matches(&text, &canonical_temp),
            "Expected temp dir path in output.\n  output: {text}\n  expected: {canonical_temp}"
        );
    }

    /// Issue #4407: the line discipline echoes the DSR answer immediately, in
    /// caret notation under ECHOCTL, while a slow program prints its cwd later.
    /// The read must wait for the cwd instead of settling on the echo.
    #[cfg(unix)]
    #[test]
    fn cwd_is_read_when_program_output_follows_the_echoed_dsr_answer() {
        let _pty_guard = lock_pty_test();
        let temp = std::env::temp_dir();
        let config = SpawnConfig {
            command: "/bin/sh".to_string(),
            args: vec!["-c".to_string(), "sleep 0.5; pwd".to_string()],
            cols: 80,
            rows: 24,
            env: HashMap::new(),
            remove_env: Vec::new(),
            cwd: Some(temp.clone()),
        };
        let handle = PtyHandle::spawn(config).expect("spawn failed");
        answer_cursor_position_query(&handle);
        let reader = handle.reader().expect("reader failed");
        let canonical_temp = std::fs::canonicalize(&temp)
            .unwrap_or(temp)
            .display()
            .to_string();
        let output = read_until(reader, |text| {
            cwd_output_matches(text.trim(), &canonical_temp)
        })
        .expect("read failed");
        let text = String::from_utf8_lossy(&output);
        assert!(
            text.contains(&canonical_temp),
            "Expected temp dir path in output.\n  output: {text:?}\n  expected: {canonical_temp}"
        );
    }

    #[test]
    fn test_spawn_invalid_command_fails() {
        let _pty_guard = lock_pty_test();
        let config = SpawnConfig {
            command: "/nonexistent/binary".to_string(),
            args: vec![],
            cols: 80,
            rows: 24,
            env: HashMap::new(),
            remove_env: Vec::new(),
            cwd: None,
        };
        let attempted = std::cell::Cell::new(false);
        let result = PtyHandle::spawn_with_attempt_observer(config, || attempted.set(true));
        assert!(result.is_err());
        assert!(
            !attempted.get(),
            "command resolution fails before an OS spawn attempt"
        );
    }

    #[test]
    fn test_spawn_with_removed_inherited_env() {
        let _pty_guard = lock_pty_test();
        let mut env = HashMap::new();
        env.insert("GWT_REMOVE_CHECK".to_string(), "expected".to_string());
        let command = env_command();
        let config = SpawnConfig {
            command: command.command,
            args: command.args,
            cols: 80,
            rows: 24,
            env,
            remove_env: vec!["HOME".to_string()],
            cwd: None,
        };
        let handle = PtyHandle::spawn(config).expect("spawn failed");
        answer_cursor_position_query(&handle);
        let reader = handle.reader().expect("reader failed");
        let output = read_until_contains(reader, "GWT_REMOVE_CHECK=expected").expect("read failed");
        let text = String::from_utf8_lossy(&output);
        assert!(
            text.contains("GWT_REMOVE_CHECK=expected"),
            "Expected env var in: {text}"
        );
        assert!(
            !text.lines().any(|line| line.starts_with("HOME=")),
            "Expected inherited HOME to be removed from: {text}"
        );
    }

    #[test]
    fn test_success_command_exits_zero() {
        let _pty_guard = lock_pty_test();
        let handle = PtyHandle::spawn(command_config(success_command())).expect("spawn failed");
        answer_cursor_position_query(&handle);
        let status = handle.wait().expect("wait for successful child");
        assert!(status.success());
        assert!(handle.try_wait().unwrap().unwrap().success());
    }

    #[test]
    fn waiting_ordinary_input_keeps_observation_and_protected_ordering_live() {
        struct Capture(Arc<Mutex<Vec<u8>>>);
        impl Write for Capture {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let _pty_guard = lock_pty_test();
        let handle = Arc::new(PtyHandle::spawn(sleep_config("60")).expect("spawn sleeper"));
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let mut writer = handle.writer.lock().unwrap();
        let _physical_writer = writer.replace(Box::new(Capture(bytes.clone())));
        let input = handle.clone();
        let pending = std::thread::spawn(move || input.write_input(b"human"));

        // Observe ingress, not a sleep: the old path retains input_state while
        // waiting for writer; the fixed path publishes the ordinary revision.
        // test-hygiene: allow-wall-clock-deadline Bounds worker ingress; the lock/revision establishes ordering.
        let deadline = Instant::now() + Duration::from_secs(5);
        let entered = loop {
            match handle.input_state.try_lock() {
                Ok(state) if state.ordinary_input_revision > 0 => break true,
                Err(std::sync::TryLockError::WouldBlock) => break true,
                Err(error) => panic!("input state: {error}"),
                _ => {}
            }
            // test-hygiene: allow-wall-clock-deadline Bounds ingress when the worker cannot be scheduled; lock/revision establishes ordering.
            if Instant::now() >= deadline {
                break false;
            }
            std::thread::yield_now();
        };
        let observer = handle.clone();
        let (observed, observation) = std::sync::mpsc::channel();
        let snapshot = std::thread::spawn(move || {
            let revision = observer.ordinary_input_observation().unwrap().0;
            let reservation = observer.reserve_input_transaction().unwrap();
            observed.send(revision).unwrap();
            reservation
        });
        // test-hygiene: allow-wall-clock-deadline A blocked physical writer must not block snapshot input facts.
        let result = observation.recv_timeout(Duration::from_secs(5));
        drop(writer);
        pending.join().unwrap().unwrap();
        let reservation = snapshot.join().unwrap();
        let before_release = bytes.lock().unwrap().clone();
        drop(reservation);

        assert!(entered, "ordinary input did not enter");
        assert_eq!(
            result.ok(),
            Some(1),
            "writer wait blocked input observation"
        );
        assert!(
            before_release.is_empty(),
            "pending input bypassed protection"
        );
        assert_eq!(&*bytes.lock().unwrap(), b"human");
    }

    #[test]
    fn waiting_ordinary_input_allows_authorization_reentry_without_reordering() {
        struct Capture(Arc<Mutex<Vec<u8>>>);
        impl Write for Capture {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let _pty_guard = lock_pty_test();
        let handle = Arc::new(PtyHandle::spawn(sleep_config("60")).expect("spawn sleeper"));
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let _physical_writer = handle
            .writer
            .lock()
            .unwrap()
            .replace(Box::new(Capture(bytes.clone())));
        let (entered, entering) = std::sync::mpsc::channel();
        let (resume, resumed) = std::sync::mpsc::channel();
        let input = handle.clone();
        let pending = std::thread::spawn(move || {
            input.write_ordinary_input_before_writer(b"first\r", true, || {
                entered.send(()).unwrap();
                // Cancel a failing test before acquiring the reserved writer so
                // its order guard unwinds and every spawned thread can join.
                if resumed.recv().unwrap() {
                    Ok(())
                } else {
                    Err(TerminalError::PtyIoError {
                        details: "cancel waiting test input".into(),
                    })
                }
            })
        });
        // test-hygiene: allow-wall-clock-deadline The channel proves ingress; this only bounds a missing worker.
        let ingress = entering.recv_timeout(Duration::from_secs(5));
        if ingress.is_err() {
            let _ = resume.send(false);
            let _ = pending.join();
            panic!("ordinary input did not reach the writer boundary: {ingress:?}");
        }
        let revision = handle.ordinary_input_revision().unwrap();
        let reservation = handle.reserve_input_transaction().unwrap();
        let (reentered, reentry) = std::sync::mpsc::channel();
        let authorized_input = handle.clone();
        let authorized = std::thread::spawn(move || {
            let mut attempted = false;
            let result = reservation.write_input_authorized(b"automatic body", |commit| {
                authorized_input.write_input(b"second\r")?;
                reentered.send(()).unwrap();
                reservation
                    .with_unchanged_ordinary_input(revision, || commit(&mut || attempted = true))
            });
            drop(reservation);
            (result, attempted)
        });
        // test-hygiene: allow-wall-clock-deadline The callback must queue without waiting on the earlier writer; cancel that writer after failure for cleanup.
        let result = reentry.recv_timeout(Duration::from_secs(5));
        resume.send(result.is_ok()).unwrap();
        let pending_result = pending.join().unwrap();
        let (authorized_result, attempted) = authorized.join().unwrap();

        assert!(
            result.is_ok(),
            "protected authorization callback waited for ordinary input ordering"
        );
        pending_result.unwrap();
        assert!(authorized_result.is_err(), "new input must refuse the body");
        assert!(!attempted);
        assert_eq!(&*bytes.lock().unwrap(), b"first\rsecond\r");
        assert!(handle.input_state.lock().unwrap().queued.is_empty());
    }

    #[test]
    fn protected_input_reservation_queues_ordinary_input_until_submit_finishes() {
        let _pty_guard = lock_pty_test();
        let handle = Arc::new(PtyHandle::spawn(sleep_config("2")).expect("spawn sleeper"));
        let reservation = Arc::clone(&handle)
            .reserve_input_transaction()
            .expect("reserve protected input");

        reservation.write_input(b"protected body").expect("body");
        handle
            .write_input(b"user input")
            .expect("ordinary input queues behind the reservation");
        {
            let state = handle.input_state.lock().expect("input state");
            assert!(state.protected);
            assert_eq!(state.queued.len(), 1);
        }

        reservation.write_input(b"\r").expect("submit");
        drop(reservation);
        let state = handle.input_state.lock().expect("settled input state");
        assert!(!state.protected);
        assert!(state.queued.is_empty());
    }

    #[test]
    fn ordinary_input_revision_distinguishes_a_submitted_user_prompt_from_protected_input() {
        let _pty_guard = lock_pty_test();
        let handle = Arc::new(PtyHandle::spawn(sleep_config("2")).expect("spawn sleeper"));
        let before = handle.ordinary_input_revision().unwrap();
        handle.write_input(b"user prompt\r").unwrap();
        assert!(!handle.has_unsent_user_input());
        assert!(handle.ordinary_input_revision().unwrap() > before);
        let human_time = handle.input_state.lock().unwrap().last_human_input_at;
        assert!(human_time.is_some());
        // An arrow types nothing, but the person waits for what it moves.
        handle.input_state.lock().unwrap().last_human_key_at = None;
        handle.write_input(b"\x1b[A").unwrap();
        assert!(handle.since_human_key().is_some());
        let moved = handle.input_state.lock().unwrap().last_human_key_at;
        assert_eq!(
            handle.input_state.lock().unwrap().last_human_input_at,
            human_time
        );
        handle.write_machine_input(b"automated prompt\r").unwrap();
        assert_eq!(handle.input_state.lock().unwrap().last_human_key_at, moved);
        handle.write_input(b"\x1b[1;1R").unwrap();
        let revision = handle.ordinary_input_revision();
        let reservation = Arc::clone(&handle).reserve_input_transaction().unwrap();
        reservation.write_input(b"protected body").unwrap();
        reservation.write_input(b"\r").unwrap();
        assert_eq!(handle.ordinary_input_revision(), revision);
        assert_eq!(
            handle.input_state.lock().unwrap().last_human_input_at,
            human_time
        );
    }

    #[test]
    fn raw_acceptance_observes_confirmation_and_split_paste_boundaries() {
        let _pty_guard = lock_pty_test();
        let handle = Arc::new(PtyHandle::spawn(sleep_config("60")).unwrap());
        let reservation = handle.reserve_input_transaction().unwrap();
        for (bytes, expected) in [
            (b"\x1b[A\x0c".as_slice(), false),
            (b"\r".as_slice(), true),
            (b"\n".as_slice(), true),
            (b"\x1b[20".as_slice(), false),
            (b"0~first\r\nsecond".as_slice(), false),
            (b"\x1b[201".as_slice(), false),
            (b"~".as_slice(), true),
            (b"\x1b[200~plain\x1b[201~".as_slice(), true),
            (b"\x1b[B\x03\x15".as_slice(), false),
        ] {
            let before = handle.ordinary_input_revision();
            handle
                .write_input_with_acceptance(bytes, |confirms, commit| {
                    assert_eq!(confirms, expected, "chunk: {bytes:?}");
                    assert_eq!(handle.ordinary_input_revision(), before);
                    commit()
                })
                .unwrap();
        }
        drop(reservation);
    }

    #[test]
    fn raw_acceptance_rejection_and_revision_race_do_not_queue_the_chunk() {
        let _pty_guard = lock_pty_test();
        let handle = Arc::new(PtyHandle::spawn(sleep_config("60")).unwrap());
        let reservation = handle.reserve_input_transaction().unwrap();
        let before = handle.ordinary_input_observation().unwrap();
        assert!(handle
            .write_input_with_acceptance(b"\x1b[200~", |_, _| {
                Err(TerminalError::PtyIoError {
                    details: "refused by owner".into(),
                })
            })
            .is_err());
        assert_eq!(handle.ordinary_input_observation().unwrap(), before);
        assert!(handle.input_state.lock().unwrap().queued.is_empty());
        handle
            .write_input_with_acceptance(b"\r", |confirms, commit| {
                assert!(confirms, "rejected framing must not affect later input");
                commit()
            })
            .unwrap();
        assert!(handle
            .write_input_with_acceptance(b"lost\r", |_, commit| {
                handle.write_input(b"newer")?;
                commit()
            })
            .is_err());
        let state = handle.input_state.lock().unwrap();
        assert_eq!(state.ordinary_input_revision, 2);
        assert_eq!(state.queued.len(), 2);
        assert_eq!(&*state.queued[1], b"newer");
        drop(state);
        assert!(
            handle
                .write_input_with_acceptance(b"unreserved\r", |_, commit| {
                    drop(reservation);
                    commit()
                })
                .is_err(),
            "a released reservation must not bypass ordinary ordering"
        );
    }

    #[test]
    fn protected_input_transaction_revision_tracks_each_successful_reservation() {
        let _pty_guard = lock_pty_test();
        let handle = Arc::new(PtyHandle::spawn(sleep_config("2")).expect("spawn sleeper"));
        let first = handle.reserve_input_transaction().unwrap();
        assert_eq!(first.previous_transaction_revision(), 0);
        assert_eq!(first.transaction_revision(), 1);
        assert!(handle.reserve_input_transaction().is_err());
        drop(first);

        let second = handle.reserve_input_transaction().unwrap();
        assert_eq!(second.previous_transaction_revision(), 1);
        assert_eq!(second.transaction_revision(), 2);
    }

    #[test]
    fn cursor_reports_preserve_reserved_input_and_reject_retired_generations() {
        struct Capture(Arc<Mutex<Vec<u8>>>);
        impl Write for Capture {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let _pty_guard = lock_pty_test();
        let mut pane =
            crate::Pane::new_with_spawn_config("cursor-report-proof".into(), sleep_config("60"))
                .expect("spawn sleeper");
        let handle = pane.shared_pty();
        assert!(!handle.startup_cursor_report_sent.load(Ordering::Acquire));
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let _physical_writer = handle
            .writer
            .lock()
            .unwrap()
            .replace(Box::new(Capture(bytes.clone())));
        let current = AtomicBool::new(true);
        for reply in [
            TerminalReply::PrimaryDeviceAttributes,
            TerminalReply::SecondaryDeviceAttributes,
            TerminalReply::DeviceStatus,
            TerminalReply::SynchronizedOutputMode,
            TerminalReply::ForegroundColor,
            TerminalReply::BackgroundColor,
        ] {
            handle.write_terminal_reply(reply, &current).unwrap();
        }
        assert_eq!(
            std::mem::take(&mut *bytes.lock().unwrap()),
            b"\x1b[?1;2c\x1b[>0;276;0c\x1b[0n\x1b[?2026;2$y\x1b]10;rgb:e8e8/eaea/eded\x1b\\\x1b]11;rgb:0a0a/0d0d/1212\x1b\\"
        );
        handle.write_input(b"human").unwrap();
        let reservation = handle.reserve_input_transaction().unwrap();
        handle.write_input(b"queued").unwrap();
        let before = {
            let state = handle.input_state.lock().unwrap();
            (
                state.ordinary_input_revision,
                state.last_human_input_at,
                state.protected_transaction_revision,
                state.unsent_user_input,
                state.queued.clone(),
            )
        };
        let report =
            TerminalReply::CursorPosition(CursorPositionReport::from_screen_position(2, 6));
        handle.write_terminal_reply(report, &current).unwrap();
        assert_eq!(&*bytes.lock().unwrap(), b"human\x1b[3;7R");
        {
            let state = handle.input_state.lock().unwrap();
            assert!(state.protected);
            assert_eq!(
                before,
                (
                    state.ordinary_input_revision,
                    state.last_human_input_at,
                    state.protected_transaction_revision,
                    state.unsent_user_input,
                    state.queued.clone(),
                )
            );
        }

        // This is a source-level reconciliation test, not evidence that a
        // native gate emitted a particular ordering. Only its initial 1;1
        // query matches the existing successful preanswer on this same PTY.
        handle
            .startup_cursor_report_sent
            .store(true, Ordering::Release);
        let initial = pane.process_owner_output(b"\x1b[6nchild output");
        assert_eq!(initial.data, b"\x18child output");
        assert_eq!(initial.replies.len(), 1);
        handle
            .write_terminal_reply(initial.replies[0], &current)
            .unwrap();
        assert_eq!(&*bytes.lock().unwrap(), b"human\x1b[3;7R");
        handle.write_terminal_reply(report, &current).unwrap();
        assert_eq!(&*bytes.lock().unwrap(), b"human\x1b[3;7R\x1b[3;7R");

        // A progressed query must be written even if stale eligibility was
        // retained. Returning to 1;1 after public cursor movement is likewise
        // a new query, not the initial native query already answered.
        handle
            .startup_cursor_report_sent
            .store(true, Ordering::Release);
        handle.write_terminal_reply(report, &current).unwrap();
        let progressed_written = &*bytes.lock().unwrap() == b"human\x1b[3;7R\x1b[3;7R\x1b[3;7R";
        handle
            .startup_cursor_report_sent
            .store(true, Ordering::Release);
        let returned = pane.process_owner_output(b"\x1b[4;8H\x1b[H\x1b[6n");
        assert_eq!(returned.data, b"\x1b[4;8H\x1b[H\x18");
        assert_eq!(
            returned.replies,
            vec![TerminalReply::CursorPosition(
                CursorPositionReport::from_screen_position(0, 0)
            )]
        );
        handle
            .write_terminal_reply(returned.replies[0], &current)
            .unwrap();
        let expected = b"human\x1b[3;7R\x1b[3;7R\x1b[3;7R\x1b[1;1R";
        let returned_written = *bytes.lock().unwrap() == expected;
        assert_eq!(
            (progressed_written, returned_written),
            (true, true),
            "startup eligibility suppressed a progressed or later origin query"
        );

        handle
            .startup_cursor_report_sent
            .store(true, Ordering::Release);
        current.store(false, Ordering::Release);
        assert!(handle.write_terminal_reply(report, &current).is_err());
        assert!(handle.startup_cursor_report_sent.load(Ordering::Acquire));
        current.store(true, Ordering::Release);
        handle.revoke_input_generation();
        assert!(handle.write_terminal_reply(report, &current).is_err());
        assert!(handle.startup_cursor_report_sent.load(Ordering::Acquire));
        drop(reservation);
        assert_eq!(&*bytes.lock().unwrap(), expected);
        assert!(handle.input_state.lock().unwrap().queued.is_empty());
    }

    #[test]
    fn ordinary_input_during_authorization_refuses_the_physical_body_commit() {
        let _pty_guard = lock_pty_test();
        let handle = Arc::new(PtyHandle::spawn(sleep_config("2")).expect("spawn sleeper"));
        let revision = handle.ordinary_input_revision().unwrap();
        let reservation = Arc::clone(&handle).reserve_input_transaction().unwrap();
        let mut attempted = false;
        let error = reservation
            .write_input_authorized(b"automatic body", |commit| {
                // Browser input can queue while the physical writer is reserved.
                handle.write_input(b"human prompt\r")?;
                reservation.with_unchanged_ordinary_input_diagnostics(revision, || {
                    commit(&mut || attempted = true)
                })
            })
            .expect_err("new ordinary input must win before body commit");
        assert!(!attempted);
        assert!(error.to_string().contains(&format!(
            "expected_revision={revision}, current_revision={}, unsent_user_input=false",
            revision + 1
        )));
    }

    #[test]
    fn generation_invalidation_fences_reserved_submit_and_drops_queued_input() {
        let _pty_guard = lock_pty_test();
        let handle = Arc::new(PtyHandle::spawn(sleep_config("2")).expect("spawn sleeper"));
        let reservation = Arc::clone(&handle)
            .reserve_input_transaction()
            .expect("reserve protected input");
        reservation.write_input(b"body").expect("body");
        handle.write_input(b"queued input").expect("queue input");

        handle.invalidate_input_generation();

        assert!(reservation.write_input(b"\r").is_err());
        drop(reservation);
        assert!(handle.write_input(b"late input").is_err());
        let state = handle.input_state.lock().expect("settled input state");
        assert!(state.queued.is_empty());
        assert!(!state.protected);
    }

    #[test]
    fn generation_invalidation_waits_for_the_physical_write_commit_point() {
        struct BlockingWrite {
            entered: std::sync::mpsc::Sender<Vec<u8>>,
            release: std::sync::mpsc::Receiver<()>,
        }
        impl Write for BlockingWrite {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.entered.send(bytes.to_vec()).unwrap();
                self.release.recv().unwrap();
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let _pty_guard = lock_pty_test();
        let handle = Arc::new(PtyHandle::spawn(sleep_config("2")).expect("spawn sleeper"));
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let _physical_writer = handle
            .writer
            .lock()
            .unwrap()
            .replace(Box::new(BlockingWrite {
                entered: entered_tx,
                release: release_rx,
            }));
        let current = Arc::new(AtomicBool::new(true));
        let reporting_handle = handle.clone();
        let reporting_current = current.clone();
        let report =
            TerminalReply::CursorPosition(CursorPositionReport::from_screen_position(2, 6));
        let reporter = std::thread::spawn(move || {
            reporting_handle.write_terminal_reply(report, &reporting_current)
        });
        assert_eq!(
            // test-hygiene: allow-wall-clock-deadline Bounds actual typed-write entry; the channel proves both generation checks and writer acquisition happened before logical close.
            entered_rx.recv_timeout(Duration::from_secs(1)).unwrap(),
            b"\x1b[3;7R"
        );
        current.store(false, Ordering::Release);
        handle.revoke_input_generation();
        assert!(handle.reserve_input_transaction().is_err());
        let (invalidated_tx, invalidated_rx) = std::sync::mpsc::channel();
        let invalidating_handle = Arc::clone(&handle);
        let invalidator = std::thread::spawn(move || {
            invalidating_handle.invalidate_input_generation();
            invalidated_tx.send(()).expect("publish invalidation");
        });

        assert!(
            invalidated_rx
                // test-hygiene: allow-wall-clock-deadline Negative check: a blocked invalidator cannot signal that it is waiting. Load only delays a wrongly early completion, so a correct implementation never fails here.
                .recv_timeout(Duration::from_millis(100))
                .is_err(),
            "invalidation must wait behind an already-authorized physical write"
        );
        release_tx.send(()).unwrap();
        reporter
            .join()
            .unwrap()
            .expect("an already admitted typed write may finish");
        gwt_core::test_support::recv_event(
            &invalidated_rx,
            "invalidation to complete after the physical write commit point",
        );
        invalidator.join().expect("invalidation thread");

        assert!(handle.write_input(b"late input").is_err());
        assert!(handle.write_terminal_reply(report, &current).is_err());
    }

    #[test]
    fn terminal_reports_are_told_apart_from_input() {
        for report in [
            b"\x1b[I".as_slice(),
            b"\x1b[O",
            b"\x1b[<35;10;4M",
            b"\x1b[<51;10;4M\x1b[<35;11;4M",
            b"\x1b[?1;2c",
            b"\x1b[>0;276;0c",
            b"\x1b[0n",
            b"\x1b[?2026;2$y",
        ] {
            assert!(is_terminal_report(report), "{report:?}");
        }
        for input in [
            b"".as_slice(),
            b"a",
            b"\r",
            b"\x1b",
            b"\x1b[A",
            b"\x1bOI",
            b"\x1b[1;2R",
            b"\x1b[<0;10;4M",
            b"\x1b[<0;10;4m",
            b"\x1b[<32;10;4M",
            b"\x1b[<64;10;4M",
            b"\x1b[<67;10;4M",
            b"\x1b[<35;10;4",
            b"\x1b[<35;10;4Mx",
            b"\x1b[200~hi\x1b[201~",
        ] {
            assert!(!is_terminal_report(input), "{input:?}");
        }
    }

    #[test]
    fn a_passing_pointer_reaches_the_program_without_counting_as_input() {
        use std::io::Read as _;

        let _pty_guard = lock_pty_test();
        let handle = PtyHandle::spawn(sleep_config("60")).expect("spawn sleeper");
        handle.write_input(b"draft").unwrap();
        let seen = handle.ordinary_input_revision();
        let mut reader = handle.reader().expect("reader");
        handle.write_input(b"\x1b[<35;10;4M\x1b[O").unwrap();
        assert_eq!(handle.ordinary_input_revision(), seen);
        assert!(handle.has_unsent_user_input(), "the draft is still there");
        // A Unix terminal echoes what reached the program; the Windows console
        // leaves that to the program, which sleeps. `read_until_contains`
        // leaves control sequences out, and these are nothing else.
        let mut echoed = Vec::new();
        while cfg!(unix) && !echoed.ends_with(b"[O") {
            let mut byte = [0];
            reader
                .read_exact(&mut byte)
                .expect("the report was written");
            echoed.push(byte[0]);
        }
        assert!(cfg!(windows) || String::from_utf8_lossy(&echoed).contains("[<35;10;4M"));

        handle.write_input(b"\x1b[<0;10;4M").unwrap();
        assert!(handle.ordinary_input_revision() > seen, "a click counts");
        handle.kill().unwrap();
    }

    #[test]
    fn a_paste_is_unsent_whatever_its_breaks() {
        let unsent = |chunks: &[&[u8]]| {
            let mut state = PtyInputState::default();
            for data in chunks {
                let mut framing = state.raw_framing;
                framing.observe(data);
                state.accept_ordinary(data, true, framing, &Arc::from(*data));
            }
            // As the screen shows it after a key that clears the line.
            state.input_line.is_empty.store(true, Ordering::Release);
            state.has_unsent_input()
        };
        for chunks in [
            &[b"\x1b[200~a\nb\n\x1b[201~".as_slice()][..],
            &[b"\x1b[200~a\r", b"b\r\x1b[201~"],
            &[b"\x1b[20", b"0~a\r", b"\x1b[20", b"1~"],
        ] {
            assert!(unsent(chunks), "{chunks:?}");
            assert!(!unsent(&[chunks, &[b"\r"]].concat()), "{chunks:?} sent");
            assert!(
                !unsent(&[chunks, &[b"\x15"]].concat()),
                "{chunks:?} cleared"
            );
        }
        assert!(!unsent(&[b"\x1b[200~a\x1b[201~\r"]));
        assert!(!unsent(&[b"\x1b[200~\x1b[201~"]));
        assert!(!unsent(&[b"\x1b[A"]));
    }

    #[test]
    fn a_new_line_in_a_draft_sends_nothing() {
        for keys in [
            &[b"a".as_slice(), b"\x1b\r"][..],
            &[b"a\x1b\r"],
            &[b"a", b"\\", b"\r"],
            &[b"a\\\r"],
            &[b"a", b"\n"],
        ] {
            let mut state = PtyInputState::default();
            for data in keys {
                state.note_user_input(data);
            }
            assert!(state.unsent_user_input, "{keys:?}");
            state.note_user_input(b"\r");
            assert!(!state.unsent_user_input, "{keys:?} sent");
        }
    }

    /// agent-interruption-lifecycle FR-086: Backspace is the usual way to take a draft away.
    #[test]
    fn a_draft_is_gone_once_backspace_took_all_of_it() {
        let unsent = |keys: &[&str], text_of_gwt: bool, shows_nothing: bool| {
            let mut state = PtyInputState {
                text_of_gwt,
                ..Default::default()
            };
            for key in keys {
                let mut framing = state.raw_framing;
                framing.observe(key.as_bytes());
                state.accept_ordinary(key.as_bytes(), true, framing, &Arc::from(key.as_bytes()));
                if state.input_line.is_watched.load(Ordering::Acquire) {
                    let is_empty = &state.input_line.is_empty;
                    is_empty.store(shows_nothing, Ordering::Release);
                }
            }
            state.has_unsent_input()
        };
        for (keys, gone) in [
            (&["a", "b", "\x7f", "\x7f"][..], true),
            (&["ab\x7f\x7f"], true),
            (&["直して", "\x7f\x7f\x7f"], true),
            (&["go on\r", "a", "\x7f"], true),
            (&["a", "\x7f", "b", "\x7f"], true),
            // Something is left, or nobody can count it.
            (&["a", "b", "\x7f"], false),
            (&["a", "\x7f", "b"], false),
            (&["a", "\x1b[D", "\x7f"], false),
            (&["a", "\t", "\x7f", "\x7f"], false),
            (&["a", "\\", "\r", "\x7f", "\x7f"], false),
            (&["\x1b[200~a\x1b[201~", "\x7f"], false),
            (&["\x1b[A", "a", "\x7f"], false),
            (&["か\u{3099}", "\x7f", "\x7f"], false),
            (&["❤\u{fe0f}", "\x7f", "\x7f"], false),
        ] {
            for text_of_gwt in [false, true] {
                for shows_nothing in [false, true] {
                    let is_unsent = unsent(keys, text_of_gwt, shows_nothing);
                    assert_eq!(is_unsent, !gone, "{keys:?}");
                }
            }
        }
        // A key that takes all of it: a tool at work can keep it (FR-091).
        for key in ["\x03", "\x15"] {
            for keys in [
                &["ab", key][..],
                &["a\x1b\rb", key],
                &["\x1b[200~a\x1b[201~", key],
                &["ab", key, key],
            ] {
                assert!(unsent(keys, false, false), "{keys:?} still shows");
                assert!(!unsent(keys, false, true), "{keys:?} on the screen");
            }
            // Nothing was there, or it was sent after all.
            for keys in [&[key][..], &["go on\r", key], &["ab", &format!("{key}c\r")]] {
                assert!(!unsent(keys, false, true), "{keys:?}");
            }
            // What is typed once it is gone counts anew.
            assert!(!unsent(&["ab", key, "c", "\x7f"], false, true), "{key:?}");
            assert!(!unsent(&["ab", key, "\x1b"], false, true), "{key:?}");
            assert!(unsent(&["ab", key, "c"], false, true), "{key:?}");
        }
        // One more than they typed can take the end of what gwt typed there.
        // The screen tells.
        for keys in [&["a", "\x7f", "\x7f"][..], &["\x7f"], &["a\x7f\x7f"]] {
            assert!(!unsent(keys, false, false), "{keys:?} in an empty line");
            assert!(unsent(keys, true, false), "{keys:?} behind a text of gwt");
            assert!(!unsent(keys, true, true), "{keys:?} on the screen");
        }
    }

    #[test]
    fn next_unsent_user_input_tracks_compose_submit_and_clear() {
        assert!(
            next_unsent_user_input(false, "ちゃんとbunx/npxで実行されてい".as_bytes()),
            "printable / UTF-8 composer text is unsent"
        );
        assert!(
            next_unsent_user_input(true, b"\x1b[A"),
            "navigation must not clear an already-unsent composer"
        );
        assert!(
            !next_unsent_user_input(false, b"\x1b[A"),
            "escape-only input is not composer content"
        );
        assert!(
            !next_unsent_user_input(true, "ますか？\r".as_bytes()),
            "a trailing submit consumes the composer"
        );
        assert!(
            next_unsent_user_input(false, b"hello\rworld"),
            "bytes after the last submit start a new unsent composer"
        );
        assert!(
            !next_unsent_user_input(true, b"\x03"),
            "Ctrl+C clears the composer"
        );
        assert!(
            !next_unsent_user_input(true, b"\x15"),
            "Ctrl+U clears the composer"
        );
        assert!(
            !next_unsent_user_input(false, b"\x1b[1;1R"),
            "cursor-position replies are not composer content"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_shell_can_save_its_history_before_it_is_ended() {
        let _pty_guard = lock_pty_test();
        let temp = tempfile::tempdir().expect("tempdir");
        let (ready, saved) = (temp.path().join("ready"), temp.path().join("saved"));
        let handle = PtyHandle::spawn(SpawnConfig {
            command: "/bin/sh".to_string(),
            args: vec![
                "-c".to_string(),
                // A signal between two commands waits for the next one to end.
                "trap 'printf history > \"$1\"; exit' HUP; printf ready > \"$0\"; while :; do sleep 1; done"
                    .to_string(),
                ready.display().to_string(),
                saved.display().to_string(),
            ],
            cols: 80,
            rows: 24,
            env: HashMap::new(),
            remove_env: Vec::new(),
            cwd: None,
        })
        .expect("spawn failed");
        for _ in 0..100 {
            if ready.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        handle.hang_up(Duration::from_secs(20));
        assert_eq!(std::fs::read_to_string(&saved).expect("saved"), "history");
        assert!(handle
            .terminate_and_wait_for_tree(Duration::from_secs(20))
            .expect("nothing is left"));
    }

    #[test]
    fn write_input_marks_unsent_user_input_until_submit() {
        let _pty_guard = lock_pty_test();
        let handle = PtyHandle::spawn(sleep_config("2")).expect("spawn sleeper");
        assert!(!handle.has_unsent_user_input());
        handle
            .write_input("実行されてい".as_bytes())
            .expect("compose");
        assert!(handle.has_unsent_user_input());
        handle.write_input(b"\r").expect("submit");
        assert!(!handle.has_unsent_user_input());
    }

    #[test]
    fn generation_revocation_is_non_blocking_while_physical_invalidation_waits() {
        let _pty_guard = lock_pty_test();
        let handle = Arc::new(PtyHandle::spawn(sleep_config("2")).expect("spawn sleeper"));
        let writer = handle.writer.lock().expect("hold physical writer");

        handle.revoke_input_generation();

        assert!(
            Arc::clone(&handle).reserve_input_transaction().is_err(),
            "logical close must reject new input without waiting for the physical writer"
        );
        drop(writer);
        handle.invalidate_input_generation();
        assert!(handle.write_input(b"late input").is_err());
    }

    #[test]
    fn authorized_commit_rechecks_generation_after_authorization_work() {
        let _pty_guard = lock_pty_test();
        let handle = Arc::new(PtyHandle::spawn(sleep_config("2")).expect("spawn sleeper"));
        let reservation = Arc::clone(&handle)
            .reserve_input_transaction()
            .expect("reserve protected input");
        let invalidating_handle = Arc::clone(&handle);

        let error = reservation
            .write_input_authorized(b"late body", move |commit| {
                invalidating_handle
                    .generation_active
                    .store(false, Ordering::Release);
                let mut attempted = || {};
                commit(&mut attempted)
            })
            .expect_err("generation invalidated during authorization must fail closed");

        assert!(error.to_string().contains("generation is no longer active"));
    }
}
