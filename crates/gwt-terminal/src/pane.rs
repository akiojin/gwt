//! Terminal pane: integrates PTY handle + vt100 parser.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, OnceLock,
    },
    time::SystemTime,
};

use crate::{
    pty::{
        CursorPositionReport, GrokPromptReadiness, PendingPty, PtyHandle, PtySpawn, SpawnConfig,
        TerminalReply,
    },
    TerminalError,
};

/// Status of a pane's child process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaneStatus {
    Running,
    Completed(i32),
    Error(String),
}

/// Scrollback rows a pane keeps and replays into `snapshot_bytes`.
///
/// This is the hard bound on how much work one snapshot can cost no matter how
/// much the agent printed, so regression tests assert against this constant
/// instead of a wall-clock budget (Issue #3988).
pub const SNAPSHOT_SCROLLBACK_REPLAY_LIMIT: usize = 5_000;
/// Upper bound for the incomplete output prefix a snapshot carries
/// (Issue #4095); longer OSC / APC payloads retain only inert parser context.
const MAX_INCOMPLETE_OUTPUT_TAIL: usize = 1_024;
/// Process-wide source for [`Pane::output_seq`] (Issue #4095). Positions stay
/// monotonic across pane restarts that reuse a window id, so a client queue
/// never mistakes a restarted pane's first chunks for chunks an older
/// snapshot of the same window already covered.
static NEXT_OUTPUT_SEQ: AtomicU64 = AtomicU64::new(0);

const CURSOR_POSITION_QUERY: &[u8] = b"\x1b[6n";
const OWNER_QUERIES: &[&[u8]] = &[
    CURSOR_POSITION_QUERY,
    b"\x1b[c",
    b"\x1b[0c",
    b"\x1b[>c",
    b"\x1b[>0c",
    b"\x1b[5n",
    b"\x1b[?2026$p",
    b"\x1b]10;?\x07",
    b"\x1b]10;?\x1b\\",
    b"\x1b]11;?\x07",
    b"\x1b]11;?\x1b\\",
];

/// Largest unresolved query prefix, used to bound the public output batch.
pub const OWNER_QUERY_PREFIX_MAX_BYTES: usize = b"\x1b[?2026$".len();

fn is_owner_query_prefix(prefix: &[u8]) -> bool {
    OWNER_QUERIES.iter().any(|query| query.starts_with(prefix))
}

/// Whether `data` starts with an owner query or ends within one.
fn may_start_owner_query(data: &[u8]) -> bool {
    OWNER_QUERIES
        .iter()
        .any(|query| query.starts_with(&data[..data.len().min(query.len())]))
}

/// The selected row of Claude Code's active screen: its composer (`❯ text`) or
/// a numbered choice (`❯ 1. Yes`). The last such row takes the keyboard.
fn selected_row_is_choice<'a>(rows: impl DoubleEndedIterator<Item = &'a str>) -> bool {
    rows.rev()
        .find_map(|row| row.trim_start().strip_prefix('❯'))
        .is_some_and(|body| matches!(body.trim_start().as_bytes(), [b'0'..=b'9', b'.', ..]))
}

/// Whether Claude Code waits for a choice that can spend usage credits, such
/// as its consent to run a model on them (Issue #9052). The official text is
/// not fixed, so any numbered choice on a screen that names credits counts: a
/// false match only holds an automated prompt back until the choice closes.
pub fn usage_credits_choice(screen: &str) -> bool {
    if !selected_row_is_choice(screen.lines()) {
        return false;
    }
    let text = screen
        .chars()
        .filter(|ch| !ch.is_whitespace() && *ch != '-')
        .flat_map(char::to_lowercase)
        .collect::<String>();
    text.contains("usagecredit") || text.contains("extrausage")
}

/// Grok's normal root composer owns the visible cursor and advertises its
/// mode shortcut. Blocking permission/question/edit surfaces replace that
/// footer, even when they reuse a prompt widget. Pin: xai-org/grok-build
/// 2bdd1d6, views/agent.rs:781-829 and app/agent_view/render.rs:201-317.
fn grok_prompt_readiness(screen: &vt100::Screen) -> GrokPromptReadiness {
    use GrokPromptReadiness::{HiddenSubmit, Unknown, Visible};

    let (cursor_row, cursor_col) = screen.cursor_position();
    // Every read of every pane comes here, and only Grok has this footer: look
    // from the bottom, and at the whole screen only below it.
    let (rows, cols) = screen.size();
    let Some((footer_row, footer)) = (0..rows).rev().find_map(|row| {
        let line = screen.row_contents(row)?;
        (!line.trim().is_empty()).then_some((usize::from(row), line))
    }) else {
        return Unknown;
    };
    let footer: Vec<_> = footer.split_whitespace().collect();
    if !footer.windows(2).any(|pair| pair == ["Shift+Tab", "mode"]) {
        return Unknown;
    }
    let lines: Vec<_> = screen.rows(0, cols).collect();
    let prefix_column = |row: usize| {
        let prompt = lines[row].trim_start();
        (prompt == "❯" || prompt.starts_with("❯ ") || prompt == ">" || prompt.starts_with("> "))
            .then(|| {
                lines[row]
                    .chars()
                    .take_while(|ch| ch.is_whitespace())
                    .count()
                    + 2
            })
    };
    // PromptWidget reserves the prefix gutter on every textarea row, even
    // when a legal one-line paste wraps whitespace onto a whole blank row.
    let has_gutter =
        |row: usize, column: usize| lines[row].chars().take(column).all(char::is_whitespace);
    // Both caret and prefix must belong to the latest root prompt box.
    // A modal can retain a historical prefix and the normal footer.
    let Some(bottom) = (0..footer_row)
        .rev()
        .find(|row| !lines[*row].trim().is_empty())
    else {
        return Unknown;
    };
    if !lines[bottom].trim().starts_with('╰') || !lines[bottom].trim().ends_with('╯') {
        return Unknown;
    }
    let Some(top) = (0..bottom).rev().find(|row| {
        let line = lines[*row].trim();
        line.starts_with('╭') && line.ends_with('╮')
    }) else {
        return Unknown;
    };
    let Some(first) = (top + 1..bottom).find(|row| !lines[*row].trim().is_empty()) else {
        return Unknown;
    };
    let Some(column) = prefix_column(first) else {
        return Unknown;
    };
    if !screen.hide_cursor() {
        let cursor_row = usize::from(cursor_row);
        return if (first..bottom).contains(&cursor_row)
            && usize::from(cursor_col) >= column
            && (first + 1..=cursor_row).all(|row| has_gutter(row, column))
        {
            Visible
        } else {
            Unknown
        };
    }
    // Exact-fill textareas omit their caret. This box can support an owned
    // CR, never authority for a fresh body: modals retain the background.
    // The caller preserves staged-body/replay ownership and input revision.
    if footer
        .windows(2)
        .any(|pair| pair == ["Enter", "send"] || pair == ["Enter", "queue"])
        && (first + 1..bottom).all(|row| has_gutter(row, column))
    {
        return HiddenSubmit;
    }
    Unknown
}

#[derive(Default)]
struct TerminalCallbacks {
    reply: Option<TerminalReply>,
    foreground_changed: bool,
    background_changed: bool,
}

impl vt100::Callbacks for TerminalCallbacks {
    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        i1: Option<u8>,
        i2: Option<u8>,
        params: &[&[u16]],
        c: char,
    ) {
        self.reply = match (i1, i2, c, params) {
            (None, None, 'n', [[6]]) => {
                let (row, col) = screen.cursor_position();
                Some(TerminalReply::CursorPosition(
                    CursorPositionReport::from_screen_position(row, col),
                ))
            }
            (None, None, 'n', [[5]]) => Some(TerminalReply::DeviceStatus),
            (None, None, 'c', [[0]]) => Some(TerminalReply::PrimaryDeviceAttributes),
            (Some(b'>'), None, 'c', [[0]]) => Some(TerminalReply::SecondaryDeviceAttributes),
            (Some(b'?'), Some(b'$'), 'p', [[2026]]) => Some(TerminalReply::SynchronizedOutputMode),
            _ => return,
        };
    }

    fn unhandled_osc(&mut self, _: &mut vt100::Screen, params: &[&[u8]]) {
        let sets_color = |value: &[u8]| !value.is_empty() && value != b"?";
        match params {
            [b"10", b"?"] if !self.foreground_changed => {
                self.reply = Some(TerminalReply::ForegroundColor)
            }
            [b"11", b"?"] if !self.background_changed => {
                self.reply = Some(TerminalReply::BackgroundColor)
            }
            // An application can override the xterm theme via OSC. The
            // renderer still owns these queries until the color is restored.
            [b"10", foreground, rest @ ..] => {
                self.foreground_changed |= sets_color(foreground);
                self.background_changed |= rest.first().is_some_and(|value| sets_color(value));
            }
            [b"11", background, ..] => self.background_changed |= sets_color(background),
            [b"110", ..] => self.foreground_changed = false,
            [b"111", ..] => self.background_changed = false,
            _ => {}
        }
    }
}

/// Display bytes and protocol replies from one bounded PTY read.
pub struct PaneOutput {
    pub data: Vec<u8>,
    pub replies: Vec<TerminalReply>,
}

/// Trailing screen rows folded into the logged PTY exit record, and the
/// character budget that keeps one log line readable (Issue #3341).
const EXIT_LOG_TAIL_LINES: usize = 3;
const EXIT_LOG_TAIL_MAX_CHARS: usize = 240;

/// Tracing target shared with `gwt_core::process`, so an agent PTY exit lands
/// in the same Process facet stream as every logged `git` spawn instead of
/// leaving the most consequential child process unrecorded (Issue #3341).
const EXIT_SUMMARY_TARGET: &str = "gwt.process.summary";

/// Exact receipt of one PTY child exit.
///
/// [`PaneStatus`] is a display contract: it collapses every failure to
/// `Completed(1)` and every success to `Completed(0)`, so on its own it cannot
/// answer "did the agent exit cleanly, or was it signalled?". This record keeps
/// what `portable_pty::ExitStatus` actually reported, which is the difference
/// between diagnosing an agent that vanished mid-turn and guessing about it
/// (Issue #3341).
///
/// # Reporting a mid-turn agent death upstream
///
/// Three sources together identify whether the provider or gwt dropped the
/// turn. All three must be collected before filing upstream (e.g. against
/// `openai/codex`):
///
/// 1. **gwt exit record** — this receipt, logged at
///    `target = "gwt.process.summary"`, `kind = "agent"` with the exit code,
///    signal, observation time, child pid, and final screen tail. The same
///    values are persisted on the owning gwt Session as `last_exit_code` /
///    `last_exit_signal` / `last_exited_at`, so they survive a gwt restart.
///    A `signal = none, exit_code = 0` receipt rules out both signal death and
///    a gwt-side kill, leaving the provider's own clean shutdown.
/// 2. **provider rollout tail** — the last events of the provider transcript
///    for the `agent_session_id` recorded on that Session, which shows whether
///    the provider logged a shutdown or simply went silent.
/// 3. **provider file log** — for Codex, `$CODEX_HOME/log/codex-tui.log`
///    (default `~/.codex/log/codex-tui.log`), which gwt enables by exporting
///    `RUST_LOG` on every Codex launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaneExit {
    /// Exit code as reported by the platform. `portable-pty` reports `1` for a
    /// signalled child, so [`Self::signal`] is what separates the two cases.
    pub exit_code: u32,
    /// Platform signal name when the child was terminated by a signal.
    /// `None` means the child returned [`Self::exit_code`] on its own.
    pub signal: Option<String>,
    /// When the child was reaped. Recorded at observation time because the
    /// status only reaches durable storage after event-loop and persistence
    /// latency, which has already been mistaken for a much later death.
    pub observed_at: SystemTime,
    /// OS process id of the direct child, when it was still known at spawn.
    pub child_pid: Option<u32>,
}

impl PaneExit {
    /// Whether the child ended on its own with a success status.
    pub fn is_clean(&self) -> bool {
        self.signal.is_none() && self.exit_code == 0
    }
}

fn unix_millis(at: SystemTime) -> u64 {
    at.duration_since(SystemTime::UNIX_EPOCH)
        .map(|since| u64::try_from(since.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut truncated: String = text.chars().take(max_chars).collect();
    truncated.push('…');
    truncated
}

/// A terminal pane integrating PTY and vt100 parser.
///
/// `pty` is wrapped in an `Arc` so that callers who only need to write input
/// or query process state can hold a lock-free clone without contending with
/// the reader thread's exclusive `Mutex<Pane>` guard. The gwt GUI binary uses
/// this to bypass the tao event loop for `terminal_input` hot path (see the
/// fast-path write in `client_session`).
pub struct Pane {
    id: String,
    pty: Arc<PtyHandle>,
    parser: vt100::Parser<TerminalCallbacks>,
    status: PaneStatus,
    /// Direct child pid captured at spawn. Kept separately because the pid is
    /// no longer reliably readable from the handle once the child is reaped,
    /// and it is what correlates a PTY exit with OS-level evidence.
    child_pid: Option<u32>,
    /// Exit receipt captured on the `Running` → exited transition, which
    /// happens exactly once per pane (Issue #3341).
    last_exit: Option<PaneExit>,
    /// Stream position of the last PTY chunk folded into `parser`
    /// (Issue #4095), drawn from the process-wide [`NEXT_OUTPUT_SEQ`]. A
    /// snapshot taken at position `n` already contains every chunk of this
    /// pane with a position `<= n`; the client queue uses the pair to skip
    /// streamed chunks that a later-queued snapshot already reproduces
    /// instead of re-applying their relative cursor moves on top of it.
    output_seq: u64,
    /// Trailing bytes of the parsed stream that start an escape sequence or
    /// UTF-8 scalar the parser has not finished. Appended verbatim to snapshots
    /// so a client that resets to the snapshot continues parsing with the
    /// next chunk exactly like the pane's own parser does (Issue #4095).
    incomplete_output_tail: Vec<u8>,
    /// Claude Code's active screen ends in a numbered choice.
    choice_open: bool,
    /// Whether a numbered menu of any tool takes the keys.
    menu_open: bool,
    /// What the tool itself showed last in its input line, not dim, and when that
    /// was read.
    own_hint: String,
    hint_read: Option<std::time::Instant>,
    /// A person pressed a key that can bring words back, before the last output.
    may_have_recalled: bool,
    /// The input line can hold words of a person since the last output.
    had_draft: bool,
    // Keep possible owner queries off the public stream until complete.
    query_prefix: Vec<u8>,
    /// Parsed output that was not reported yet, oldest first. Each part ends at
    /// the stream position beside it.
    held_output: Vec<(u64, Vec<u8>)>,
    /// Someone learned the current position. A snapshot at that position holds
    /// everything up to it, so the next output must not join the same part.
    position_read: AtomicBool,
    /// Reconnects frequently request the same idle screen. Serialize it once
    /// until output or a successful resize changes the parser state.
    snapshot_cache: OnceLock<Vec<u8>>,
    /// The first layout completes even when the child was spawned at that size.
    has_completed_resize: bool,
}

/// A pane whose trusted gate helper is running but whose target is still
/// blocked. It cannot expose PTY I/O or a Running status before release.
pub struct PendingPane {
    id: String,
    rows: u16,
    cols: u16,
    pty: PendingPty,
}

impl PendingPane {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn process_id(&self) -> Option<u32> {
        self.pty.process_id()
    }

    pub fn release(self) -> Result<Pane, TerminalError> {
        let pty = self.pty.release()?;
        Ok(Pane::over_pty(self.id, pty, self.rows, self.cols))
    }

    pub fn abort(self) -> Result<(), TerminalError> {
        self.pty.abort()
    }

    /// Apply a resource policy to the gated tree before [`Self::release`].
    pub fn apply_policy(&self, policy: crate::pty::ProcessPolicy) -> Result<(), TerminalError> {
        self.pty.apply_policy(policy)
    }
}

fn resize_parser_preserving_state<CB: vt100::Callbacks>(
    parser: &mut vt100::Parser<CB>,
    rows: u16,
    cols: u16,
) {
    parser.screen_mut().set_size(rows, cols);
}

/// Longest suffix of `bytes` that starts output the terminal
/// parser cannot have finished yet (Issue #4095): a bare `ESC`, a CSI without
/// its final byte, an OSC / DCS / SOS / PM / APC string with no detected terminator,
/// or an `ESC` + intermediate without its final byte. Otherwise retain only
/// a valid incomplete UTF-8 scalar, which can occupy at most three bytes.
fn incomplete_output_suffix(bytes: &[u8]) -> &[u8] {
    if let Some(esc) = bytes.iter().rposition(|byte| *byte == 0x1b) {
        let Some((&kind, body)) = bytes[esc + 1..].split_first() else {
            return &bytes[esc..];
        };
        let complete = match kind {
            b'[' => body.iter().any(|byte| !(0x20..=0x3f).contains(byte)),
            b']' => body.iter().any(|byte| matches!(byte, 0x07 | 0x18 | 0x1a)),
            b'_' => body.iter().any(|byte| matches!(byte, 0x18 | 0x1a)),
            b'P' | b'X' | b'^' => body.contains(&0x07),
            0x20..=0x2f => body.iter().any(|byte| !(0x20..=0x2f).contains(byte)),
            _ => true,
        };
        if !complete {
            return &bytes[esc..];
        }
    }
    for start in bytes.len().saturating_sub(3)..bytes.len() {
        let suffix = &bytes[start..];
        if let Err(error) = std::str::from_utf8(suffix) {
            if error.valid_up_to() == 0 && error.error_len().is_none() {
                return suffix;
            }
        }
    }
    &[]
}

impl Pane {
    /// Create a new pane by spawning a PTY process.
    pub fn new(
        id: String,
        command: String,
        args: Vec<String>,
        cols: u16,
        rows: u16,
        env: HashMap<String, String>,
        cwd: Option<PathBuf>,
    ) -> Result<Self, TerminalError> {
        Self::new_with_spawn_config(
            id,
            SpawnConfig {
                command,
                args,
                cols,
                rows,
                env,
                remove_env: Vec::new(),
                cwd,
            },
        )
    }

    /// Create a new pane from a fully resolved PTY spawn configuration.
    pub fn new_with_spawn_config(
        id: String,
        config: impl Into<PtySpawn>,
    ) -> Result<Self, TerminalError> {
        Self::new_with_spawn_config_and_attempt_observer(id, config, || {})
    }

    /// Observe the OS child-spawn attempt while constructing this pane.
    pub fn new_with_spawn_config_and_attempt_observer(
        id: String,
        spawn: impl Into<PtySpawn>,
        on_attempt: impl FnOnce(),
    ) -> Result<Self, TerminalError> {
        let spawn = spawn.into();
        let (rows, cols) = (spawn.config.rows, spawn.config.cols);
        let pty = PtyHandle::spawn_with_attempt_observer(spawn, on_attempt)?;
        Ok(Self::over_pty(id, pty, rows, cols))
    }

    /// Show a seat that a seat host kept running. Its reader starts with the
    /// current screen, so the pane needs no history of its own.
    #[cfg(unix)]
    pub fn over_seat_host(
        id: String,
        connection: crate::seat_host::SeatHostConnection,
    ) -> Result<Self, TerminalError> {
        let size = connection.size();
        let pty = PtyHandle::adopt_seat(connection)?;
        Ok(Self::over_pty(id, pty, size.rows, size.cols))
    }

    fn over_pty(id: String, pty: PtyHandle, rows: u16, cols: u16) -> Self {
        let child_pid = pty.process_id();
        let parser = vt100::Parser::new_with_callbacks(
            rows,
            cols,
            SNAPSHOT_SCROLLBACK_REPLAY_LIMIT,
            TerminalCallbacks::default(),
        );

        Self {
            id,
            pty: Arc::new(pty),
            parser,
            status: PaneStatus::Running,
            child_pid,
            last_exit: None,
            output_seq: 0,
            incomplete_output_tail: Vec::new(),
            choice_open: false,
            menu_open: false,
            own_hint: String::new(),
            hint_read: None,
            may_have_recalled: false,
            had_draft: false,
            query_prefix: Vec::new(),
            held_output: Vec::new(),
            position_read: AtomicBool::new(false),
            snapshot_cache: OnceLock::new(),
            has_completed_resize: false,
        }
    }

    /// Create a pane whose target remains blocked behind a one-shot gate until
    /// [`PendingPane::release`] succeeds.
    pub fn new_pending_with_spawn_config(
        id: String,
        spawn: impl Into<PtySpawn>,
        gate_program: PathBuf,
        gate_args_prefix: Vec<String>,
        nonce: impl Into<String>,
    ) -> Result<PendingPane, TerminalError> {
        Self::new_pending_with_spawn_config_and_attempt_observer(
            id,
            spawn,
            gate_program,
            gate_args_prefix,
            nonce,
            || {},
        )
    }

    /// Observe the pending gate's actual OS child-spawn attempt.
    pub fn new_pending_with_spawn_config_and_attempt_observer(
        id: String,
        spawn: impl Into<PtySpawn>,
        gate_program: PathBuf,
        gate_args_prefix: Vec<String>,
        nonce: impl Into<String>,
        on_attempt: impl FnOnce(),
    ) -> Result<PendingPane, TerminalError> {
        let spawn = spawn.into();
        let (rows, cols) = (spawn.config.rows, spawn.config.cols);
        let pty = PtyHandle::spawn_pending_with_attempt_observer(
            spawn,
            gate_program,
            gate_args_prefix,
            nonce,
            on_attempt,
        )?;
        Ok(PendingPane {
            id,
            rows,
            cols,
            pty,
        })
    }

    /// Get the pane ID.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Get a reference to the PTY handle.
    pub fn pty(&self) -> &PtyHandle {
        &self.pty
    }

    /// Get a shared handle to the underlying PTY.
    ///
    /// Callers on threads that do not own the surrounding `Mutex<Pane>` guard
    /// can clone this `Arc` and invoke `write_input` / `resize` / `process_id`
    /// without contending with the reader thread.
    pub fn shared_pty(&self) -> Arc<PtyHandle> {
        Arc::clone(&self.pty)
    }

    /// Feed raw bytes from PTY output through the vt100 parser.
    ///
    /// The vt100 parser is the single source of truth for terminal screen
    /// state, history included: its bounded scrollback is what
    /// [`Self::snapshot_bytes`] replays. Nothing else retains output
    /// (Issue #4234: a raw line store that no reader consumed used to grow
    /// without bound on output that never reached a `\n`).
    pub fn process_bytes(&mut self, data: &[u8]) {
        self.snapshot_cache.take();
        self.note_recall();
        self.parser.process(data);
        self.parser.callbacks_mut().reply.take();
        self.record_parsed_output(data);
    }

    /// Parse physical output and consume only queries confirmed by the parser.
    /// Their public CAN placeholder also cancels an earlier incomplete escape,
    /// preserving parser state without replaying a query to another responder.
    /// The caller writes the typed replies after releasing the pane mutex.
    pub fn process_owner_output(&mut self, data: &[u8]) -> PaneOutput {
        self.snapshot_cache.take();
        self.note_recall();
        let mut output = PaneOutput {
            data: Vec::with_capacity(data.len() + self.query_prefix.len()),
            replies: Vec::new(),
        };
        let mut prefix = std::mem::take(&mut self.query_prefix);
        let mut has_cursor_report = false;
        let mut offset = 0;
        while offset < data.len() {
            if prefix.is_empty() {
                // Up to the next escape sequence that may be a query. An agent
                // redraws in hundreds of small sequences, none of them one.
                let rest = &data[offset..];
                let plain = (0..rest.len())
                    .find(|&index| rest[index] == 0x1b && may_start_owner_query(&rest[index..]))
                    .unwrap_or(rest.len());
                if plain != 0 {
                    let bytes = &data[offset..offset + plain];
                    self.parser.process(bytes);
                    self.parser.callbacks_mut().reply.take();
                    if !has_cursor_report {
                        self.pty.discard_startup_cursor_preanswer();
                    }
                    output.data.extend_from_slice(bytes);
                    offset += plain;
                    continue;
                }
            }
            let byte = data[offset];
            offset += 1;
            self.parser.process(std::slice::from_ref(&byte));
            if prefix.is_empty() {
                // This ESC may have ended an OSC in the plain bytes before it,
                // whose reply is not for the query that starts here.
                self.parser.callbacks_mut().reply.take();
            }
            prefix.push(byte);
            if OWNER_QUERIES.contains(&prefix.as_slice()) {
                // vt100 dispatches an OSC at ESC, before the backslash of
                // ST arrives. Keep the reply pending until the full match.
                if let Some(reply) = self.parser.callbacks_mut().reply.take() {
                    has_cursor_report |= matches!(reply, TerminalReply::CursorPosition(_));
                    output.replies.push(reply);
                    output.data.push(0x18);
                } else {
                    output.data.extend_from_slice(&prefix);
                }
                prefix.clear();
            } else if !is_owner_query_prefix(&prefix) {
                self.parser.callbacks_mut().reply.take();
                // An ESC that looked like part of ST can start the next
                // query instead. Preserve that suffix if it still matches.
                let public_len = prefix[1..]
                    .iter()
                    .rposition(|byte| *byte == 0x1b)
                    .map(|index| index + 1)
                    .filter(|&start| is_owner_query_prefix(&prefix[start..]))
                    .unwrap_or(prefix.len());
                output.data.extend_from_slice(&prefix[..public_len]);
                prefix.drain(..public_len);
            }
            // The native query precedes public child output. Once output
            // progressed, even a later query back at 1;1 needs its own reply.
            // Output after a query in this same read must not discard that
            // query's preanswer before the caller writes its captured reports.
            if !output.data.is_empty() && !has_cursor_report {
                self.pty.discard_startup_cursor_preanswer();
            }
        }
        self.query_prefix = prefix;
        self.record_parsed_output(data);
        output
    }

    /// The screen before the next output is the one that a key was pressed on.
    fn note_recall(&mut self) {
        let recalled = std::mem::replace(&mut self.may_have_recalled, self.pty.may_have_recalled());
        let had_draft = std::mem::replace(&mut self.had_draft, self.pty.may_hold_a_draft());
        // The words of a person are no hint of the tool, also right after a key
        // that is to clear them.
        let drafts = self.had_draft && !self.pty.may_have_cleared();
        if !had_draft && (drafts || self.may_have_recalled && !recalled) {
            self.read_hint();
        }
    }

    /// Some tools draw their hint like any words. It stands there before a key
    /// brings anything back.
    fn read_hint(&mut self) {
        self.hint_read = Some(std::time::Instant::now());
        if self.menu_open || self.pty.points_at_a_choice() || self.pty.awaits_typed_text() {
            return;
        }
        if let Some(words) = crate::submit::words_in_input_line(self.parser.screen()) {
            self.pty.note_input_line_seen();
            self.own_hint = words;
        }
    }

    fn record_parsed_output(&mut self, data: &[u8]) {
        // Issue #4909: publish the child's bracketed-paste mode on the shared
        // PTY handle, where prompt injection reads it without the pane lock.
        self.pty
            .set_bracketed_paste(self.parser.screen().bracketed_paste());
        // Codex renders this header on the first visible row, including when
        // --no-alt-screen is used. Read parsed cells so split/ANSI output and
        // old scrollback cannot masquerade as the active input surface.
        let screen = self.parser.screen();
        let cols = screen.size().1;
        const TRANSCRIPT_HEADER: &str = "/ T R A N S C R I P T";
        // The minimum agent pane width is 20: Codex clips the final letter
        // there. Trim padding because vt100 rows omit trailing blank cells.
        let header = TRANSCRIPT_HEADER[..usize::from(cols).min(TRANSCRIPT_HEADER.len())].trim_end();
        self.pty.set_transcript_overlay(
            cols >= 20
                && screen.rows(0, cols).next().is_some_and(|row| {
                    row.strip_prefix(header)
                        .is_some_and(|tail| tail.chars().all(|c| c == ' ' || c == '/'))
                }),
        );
        // An open choice shows a numbered row. Ask the screen after every read:
        // a read can end anywhere, also between the mark and its number, so the
        // bytes of one read do not tell. The rest of the screen may arrive
        // later, so keep reading while one is open.
        if self.choice_open || self.parser.screen().has_numbered_row('❯') {
            let screen = self.parser.screen().contents();
            let open = selected_row_is_choice(screen.lines());
            if open != self.choice_open {
                self.pty.set_choice_open(open);
            }
            self.choice_open = open;
            self.pty
                .set_usage_credits_choice(self.choice_open && usage_credits_choice(&screen));
        }
        let numbered = |pointer| self.parser.screen().has_numbered_row(pointer);
        if self.menu_open
            || crate::submit::POINTERS
                .into_iter()
                .chain(['●'])
                .any(numbered)
        {
            self.menu_open = crate::submit::numbered_menu(&self.parser.screen().contents());
            self.pty.set_menu_open(self.menu_open);
        }
        // A menu without numbers, for a text that is typed into it unseen. What
        // Codex shows behind its pointer can be a hint in its input line.
        let screen = self.parser.screen();
        let pointed = screen
            .lowest_marked_row(&['❯', '▸', '▶'])
            .is_some_and(|at| {
                let below: Vec<String> = (at..screen.size().0)
                    .filter_map(|row| screen.row_contents(row))
                    .collect();
                crate::submit::points_at_a_choice(&below)
            });
        self.pty.set_points_at_a_choice(pointed);
        let may_have_deleted = self.pty.may_have_deleted();
        let is_read = self.may_have_recalled || may_have_deleted || self.pty.may_hold_a_draft();
        let words = is_read
            .then(|| crate::submit::words_in_input_line(self.parser.screen()))
            .flatten();
        if words.is_some() {
            self.pty.note_input_line_seen();
        }
        let is_empty = words.as_ref().is_some_and(String::is_empty);
        // Nothing stands there while no key could have put it there.
        let is_untouched = !is_read && !self.pty.awaits_typed_text();
        let is_blank = words
            .as_ref()
            .is_some_and(|words| words.is_empty() || *words == self.own_hint);
        self.pty
            .set_input_line_shown_empty(is_untouched || is_blank);
        let typed_here = words
            .clone()
            .filter(|_| self.pty.may_hold_a_draft() && !is_blank)
            .map(|words| crate::submit::without_pictures(&words));
        let may_have_cleared = self.pty.may_have_cleared();
        // Stopped, a tool can put back what gwt typed. gwt takes that away itself.
        let is_of_gwt = may_have_cleared
            && words
                .as_ref()
                .is_some_and(|words| self.pty.typed_all_of(words));
        self.pty.set_holds_text_of_gwt(is_of_gwt);
        if may_have_deleted {
            // A key that clears the line is believed where the screen shows no
            // line, or only the hint of the tool.
            let is_cleared =
                may_have_cleared && words.as_ref().is_none_or(|words| *words == self.own_hint);
            self.pty
                .set_input_line_is_empty(is_empty || is_cleared || is_of_gwt);
        }
        let recalled = if self.may_have_recalled {
            if is_empty && !may_have_cleared {
                self.own_hint.clear();
            }
            words.is_some_and(|words| !words.is_empty() && words != self.own_hint)
        } else {
            // Every output of every agent comes here, and a hint stays.
            const OFTEN_ENOUGH: std::time::Duration = std::time::Duration::from_millis(200);
            // What comes back after a key that clears the line is no hint, also
            // when the screen showed the line empty in between.
            if !self.had_draft
                && !may_have_cleared
                && self.hint_read.is_none_or(|at| at.elapsed() >= OFTEN_ENOUGH)
            {
                self.read_hint();
            }
            is_of_gwt
        };
        self.pty.set_recalled_words(recalled);
        let unsent = crate::submit::words_before_cursor(self.parser.screen());
        // A person can go back to the start of what they typed.
        let unsent = unsent.filter(|words| !words.is_empty()).or(typed_here);
        self.pty.set_words_before_cursor(unsent.unwrap_or_default());
        // Only while gwt has text on its way, or a person brought words back, as
        // the whole screen is read.
        if recalled || self.pty.awaits_typed_text() {
            self.pty.look_for_typed_text(self.parser.screen());
        }
        self.output_seq = NEXT_OUTPUT_SEQ.fetch_add(1, Ordering::Relaxed) + 1;
        self.incomplete_output_tail = if self.incomplete_output_tail.is_empty() {
            incomplete_output_suffix(data).to_vec()
        } else {
            let mut carried = std::mem::take(&mut self.incomplete_output_tail);
            carried.extend_from_slice(data);
            incomplete_output_suffix(&carried).to_vec()
        };
        if self.incomplete_output_tail.len() > MAX_INCOMPLETE_OUTPUT_TAIL {
            let marker = if self.incomplete_output_tail.starts_with(b"\x1b]") {
                // An invalid selector prevents replayed title/clipboard effects.
                Some(b"\x1b]_".as_slice())
            } else if self.incomplete_output_tail.starts_with(b"\x1b_") {
                Some(b"\x1b_".as_slice())
            } else {
                None
            };
            if let Some(marker) = marker {
                // Future string payload stays invisible until its own terminator.
                let utf8 = incomplete_output_suffix(&self.incomplete_output_tail[2..]).to_vec();
                self.incomplete_output_tail = marker.to_vec();
                self.incomplete_output_tail.extend_from_slice(&utf8);
            } else {
                self.incomplete_output_tail.clear();
            }
        }
        let grok_readiness =
            if self.incomplete_output_tail.is_empty() && self.query_prefix.is_empty() {
                grok_prompt_readiness(self.parser.screen())
            } else {
                GrokPromptReadiness::Unknown
            };
        self.pty.set_grok_prompt_readiness(grok_readiness);
    }

    /// At physical EOF an unfinished candidate cannot become a handled query.
    /// Publish its original bytes once, with a fresh stream position.
    pub fn finish_owner_output(&mut self) -> Vec<u8> {
        if self.query_prefix.is_empty() {
            return Vec::new();
        }
        self.pty.discard_startup_cursor_preanswer();
        self.snapshot_cache.take();
        self.output_seq = NEXT_OUTPUT_SEQ.fetch_add(1, Ordering::Relaxed) + 1;
        self.parser.callbacks_mut().reply.take();
        std::mem::take(&mut self.query_prefix)
    }

    /// Get the current vt100 screen.
    pub fn screen(&self) -> &vt100::Screen {
        self.parser.screen()
    }

    /// Issue #4909: whether the child has bracketed-paste mode on, as the
    /// last processed output left it (`CSI ? 2004 h` sets, `CSI ? 2004 l`
    /// clears). Claude Code and Codex both turn it on at startup; a body
    /// injected while it is on must be wrapped as a paste so the composer
    /// reads `@`, a leading `/`, and newlines as text rather than as keys.
    pub fn bracketed_paste_enabled(&self) -> bool {
        self.parser.screen().bracketed_paste()
    }

    /// Stream position of the parsed screen: the position of the last PTY
    /// chunk folded into it by [`Self::process_bytes`], monotonic across every
    /// pane of the process. Read it under the same lock as the chunk or
    /// snapshot it describes (Issue #4095).
    pub fn output_seq(&self) -> u64 {
        self.position_read.store(true, Ordering::Relaxed);
        self.output_seq
    }

    /// The same position for the log of the reader itself, which hands no
    /// snapshot to anyone.
    pub fn parsed_position(&self) -> u64 {
        self.output_seq
    }

    /// Keep output that [`Self::process_owner_output`] or
    /// [`Self::finish_owner_output`] just returned until
    /// [`Self::take_held_output`]. It joins the part before it, unless that
    /// would exceed `max_bytes` or a reader of [`Self::output_seq`] already
    /// knows where that part ends. Returns the bytes that are held now.
    pub fn hold_output(&mut self, data: Vec<u8>, max_bytes: usize) -> usize {
        let split = std::mem::take(self.position_read.get_mut());
        match self.held_output.last_mut() {
            Some((seq, held)) if !split && held.len() + data.len() <= max_bytes => {
                held.extend_from_slice(&data);
                *seq = self.output_seq;
            }
            _ => self.held_output.push((self.output_seq, data)),
        }
        self.held_output.iter().map(|(_, held)| held.len()).sum()
    }

    /// The held output, oldest first, each part with the stream position it
    /// ends at. The last one ends at the parsed screen.
    pub fn take_held_output(&mut self) -> Vec<(u64, Vec<u8>)> {
        std::mem::take(&mut self.held_output)
    }

    /// Build a replayable terminal snapshot for frontend reconnect.
    ///
    /// The snapshot is serialized from parsed vt100 state rather than raw PTY
    /// fragments, preserving cursor, erase, wrapping, styling, and alternate
    /// screen semantics without replaying external control-sequence side
    /// effects.
    ///
    /// A terminal byte stream has only one saved-cursor slot per active
    /// buffer, so it cannot simultaneously reproduce distinct saved
    /// cursor/attributes and a pending-wrap cursor over a blank cell. In that
    /// compound state, the snapshot preserves the current frame, cursor,
    /// attributes, and next-printable continuation exactly; saved
    /// cursor/attributes are best effort. Representable saved states remain
    /// exact.
    pub fn snapshot_bytes(&self) -> Vec<u8> {
        self.snapshot_cache
            .get_or_init(|| {
                let mut snapshot = self
                    .parser
                    .screen()
                    .snapshot_formatted(SNAPSHOT_SCROLLBACK_REPLAY_LIMIT);
                // A withheld query belongs to the owner. For a split OSC
                // terminator, the parsed tail is just its trailing ESC.
                if !self.query_prefix.ends_with(&self.incomplete_output_tail) {
                    snapshot.extend_from_slice(&self.incomplete_output_tail);
                }
                snapshot
            })
            .clone()
    }

    /// The snapshot of a program that has ended. What it asked the terminal to
    /// send (the pointer, focus, paste marks, its own key codes) has nobody to
    /// go to any more, so those are off.
    pub fn final_snapshot_bytes(&self) -> Vec<u8> {
        let mut snapshot = self.snapshot_bytes();
        // CAN first: an escape that was never finished must not swallow these.
        snapshot.extend_from_slice(
            b"\x18\x1b[?9l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1004l\x1b[?1005l\x1b[?1006l\x1b[?2004l\x1b[?1l\x1b>",
        );
        snapshot
    }

    /// Get the current pane status.
    pub fn status(&self) -> &PaneStatus {
        &self.status
    }

    /// Check and update the pane's process status.
    ///
    /// The receipt guard makes the exited transition happen exactly once per
    /// pane no matter how many watchers observe it, which is why the
    /// exit receipt is captured and logged here rather than at a call site
    /// (Issue #3341): every teardown path above this layer drops the pane, and
    /// a clean `exit 0` leaves no other durable evidence at all.
    pub fn check_status(&mut self) -> Result<&PaneStatus, TerminalError> {
        if self.last_exit.is_none() {
            if let Some(exit_status) = self.pty.try_wait()? {
                // A display-only error does not prove exit, and must not
                // suppress its eventual receipt or descriptor cleanup.
                if self.status == PaneStatus::Running {
                    self.status = PaneStatus::Completed(i32::from(!exit_status.success()));
                }
                let exit = PaneExit {
                    exit_code: exit_status.exit_code(),
                    signal: exit_status.signal().map(str::to_string),
                    observed_at: SystemTime::now(),
                    child_pid: self.child_pid,
                };
                self.log_child_exit(&exit);
                self.last_exit = Some(exit);
                // Issue #4142: the exited-transition is the last moment the
                // master and writer descriptors mean anything. A pane kept on
                // screen for recovery diagnostics renders from `parser`, not
                // from the PTY, so holding them only spends
                // the process-wide `RLIMIT_NOFILE` budget every other pane
                // needs. The output thread's reader clone is separate and
                // still drains to EOF.
                self.pty.release_descriptors();
            }
        }
        Ok(&self.status)
    }

    /// The exit receipt captured when this pane's child was reaped.
    ///
    /// `None` while the child is alive, and also for a pane that only reached
    /// [`Self::mark_error`] — a display-only error never waited on the child,
    /// so it has no exit evidence to report.
    pub fn last_exit(&self) -> Option<&PaneExit> {
        self.last_exit.as_ref()
    }

    /// Join the last `max_lines` non-empty screen rows with spaces.
    pub fn screen_tail(&self, max_lines: usize) -> Option<String> {
        if max_lines == 0 {
            return None;
        }
        screen_tail_text(&self.parser.screen().contents(), max_lines, " ")
    }

    /// Record the child exit in the Process facet log stream, mirroring the
    /// `gwt.process.summary` end event that every logged `git` spawn emits.
    /// See [`PaneExit`] for how these fields combine into an upstream report.
    fn log_child_exit(&self, exit: &PaneExit) {
        let tail = self
            .screen_tail(EXIT_LOG_TAIL_LINES)
            .map(|tail| truncate_chars(&tail, EXIT_LOG_TAIL_MAX_CHARS))
            .unwrap_or_default();
        tracing::info!(
            target: EXIT_SUMMARY_TARGET,
            kind = "agent",
            label = %format!("pty {}", self.id),
            phase = "end",
            window_id = %self.id,
            child_pid = exit.child_pid.unwrap_or_default(),
            exit_code = exit.exit_code,
            signal = exit.signal.as_deref().unwrap_or("none"),
            exited_at_unix_ms = unix_millis(exit.observed_at),
            success = exit.is_clean(),
            screen_tail = %tail,
            "pty child exit",
        );
    }

    /// Probe the child directly, independent of the display-facing pane
    /// status. `PaneStatus::Error` can be set without waiting on the child and
    /// therefore is not process-exit evidence.
    pub fn process_has_exited(&self) -> Result<bool, TerminalError> {
        self.pty.try_wait().map(|status| status.is_some())
    }

    /// Mark this pane as errored.
    pub fn mark_error(&mut self, message: impl Into<String>) {
        self.status = PaneStatus::Error(message.into());
    }

    /// Write input to the PTY.
    pub fn write_input(&self, data: &[u8]) -> Result<(), TerminalError> {
        self.pty.write_input(data)
    }

    /// Issue #3702: the TUI composer still holds unsent keystrokes.
    pub fn has_unsent_user_input(&self) -> bool {
        self.pty.has_unsent_user_input()
    }

    /// Resize the pane (PTY + vt100 parser).
    ///
    /// The first layout and geometry changes emit an `info` event at
    /// `gwt::resize::pane` with dimensions and wall time so SPEC-2014 Phase C can tell
    /// PTY ConPTY stalls (logged at `gwt::resize::pty`) apart from
    /// `resize_parser_preserving_state` regressions inside the parser.
    pub fn resize(&mut self, cols: u16, rows: u16) -> Result<(), TerminalError> {
        let started = std::time::Instant::now();
        let same_layout = self.has_completed_resize && self.screen().size() == (rows, cols);
        if !same_layout {
            self.pty
                .set_grok_prompt_readiness(GrokPromptReadiness::Unknown);
        }
        let native = self.pty.resize_and_check_unchanged(cols, rows);
        if same_layout && matches!(native, Ok(true)) {
            return Ok(());
        }
        // Errors and a released master cannot confirm the last observed grid.
        self.pty
            .set_grok_prompt_readiness(GrokPromptReadiness::Unknown);
        native?;
        self.snapshot_cache.take();
        let pty_elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let parser_started = std::time::Instant::now();
        resize_parser_preserving_state(&mut self.parser, rows, cols);
        self.has_completed_resize = true;
        let parser_elapsed_ms =
            u64::try_from(parser_started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let total_elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        tracing::info!(
            target: "gwt::resize::pane",
            cols = cols,
            rows = rows,
            pty_elapsed_ms = pty_elapsed_ms,
            parser_elapsed_ms = parser_elapsed_ms,
            total_elapsed_ms = total_elapsed_ms,
            "pane resize completed"
        );
        Ok(())
    }

    /// Kill the child process.
    pub fn kill(&self) -> Result<(), TerminalError> {
        self.pty.kill()
    }

    /// Get a reader for the PTY output.
    pub fn reader(&self) -> Result<Box<dyn std::io::Read + Send>, TerminalError> {
        self.pty.reader()
    }
}

/// Join the last `max_lines` non-empty rows of a rendered terminal screen.
pub fn screen_tail_text(contents: &str, max_lines: usize, separator: &str) -> Option<String> {
    let lines: Vec<&str> = contents
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let start = lines.len().saturating_sub(max_lines);
    let tail = lines[start..].join(separator);
    (!tail.is_empty()).then_some(tail)
}

#[cfg(test)]
mod tests {
    use std::io::Read as _;
    use std::time::Duration;

    use super::*;
    #[cfg(unix)]
    use crate::test_util::self_terminate_command;
    use crate::test_util::{
        answer_cursor_position_query, echo_command, exit_code_command, lock_pty_test,
        read_until_contains, sleep_command, stdin_echo_command, success_command, TestCommand,
    };

    /// Collect the fields of every `gwt.process.summary` event emitted while
    /// the returned subscriber is active, so a test can assert on the record
    /// that reaches the log file.
    #[derive(Clone, Default)]
    struct SummaryFieldCapture(std::sync::Arc<std::sync::Mutex<Vec<(String, String)>>>);

    impl tracing::field::Visit for SummaryFieldCapture {
        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
            self.0
                .lock()
                .expect("capture lock")
                .push((field.name().to_string(), format!("{value:?}")));
        }

        fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
            self.0
                .lock()
                .expect("capture lock")
                .push((field.name().to_string(), value.to_string()));
        }
    }

    impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for SummaryFieldCapture {
        fn on_event(
            &self,
            event: &tracing::Event<'_>,
            _ctx: tracing_subscriber::layer::Context<'_, S>,
        ) {
            if event.metadata().target() != EXIT_SUMMARY_TARGET {
                return;
            }
            let mut visitor = self.clone();
            event.record(&mut visitor);
        }
    }

    impl SummaryFieldCapture {
        fn field(&self, name: &str) -> Option<String> {
            self.0
                .lock()
                .expect("capture lock")
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
        }

        fn count(&self, name: &str) -> usize {
            self.0
                .lock()
                .expect("capture lock")
                .iter()
                .filter(|(key, _)| key == name)
                .count()
        }
    }

    /// Drain the PTY output the way the production reader thread does.
    ///
    /// Not optional for an exit test: on macOS a session leader that owns the
    /// slave tty stays in "trying to exit" until its output is consumed, so an
    /// undrained pane never reaches a reapable child and `check_status` polls
    /// `Running` forever.
    fn drain_pty_output(pane: &Pane) {
        let Ok(mut reader) = pane.reader() else {
            return;
        };
        std::thread::spawn(move || {
            let mut buffer = [0u8; 4096];
            while reader.read(&mut buffer).is_ok_and(|read| read > 0) {}
        });
    }

    /// Drive `check_status` until the child is reaped, then return the exit
    /// receipt Issue #3341 requires the pane to keep.
    fn wait_for_exit(pane: &mut Pane) -> PaneExit {
        // ConPTY blocks the child on its startup cursor-position query until
        // the terminal answers it, so the child never exits unanswered.
        answer_cursor_position_query(pane.pty());
        drain_pty_output(pane);
        for _ in 0..100 {
            if pane
                .check_status()
                .is_ok_and(|status| *status != PaneStatus::Running)
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        pane.last_exit()
            .cloned()
            .expect("a reaped child must leave an exit receipt")
    }

    fn test_pane(id: &str, command: TestCommand) -> Pane {
        Pane::new(
            id.to_string(),
            command.command,
            command.args,
            80,
            24,
            HashMap::new(),
            None,
        )
        .expect("Pane creation failed")
    }

    fn test_pane_with_rows(id: &str, rows: u16, command: TestCommand) -> Pane {
        Pane::new(
            id.to_string(),
            command.command,
            command.args,
            80,
            rows,
            HashMap::new(),
            None,
        )
        .expect("Pane creation failed")
    }

    /// Issue #4234 AC-2 / AC-4: a pane retains only its parsed screen. Output
    /// that never reaches a `\n` boundary (alternate-screen redraws, CR-only
    /// progress) used to accumulate byte for byte in a write-only line buffer
    /// for the life of the pane.
    #[test]
    fn output_without_newlines_is_not_retained_by_the_pane() {
        let _pty_guard = lock_pty_test();
        let mut pane = test_pane_with_rows("test-no-newline-retention", 3, sleep_command("60"));
        // Warm the parser: the first chunks grow the vt100 grid and the
        // escape-tail buffer, which are legitimately retained.
        let progress = "\r\x1b[2Kprogress 12345 of 99999 ......".repeat(100);
        pane.process_bytes(progress.as_bytes());

        let before = crate::test_util::thread_live_heap_bytes();
        let fed_bytes = progress.len() * 4096;
        for _ in 0..4096 {
            pane.process_bytes(progress.as_bytes());
        }
        let retained = crate::test_util::thread_live_heap_bytes() - before;

        assert!(
            retained < (fed_bytes / 64) as isize,
            "pane retained {retained} bytes after {fed_bytes} bytes of newline-free output; \
             the parsed screen is the only state a pane may keep"
        );
        let _ = pane.kill();
    }

    /// Issue #4234 AC-3 / AC-4: opening panes, streaming output through them
    /// and dropping them returns the heap to where it started. The first pane
    /// warms process-wide state (PTY runtime, thread-locals) and is excluded
    /// from the baseline.
    #[test]
    fn panes_opened_and_closed_return_the_heap_to_baseline() {
        let _pty_guard = lock_pty_test();
        let line = format!("\x1b[32m{}\x1b[0m\r\n", "x".repeat(200));
        let burst = line.repeat(64);
        let stream_pane = |id: &str| {
            let mut pane = test_pane_with_rows(id, 3, sleep_command("60"));
            for _ in 0..512 {
                pane.process_bytes(burst.as_bytes());
            }
            let _ = pane.kill();
            drop(pane);
        };
        stream_pane("test-heap-baseline-warmup");

        let baseline = crate::test_util::thread_live_heap_bytes();
        for round in 0..3 {
            stream_pane(&format!("test-heap-baseline-{round}"));
        }
        let retained = crate::test_util::thread_live_heap_bytes() - baseline;

        assert!(
            retained.abs() < 256 * 1024,
            "heap drifted by {retained} bytes after opening and closing 3 panes"
        );
    }

    #[test]
    fn test_pane_creation() {
        let _pty_guard = lock_pty_test();
        let pane = test_pane("test-1", echo_command("hello"));

        assert_eq!(pane.id(), "test-1");
        assert_eq!(pane.status(), &PaneStatus::Running);
    }

    /// Issue #4909: the bracketed-paste mode is tracked off the pane's output
    /// and published on the shared PTY handle for the injection path.
    #[test]
    fn bracketed_paste_mode_is_tracked_from_output_and_published_on_the_pty() {
        let _pty_guard = lock_pty_test();
        let mut pane = test_pane("test-bracketed-paste", sleep_command("60"));
        let pty = pane.shared_pty();
        assert!(!pane.bracketed_paste_enabled());
        assert!(!pty.bracketed_paste_enabled());

        pane.process_bytes(b"\x1b[?1h\x1b[?2004h\x1b[?25l$ ");
        assert!(
            pane.bracketed_paste_enabled(),
            "CSI ? 2004 h turns the mode on"
        );
        assert!(pty.bracketed_paste_enabled());

        // A sequence split across two PTY chunks is still one sequence.
        pane.process_bytes(b"\x1b[?20");
        pane.process_bytes(b"04l");
        assert!(!pane.bracketed_paste_enabled(), "CSI ? 2004 l turns it off");
        assert!(!pty.bracketed_paste_enabled());

        pane.process_bytes(b"\x1b[?2004h");
        assert!(pty.bracketed_paste_enabled());
        let _ = pane.kill();
    }

    #[test]
    fn grok_composer_readiness_uses_current_cursor_and_normal_footer() {
        let _pty_guard = lock_pty_test();
        let mut pane = test_pane("grok-composer-input", sleep_command("60"));
        let pty = pane.shared_pty();
        assert!(pty.ensure_grok_prompt_input_ready().is_err());
        // These are the native prefix and root footer, including legacy
        // ConHost's ASCII prefix. A quoted prompt in history is insufficient.
        for prefix in ["❯", ">"] {
            pane.process_bytes(
                format!(
                    "\x1b[2J\x1b[20;1H╭{}╮\x1b[21;1H  {prefix} \x1b[22;1H╰{}╯\x1b[24;1HShift+Tab mode\x1b[21;5H\x1b[?25h",
                    "─".repeat(78), "─".repeat(78),
                )
                .as_bytes(),
            );
            assert!(
                pty.ensure_grok_prompt_input_ready().is_ok(),
                "idle {prefix}"
            );
            pane.process_bytes(
                b"\x1b[24;1HEnter queue  Shift+Enter/Alt+Enter newline  Shift+Tab mode\x1b[21;5H",
            );
            assert!(
                pty.ensure_grok_prompt_input_ready().is_ok(),
                "Working {prefix}"
            );
        }
        // A legal one-line paste can soft-wrap NBSP into a visually blank
        // continuation. Grok keeps the prefix gutter on every text row.
        pane.process_bytes(
            format!(
                "\x1b[2J\x1b[16;1H╭{}╮\x1b[17;1H  ❯ notification\x1b[18;1H    {}\x1b[19;1H    tail\x1b[20;1H╰{}╯\x1b[24;1HEnter send  Shift+Tab mode\x1b[19;9H\x1b[?25h",
                "─".repeat(78), "\u{a0}".repeat(75), "─".repeat(78),
            )
            .as_bytes(),
        );
        assert!(pty.ensure_grok_prompt_input_ready().is_ok(), "NBSP wrap");
        // The native textarea omits its caret when the last row fills exactly.
        // Its complete current root box and explicit submit hint remain visible.
        pane.resize(205, 24).unwrap();
        pane.process_bytes(
            format!(
                "\x1b[2J\x1b[20;1H╭{}╮\x1b[21;1H  ❯ {}\x1b[22;1H╰{}╯\x1b[24;1HEnter send  Shift+Tab mode\x1b[?25l",
                "─".repeat(203), "x".repeat(200), "─".repeat(203),
            )
            .as_bytes(),
        );
        assert!(pty.ensure_grok_prompt_input_ready().is_err(), "hidden body");
        assert!(
            pty.ensure_grok_prompt_submit_ready().is_ok(),
            "owned exact fill"
        );
        pane.process_bytes(
            "\x1b[2J\x1b[H❯ historical prompt\x1b[24;1HEnter send  Shift+Tab mode\x1b[?25l"
                .as_bytes(),
        );
        assert!(
            pty.ensure_grok_prompt_input_ready().is_err(),
            "hidden history"
        );
        assert!(
            pty.ensure_grok_prompt_submit_ready().is_err(),
            "hidden history submit"
        );
        // Feedback retains the root footer and history to its left, but its
        // own visible caret cannot borrow a historical user prompt prefix.
        pane.process_bytes(
            format!(
                "\x1b[2J\x1b[20;1H╭{}╮\x1b[21;1H  ❯ \x1b[22;1H╰{}╯\x1b[11;1H  ❯ previous prompt\x1b[8;33H┌ Feedback ┐\x1b[9;33H│ Write  Drafts\x1b[10;33H├─────────\x1b[11;33H│  Tell us what happened\x1b[15;33H└─────────┘\x1b[24;1HShift+Tab mode\x1b[11;36H\x1b[?25h",
                "─".repeat(203), "─".repeat(203),
            )
            .as_bytes(),
        );
        assert!(
            pty.ensure_grok_prompt_input_ready().is_err(),
            "Feedback caret above the current root box"
        );
        pane.process_bytes(b"\x1b[2J\x1b[H1. Yes, always allow\x1b[24;1H1/2 select  Ctrl+O always-approve\x1b[?25l");
        assert!(pty.ensure_grok_prompt_input_ready().is_err());
        pty.write_input(b"\x1b").expect("ordinary recovery input");
        pane.process_bytes(
            "\x1b[2J\x1b[H❯ pattern\x1b[24;1HEnter save  Esc cancel\x1b[1;10H\x1b[?25h".as_bytes(),
        );
        assert!(
            pty.ensure_grok_prompt_input_ready().is_err(),
            "pattern editor"
        );
        pane.process_bytes("\x1b[2J\x1b[H❯ historical prompt\x1b[24;1HShift+Tab mode\x1b[23;1Hunknown surface\x1b[?25h".as_bytes());
        assert!(
            pty.ensure_grok_prompt_input_ready().is_err(),
            "cursor outside composer"
        );
        let _ = pane.kill();
    }

    /// Issue #5839: prompt transactions must not feed Codex's Transcript/Find
    /// surface, including a transaction reserved before the overlay appeared.
    #[test]
    fn transcript_overlay_refuses_prompt_input_and_allows_raw_key_recovery() {
        let _pty_guard = lock_pty_test();
        let mut pane = test_pane("test-transcript-input", sleep_command("60"));
        let pty = pane.shared_pty();
        pane.process_bytes(b"\x1b[2J\x1b[Hquoted / T R A N S C R I P T\r\nFind: in documentation");
        let reservation = pty.reserve_input_transaction().expect("ordinary output");

        // Codex --no-alt-screen also renders this header; DECSET 1049 is not
        // required. The parser must join a header split across output chunks.
        pane.process_bytes(b"\x1b[2J\x1b[H/ T R A N S C");
        pane.process_bytes(b" R I P T / / / /\x1b[21;1HFind: ");
        let error = reservation
            .write_input(b"notification")
            .expect_err("overlay blocks reserved input");
        assert!(error.to_string().contains("Transcript"), "{error}");
        let authorize_called = std::cell::Cell::new(false);
        assert!(reservation
            .write_input_authorized(b"notification", |_| {
                authorize_called.set(true);
                Ok(())
            })
            .is_err());
        assert!(
            !authorize_called.get(),
            "refusal must precede the physical commit"
        );
        drop(reservation);
        assert!(
            pty.reserve_input_transaction().is_err(),
            "overlay blocks new delivery"
        );

        // Agent panes can shrink to twenty columns, clipping the final T.
        pane.resize(20, 24).expect("narrow pane");
        pane.process_bytes(b"\x1b[2J\x1b[H/ T R A N S C R I P \x1b[21;1HFind: ");
        assert!(
            pty.reserve_input_transaction().is_err(),
            "clipped overlay still blocks delivery"
        );

        // Raw user keys can close the overlay. The next rendered composer
        // clears the guard and allows notification delivery again.
        pty.write_input(b"\x1b").expect("raw Esc remains available");
        pane.process_bytes(b"\x1b[2J\x1b[Hcodex\r\n> ");
        let reservation = pty.reserve_input_transaction().expect("composer recovered");
        reservation
            .write_input(b"notification")
            .expect("normal input");
        drop(reservation);
        let _ = pane.kill();
    }

    /// Issue #9052: an automated prompt ends with Enter, which would accept
    /// the selected choice and could spend usage credits.
    #[test]
    fn a_usage_credits_choice_refuses_automated_input_until_a_person_answers() {
        let _pty_guard = lock_pty_test();
        let mut pane = test_pane("test-credits-choice", sleep_command("60"));
        let pty = pane.shared_pty();
        pane.process_bytes("\x1b[2J\x1b[HNotes on usage credits\r\n❯ 1. typed draft".as_bytes());
        pane.process_bytes("\r\n❯ ".as_bytes());
        let reservation = pty.reserve_input_transaction().expect("the composer");

        // The credits are named only below the choice, in a later chunk.
        pane.process_bytes("\x1b[2J\x1b[HUse this model?\r\n❯ 1. Yes, contin".as_bytes());
        assert!(
            reservation.write_input(b"").is_ok(),
            "nothing names credits"
        );
        pane.process_bytes(b"ue\r\n     on usage\r\n     credits\r\n  2. No");
        let error = reservation
            .write_input(b"continue")
            .expect_err("an open choice blocks reserved input");
        assert!(error.to_string().contains("usage credits"), "{error}");
        drop(reservation);
        assert!(pty.reserve_input_transaction().is_err());
        assert!(pty.write_machine_input(b"1").is_err());

        // The menu of a limit that Claude Code 2.1.358 opens by itself.
        pane.process_bytes("\x1b[2J\x1b[HWhat do you want to do?\r\n❯ 1. Stop and wait for limit to reset\r\n  2. Wait here, then continue automatically at Dec 31 at 6am\r\n  3. Add funds to continue with usage credits".as_bytes());
        assert!(pty.reserve_input_transaction().is_err());
        for keys in [&b"\r"[..], b"3", b"How is it going?\r"] {
            assert!(pty.write_machine_input(keys).is_err());
        }

        pty.write_input(b"\x1b").expect("a person can answer");
        pane.process_bytes("\x1b[2J\x1b[HKept the current model\r\n❯ ".as_bytes());
        assert!(pty.reserve_input_transaction().is_ok());
        let _ = pane.kill();
    }

    /// agent-interruption-lifecycle FR-083: whatever stands first in a menu that
    /// opens between the text and its Enter, or before a second Enter, gwt does
    /// not choose it. A person may.
    #[test]
    fn enter_of_gwt_never_reaches_a_menu() {
        let _pty_guard = lock_pty_test();
        const MENUS: [&str; 3] = [
            "What do you want to do?\r\n\r\n❯ 1. Stop and wait for limit to reset\r\n  2. Add funds to continue with usage credits",
            "What do you want to do?\r\n\r\n❯ 1. Get more\r\n  2. Stop and wait",
            "Out of room\r\n\r\n› 1. Buy more\r\n  2. Wait\r\n\r\nPress enter to continue",
        ];
        let input_line = |text: &str| format!("\x1b[2J\x1b[H────────\r\n❯ {text}\r\n────────");
        for menu in MENUS {
            let opened = format!("\x1b[2J\x1b[H❯ Go on\r\n\r\n{menu}");
            let mut pane = test_pane("test-no-enter-into-a-menu", sleep_command("60"));
            let pty = pane.shared_pty();

            // It opens after the text.
            let reservation = pty.reserve_input_transaction().unwrap();
            reservation.write_input(b"\x1b[200~Go on\x1b[201~").unwrap();
            pane.process_bytes(opened.as_bytes());
            for enter in [&b"\r"[..], b"\n", b"\r\n"] {
                assert!(reservation.write_input(enter).is_err(), "{menu}");
                let authorized =
                    reservation.write_input_authorized(enter, |commit| commit(&mut || {}));
                assert!(authorized.is_err(), "{menu}");
            }
            // Nor does gwt type a text, or a number, into it.
            assert!(reservation.write_input(b"1").is_err(), "{menu}");
            assert!(pty.ensure_not_for_a_menu(b"1").is_err(), "{menu}");
            drop(reservation);

            // It opens after the first Enter.
            pane.process_bytes(input_line("").as_bytes());
            let reservation = pty.reserve_input_transaction().unwrap();
            reservation.write_input(b"\x1b[200~Go on\x1b[201~").unwrap();
            pane.process_bytes(input_line("Go on").as_bytes());
            reservation
                .write_input(b"\r")
                .expect("the text waits there");
            reservation.write_input(b"\r").expect("it still does");
            pane.process_bytes(opened.as_bytes());
            assert!(reservation.write_input(b"\r").is_err(), "{menu}");
            drop(reservation);
            assert!(!pty.awaits_typed_text(), "no more screens are read");
            let _ = pane.kill();
        }
    }

    fn draw(screen: &str) -> String {
        format!("\x1b[2J\x1b[H{}", screen.replace('\n', "\r\n"))
    }

    /// The end of the input line of Claude Code 2.1.358, as it was seen.
    fn input_line(text: &str) -> String {
        format!("                    ◐ medium · /effort\n{0}\n❯ {text}\n{0}\n  ⏵⏵ auto mode on (shift+tab to cycle) · ← for agents", "─".repeat(80))
    }

    /// The end of a busy Codex, as it was seen on 2026-12-31.
    fn lined_codex(text: &str) -> String {
        format!("• Working (2m 18s • esc to interrupt)\n\n{0}\n› {text}\n{0}\n  GPT-6.3 Astra high fast · ~/pm/runtime · Run gwt-pm\n  tab to queue message", "─".repeat(80))
    }

    /// agent-interruption-lifecycle FR-083: a menu that was there before gwt
    /// typed counts too, whatever it looks like. Its screen may never change.
    #[test]
    fn enter_of_gwt_goes_to_no_menu_that_was_there_before() {
        let _pty_guard = lock_pty_test();
        // Claude Code 2.1.358 at its limit, as it was seen.
        let limit = "❯ How is it going?\n  ⎿  You've hit your 5-hour limit · resets 1:18pm (UTC) · out of usage credits\n     /upgrade to increase your usage limit.\n\n▔▔▔▔▔▔▔▔\n  What do you want to do?\n\n  ❯ 1. Stop and wait for limit to reset\n    2. Wait here, then continue automatically at 1:18pm\n    3. Upgrade your plan\n\n  enter to confirm · esc to cancel";
        for menu in [
            limit,
            // The same version on another computer, with something to pay for.
            "  You've hit your monthly spend limit · raise it at clau.de/usage-credits\n  Your weekly limit resets Dec 31 at 6am (Asia/Tokyo)\n\n  What do you want to do?\n\n  ❯ 1. Stop and wait for limit to reset\n    2. Wait here, then continue automatically at Dec 31 at 6am\n    3. Add funds to continue with usage credits",
            "Monthly limit\n\n❯ Remove limit\n  Adjust monthly spend limit: $20",
            "Buy more?\n\n❯ Yes\n  No\n\nEnter to confirm · Esc to cancel",
            "❯ 1. Buy\n  2. Wait",
            "> Go on\n\nOut of quota\n▸ 1. Buy credits\n  2. Wait",
            "Out of quota\n● 1. Buy credits\n  2. Wait",
            "> Go on\n\nOut of quota\n● 1. Buy credits\n  2. Wait",
        ] {
            for redrawn in [false, true] {
                let mut pane = test_pane("test-no-enter-into-an-open-menu", sleep_command("60"));
                let pty = pane.shared_pty();
                pane.process_bytes(draw(menu).as_bytes());
                let Ok(reservation) = pty.reserve_input_transaction() else {
                    continue;
                };
                let typed = reservation.write_input(b"\x1b[200~Go on\x1b[201~");
                if redrawn {
                    pane.process_bytes(draw(menu).as_bytes());
                }
                let entered = reservation.write_input(b"\r");
                assert!(typed.is_err() || entered.is_err(), "{redrawn}: {menu}");
                drop(reservation);
                let _ = pane.kill();
            }
        }
    }

    /// agent-interruption-lifecycle FR-083: what gwt sends in its usual ways
    /// still goes. An agent that gets nothing any more stands still.
    #[test]
    fn enter_of_gwt_goes_to_its_text() {
        let _pty_guard = lock_pty_test();
        let long = "とても長い文です。画面の幅を何度も越えて折り返します。".repeat(2);
        let wrapped = long.replacen(
            "何度も越えて折り返します。とても",
            "何度も越えて\n  折り返します。とても",
            1,
        );
        let asks = "Press Enter to continue does nothing";
        let claude = |text: &str| (input_line(""), input_line(text));
        let codex = |text: &str| {
            let screen = |text: &str| format!("› {text}\n\n  gpt-6 · 82% left");
            (screen("Explain this codebase"), screen(text))
        };
        for (text, (before, after)) in [
            ("👍", claude("👍")),
            ("??", claude("??")),
            ("見てください", claude("[Image #1] 見てください")),
            ("fix the tests", claude("also fix the tests")),
            (asks, claude(asks)),
            ("OK", claude(&format!("{asks}OK"))),
            (&long, claude(&wrapped)),
            (&long, claude("a draft[Pasted text #1 +29 lines]")),
            ("1. 一つ目\n2. 二つ目", claude("1. 一つ目\n  2. 二つ目")),
            (
                "一つ目です。\n\n二つ目です。",
                claude("一つ目です。\n\n  二つ目です。"),
            ),
            (
                "!echo hi",
                (
                    input_line(""),
                    format!(
                        "❯ before\n\n{0}\n! echo hi\n{0}\n  ! for shell mode",
                        "─".repeat(80)
                    ),
                ),
            ),
            ("Go on", codex("Go on")),
            // Another look, with the cursor behind the text.
            (
                "Go on",
                (
                    "▁▁▁▁\n› \n▔▔▔▔\n  gpt-7\x1b[2;3H".into(),
                    "▁▁▁▁\n› Go on\n▔▔▔▔\n  gpt-7\x1b[2;8H".into(),
                ),
            ),
            ("OK", (lined_codex(""), lined_codex("OK"))),
            (
                "緑の箱を、棚に三つ並べて下さい",
                (
                    lined_codex(""),
                    lined_codex("緑の箱を、棚に三つ並べて下さい"),
                ),
            ),
            ("Do it\n- a\n- b", codex("Do it\n  - a\n  - b")),
        ] {
            let mut pane = test_pane("test-enter-goes-to-the-text", sleep_command("60"));
            let pty = pane.shared_pty();
            pane.process_bytes(draw(&before).as_bytes());
            let reservation = pty.reserve_input_transaction().unwrap();
            let typed = format!("\x1b[200~{text}\x1b[201~");
            reservation.write_input(typed.as_bytes()).expect(text);
            pane.process_bytes(draw(&after).as_bytes());
            reservation.write_input(b"\r").expect(text);
            drop(reservation);
            let _ = pane.kill();
        }
    }

    /// agent-interruption-lifecycle FR-083: a text whose Enter was refused does
    /// not go out with the next one, and does not hold it back.
    #[cfg(unix)]
    #[test]
    fn a_refused_text_makes_room_for_the_next() {
        let _pty_guard = lock_pty_test();
        let folder = tempfile::tempdir().unwrap();
        let got = folder.path().join("got");
        let command = TestCommand {
            command: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                format!("stty raw -echo; exec cat > '{}'", got.display()),
            ],
        };
        let mut pane = test_pane("test-room-for-the-next", command);
        let pty = pane.shared_pty();
        let until = |wanted: &str| {
            // test-hygiene: allow-wall-clock-deadline the text comes back from a real child through a PTY
            let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                let read = std::fs::read_to_string(&got).unwrap_or_default();
                if read == wanted {
                    return;
                }
                // test-hygiene: allow-wall-clock-deadline only prevents a hung fixture
                let in_time = std::time::Instant::now() < end;
                assert!(in_time, "{read:?} is not {wanted:?}");
                // test-hygiene: allow-short-duration a polling interval
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        };
        while !got.exists() {
            // test-hygiene: allow-short-duration a polling interval
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let mut wanted = String::new();
        let menu = draw("Monthly limit\n\n❯ Remove limit\n  Adjust");
        // The menu opens over the first text, and closes again.
        let reservation = pty.reserve_input_transaction().unwrap();
        reservation.write_input("前の文".as_bytes()).unwrap();
        pane.process_bytes(menu.as_bytes());
        assert!(reservation.write_input(b"\r").is_err());
        drop(reservation);
        pane.process_bytes(draw(&input_line("前の文")).as_bytes());
        wanted += "前の文";
        until(&wanted);

        // The same one is there already, whichever tool shows it.
        pane.process_bytes(draw(&lined_codex("前の文")).as_bytes());
        let reservation = pty.reserve_input_transaction().unwrap();
        reservation.write_input("前の文".as_bytes()).unwrap();
        drop(reservation);
        let reservation = pty.reserve_input_transaction().unwrap();
        reservation.write_input("前の文".as_bytes()).unwrap();
        pane.process_bytes(menu.as_bytes());
        assert!(reservation.write_input(b"\r").is_err());
        drop(reservation);
        pane.process_bytes(draw(&input_line("前の文")).as_bytes());
        // Another one takes its place.
        let reservation = pty.reserve_input_transaction().unwrap();
        std::thread::scope(|scope| {
            let typing = scope.spawn(|| reservation.write_input("次".as_bytes()));
            wanted += "\x7f\x7f\x7f";
            until(&wanted);
            pane.process_bytes(draw(&input_line("")).as_bytes());
            typing.join().unwrap().unwrap();
        });
        wanted += "次";
        until(&wanted);
        pane.process_bytes(menu.as_bytes());
        assert!(reservation.write_input(b"\r").is_err());
        drop(reservation);

        // A person typed beside it. Nothing goes away, and nothing goes out,
        // also while the screen does not show it yet.
        for (keys, line) in [
            ("!!", "次!!"),
            ("!!", "次"),
            ("\u{16}", "次[Image #1]"),
            ("\x1b[200~a\nb\n\x1b[201~", "[Pasted text #1 +2 lines]"),
            ("\x1b[A", "earlier words"),
            ("\x1bOA", "earlier words"),
        ] {
            pane.process_bytes(draw(&input_line("次")).as_bytes());
            pty.write_input(keys.as_bytes()).unwrap();
            wanted += keys;
            pane.process_bytes(draw(&input_line(line)).as_bytes());
            for next in ["last", "次"] {
                let reservation = pty.reserve_input_transaction().unwrap();
                let refused = reservation.write_input(next.as_bytes()).unwrap_err();
                assert!(
                    refused.to_string().contains(crate::submit::WORDS_WAIT),
                    "{line}"
                );
            }
            // The person takes them away, and gwt goes on.
            pty.write_input(b"\x15").unwrap();
            wanted += "\x15";
            pane.process_bytes(draw(&input_line("")).as_bytes());
            let reservation = pty.reserve_input_transaction().unwrap();
            reservation.write_input("次".as_bytes()).unwrap();
            wanted += "次";
            until(&wanted);
            pane.process_bytes(menu.as_bytes());
            assert!(reservation.write_input(b"\r").is_err());
        }

        // FR-089: of a long wake the input line shows only a part. It goes out
        // first, by itself, and what comes after it goes next.
        pane.process_bytes(draw(&input_line("")).as_bytes());
        let wake = format!("[gwt] Look at {}. [gwt-delivery:1:2]", "it ".repeat(60));
        let part = draw(&input_line(&wake[wake.len() - 78..]));
        let reservation = pty.reserve_input_transaction().unwrap();
        reservation.write_input(wake.as_bytes()).unwrap();
        pane.process_bytes(menu.as_bytes());
        assert!(reservation.write_input(b"\r").is_err());
        wanted += &wake;
        until(&wanted);
        pane.process_bytes(part.as_bytes());
        std::thread::scope(|scope| {
            let typing = scope.spawn(|| reservation.write_input("last".as_bytes()));
            wanted += "\r";
            until(&wanted);
            pane.process_bytes(draw(&input_line("")).as_bytes());
            typing.join().unwrap().unwrap();
        });
        wanted += "last";
        until(&wanted);

        // Behind the turn of a wake no other wake is typed: its Enter would wait
        // for the end of that turn, and it would be the next one left there.
        reservation.write_input(b"\r").unwrap();
        pane.process_bytes(draw(&input_line("")).as_bytes());
        reservation.write_input(wake.as_bytes()).unwrap();
        pane.process_bytes(menu.as_bytes());
        assert!(reservation.write_input(b"\r").is_err());
        wanted += &format!("\r{wake}");
        until(&wanted);
        pane.process_bytes(part.as_bytes());
        std::thread::scope(|scope| {
            let next = wake.replace("1:2", "3:4");
            let reservation = &reservation;
            let typing = scope.spawn(move || reservation.write_input(next.as_bytes()));
            wanted += "\r";
            until(&wanted);
            pane.process_bytes(draw(&input_line("")).as_bytes());
            let refused = typing.join().unwrap().unwrap_err();
            assert!(refused
                .to_string()
                .contains(crate::submit::A_WAKE_WENT_FIRST));
        });
        // A person typed two lines behind one, and Ctrl+U took away the last.
        reservation.write_input(wake.as_bytes()).unwrap();
        pane.process_bytes(menu.as_bytes());
        assert!(reservation.write_input(b"\r").is_err());
        drop(reservation);
        pty.write_input(b"mine\x1b\rmore\x15").unwrap();
        wanted += &format!("{wake}mine\x1b\rmore\x15");
        until(&wanted);
        let mine = format!("{}mine", &wake[wake.len() - 74..]);
        pane.process_bytes(draw(&input_line(&mine)).as_bytes());
        let reservation = pty.reserve_input_transaction().unwrap();
        let refused = reservation.write_input(b"next").unwrap_err();
        assert!(refused.to_string().contains(crate::submit::WORDS_WAIT));
        until(&wanted);
        drop(reservation);
        let _ = pane.kill();
    }

    /// agent-interruption-lifecycle FR-093: words that this gwt did not type stay
    /// in the input line. They do not go out with its text, and hold it back only
    /// as long as they stand there.
    #[test]
    fn words_of_somebody_else_are_neither_sent_nor_taken_away() {
        let _pty_guard = lock_pty_test();
        // The cursor stands behind the words, before the hint of the tool.
        let at = |screen: String, up: u16, words: &str| {
            let col = 3 + vt100_width(words);
            format!("{}\x1b[{up}A\x1b[{col}G", draw(&screen))
        };
        let shaded = |words: &str| {
            let hint = if words.is_empty() {
                "Ask Codex to do anything"
            } else {
                ""
            };
            at(format!("• All is well.\n\n› {words}{hint}\n\n  GPT-6.3 Astra default · ~/pm · Go on\n  ← for agents · ? for shortcuts"), 3, words)
        };
        let lined = |words: &str| at(lined_codex(words), 3, words);
        // Claude Code hides the cursor of the terminal and draws its own.
        let claude = |words: &str| {
            let line = input_line(&format!("{words}\x1b[7m \x1b[m"));
            format!("{}\x1b[?25l", at(line, 2, words))
        };
        let looks: [&dyn Fn(&str) -> String; 3] = [&shaded, &lined, &claude];
        for (nth, line) in looks.into_iter().enumerate() {
            let mut pane = test_pane("test-words-of-another", sleep_command("60"));
            let pty = pane.shared_pty();
            let send = |text: &str| {
                let reservation = pty.reserve_input_transaction().unwrap();
                let sent = reservation.write_input(text.as_bytes());
                sent.map_err(|refused| refused.to_string())
            };
            // They were there before this gwt opened.
            pane.process_bytes(line("もう塗った？").as_bytes());
            for next in [
                "緑の箱は、今どこにありますか？教えてください",
                "OK",
                "もう塗った？",
            ] {
                let refused = send(next).unwrap_err();
                assert!(refused.contains(crate::submit::WORDS_WAIT), "{nth} {next}");
            }
            // The person takes them away.
            pane.process_bytes(line("").as_bytes());
            assert_eq!(send("OK"), Ok(()), "{nth}");
            pane.process_bytes(line("OK").as_bytes());
            assert_eq!(send("\r"), Ok(()), "{nth}");
            // What was sent just now leaves the line a moment later.
            std::thread::scope(|scope| {
                let next = scope.spawn(|| send("next"));
                // test-hygiene: allow-short-duration the tool draws late
                std::thread::sleep(std::time::Duration::from_millis(100));
                pane.process_bytes(line("").as_bytes());
                assert_eq!(next.join().unwrap(), Ok(()), "{nth}");
            });
            pane.process_bytes(line("next").as_bytes());
            assert_eq!(send("\r"), Ok(()), "{nth}");
            // Its Enter was lost, so it goes first with another. A tool that
            // takes it only then shows an empty line.
            std::thread::scope(|scope| {
                let last = scope.spawn(|| send("last"));
                // test-hygiene: allow-short-duration longer than gwt waits for the first Enter
                std::thread::sleep(std::time::Duration::from_millis(1300));
                pane.process_bytes(line("").as_bytes());
                assert_eq!(last.join().unwrap(), Ok(()), "{nth}");
            });
            pane.process_bytes(line("last").as_bytes());
            assert_eq!(send("\r"), Ok(()), "{nth}");
            pane.process_bytes(line("").as_bytes());
            // A person types into the terminal at the same time.
            pty.write_input(b"mine").unwrap();
            pane.process_bytes(line("mine").as_bytes());
            assert!(send("OK").unwrap_err().contains(crate::submit::WORDS_WAIT));
            // Also while the tool draws its screen again, and with the cursor
            // back at the start.
            std::thread::scope(|scope| {
                let next = scope.spawn(|| send("OK"));
                while !next.is_finished() {
                    pane.process_bytes(line("").as_bytes());
                    // test-hygiene: allow-short-duration between two pieces of a screen
                    std::thread::sleep(std::time::Duration::from_millis(30));
                    pane.process_bytes(line("mine").as_bytes());
                    // test-hygiene: allow-short-duration a screen stands a while
                    std::thread::sleep(std::time::Duration::from_millis(60));
                }
                assert!(next.join().unwrap().is_err(), "{nth}");
            });
            pane.process_bytes(format!("{}\x1b[3G", line("mine")).as_bytes());
            assert!(send("OK").is_err(), "{nth}");
            // A long paste of a person is not what gwt sent before.
            pty.write_input(b"\x15").unwrap();
            pane.process_bytes(line("").as_bytes());
            assert_eq!(send("OK"), Ok(()), "{nth}");
            pane.process_bytes(line("OK").as_bytes());
            assert_eq!(send("\r"), Ok(()), "{nth}");
            pane.process_bytes(line("").as_bytes());
            pane.process_bytes(line("[Pasted text #1]").as_bytes());
            assert!(send("next").is_err(), "{nth}");
            let _ = pane.kill();
        }
    }

    fn vt100_width(words: &str) -> usize {
        words.chars().map(|c| 1 + usize::from(!c.is_ascii())).sum()
    }

    /// agent-interruption-lifecycle FR-091: at work, a tool takes Ctrl+C for its
    /// turn and can keep the words that a person had not sent. They do not go out
    /// with what gwt types next.
    #[test]
    fn a_draft_that_outlives_ctrl_c_does_not_go_out() {
        let _pty_guard = lock_pty_test();
        let mut pane = test_pane("test-draft-outlives-ctrl-c", sleep_command("60"));
        let pty = pane.shared_pty();
        let line = |words: &str| draw(&input_line(&format!("{words}\x1b[7m \x1b[m")));
        let hint = || draw(&input_line("Ask anything"));
        let send = |text: &str| {
            let reservation = pty.reserve_input_transaction().unwrap();
            reservation
                .write_input(text.as_bytes())
                .map_err(|refused| refused.to_string())
        };
        for keys in ["\x03", "\x15"] {
            for empty in [line(""), hint(), draw("no line that gwt knows")] {
                pane.process_bytes(empty.as_bytes());
                pty.write_input(b"do not").unwrap();
                pane.process_bytes(line("do not").as_bytes());
                pty.write_input(b" send this").unwrap();
                pane.process_bytes(line("do not send this").as_bytes());
                pty.write_input(keys.as_bytes()).unwrap();
                assert!(
                    pty.has_unsent_user_input(),
                    "no screen says that it is gone"
                );
                pane.process_bytes(line("do not send this").as_bytes());
                assert!(pty.has_unsent_user_input(), "{keys:?} {empty:?}");
                // Pressed again with no turn to stop, it clears the line.
                pty.write_input(keys.as_bytes()).unwrap();
                pane.process_bytes(empty.as_bytes());
                assert!(!pty.has_unsent_user_input(), "{keys:?} {empty:?}");
                assert_eq!(send("next"), Ok(()), "{keys:?} {empty:?}");
                pane.process_bytes(line("next").as_bytes());
                assert_eq!(send("\r"), Ok(()));
                pane.process_bytes(line("").as_bytes());
            }
        }
        let _ = pane.kill();
    }

    /// agent-interruption-lifecycle FR-091: where gwt never found an input line,
    /// no output can say more than the key did, so nothing waits for one.
    #[test]
    fn a_cleared_draft_is_gone_at_once_in_a_tool_without_a_known_input_line() {
        let _pty_guard = lock_pty_test();
        for keys in ["\x03", "\x15"] {
            let mut pane = test_pane("test-no-known-line", sleep_command("60"));
            let pty = pane.shared_pty();
            pty.write_input(b"draft").unwrap();
            assert!(pty.has_unsent_user_input());
            pty.write_input(keys.as_bytes()).unwrap();
            assert!(!pty.has_unsent_user_input(), "{keys:?}");
            // Once the line shows, with the words in it, the screen is right.
            pane.process_bytes(draw(&input_line("draft\x1b[7m \x1b[m")).as_bytes());
            assert!(pty.has_unsent_user_input(), "{keys:?}");
            let _ = pane.kill();
        }
    }

    /// agent-interruption-lifecycle FR-091: the words of the turn that a person
    /// stopped can come back a moment later.
    #[test]
    fn the_words_of_a_stopped_turn_that_come_back_are_a_draft() {
        let _pty_guard = lock_pty_test();
        let mut pane = test_pane("test-stopped-words-come-back", sleep_command("60"));
        let pty = pane.shared_pty();
        let line = |words: &str| draw(&input_line(&format!("{words}\x1b[7m \x1b[m")));
        pane.process_bytes(line("").as_bytes());
        pty.write_input(b"How is it going?\r").unwrap();
        pane.process_bytes(line("").as_bytes());
        pty.write_input(b"\x03").unwrap();
        pane.process_bytes(line("").as_bytes());
        assert!(!pty.has_unsent_user_input());
        pane.process_bytes(line("How is it going?").as_bytes());
        assert!(pty.has_unsent_user_input());
        let _ = pane.kill();
    }

    /// agent-interruption-lifecycle FR-091: a tool draws its screen again and
    /// again. Words that come back are no hint of its own, however long they stay
    /// and whatever the screen showed in between.
    #[test]
    fn words_that_come_back_after_ctrl_c_never_pass_for_a_hint() {
        let _pty_guard = lock_pty_test();
        let line = |words: &str| draw(&input_line(&format!("{words}\x1b[7m \x1b[m")));
        // As long as a hint is not read again.
        let a_moment = || std::thread::sleep(std::time::Duration::from_millis(250));
        for between in [line(""), "\x1b[2J\x1b[H".to_string()] {
            for sent in [false, true] {
                let mut pane = test_pane("test-no-hint", sleep_command("60"));
                let pty = pane.shared_pty();
                pane.process_bytes(line("").as_bytes());
                pty.write_input(b"do not send").unwrap();
                pane.process_bytes(line("do not send").as_bytes());
                if sent {
                    pty.write_input(b"\r").unwrap();
                    pane.process_bytes(line("").as_bytes());
                }
                a_moment();
                pty.write_input(b"\x03").unwrap();
                pane.process_bytes(between.as_bytes());
                for _ in 0..3 {
                    a_moment();
                    pane.process_bytes(line("do not send").as_bytes());
                    assert!(pty.has_unsent_user_input(), "{sent} {between:?}");
                }
                let _ = pane.kill();
            }
        }
    }

    /// agent-interruption-lifecycle FR-091: a key that types nothing right after
    /// Ctrl+C, before the tool drew anything, leaves the answer to the screen.
    #[test]
    fn a_key_that_types_nothing_after_ctrl_c_holds_nothing_back() {
        let _pty_guard = lock_pty_test();
        let line = |words: &str| draw(&input_line(&format!("{words}\x1b[7m \x1b[m")));
        for draft in ["", "abc"] {
            for key in ["\x03", "\x1b", "\x1b[A", "\x1b[<64;10;4M", "\x1b[<0;10;4M"] {
                let mut pane = test_pane("test-key-after-ctrl-c", sleep_command("60"));
                let pty = pane.shared_pty();
                pane.process_bytes(line("").as_bytes());
                if !draft.is_empty() {
                    pty.write_input(draft.as_bytes()).unwrap();
                    pane.process_bytes(line(draft).as_bytes());
                }
                pty.write_input(b"\x03").unwrap();
                pty.write_input(key.as_bytes()).unwrap();
                assert!(pty.has_unsent_user_input(), "{draft:?} {key:?}");
                pane.process_bytes(line("").as_bytes());
                assert!(!pty.has_unsent_user_input(), "{draft:?} {key:?}");
                // An arrow can bring earlier words back.
                pane.process_bytes(line("earlier").as_bytes());
                assert!(pty.has_unsent_user_input(), "{draft:?} {key:?}");
                let _ = pane.kill();
            }
        }
    }

    /// agent-interruption-lifecycle FR-091: a tool can show the line empty first
    /// and bring the words of the stopped turn back later.
    #[test]
    fn a_key_that_types_nothing_does_not_hide_words_that_come_back() {
        let _pty_guard = lock_pty_test();
        let line = |words: &str| draw(&input_line(&format!("{words}\x1b[7m \x1b[m")));
        let keys = [
            "\x1b[<64;10;4M",
            "\x1b[<35;10;4M",
            "\x1b[I",
            "\x1b[Z",
            "\x0c",
            "\x15",
            "\x1b",
            "\x1b[A",
        ];
        for key in keys {
            let mut pane = test_pane("test-words-come-back-late", sleep_command("60"));
            let pty = pane.shared_pty();
            pane.process_bytes(line("").as_bytes());
            pty.write_input(b"\x03").unwrap();
            pane.process_bytes(line("").as_bytes());
            pty.write_input(key.as_bytes()).unwrap();
            assert!(!pty.has_unsent_user_input(), "{key:?} holds nothing back");
            pane.process_bytes(line("words of a person").as_bytes());
            assert!(pty.has_unsent_user_input(), "{key:?}");
            let gwt = pty.reserve_input_transaction().unwrap();
            assert!(gwt.write_input(b"\r").is_err(), "{key:?}");
            drop(gwt);
            let _ = pane.kill();
        }
        // A paste types, however it is split.
        let mut pane = test_pane("test-paste-after-ctrl-c", sleep_command("60"));
        let pty = pane.shared_pty();
        pane.process_bytes(line("").as_bytes());
        pty.write_input(b"\x03").unwrap();
        pane.process_bytes(line("").as_bytes());
        for part in ["\x1b", "[200~", "words", "\x1b[201~"] {
            pty.write_input(part.as_bytes()).unwrap();
        }
        assert!(pty.has_unsent_user_input());
        let _ = pane.kill();
    }

    /// agent-interruption-lifecycle FR-091: a tool draws nothing when Ctrl+U finds
    /// nothing to clear, so what it showed before has to do.
    #[test]
    fn ctrl_u_on_an_empty_line_holds_nothing_back() {
        let _pty_guard = lock_pty_test();
        let line = |words: &str| draw(&input_line(&format!("{words}\x1b[7m \x1b[m")));
        // Each key, and what the line shows then.
        let ways: [&[(&str, &str)]; 3] = [
            &[("\x1b", "")],
            &[("\x1b[A", "old"), ("\x1b[B", "")],
            &[
                ("ab", "ab"),
                ("\x1b[D", "ab"),
                ("\x7f", "b"),
                ("\x1b[3~", ""),
            ],
        ];
        for keys in ways {
            let mut pane = test_pane("test-ctrl-u-on-empty", sleep_command("60"));
            let pty = pane.shared_pty();
            pane.process_bytes(line("").as_bytes());
            for (key, then) in keys {
                pty.write_input(key.as_bytes()).unwrap();
                pane.process_bytes(line(then).as_bytes());
            }
            for _ in 0..2 {
                pty.write_input(b"\x15").unwrap();
                assert!(!pty.has_unsent_user_input(), "{keys:?}");
            }
            // No key before it needs to draw anything either.
            for key in ["\x1b", "\x1b[B"] {
                pane.process_bytes(line("").as_bytes());
                pty.write_input(b"\r").unwrap();
                pane.process_bytes(line("").as_bytes());
                pty.write_input(key.as_bytes()).unwrap();
                pty.write_input(b"\x15").unwrap();
                assert!(!pty.has_unsent_user_input(), "{keys:?} {key:?}");
            }
            // What was typed since is not on that screen.
            pty.write_input(b"\x1b").unwrap();
            pty.write_input(b"abc").unwrap();
            pty.write_input(b"\x15").unwrap();
            assert!(pty.has_unsent_user_input(), "{keys:?}, not drawn yet");
            pane.process_bytes(line("").as_bytes());
            assert!(!pty.has_unsent_user_input(), "{keys:?}");
            // Where words stand, only the screen says what is left of them.
            pty.write_input(b"\x1b[A").unwrap();
            pane.process_bytes(line("old").as_bytes());
            assert!(pty.has_unsent_user_input(), "{keys:?}");
            pty.write_input(b"\x15").unwrap();
            assert!(pty.has_unsent_user_input(), "{keys:?}, not drawn yet");
            pane.process_bytes(line("").as_bytes());
            assert!(!pty.has_unsent_user_input(), "{keys:?}");
            let _ = pane.kill();
        }
    }

    /// agent-interruption-lifecycle FR-085, FR-091: what gwt typed and a person
    /// stopped does not go out again, and it is theirs once they change it.
    #[test]
    fn a_text_of_gwt_that_came_back_does_not_go_out_again() {
        let _pty_guard = lock_pty_test();
        let line = |words: &str| draw(&input_line(&format!("{words}\x1b[7m \x1b[m")));
        let cases = [
            ("\x1b[<64;10;4M", "please delete it", false),
            ("\x1b[Z", "please delete it", false),
            ("\x7f", "please delete i", true),
            ("x", "please delete itx", true),
        ];
        for (key, then, is_a_draft) in cases {
            let mut pane = test_pane("test-own-text-stays-back", sleep_command("60"));
            let pty = pane.shared_pty();
            pane.process_bytes(line("").as_bytes());
            {
                let gwt = pty.reserve_input_transaction().unwrap();
                gwt.write_input(b"please delete it").unwrap();
                pane.process_bytes(line("please delete it").as_bytes());
                gwt.write_input(b"\r").unwrap();
            }
            pane.process_bytes(line("").as_bytes());
            pty.write_input(b"\x03").unwrap();
            pane.process_bytes(line("please delete it").as_bytes());
            pty.write_input(key.as_bytes()).unwrap();
            assert_eq!(
                pty.has_unsent_user_input(),
                is_a_draft,
                "{key:?}, not drawn"
            );
            pane.process_bytes(line(then).as_bytes());
            assert_eq!(pty.has_unsent_user_input(), is_a_draft, "{key:?}");
            if !is_a_draft {
                let gwt = pty.reserve_input_transaction().unwrap();
                assert!(gwt.write_input(b"Something else").is_err(), "{key:?}");
            }
            let _ = pane.kill();
        }
    }

    /// agent-interruption-lifecycle FR-091: the answer to every Ctrl+C says that
    /// something can stand there, so each one is told anew that nothing does.
    #[test]
    fn each_ctrl_c_on_an_empty_line_is_told_to_be_empty() {
        let _pty_guard = lock_pty_test();
        let mut pane = test_pane("test-told-anew", sleep_command("60"));
        let pty = pane.shared_pty();
        let empty = draw(&input_line("\x1b[7m \x1b[m"));
        pane.process_bytes(empty.as_bytes());
        assert!(!pty.shows_deleted_anew());
        for _ in 0..2 {
            pty.write_input(b"\x03").unwrap();
            assert!(pty.has_unsent_user_input());
            pane.process_bytes(empty.as_bytes());
            assert!(pty.shows_deleted_anew());
            pane.process_bytes(empty.as_bytes());
            assert!(!pty.shows_deleted_anew(), "once");
        }
        let _ = pane.kill();
    }

    /// agent-interruption-lifecycle FR-085, FR-091: what gwt typed itself is no
    /// draft when Ctrl+C brings it back, and it goes away before the next text.
    #[test]
    fn a_text_of_gwt_that_ctrl_c_brings_back_is_no_draft() {
        let _pty_guard = lock_pty_test();
        let mut pane = test_pane("test-own-text-back", sleep_command("60"));
        let pty = pane.shared_pty();
        let line = |words: &str| draw(&input_line(&format!("{words}\x1b[7m \x1b[m")));
        let wake = "[gwt] Look around. [gwt-delivery:1:2]";
        pane.process_bytes(line("").as_bytes());
        {
            let gwt = pty.reserve_input_transaction().unwrap();
            gwt.write_input(wake.as_bytes()).unwrap();
            pane.process_bytes(line(wake).as_bytes());
            gwt.write_input(b"\r").unwrap();
        }
        pane.process_bytes(line("").as_bytes());
        pty.write_input(b"\x03").unwrap();
        pane.process_bytes(line(wake).as_bytes());
        assert!(!pty.has_unsent_user_input());
        // Nothing takes the keys here, so the text stays, and nothing goes out
        // behind it.
        let gwt = pty.reserve_input_transaction().unwrap();
        assert!(gwt.write_input(b"Something else").is_err());
        drop(gwt);
        pane.process_bytes(line(&format!("{wake} and more")).as_bytes());
        assert!(pty.has_unsent_user_input(), "a person wrote on");
        let _ = pane.kill();
    }

    /// agent-interruption-lifecycle FR-085: Claude Code puts a text back into its
    /// input line when a person stops its turn right away. It was stopped, so it
    /// does not go out with what gwt types next.
    #[test]
    fn words_that_a_key_brings_back_do_not_go_out_again() {
        let _pty_guard = lock_pty_test();
        let mut pane = test_pane("test-words-brought-back", sleep_command("60"));
        let pty = pane.shared_pty();
        let line = |words: &str| draw(&input_line(&format!("{words}\x1b[7m \x1b[m")));
        let send = |text: &str| {
            let reservation = pty.reserve_input_transaction().unwrap();
            reservation
                .write_input(text.as_bytes())
                .map_err(|refused| refused.to_string())
        };
        let rewind = draw("  Rewind\n\n  ❯ How is it going?\n\n  ↑/↓ to navigate");
        pane.process_bytes(line("").as_bytes());
        pty.write_input(b"How is it going?\r").unwrap();
        for keys in [
            &["\x1b"][..],
            &["\x1b\x1b"],
            &["\x1b[A"],
            &["\x1b", "\x1b", "\r"],
        ] {
            for key in keys {
                pane.process_bytes(rewind.as_bytes());
                pty.write_input(key.as_bytes()).unwrap();
            }
            pane.process_bytes(line("How is it going?").as_bytes());
            let refused = send("next").unwrap_err();
            assert!(refused.contains(crate::submit::WORDS_WAIT), "{keys:?}");
            // Whoever sends or clears it lets gwt go on.
            pty.write_input(b"\x15").unwrap();
            pane.process_bytes(line("").as_bytes());
            assert_eq!(send("next"), Ok(()), "{keys:?}");
            pane.process_bytes(line("").as_bytes());
        }
        // It never came back, and what stands there is a hint of the tool.
        for hint in [
            line(""),
            draw(&input_line("\x1b[7mT\x1b[27;2mry \"fix the tests\"\x1b[m")),
            draw("\x1b[1m›\x1b[m \x1b[2mExplain this codebase\x1b[m\n\n  gpt-6 · 82% left"),
            // Grok Build 1.0.122, whose Esc leaves the input line.
            draw("╭────╮\n│ ❯ \x1b[38;2;78;78;78;48;2;20;20;20mType a message…\x1b[m │\n╰──── Grok 4.6 (high) ─╯"),
        ] {
            pty.write_input(b"\x1b").unwrap();
            pane.process_bytes(hint.as_bytes());
            assert_eq!(send("next"), Ok(()), "{hint}");
            pty.write_input(b"\r").unwrap();
        }
        let _ = pane.kill();
    }

    /// agent-interruption-lifecycle FR-085: the words can come back while gwt
    /// types, and the input line can look otherwise.
    #[test]
    fn stopped_words_go_out_in_no_order() {
        let _pty_guard = lock_pty_test();
        let line = |words: &str| draw(&input_line(&format!("{words}\x1b[7m \x1b[m")));
        let border = "─".repeat(80);
        let under = |end: &'static str, mark: &'static str| {
            let border = border.clone();
            move |words: &str| draw(&format!("{border}\n{mark} {words}\n{border}\n{end}"))
        };
        type Screen<'a> = Box<dyn Fn(&str) -> String + 'a>;
        let screens: [(&str, Screen, &[u8]); 3] = [
            ("Claude Code", Box::new(line), b"\x1b"),
            ("a status line", Box::new(under("❯ main ✓", "❯")), b"\x1b"),
            (
                "a shell line",
                Box::new(under("  ! for shell mode", "!")),
                b"\x1b[A",
            ),
        ];
        for (name, screen, key) in &screens {
            // gwt types before the words are back, or after.
            for (words, typed_first) in [
                ("delete it all", true),
                ("delete it all", false),
                ("?!?!", true),
                ("?!?!", false),
            ] {
                let mut pane = test_pane("test-words-any-order", sleep_command("60"));
                let pty = pane.shared_pty();
                pane.process_bytes(line("").as_bytes());
                pty.write_input(key).unwrap();
                if !typed_first {
                    pane.process_bytes(screen(words).as_bytes());
                }
                let reservation = pty.reserve_input_transaction().unwrap();
                let body = reservation.write_input(b"next");
                assert_eq!(body.is_ok(), typed_first, "{name}");
                if typed_first {
                    pane.process_bytes(screen(&format!("{words}next")).as_bytes());
                    assert!(reservation.write_input(b"\r").is_err(), "{name}");
                }
                drop(reservation);
                let _ = pane.kill();
            }
        }
    }

    /// agent-interruption-lifecycle FR-085: some tools do not draw their hint
    /// dim. gwt must not wait until a person clears what is no text.
    #[test]
    fn a_hint_of_the_tool_holds_nothing_back() {
        let _pty_guard = lock_pty_test();
        let line = |words: &str| {
            let border = "─".repeat(40);
            draw(&format!("╭{border}╮\n│ ❯ {words} │\n╰{border}╯\n  status"))
        };
        let menu = draw("Run it?\n\n❯ 1. Yes\n  2. No\n\nEnter to confirm");
        for hint in ["Type a message", "\x1b[90mType @ to mention files\x1b[m"] {
            for key in [&b"\x1b"[..], b"\r"] {
                let mut pane = test_pane("test-hint", sleep_command("60"));
                let pty = pane.shared_pty();
                pane.process_bytes(line(hint).as_bytes());
                if key == b"\r" {
                    pane.process_bytes(menu.as_bytes());
                }
                pty.write_input(key).unwrap();
                pane.process_bytes(line(hint).as_bytes());
                let send = |text: &[u8]| pty.reserve_input_transaction().unwrap().write_input(text);
                send(b"next").unwrap();
                pane.process_bytes(line("next").as_bytes());
                send(b"\r").unwrap();
                pane.process_bytes(line(hint).as_bytes());
                pty.write_input(b"\x1b").unwrap();
                pane.process_bytes(line("delete it all").as_bytes());
                assert!(send(b"next").is_err(), "{hint}");
                let _ = pane.kill();
            }
        }
    }

    /// agent-interruption-lifecycle FR-085: the pointer of a tool is no word that
    /// came back, whichever it is.
    #[test]
    fn enter_follows_after_esc_whatever_points_at_the_input_line() {
        let _pty_guard = lock_pty_test();
        for tool in [
            "────────────\n❯ {}\n────────────\n  ? for shortcuts",
            "› {}\n\n  gpt-6 · 82% left",
            "────────────\n› {}\n────────────\n  gpt-6 · ~/a\n  tab to queue message",
            "────────────\n> {}\n────────────\n  hints",
            "╭────────────╮\n│ > {} │\n╰────────────╯\n  hints",
        ] {
            let mut pane = test_pane("test-pointers", sleep_command("60"));
            let pty = pane.shared_pty();
            let line = |text: &str| draw(&tool.replace("{}", text));
            pane.process_bytes(line("").as_bytes());
            pty.write_input(b"\x1b").unwrap();
            pane.process_bytes(line("").as_bytes());
            let reservation = pty.reserve_input_transaction().unwrap();
            reservation.write_input(b"Go on, now").unwrap();
            pane.process_bytes(line("Go on, now").as_bytes());
            let entered = reservation.write_input(b"\r");
            assert!(entered.is_ok(), "{tool}: {entered:?}");
            let _ = pane.kill();
        }
    }

    /// agent-interruption-lifecycle FR-086: what gwt types into a line that a
    /// person emptied is no draft of theirs, so its Enter follows.
    #[test]
    fn gwt_goes_on_after_a_person_deleted_what_it_had_typed() {
        let _pty_guard = lock_pty_test();
        let mut pane = test_pane("test-deleted-text-of-gwt", sleep_command("60"));
        let pty = pane.shared_pty();
        let mut show = |text: &str| pane.process_bytes(draw(&input_line(text)).as_bytes());
        let send = |bytes: &[u8]| {
            let reservation = pty.reserve_input_transaction().unwrap();
            let revision = pty.ordinary_input_revision().unwrap();
            reservation.write_input_authorized(bytes, |commit| {
                reservation.with_unchanged_ordinary_input(revision, || commit(&mut || {}))
            })
        };
        show("");
        send(b"go").unwrap();
        show("go");
        for left in ["g", ""] {
            pty.write_input(b"\x7f").unwrap();
            assert!(pty.has_unsent_user_input());
            show(left);
        }
        assert!(!pty.has_unsent_user_input());

        send(b"next").unwrap();
        show("next");
        assert!(!pty.has_unsent_user_input(), "gwt typed it");
        // The terminal tells of its focus by itself.
        pty.write_input(b"\x1b[I").unwrap();
        assert!(!pty.has_unsent_user_input(), "a report is no key");
        send(b"\r").unwrap();

        // What a person takes away of the next text counts again.
        show("");
        send(b"more").unwrap();
        show("more");
        pty.write_input(b"\x7f").unwrap();
        show("mor");
        assert!(send(b"\r").is_err(), "a part of it is gone");
        let _ = pane.kill();
    }

    /// Claude Code takes the number of a row at once, with no Enter after it. Read
    /// as text that waits in the composer, it held back what gwt does next.
    #[test]
    fn a_number_that_answers_a_choice_is_no_unsent_text() {
        let _pty_guard = lock_pty_test();
        let mut pane = test_pane("test-answered-choice", sleep_command("60"));
        let pty = pane.shared_pty();
        let question = "\x1b[2J\x1b[HRed or blue?\r\n❯ 1. Red\r\n  2. Blue\r\n  3. Type something.";
        pane.process_bytes(question.as_bytes());
        pty.write_input(b"2").unwrap();
        assert!(!pty.has_unsent_user_input());
        // Words of their own in place of a row are a text until they are sent.
        pty.write_input("green, 2".as_bytes()).unwrap();
        assert!(pty.has_unsent_user_input());
        pty.write_input(b"\r").unwrap();
        assert!(!pty.has_unsent_user_input());

        pane.process_bytes("\x1b[2J\x1b[HBlue it is.\r\n❯ ".as_bytes());
        pty.write_input(b"2").unwrap();
        assert!(pty.has_unsent_user_input(), "the composer has it");
        let _ = pane.kill();
    }

    /// A read of the terminal can end anywhere. Wherever it does, and also when
    /// every byte comes alone, the choice is seen, and it stays seen while other
    /// rows go on.
    #[test]
    fn a_usage_credits_choice_is_seen_wherever_its_output_is_cut() {
        let _pty_guard = lock_pty_test();
        let mut pane = test_pane("choice-in-pieces", sleep_command("60"));
        let pty = pane.shared_pty();
        for choice in [
            "1. Yes, continue on usage credits\r\n  2. No",
            "1. はい。クレジットを使って続ける (usage credits)\r\n  2. いいえ",
            "1. Yes, continue on usage credits\r\n  2. No\r\n╰────╯",
        ] {
            let output = format!(
                "\x1b[2J\x1b[HUse this model?\r\n\x1b[36m❯\x1b[39m\x1b[1C\x1b[1m{choice}\x1b[m"
            );
            let whole = output.as_bytes();
            let cuts = (1..whole.len()).map(|cut| vec![&whole[..cut], &whole[cut..]]);
            for pieces in cuts.chain([whole.chunks(1).collect(), whole.chunks(2).collect()]) {
                pane.process_bytes(b"\x1b[2J\x1b[H> ");
                assert!(pty.write_machine_input(b"").is_ok(), "nothing is open");
                for piece in &pieces {
                    pane.process_bytes(piece);
                }
                for second in 0..3 {
                    assert!(pty.write_machine_input(b"").is_err(), "{pieces:?}");
                    pane.process_bytes(format!("\x1b[10;1HWorking {second}s").as_bytes());
                }
            }
        }
        let _ = pane.kill();
    }

    /// The screen is read as joined bytes. It must stay what its cells say,
    /// whatever is wide, combined, wrapped or cut.
    #[test]
    fn a_screen_reads_as_the_text_of_its_cells() {
        let pieces = [
            "plain ",
            "1.",
            " ",
            "日本語",
            "e\u{301}",
            "❯",
            "\r\n",
            "\r",
            "\x1b[2C",
            "\x1b[A",
            "\x1b[K",
            "\x1b[31m",
            "\x1b[m",
            "\x1b[1P",
            "😀",
            "\x1b[H",
            "\t",
            "ｶﾞ",
            "\x1b[2@",
        ];
        let mut parser = vt100::Parser::new(6, 11, 0);
        let (mut pick, mut choices) = (7usize, 0);
        for step in 0..4_000 {
            pick = (pick * 1_103 + 12_345) % 65_521;
            parser.process(pieces[pick % pieces.len()].as_bytes());
            let screen = parser.screen();
            let (mut text, mut wrapping) = (String::new(), false);
            for row in 0..6 {
                let (mut next, mut col) = (0, 0);
                while col < 11 {
                    let cell = screen.cell(row, col).unwrap();
                    let width = if cell.is_wide() { 2 } else { 1 };
                    if cell.has_contents() {
                        text.extend(std::iter::repeat_n(' ', usize::from(col - next)));
                        text.push_str(cell.contents());
                        next = col + width;
                    }
                    col += width;
                }
                if next == 0 && wrapping {
                    text.push('\n');
                }
                wrapping = screen.row_wrapped(row);
                if !wrapping {
                    text.push('\n');
                }
            }
            assert_eq!(
                screen.contents(),
                text.trim_end_matches('\n'),
                "step {step}"
            );
            // The quick look never misses a choice that the text shows.
            let choice = selected_row_is_choice(text.lines());
            assert!(
                !choice || screen.has_numbered_row('❯'),
                "step {step}: {text}"
            );
            choices += usize::from(choice);
        }
        assert!(choices > 20, "{choices}");
    }

    #[test]
    fn process_exit_probe_does_not_treat_display_error_as_child_exit() {
        let _pty_guard = lock_pty_test();
        let mut pane = test_pane("test-exit-proof", sleep_command("60"));
        pane.mark_error("display-only failure");

        assert!(!pane.process_has_exited().expect("probe live child"));

        pane.kill().expect("kill child");
        for _ in 0..100 {
            if pane.process_has_exited().expect("probe killed child") {
                pane.check_status().expect("capture killed child exit");
                assert_eq!(
                    pane.status(),
                    &PaneStatus::Error("display-only failure".into())
                );
                assert!(
                    pane.last_exit().is_some(),
                    "a display error must not prevent recording the real child exit"
                );
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("killed child was not reaped");
    }

    #[test]
    fn test_process_bytes_updates_screen() {
        let _pty_guard = lock_pty_test();
        let mut pane = test_pane("test-2", sleep_command("60"));

        // Feed some bytes through the vt100 parser
        pane.process_bytes(b"hello world\r\n");

        let screen = pane.screen();
        let contents = screen.contents();
        assert!(
            contents.contains("hello world"),
            "Screen should contain 'hello world', got: {contents}"
        );

        let _ = pane.kill();
    }

    fn replay_snapshot(source: &vt100::Parser, max_scrollback: usize) -> vt100::Parser {
        let (rows, cols) = source.screen().size();
        let mut replay = vt100::Parser::new(rows, cols, max_scrollback);
        replay.process(&source.screen().snapshot_formatted(max_scrollback));
        replay
    }

    fn screen_at_oldest_scrollback(screen: &vt100::Screen) -> vt100::Screen {
        let mut screen = screen.clone();
        screen.set_scrollback(usize::MAX);
        screen
    }

    #[test]
    fn test_semantic_snapshot_clears_history_without_erasing_visible_screen() {
        let mut source = vt100::Parser::new(3, 8, 32);
        source.process(b"one\r\ntwo\r\nthree\r\nfour\r\nfive");
        let visible = source.screen().clone();
        source.screen_mut().set_scrollback(usize::MAX);
        assert_eq!(source.screen().scrollback(), 2);

        source.process(b"\x1b[3J");

        assert_eq!(source.screen().scrollback(), 0);
        assert_eq!(screen_at_oldest_scrollback(source.screen()).scrollback(), 0);
        assert_eq!(
            source.screen().contents_formatted(),
            visible.contents_formatted()
        );
        assert_eq!(source.screen().cursor_position(), visible.cursor_position());
        let replay = replay_snapshot(&source, 32);
        assert_eq!(screen_at_oldest_scrollback(replay.screen()).scrollback(), 0);
        assert_eq!(replay.screen().contents(), visible.contents());

        source.process(b"\r\nsix");
        let oldest = screen_at_oldest_scrollback(source.screen());
        assert_eq!(oldest.scrollback(), 1);
        assert_eq!(oldest.contents(), "three\nfour\nfive");
    }

    #[test]
    fn test_semantic_snapshot_round_trips_cursor_movement_and_erase() {
        let mut source = vt100::Parser::new(4, 12, 32);
        source.process(b"alpha\r\nbravo\r\ncharlie");
        source.process(b"\x1b[2;3H\x1b[4XOK\x1b[1;1H\x1b[K\x1b[3;5H");
        source.process(b"\x1b]2;must-not-replay\x07");

        let snapshot = source.screen().snapshot_formatted(32);
        assert!(
            !snapshot.windows(2).any(|window| window == b"\x1b]"),
            "semantic snapshots must not replay OSC side effects"
        );

        let replay = replay_snapshot(&source, 32);
        assert_eq!(replay.screen().contents(), source.screen().contents());
        assert_eq!(
            replay.screen().cursor_position(),
            source.screen().cursor_position()
        );
        assert_eq!(
            replay.screen().contents_formatted(),
            source.screen().contents_formatted()
        );

        let mut pending_source = vt100::Parser::new(3, 4, 8);
        pending_source.process(b"abcd");
        let mut pending_replay = replay_snapshot(&pending_source, 8);
        pending_source.process(b"X");
        pending_replay.process(b"X");
        assert_eq!(
            pending_replay.screen().contents(),
            pending_source.screen().contents(),
            "a current pending-wrap cursor must wrap the next output after replay"
        );
        assert_eq!(
            pending_replay.screen().cursor_position(),
            pending_source.screen().cursor_position()
        );
    }

    #[test]
    fn test_semantic_snapshot_retains_top_anchored_scroll_region_history() {
        let mut source = vt100::Parser::new(6, 20, 5000);
        // Codex inline reserves the bottom rows for its composer and scrolls
        // the transcript above it with DECSTBM and line feeds.
        source.process(b"\x1b[6;1Hcomposer\x1b[1;4r\x1b[1;1H");
        for line in 1..=1500 {
            source.process(format!("line-{line:04}\r\n").as_bytes());
        }
        let oldest = screen_at_oldest_scrollback(source.screen());
        assert!(oldest.scrollback() >= 1000);
        assert!(oldest.contents().contains("line-0001"));

        let replay = replay_snapshot(&source, 5000);
        let restored = screen_at_oldest_scrollback(replay.screen());
        assert_eq!(restored.scrollback(), oldest.scrollback());
        assert_eq!(restored.contents(), oldest.contents());
        assert_eq!(replay.screen().contents(), source.screen().contents());
        assert!(replay.screen().contents().contains("composer"));
    }

    #[test]
    fn test_interior_scroll_region_does_not_add_history() {
        let mut source = vt100::Parser::new(6, 20, 5000);
        source.process(b"header\x1b[2;4r\x1b[2;1H");
        for _ in 0..10 {
            source.process(b"interior\r\n");
        }
        assert_eq!(screen_at_oldest_scrollback(source.screen()).scrollback(), 0);
        assert!(source.screen().contents().starts_with("header"));
    }

    #[test]
    fn test_partial_region_explicit_scroll_does_not_add_history() {
        let mut source = vt100::Parser::new(6, 20, 5000);
        source.process(b"first\x1b[2;1Hsecond\x1b[1;4r\x1b[S");
        assert_eq!(screen_at_oldest_scrollback(source.screen()).scrollback(), 0);
        assert!(source.screen().contents().starts_with("second"));
    }

    #[test]
    fn test_semantic_snapshot_round_trips_styled_history_without_visible_overlap() {
        let mut source = vt100::Parser::new(4, 12, 32);
        for line in 1..=10 {
            source.process(format!("\x1b[3{}mline-{line:02}\x1b[0m\r\n", line % 7 + 1).as_bytes());
        }

        let replay = replay_snapshot(&source, 32);
        let source_oldest = screen_at_oldest_scrollback(source.screen());
        let replay_oldest = screen_at_oldest_scrollback(replay.screen());

        assert_eq!(replay_oldest.scrollback(), source_oldest.scrollback());
        assert_eq!(replay_oldest.contents(), source_oldest.contents());
        assert_eq!(
            replay_oldest.contents_formatted(),
            source_oldest.contents_formatted(),
            "history styling and the history-visible boundary must round-trip exactly"
        );

        let limited_replay = replay_snapshot(&source, 3);
        let limited_oldest = screen_at_oldest_scrollback(limited_replay.screen());
        let mut expected_limited = source.screen().clone();
        expected_limited.set_scrollback(3);
        assert_eq!(limited_oldest.scrollback(), 3);
        assert_eq!(
            limited_oldest.contents_formatted(),
            expected_limited.contents_formatted(),
            "snapshot history must honor the requested parsed-scrollback bound"
        );
    }

    #[test]
    fn test_semantic_snapshot_round_trips_soft_wrap_and_wide_characters() {
        let mut source = vt100::Parser::new(3, 6, 32);
        source.process("ab漢cdEFgh漢ijKLmn".as_bytes());

        let replay = replay_snapshot(&source, 32);
        let source_oldest = screen_at_oldest_scrollback(source.screen());
        let replay_oldest = screen_at_oldest_scrollback(replay.screen());

        assert_eq!(replay_oldest.scrollback(), source_oldest.scrollback());
        assert_eq!(replay_oldest.contents(), source_oldest.contents());
        for row in 0..source.screen().size().0 {
            assert_eq!(
                replay_oldest.row_wrapped(row),
                source_oldest.row_wrapped(row),
                "soft-wrap state differs at row {row}"
            );
        }
        assert_eq!(
            replay.screen().cursor_position(),
            source.screen().cursor_position()
        );
    }

    #[test]
    fn test_semantic_snapshot_preserves_full_scrollback_row_after_narrow_resize() {
        let mut source = vt100::Parser::new(3, 12, 32);
        source.process(b"ABCDEFGHIJ\r\ntwo\r\nthree\r\nfour");
        resize_parser_preserving_state(&mut source, 3, 6);

        let replay = replay_snapshot(&source, 32);
        let replay_oldest = screen_at_oldest_scrollback(replay.screen());

        for (col, expected) in ["A", "B", "C", "D", "E", "F"].iter().enumerate() {
            assert_eq!(
                replay_oldest
                    .cell(0, col.try_into().unwrap())
                    .expect("first reflowed history row cell")
                    .contents(),
                *expected
            );
        }
        for (col, expected) in ["G", "H", "I", "J"].iter().enumerate() {
            assert_eq!(
                replay_oldest
                    .cell(1, col.try_into().unwrap())
                    .expect("second reflowed history row cell")
                    .contents(),
                *expected,
                "old-width history suffix was lost at reflowed column {col}"
            );
        }
    }

    #[test]
    fn test_semantic_snapshot_preserves_scrollback_sgr_after_narrow_resize() {
        let mut source = vt100::Parser::new(3, 12, 32);
        source.process(b"\x1b[31mABCDEF\x1b[34mGHIJ\x1b[0m\r\ntwo\r\nthree\r\nfour");
        resize_parser_preserving_state(&mut source, 3, 6);

        let replay = replay_snapshot(&source, 32);
        let replay_oldest = screen_at_oldest_scrollback(replay.screen());

        for col in 0..6 {
            assert_eq!(
                replay_oldest
                    .cell(0, col)
                    .expect("red history cell")
                    .fgcolor(),
                vt100::Color::Idx(1),
                "red SGR attribute changed at first reflowed row column {col}"
            );
        }
        for col in 0..4 {
            assert_eq!(
                replay_oldest
                    .cell(1, col)
                    .expect("blue history cell")
                    .fgcolor(),
                vt100::Color::Idx(4),
                "blue SGR attribute changed at second reflowed row column {col}"
            );
        }
    }

    #[test]
    fn test_semantic_snapshot_does_not_split_wide_glyph_at_reflow_boundary() {
        let mut source = vt100::Parser::new(3, 12, 32);
        source.process("abcde漢Z\r\ntwo\r\nthree\r\nfour".as_bytes());
        resize_parser_preserving_state(&mut source, 3, 6);

        let replay = replay_snapshot(&source, 32);
        let replay_oldest = screen_at_oldest_scrollback(replay.screen());

        assert_eq!(
            replay_oldest
                .cell(1, 0)
                .expect("wide history cell")
                .contents(),
            "漢"
        );
        assert!(
            replay_oldest
                .cell(1, 1)
                .expect("wide history continuation")
                .is_wide_continuation(),
            "wide glyph continuation must remain adjacent after reflow"
        );
        assert_eq!(
            replay_oldest
                .cell(1, 2)
                .expect("cell after wide history glyph")
                .contents(),
            "Z",
            "cell following a boundary-wide glyph must not be lost"
        );
    }

    #[test]
    fn test_semantic_snapshot_applies_history_limit_after_narrow_reflow() {
        let mut source = vt100::Parser::new(3, 12, 32);
        source.process(b"ABCDEFGHIJ\r\nKLMNOPQRST\r\nthree\r\nfour\r\nfive");
        resize_parser_preserving_state(&mut source, 3, 6);

        let replay = replay_snapshot(&source, 3);
        let replay_oldest = screen_at_oldest_scrollback(replay.screen());

        assert_eq!(
            replay_oldest.scrollback(),
            3,
            "max_scrollback must bound reflowed physical history rows"
        );
        assert_eq!(
            replay_oldest
                .cell(0, 0)
                .expect("oldest retained physical history row")
                .contents(),
            "G",
            "the newest physical history rows must be retained after reflow"
        );
        assert_eq!(
            replay_oldest
                .cell(1, 0)
                .expect("first physical row from newest logical line")
                .contents(),
            "K"
        );
        assert_eq!(
            replay_oldest
                .cell(2, 0)
                .expect("second physical row from newest logical line")
                .contents(),
            "Q"
        );
    }

    #[test]
    fn test_semantic_snapshot_replays_wide_history_at_single_column() {
        let mut source = vt100::Parser::new(3, 4, 32);
        source.process("\x1b[31m漢\x1b[0mA\r\nx\r\ny\r\nz".as_bytes());
        resize_parser_preserving_state(&mut source, 3, 1);

        let snapshot = source.screen().snapshot_formatted(32);
        let replay = std::panic::catch_unwind(|| {
            let mut replay = vt100::Parser::new(3, 1, 32);
            replay.process(&snapshot);
            replay
        });

        assert!(
            replay.is_ok(),
            "a one-column snapshot must replay wide history without panicking"
        );
        let replay = replay.expect("one-column replay");
        let replay_oldest = screen_at_oldest_scrollback(replay.screen());
        let wide_cell = replay_oldest.cell(0, 0).expect("single-column wide cell");
        assert_eq!(wide_cell.contents(), "漢");
        assert_eq!(wide_cell.fgcolor(), vt100::Color::Idx(1));
        assert!(
            !wide_cell.is_wide(),
            "a wide glyph must use one effective cell in a one-column terminal"
        );
        assert_eq!(
            replay_oldest
                .cell(1, 0)
                .expect("ASCII cell following wide history")
                .contents(),
            "A",
            "the ASCII cell following a collapsed wide glyph must be retained"
        );
    }

    #[test]
    fn test_semantic_snapshot_normalizes_zero_terminal_size() {
        let result = std::panic::catch_unwind(|| {
            let mut source = vt100::Parser::new(0, 0, 8);
            assert_eq!(source.screen().size(), (1, 1));
            source.process(b"A");
            source.screen_mut().set_size(0, 0);
            assert_eq!(source.screen().size(), (1, 1));

            let snapshot = source.screen().snapshot_formatted(8);
            let mut replay = vt100::Parser::new(0, 0, 8);
            replay.process(&snapshot);
            replay
        });

        assert!(
            result.is_ok(),
            "zero-sized parser input must normalize and snapshot without panicking or stalling"
        );
        assert_eq!(
            result
                .expect("normalized zero-sized replay")
                .screen()
                .size(),
            (1, 1)
        );
    }

    #[test]
    fn test_semantic_snapshot_round_trips_active_alternate_screen_and_restore_state() {
        let mut source = vt100::Parser::new(3, 10, 32);
        source.process(b"\x1b[?1h\x1b[?2004h\x1b[?1002h\x1b[?1006h\x1b=\x1b[?25l");
        source.process(b"\x1b[32mPRIMARY\r\n$ \x1b[2;5H");
        source.process(b"\x1b[?1049h\x1b[34mALT\x1b[2;3H@");

        let mut replay = replay_snapshot(&source, 32);
        assert!(replay.screen().alternate_screen());
        assert_eq!(replay.screen().contents(), source.screen().contents());
        assert_eq!(
            replay.screen().cursor_position(),
            source.screen().cursor_position()
        );
        assert_eq!(
            replay.screen().application_cursor(),
            source.screen().application_cursor()
        );
        assert_eq!(
            replay.screen().application_keypad(),
            source.screen().application_keypad()
        );
        assert_eq!(
            replay.screen().bracketed_paste(),
            source.screen().bracketed_paste()
        );
        assert_eq!(
            replay.screen().mouse_protocol_mode(),
            source.screen().mouse_protocol_mode()
        );
        assert_eq!(
            replay.screen().mouse_protocol_mode(),
            vt100::MouseProtocolMode::ButtonMotion
        );
        assert_eq!(
            replay.screen().mouse_protocol_encoding(),
            source.screen().mouse_protocol_encoding()
        );
        assert_eq!(
            replay.screen().mouse_protocol_encoding(),
            vt100::MouseProtocolEncoding::Sgr
        );
        assert_eq!(replay.screen().hide_cursor(), source.screen().hide_cursor());

        source.process(b"\x1b[?1049l");
        replay.process(b"\x1b[?1049l");
        assert!(!replay.screen().alternate_screen());
        assert_eq!(replay.screen().contents(), source.screen().contents());
        assert_eq!(
            replay.screen().cursor_position(),
            source.screen().cursor_position(),
            "the saved primary cursor must survive alternate-screen replay"
        );
        assert_eq!(replay.screen().fgcolor(), source.screen().fgcolor());
    }

    #[test]
    fn test_semantic_snapshot_preserves_saved_cursor_and_attributes_for_continuation() {
        let mut source = vt100::Parser::new(4, 12, 32);
        source.process(b"\x1b[2;4H\x1b[31;1mS\x1b7");
        source.process(b"\x1b[4;9H\x1b[34mC");
        let mut replay = replay_snapshot(&source, 32);

        source.process(b"\x1b8R");
        replay.process(b"\x1b8R");

        assert_eq!(replay.screen().contents(), source.screen().contents());
        assert_eq!(
            replay.screen().cursor_position(),
            source.screen().cursor_position()
        );
        assert_eq!(replay.screen().fgcolor(), source.screen().fgcolor());
        assert_eq!(replay.screen().bold(), source.screen().bold());
        assert_eq!(
            replay.screen().cell(1, 4).expect("restored cell").fgcolor(),
            source.screen().cell(1, 4).expect("restored cell").fgcolor()
        );

        let mut pending_source = vt100::Parser::new(3, 4, 8);
        pending_source.process(b"abcd\x1b7\x1b[3;1HC");
        let mut pending_replay = replay_snapshot(&pending_source, 8);
        pending_source.process(b"\x1b8X");
        pending_replay.process(b"\x1b8X");
        assert_eq!(
            pending_replay.screen().contents(),
            pending_source.screen().contents(),
            "a saved pending-wrap cursor must wrap the next output after replay"
        );
        assert_eq!(
            pending_replay.screen().cursor_position(),
            pending_source.screen().cursor_position()
        );
        assert_eq!(
            pending_replay.screen().row_wrapped(0),
            pending_source.screen().row_wrapped(0)
        );
    }

    #[test]
    fn test_semantic_snapshot_preserves_reachable_blank_pending_cursor_continuation() {
        // T-165 / FR-003p: this is the reachable compound state identified by
        // review. A stricter assertion that ESC8 must also restore the distinct
        // outer ESC7 state was RED (exit 101): terminal byte streams have only
        // one active-buffer saved-cursor slot, so reconstructing a blank
        // pending-wrap cursor consumes that slot. Phase 16A therefore requires
        // exact current-frame and printable-continuation fidelity here, while
        // the representable saved-state contract remains covered above.
        let mut source = vt100::Parser::new(3, 4, 8);
        source.process(b"\x1b[1;2H\x1b[31m\x1b7\x1b[3;1H\x1b[34mABCD\x1b[S");

        assert_eq!(source.screen().cursor_position(), (2, 4));
        assert_eq!(source.screen().fgcolor(), vt100::Color::Idx(4));
        assert!(!source
            .screen()
            .cell(2, 3)
            .expect("blank pending cell")
            .has_contents());

        let mut replay = replay_snapshot(&source, 8);
        assert_eq!(replay.screen().contents(), source.screen().contents());
        assert_eq!(
            replay.screen().cursor_position(),
            source.screen().cursor_position()
        );
        assert_eq!(replay.screen().fgcolor(), source.screen().fgcolor());
        for row in 0..source.screen().size().0 {
            for col in 0..source.screen().size().1 {
                assert_eq!(
                    replay.screen().cell(row, col),
                    source.screen().cell(row, col),
                    "current-frame cell differs at ({row}, {col})"
                );
            }
        }
        assert!(!replay
            .screen()
            .cell(2, 3)
            .expect("replayed blank pending cell")
            .has_contents());

        source.process(b"X");
        replay.process(b"X");
        assert_eq!(replay.screen().contents(), source.screen().contents());
        assert_eq!(
            replay.screen().cursor_position(),
            source.screen().cursor_position()
        );
        for row in 0..source.screen().size().0 {
            assert_eq!(
                replay.screen().row_wrapped(row),
                source.screen().row_wrapped(row),
                "printable continuation wrap differs at row {row}"
            );
        }
        let source_oldest = screen_at_oldest_scrollback(source.screen());
        let replay_oldest = screen_at_oldest_scrollback(replay.screen());
        assert_eq!(replay_oldest.scrollback(), source_oldest.scrollback());
        assert_eq!(
            replay_oldest.contents_formatted(),
            source_oldest.contents_formatted(),
            "printable continuation must preserve bounded history and cell attributes"
        );
    }

    #[test]
    fn test_semantic_snapshot_preserves_top_anchored_partial_region_history() {
        let mut source = vt100::Parser::new(4, 8, 32);
        source.process(b"one\r\ntwo\r\nthree\r\nstatus");
        source.process(b"\x1b[1;3r\x1b[3;1H\r\n\x1b[r");

        assert_eq!(source.screen().contents(), "two\nthree\n\nstatus");
        let oldest = screen_at_oldest_scrollback(source.screen());
        assert_eq!(oldest.scrollback(), 1);

        let replay = replay_snapshot(&source, 32);
        let replay_oldest = screen_at_oldest_scrollback(replay.screen());
        assert_eq!(replay_oldest.scrollback(), 1);
        assert_eq!(replay_oldest.contents(), oldest.contents());
        assert_eq!(replay.screen().contents(), source.screen().contents());

        let mut explicit_scroll = vt100::Parser::new(4, 8, 32);
        explicit_scroll.process(b"one\r\ntwo\r\nthree\r\nstatus\x1b[1;3r\x1b[1S");
        assert_eq!(
            explicit_scroll.screen().contents(),
            source.screen().contents()
        );
        assert_eq!(
            screen_at_oldest_scrollback(explicit_scroll.screen()).scrollback(),
            0,
            "explicit partial-region scroll must retain its existing no-history behavior"
        );
    }

    #[test]
    fn test_semantic_snapshot_preserves_scroll_region_for_lf_continuation() {
        let mut source = vt100::Parser::new(5, 8, 32);
        source.process(b"one\r\ntwo\r\nthree\r\nfour\r\nfive");
        source.process(b"\x1b[2;4r\x1b[4;1H");
        let mut replay = replay_snapshot(&source, 32);

        source.process(b"\nX");
        replay.process(b"\nX");

        assert_eq!(screen_at_oldest_scrollback(source.screen()).scrollback(), 0);
        assert_eq!(screen_at_oldest_scrollback(replay.screen()).scrollback(), 0);
        assert_eq!(replay.screen().contents(), source.screen().contents());
        assert_eq!(
            replay.screen().cursor_position(),
            source.screen().cursor_position()
        );
    }

    #[test]
    fn test_semantic_snapshot_preserves_origin_mode_for_relative_cup_continuation() {
        let mut source = vt100::Parser::new(5, 8, 32);
        source.process(b"\x1b[2;4r\x1b[?6h\x1b[2;3HX");
        let mut replay = replay_snapshot(&source, 32);

        source.process(b"\x1b[1;1HZ");
        replay.process(b"\x1b[1;1HZ");

        assert_eq!(replay.screen().contents(), source.screen().contents());
        assert_eq!(
            replay.screen().cursor_position(),
            source.screen().cursor_position()
        );
        assert_eq!(
            replay
                .screen()
                .cell(1, 0)
                .expect("origin-relative cell")
                .contents(),
            "Z"
        );
    }

    #[test]
    fn test_semantic_snapshot_preserves_bounded_normal_history_and_alternate_continuation() {
        let mut source = vt100::Parser::new(4, 10, 32);
        for line in 1..=8 {
            source.process(format!("normal-{line}\r\n").as_bytes());
        }
        source.process(b"\x1b[?1049h");
        source.process(b"\x1b[2;3r\x1b[?6h\x1b[2;2H\x1b[35mS\x1b7");
        source.process(b"\x1b[1;4H\x1b[36mC");

        let snapshot = source.screen().snapshot_formatted(3);
        let mut replay = vt100::Parser::new(4, 10, 3);
        replay.process(&snapshot);

        source.process(b"\x1b8R\nN");
        replay.process(b"\x1b8R\nN");
        source.process(b"\x1b[3J");
        replay.process(b"\x1b[3J");
        assert!(replay.screen().alternate_screen());
        assert_eq!(replay.screen().contents(), source.screen().contents());
        assert_eq!(
            replay.screen().cursor_position(),
            source.screen().cursor_position()
        );
        assert_eq!(replay.screen().fgcolor(), source.screen().fgcolor());

        source.process(b"\x1b[?1049l");
        replay.process(b"\x1b[?1049l");
        let source_primary = screen_at_oldest_scrollback(source.screen());
        let replay_primary = screen_at_oldest_scrollback(replay.screen());
        assert_eq!(replay_primary.scrollback(), 3);
        let mut expected_primary = source_primary.clone();
        expected_primary.set_scrollback(3);
        assert_eq!(replay_primary.contents(), expected_primary.contents());
        assert_eq!(
            replay.screen().cursor_position(),
            source.screen().cursor_position()
        );
    }

    #[test]
    fn unchanged_snapshot_only_allocates_the_returned_bytes() {
        let _pty_guard = lock_pty_test();
        let mut pane = test_pane_with_rows("idle-snapshot", 6, sleep_command("60"));
        for line in 0..600 {
            pane.process_bytes(format!("\x1b[36mhistory-{line:04}\x1b[0m\r\n").as_bytes());
        }
        let expected = pane.snapshot_bytes();
        let before = crate::test_util::thread_allocations();
        let repeated = pane.snapshot_bytes();
        let allocations = crate::test_util::thread_allocations().wrapping_sub(before);
        assert_eq!(repeated, expected);
        assert!(
            allocations <= 2,
            "unchanged snapshot allocated {allocations} times"
        );

        // Output (including an unfinished escape) and resize must both replace
        // the serialized state even when the PTY emits nothing after resize.
        pane.process_bytes(b"changed\x1b[");
        let changed = pane.snapshot_bytes();
        assert_ne!(changed, expected);
        assert!(changed.ends_with(b"\x1b["));
        pane.process_bytes(b"31mred");
        let _ = pane.snapshot_bytes();
        pane.resize(40, 8).unwrap();
        assert_eq!(
            pane.snapshot_bytes(),
            pane.screen()
                .snapshot_formatted(SNAPSHOT_SCROLLBACK_REPLAY_LIMIT)
        );
    }

    #[test]
    fn test_snapshot_bytes_preserves_boundary_scrollback_line() {
        let _pty_guard = lock_pty_test();
        let mut pane = test_pane_with_rows("test-boundary", 6, sleep_command("60"));

        for line in 1..=18 {
            pane.process_bytes(format!("line-{line:02}\r\n").as_bytes());
        }

        let snapshot = String::from_utf8_lossy(&pane.snapshot_bytes()).into_owned();

        assert!(
            snapshot.contains("line-13"),
            "snapshot should include the boundary scrollback line; got: {snapshot:?}"
        );
    }

    #[test]
    fn test_pane_snapshot_bounds_parsed_history_at_replay_limit() {
        let _pty_guard = lock_pty_test();
        let mut pane = test_pane_with_rows("test-parsed-history-bound", 3, sleep_command("60"));

        // Three rows plus 5,000 additional CRLF advances produce 5,001
        // historical rows. Parsed history must evict the first one at the
        // snapshot replay boundary.
        for line in 1..=SNAPSHOT_SCROLLBACK_REPLAY_LIMIT + 3 {
            pane.process_bytes(format!("line-{line:04}\r\n").as_bytes());
        }

        let source_oldest = screen_at_oldest_scrollback(pane.screen());
        assert_eq!(
            source_oldest.scrollback(),
            SNAPSHOT_SCROLLBACK_REPLAY_LIMIT,
            "Pane parsed history must be bounded at the snapshot replay limit"
        );
        let mut replay = vt100::Parser::new(3, 80, SNAPSHOT_SCROLLBACK_REPLAY_LIMIT);
        replay.process(&pane.snapshot_bytes());
        let replay_oldest = screen_at_oldest_scrollback(replay.screen());
        assert_eq!(replay_oldest.scrollback(), SNAPSHOT_SCROLLBACK_REPLAY_LIMIT);
        let oldest_contents = replay_oldest.contents();
        assert!(
            oldest_contents.contains("line-0002"),
            "snapshot must retain the oldest line inside the 5,000-line boundary: {oldest_contents:?}"
        );
        assert!(
            !oldest_contents.contains("line-0001"),
            "snapshot must not retain the line immediately before the boundary: {oldest_contents:?}"
        );

        let _ = pane.kill();
    }

    #[test]
    fn test_snapshot_bytes_uses_visible_rows_for_scrollback_overlap() {
        let _pty_guard = lock_pty_test();
        let mut pane = test_pane_with_rows("test-visible-overlap", 6, sleep_command("60"));

        for line in 1..=18 {
            pane.process_bytes(format!("line-{line:02}\r\n").as_bytes());
        }
        pane.process_bytes(b"\x1b[2;1H");

        let snapshot = String::from_utf8_lossy(&pane.snapshot_bytes()).into_owned();
        let repeated_visible_line = snapshot.matches("line-14").count();

        assert_eq!(
            repeated_visible_line, 1,
            "snapshot should not replay visible scrollback lines when cursor moves; got: {snapshot:?}"
        );
    }

    /// Issue #4095: a PTY read can end inside an escape sequence. The parser
    /// keeps that prefix pending, so a snapshot taken right there must carry
    /// the prefix verbatim; otherwise a client that resets to the snapshot
    /// prints the remainder of the sequence (`A`, `K`, ...) as text and its
    /// cursor drifts away from the pane's.
    #[test]
    fn test_snapshot_bytes_carries_unterminated_escape_sequence_prefix() {
        let _pty_guard = lock_pty_test();
        let mut pane = test_pane_with_rows("test-escape-tail", 6, sleep_command("60"));
        pane.process_bytes(
            "tool output\r\n✻ Frosting…\r\n  Tip: Use /clear\x1b[2K\x1b[1".as_bytes(),
        );

        let snapshot = pane.snapshot_bytes();
        assert!(
            snapshot.ends_with(b"\x1b[1"),
            "snapshot must end with the pending escape prefix; got tail {:?}",
            String::from_utf8_lossy(&snapshot[snapshot.len().saturating_sub(12)..])
        );

        let mut replay = vt100::Parser::new(6, 80, SNAPSHOT_SCROLLBACK_REPLAY_LIMIT);
        replay.process(&snapshot);
        let rest = "A\x1b[2K\x1b[G✢ Frosting…\r\n  Tip: next".as_bytes();
        pane.process_bytes(rest);
        replay.process(rest);
        assert_eq!(replay.screen().contents(), pane.screen().contents());
        assert_eq!(
            replay.screen().cursor_position(),
            pane.screen().cursor_position()
        );
        assert!(
            !pane.snapshot_bytes().ends_with(b"Tip: next"),
            "a completed stream leaves no pending prefix"
        );
    }

    #[test]
    fn test_snapshot_bytes_carries_incomplete_utf8_scalar_across_owner_output() {
        let _pty_guard = lock_pty_test();
        let mut pane = test_pane_with_rows("test-utf8-tail", 6, sleep_command("60"));
        pane.process_owner_output(b"before \xf0");
        pane.process_owner_output(b"\x9f\xa6");

        let snapshot = pane.snapshot_bytes();
        assert!(
            snapshot.ends_with(b"\xf0\x9f\xa6"),
            "snapshot must carry the pending UTF-8 scalar prefix"
        );
        let mut replay = vt100::Parser::new(6, 80, SNAPSHOT_SCROLLBACK_REPLAY_LIMIT);
        replay.process(&snapshot);
        let continuation = pane.process_owner_output(b"\x80 after");
        replay.process(&continuation.data);

        assert_eq!(pane.screen().contents(), "before 🦀 after");
        assert_eq!(replay.screen().contents(), pane.screen().contents());
        assert_eq!(
            replay.screen().cursor_position(),
            pane.screen().cursor_position()
        );
        assert_eq!(
            pane.snapshot_bytes(),
            pane.screen()
                .snapshot_formatted(SNAPSHOT_SCROLLBACK_REPLAY_LIMIT)
        );
        let _ = pane.kill();
    }

    #[test]
    fn undecodable_bytes_take_a_cell_like_in_the_page() {
        let mut parser = vt100::Parser::new(2, 20, 0);
        parser.process(b"a\xffb\xef\xbf\xbdc");
        assert_eq!(parser.screen().contents(), "a\u{fffd}b\u{fffd}c");
    }

    #[test]
    fn test_snapshot_bytes_preserves_overlong_osc_context() {
        #[derive(Default)]
        struct ReplayCallbacks {
            side_effects: usize,
        }
        impl vt100::Callbacks for ReplayCallbacks {
            fn set_window_title(&mut self, _: &mut vt100::Screen, _: &[u8]) {
                self.side_effects += 1;
            }
            fn copy_to_clipboard(&mut self, _: &mut vt100::Screen, _: &[u8], _: &[u8]) {
                self.side_effects += 1;
            }
        }

        let _pty_guard = lock_pty_test();
        let mut pane = test_pane_with_rows("test-osc-tail", 6, sleep_command("60"));
        for terminator in [b"\x07".as_slice(), b"\x18", b"\x1a", b"\x1b\\"] {
            pane.process_owner_output(b"\x1bc before \x1b]0;");
            pane.process_owner_output(&vec![b'x'; MAX_INCOMPLETE_OUTPUT_TAIL + 1]);
            // Overflow again mid-scalar, preserving the streaming decoder prefix.
            let mut overflow = vec![b'x'; MAX_INCOMPLETE_OUTPUT_TAIL + 1];
            overflow.push(0xf0);
            pane.process_owner_output(&overflow);
            assert!(pane.snapshot_bytes().ends_with(b"\xf0"));
            pane.process_owner_output(b"\x9f\xa6\x80");
            pane.process_owner_output(&vec![b'x'; MAX_INCOMPLETE_OUTPUT_TAIL + 1]);
            // A bare OSC introducer would turn this payload into a title command.
            pane.process_owner_output(b"2;title\xf0\x9f\xa6");
            assert!(pane.incomplete_output_tail.len() <= MAX_INCOMPLETE_OUTPUT_TAIL);
            let mut replay = vt100::Parser::new_with_callbacks(
                6,
                80,
                SNAPSHOT_SCROLLBACK_REPLAY_LIMIT,
                ReplayCallbacks::default(),
            );
            replay.process(&pane.snapshot_bytes());
            let rest = [b"\x80".as_slice(), terminator, b" after"].concat();
            replay.process(&pane.process_owner_output(&rest).data);
            assert_eq!(pane.screen().contents(), " before  after");
            assert_eq!(replay.screen().contents(), pane.screen().contents());
            assert_eq!(
                replay.screen().cursor_position(),
                pane.screen().cursor_position()
            );
            assert_eq!(replay.callbacks().side_effects, 0);
            // A snapshot after termination must not re-enter the discarded OSC.
            replay.process(&pane.snapshot_bytes());
            replay.process(&pane.process_owner_output(" 🦀".as_bytes()).data);
            assert_eq!(replay.screen().contents(), pane.screen().contents());
            assert!(pane.incomplete_output_tail.is_empty());
        }
        let _ = pane.kill();
    }

    #[test]
    fn test_snapshot_bytes_preserves_overlong_apc_context() {
        let _pty_guard = lock_pty_test();
        let mut pane = test_pane_with_rows("test-apc-tail", 6, sleep_command("60"));
        for terminator in [b"\x18".as_slice(), b"\x1a", b"\x1b\\"] {
            pane.process_owner_output(b"\x1bc before \x1b_");
            pane.process_owner_output(&vec![b'x'; MAX_INCOMPLETE_OUTPUT_TAIL + 1]);
            // The new scalar starts only after the ASCII payload overflowed.
            pane.process_owner_output(b"\xf0");
            assert!(pane.snapshot_bytes().ends_with(b"\xf0"));
            pane.process_owner_output(b"\x9f\xa6");
            assert!(pane.snapshot_bytes().ends_with(b"\xf0\x9f\xa6"));
            assert!(pane.incomplete_output_tail.len() <= MAX_INCOMPLETE_OUTPUT_TAIL);
            let mut replay = vt100::Parser::new(6, 80, SNAPSHOT_SCROLLBACK_REPLAY_LIMIT);
            replay.process(&pane.snapshot_bytes());
            replay.process(&pane.process_owner_output(b"\x80\x07").data);
            assert_eq!(replay.screen().contents(), pane.screen().contents());
            // BEL is payload in APC; a later snapshot must still hide its body.
            replay.process(&pane.snapshot_bytes());
            let rest = [b"hidden".as_slice(), terminator, b" after"].concat();
            replay.process(&pane.process_owner_output(&rest).data);
            assert_eq!(pane.screen().contents(), " before  after");
            assert_eq!(replay.screen().contents(), pane.screen().contents());
            assert_eq!(
                replay.screen().cursor_position(),
                pane.screen().cursor_position()
            );
            assert!(pane.incomplete_output_tail.is_empty());
            replay.process(&pane.snapshot_bytes());
            replay.process(&pane.process_owner_output(" 🦀".as_bytes()).data);
            assert_eq!(replay.screen().contents(), pane.screen().contents());
        }
        let _ = pane.kill();
    }

    /// Held output joins into one report, but never across a position that
    /// somebody took a snapshot at: the client skips what the snapshot holds by
    /// the position a report ends at.
    #[test]
    fn held_output_splits_where_a_snapshot_was_taken() {
        let _pty_guard = lock_pty_test();
        let mut pane = test_pane_with_rows("held-output", 4, sleep_command("60"));
        let hold = |pane: &mut Pane, bytes: &[u8]| {
            let data = pane.process_owner_output(bytes).data;
            pane.hold_output(data, 8)
        };
        assert_eq!(hold(&mut pane, b"ab"), 2);
        assert_eq!(hold(&mut pane, b"cd"), 4);
        let shown = pane.output_seq();
        assert_eq!(hold(&mut pane, b"ef"), 6);
        assert_eq!(hold(&mut pane, b"gh"), 8);
        // A part stays within the limit.
        assert_eq!(hold(&mut pane, b"0123456"), 15);
        let held = pane.take_held_output();
        let bytes: Vec<_> = held.iter().map(|(_, data)| data.as_slice()).collect();
        assert_eq!(bytes, [&b"abcd"[..], b"efgh", b"0123456"]);
        assert_eq!(held[0].0, shown);
        assert!(held.windows(2).all(|pair| pair[0].0 < pair[1].0));
        assert_eq!(held[2].0, pane.output_seq());
        assert!(pane.take_held_output().is_empty());
        let _ = pane.kill();
    }

    /// Escape sequences that are no query pass in one piece. What the page gets
    /// and what the terminal answers does not depend on how the PTY cuts them.
    #[test]
    fn owner_output_is_the_same_however_it_is_cut() {
        let _pty_guard = lock_pty_test();
        let stream: &[u8] =
            b"\x1b[?2026h\x1b[2;1H\x1b[1m\x1b[38;2;9;9;9mWork\x1b[6nin\x1b[0m\x1b[K\
            \x1b]0;title\x07\x1b]10;?\x1b\\x\x1b]10;?\x1b[5n\x1b[?2026$p\x1b[?2026$q\x1b\x1b[c\
            \x1b[>0c\x1b]11;red\x1b\\\x1b]11;?\x07end\
            \x1b]10;?\x1b]11;?\x07\x1b[?2026l\x1b[";
        let run = |size: usize| {
            let mut pane = test_pane_with_rows("owner-output-cut", 4, sleep_command("60"));
            let (mut data, mut replies) = (Vec::new(), Vec::new());
            for chunk in stream.chunks(size) {
                let output = pane.process_owner_output(chunk);
                data.extend(output.data);
                replies.extend(output.replies);
            }
            data.extend(pane.finish_owner_output());
            let screen = pane.screen().contents_formatted();
            let _ = pane.kill();
            let replies: Vec<_> = replies.iter().map(|reply| format!("{reply:?}")).collect();
            (data, screen, replies)
        };
        let whole = run(stream.len());
        // Each whole query is answered, except for the background once the
        // program has set it. Nothing else is.
        assert_eq!(whole.2.len(), 6, "{:?}", whole.2);
        for size in [1, 2, 3, 5, 11] {
            assert_eq!(run(size), whole, "cut every {size} bytes");
        }
    }

    /// Issue #4095: a restarted window reuses its id but gets a fresh pane.
    /// Its first chunks must sort after any snapshot of the previous pane, or
    /// the client queue would discard them as already-covered output.
    #[test]
    fn test_output_seq_is_monotonic_across_panes() {
        let _pty_guard = lock_pty_test();
        let mut first = test_pane_with_rows("test-seq-first", 4, sleep_command("60"));
        let mut second = test_pane_with_rows("test-seq-second", 4, sleep_command("60"));
        first.process_bytes(b"one");
        let first_seq = first.output_seq();
        second.process_bytes(b"two");
        first.process_bytes(b"three");
        assert!(first_seq > 0);
        assert!(second.output_seq() > first_seq);
        assert!(first.output_seq() > second.output_seq());
        let _ = first.kill();
        let _ = second.kill();
    }

    #[test]
    fn owner_output_consumes_startup_queries_across_pty_reads() {
        let _pty_guard = lock_pty_test();
        let mut pane = test_pane_with_rows("owner-startup-queries", 6, sleep_command("60"));
        for (query, reply) in [
            (b"\x1b[c".as_slice(), TerminalReply::PrimaryDeviceAttributes),
            (b"\x1b[0c", TerminalReply::PrimaryDeviceAttributes),
            (b"\x1b[>c", TerminalReply::SecondaryDeviceAttributes),
            (b"\x1b[>0c", TerminalReply::SecondaryDeviceAttributes),
            (b"\x1b[5n", TerminalReply::DeviceStatus),
            (b"\x1b[?2026$p", TerminalReply::SynchronizedOutputMode),
            (b"\x1b]10;?\x07", TerminalReply::ForegroundColor),
            (b"\x1b]11;?\x1b\\", TerminalReply::BackgroundColor),
        ] {
            // Every byte arrives separately, including the two-byte OSC
            // terminator. A snapshot between reads must not expose a prefix.
            for byte in &query[..query.len() - 1] {
                let output = pane.process_owner_output(&[*byte]);
                assert!(output.data.is_empty());
                assert!(output.replies.is_empty());
            }
            assert!(!pane.snapshot_bytes().ends_with(b"\x1b"));
            let output = pane.process_owner_output(&query[query.len() - 1..]);
            assert_eq!(output.data, b"\x18", "query {query:?}");
            assert_eq!(output.replies, [reply], "query {query:?}");
        }

        // Setting that mode looks like the query until its last byte.
        let update = b"\x1b[?2026hX\x1b[?2026l";
        let output = pane.process_owner_output(update);
        assert_eq!(output.data, update);
        assert!(output.replies.is_empty());

        // A lone ESC at the end of an OSC may start a new query instead
        // of terminating that OSC with ST.
        let interrupted = pane.process_owner_output(b"\x1b]11;?\x1b[cX");
        assert_eq!(interrupted.data, b"\x1b]11;?\x18X");
        assert_eq!(
            interrupted.replies,
            [TerminalReply::PrimaryDeviceAttributes]
        );

        let custom = b"\x1b]11;#ffaa00\x07\x1b]11;?\x07";
        let output = pane.process_owner_output(custom);
        assert_eq!(output.data, custom);
        assert!(output.replies.is_empty());
        let restored = pane.process_owner_output(b"\x1b]111\x07\x1b]11;?\x07");
        assert_eq!(restored.data, b"\x1b]111\x07\x18");
        assert_eq!(restored.replies, [TerminalReply::BackgroundColor]);
    }

    #[test]
    fn owner_output_consumes_each_split_cursor_query_at_its_actual_cursor() {
        let _pty_guard = lock_pty_test();
        let mut pane = test_pane_with_rows("owner-cursor-query", 6, sleep_command("60"));
        for split in 0..=CURSOR_POSITION_QUERY.len() {
            pane.process_owner_output(b"\x1b[4;8H");
            let first = pane.process_owner_output(&CURSOR_POSITION_QUERY[..split]);
            if split < CURSOR_POSITION_QUERY.len() {
                assert!(first.data.is_empty());
            }
            if (1..CURSOR_POSITION_QUERY.len()).contains(&split) {
                assert!(first.replies.is_empty());
                assert!(!pane
                    .snapshot_bytes()
                    .ends_with(&CURSOR_POSITION_QUERY[..split]));
            }
            let second = pane.process_owner_output(&CURSOR_POSITION_QUERY[split..]);
            let displayed: Vec<_> = first.data.into_iter().chain(second.data).collect();
            assert_eq!(displayed, b"\x18");
            let reports: Vec<_> = first.replies.into_iter().chain(second.replies).collect();
            assert_eq!(
                reports,
                vec![TerminalReply::CursorPosition(
                    CursorPositionReport::from_screen_position(3, 7)
                )]
            );
            let following = pane.process_owner_output(b"x");
            assert_eq!(following.data, b"x");
            assert!(following.replies.is_empty(), "a query is consumed once");
        }

        let output = pane.process_owner_output(b"\x1b[2;3H\x1b[6nabc\x1b[6n");
        assert_eq!(output.data, b"\x1b[2;3H\x18abc\x18");
        assert_eq!(
            output.replies,
            vec![
                TerminalReply::CursorPosition(CursorPositionReport::from_screen_position(1, 2)),
                TerminalReply::CursorPosition(CursorPositionReport::from_screen_position(1, 5)),
            ]
        );
        assert!(pane.process_owner_output(b"").replies.is_empty());

        // A new ESC aborts a preceding incomplete escape. Consuming its DSR
        // must also leave the public parser ready for the following text.
        for (original, expected) in [
            (b"\x1b\x1b[6nX".as_slice(), b"\x1b\x18X".as_slice()),
            (b"\x1b[\x1b[6nX".as_slice(), b"\x1b[\x18X".as_slice()),
        ] {
            pane.process_bytes(b"\x1bc");
            let output = pane.process_owner_output(original);
            assert_eq!(
                output.replies.len(),
                1,
                "the interrupted query remains owned"
            );
            assert_eq!(output.data, expected);
            let mut public = vt100::Parser::new(6, 80, 0);
            public.process(&output.data);
            assert_eq!(public.screen().contents(), "X");
            assert_eq!(public.screen().contents(), pane.screen().contents());
            assert_eq!(
                public.screen().cursor_position(),
                pane.screen().cursor_position()
            );
        }

        // Ordinary ANSI, UTF-8, OSC and queries not owned by this handler keep
        // their exact bytes, including arbitrary read boundaries.
        let original =
            "\x1b]0;title [6n\x07通常\x1b[31mred\x1b[0m\x1b[06n\x1b[?6n\x1b[6K".as_bytes();
        let mut displayed = Vec::new();
        for byte in original {
            let output = pane.process_owner_output(std::slice::from_ref(byte));
            displayed.extend(output.data);
            assert!(output.replies.is_empty());
            assert!(pane.query_prefix.len() < CURSOR_POSITION_QUERY.len());
        }
        assert_eq!(displayed, original);
        let partial = pane.process_owner_output(b"\x1b[6");
        assert!(partial.data.is_empty());
        assert!(partial.replies.is_empty());
        let before_eof = pane.output_seq();
        assert_eq!(pane.finish_owner_output(), b"\x1b[6");
        assert!(pane.output_seq() > before_eof);
        assert!(pane.finish_owner_output().is_empty());
        let _ = pane.kill();
    }

    #[test]
    fn test_incomplete_output_suffix_recognizes_sequence_shapes() {
        let cases: [(&[u8], &[u8]); 13] = [
            (b"plain text", b""),
            (b"text\x1b", b"\x1b"),
            (b"text\x1b[2", b"\x1b[2"),
            (b"text\x1b[2K", b""),
            (b"text\x1b[?25l\x1b[1", b"\x1b[1"),
            (b"text\x1b]0;title", b"\x1b]0;title"),
            (b"text\x1b]0;title\x07", b""),
            (b"text\x1b]0;title\x1b\\", b""),
            (b"text\x1b(", b"\x1b("),
            (b"text\x1b[2K\xf0\x9f", b"\xf0\x9f"),
            (b"text\x1b]0;title \xf0\x9f", b"\x1b]0;title \xf0\x9f"),
            (b"text\xf0\x90\x80\x80", b""),
            (b"text\xf0\x80", b""),
        ];
        for (input, expected) in cases {
            assert_eq!(
                incomplete_output_suffix(input),
                expected,
                "input {:?}",
                String::from_utf8_lossy(input)
            );
        }
    }

    #[test]
    fn test_pane_read_output_through_vt100() {
        let _pty_guard = lock_pty_test();
        let pane = test_pane("test-3", echo_command("vt100-test"));
        answer_cursor_position_query(pane.pty());

        let reader = pane.reader().expect("reader failed");
        let output = read_until_contains(reader, "vt100-test").expect("read failed");
        let text = String::from_utf8_lossy(&output);
        assert!(
            text.contains("vt100-test"),
            "Expected 'vt100-test' in: {text}"
        );
    }

    #[test]
    fn test_pane_write_input() {
        let _pty_guard = lock_pty_test();
        let pane = test_pane("test-4", stdin_echo_command());
        answer_cursor_position_query(pane.pty());

        let reader = pane.reader().expect("reader failed");
        pane.write_input(b"pane-input\n").expect("write failed");
        let output = read_until_contains(reader, "pane-input").expect("read failed");
        let text = String::from_utf8_lossy(&output);
        assert!(
            text.contains("pane-input"),
            "Expected 'pane-input' in: {text}"
        );
    }

    #[test]
    fn a_final_snapshot_keeps_the_screen_and_drops_what_the_program_asked_for() {
        let _pty_guard = lock_pty_test();
        let mut pane = test_pane_with_rows("ended-in-mouse-mode", 4, sleep_command("60"));
        pane.process_bytes(b"\x1b[?1049h\x1b[?1003h\x1b[?1006h\x1b[?2004h\x1b[?1h\x1b=last screen");
        // An escape the program never finished.
        pane.process_bytes(b"\x1b[3");
        let mut page = vt100::Parser::new(4, 80, 0);
        page.process(&pane.final_snapshot_bytes());
        let screen = page.screen();
        assert_eq!(screen.contents(), "last screen");
        assert!(screen.alternate_screen());
        assert_eq!(screen.mouse_protocol_mode(), vt100::MouseProtocolMode::None);
        assert_eq!(
            screen.mouse_protocol_encoding(),
            vt100::MouseProtocolEncoding::Default
        );
        assert!(!screen.bracketed_paste());
        assert!(!screen.application_cursor());
        assert!(!screen.application_keypad());
        let _ = pane.kill();
    }

    #[test]
    fn test_pane_resize() {
        let _pty_guard = lock_pty_test();
        let mut pane = test_pane("test-5", sleep_command("60"));

        let pty = pane.shared_pty();
        pane.snapshot_bytes();
        pane.resize(80, 24).expect("first layout");
        assert!(pane.snapshot_cache.get().is_none());

        pane.resize(120, 48).expect("changed layout");
        assert_eq!(pane.screen().size(), (48, 120));
        let snapshot = pane.snapshot_bytes();
        pty.set_grok_prompt_readiness(GrokPromptReadiness::Visible);
        pane.resize(120, 48).expect("repeat layout");
        assert_eq!(pane.snapshot_cache.get(), Some(&snapshot));
        assert!(pty.ensure_grok_prompt_input_ready().is_ok());

        pty.resize(90, 30).expect("resize through shared master");
        assert!(pty.ensure_grok_prompt_input_ready().is_err());
        pane.resize(120, 48).expect("repair external resize");
        assert!(pty.resize_and_check_unchanged(120, 48).unwrap());
        assert!(pane.snapshot_cache.get().is_none());

        pty.release_descriptors();
        pane.resize(100, 40).expect("layout after release");
        assert_eq!(pane.screen().size(), (40, 100));
        let _ = pane.kill();
    }

    #[test]
    fn test_a_lower_window_keeps_the_newest_lines_and_the_history() {
        // Same rows as xterm.js: what is below the cursor goes, then the oldest.
        let replayed = |parser: &vt100::Parser| {
            let mut page = vt100::Parser::new(3, 20, 100);
            page.process(&parser.screen().snapshot_formatted(100));
            page.screen_mut().set_scrollback(usize::MAX);
            let oldest = page.screen().contents();
            page.screen_mut().set_scrollback(0);
            (
                oldest,
                page.screen().contents(),
                page.screen().cursor_position(),
            )
        };

        let mut full = vt100::Parser::new(6, 20, 100);
        full.process(b"one\r\ntwo\r\nthree\r\nfour\r\nfive\r\n$ ");
        resize_parser_preserving_state(&mut full, 3, 20);
        assert_eq!(full.screen().contents(), "four\nfive\n$ ");
        assert_eq!(
            replayed(&full),
            ("one\ntwo\nthree".into(), "four\nfive\n$ ".into(), (2, 2))
        );

        let mut short = vt100::Parser::new(6, 20, 100);
        short.process(b"one\r\n$ ");
        resize_parser_preserving_state(&mut short, 3, 20);
        assert_eq!(short.screen().contents(), "one\n$ ");
        assert_eq!(short.screen().cursor_position(), (1, 2));

        // A narrower window at the same time must not cut what it moves away.
        let mut both = vt100::Parser::new(3, 20, 100);
        both.process(b"a line of 16 col\r\nb\r\n$ ");
        resize_parser_preserving_state(&mut both, 2, 8);
        let snapshot = both.screen().snapshot_formatted(100);
        let mut wide = vt100::Parser::new(4, 8, 100);
        wide.process(&snapshot);
        assert_eq!(wide.screen().contents(), "a line of 16 col\nb\n$ ");
    }

    #[test]
    fn test_resize_parser_handles_wide_char_shrink_without_followup_panic() {
        let mut parser = vt100::Parser::new(1, 4, 0);
        parser.process("ab漢".as_bytes());

        resize_parser_preserving_state(&mut parser, 1, 3);

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            parser.process(b"\x1b[1;3H\x1b[K");
            parser.screen().contents()
        }));

        assert!(
            result.is_ok(),
            "shrinking after a trailing wide glyph must not panic on follow-up erase"
        );
        assert_eq!(parser.screen().size(), (1, 3));
    }

    #[test]
    fn test_resize_parser_drops_truncated_wide_glyph_from_snapshot() {
        let mut parser = vt100::Parser::new(2, 4, 0);
        parser.process("ab漢".as_bytes());

        resize_parser_preserving_state(&mut parser, 2, 3);

        let snapshot = parser.screen().contents();
        assert!(
            snapshot.starts_with("ab"),
            "snapshot should preserve visible prefix"
        );
        assert!(
            !snapshot.contains('漢'),
            "snapshot must drop a wide glyph that no longer fits in the narrower width"
        );
    }

    #[test]
    fn test_resize_parser_handles_release_panic_width_boundary() {
        let mut parser = vt100::Parser::new(1, 83, 0);
        let line = format!("{}漢", "a".repeat(81));
        parser.process(line.as_bytes());

        resize_parser_preserving_state(&mut parser, 1, 82);

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            parser.process(b"\x1b[1;82H\x1b[K");
            parser.screen().contents()
        }));

        assert!(
            result.is_ok(),
            "shrinking to 82 columns must not leave a wide glyph at index 81"
        );
        assert_eq!(parser.screen().size(), (1, 82));
    }

    #[test]
    fn test_resize_parser_preserves_alternate_screen_restore_state() {
        let mut parser = vt100::Parser::new(2, 4, 0);
        parser.process(b"sh\r\n$ ");
        assert_eq!(parser.screen().cursor_position(), (1, 2));

        parser.process(b"\x1b[?1049h");
        assert!(parser.screen().alternate_screen());
        parser.process("ab漢".as_bytes());

        resize_parser_preserving_state(&mut parser, 2, 3);

        assert!(
            parser.screen().alternate_screen(),
            "narrow resize must keep alternate-screen mode active until ?1049l"
        );
        parser.process(b"\x1b[?1049l");

        assert!(
            !parser.screen().alternate_screen(),
            "alternate-screen mode must clear only after ?1049l"
        );
        assert!(
            parser.screen().contents().contains("sh"),
            "restored primary grid should still contain the shell buffer"
        );
        assert_eq!(
            parser.screen().cursor_position(),
            (1, 2),
            "saved primary cursor must survive alternate-screen resize"
        );
    }

    #[test]
    fn test_resize_parser_preserves_row_attributes_when_truncating_wide_glyph() {
        let mut parser = vt100::Parser::new(1, 4, 0);
        parser.process("\x1b[31;44mab漢".as_bytes());

        resize_parser_preserving_state(&mut parser, 1, 3);

        let first = parser.screen().cell(0, 0).expect("cell 0");
        let second = parser.screen().cell(0, 1).expect("cell 1");
        let trailing = parser.screen().cell(0, 2).expect("cell 2");

        assert_eq!(first.contents(), "a");
        assert_eq!(second.contents(), "b");
        assert!(
            !trailing.has_contents(),
            "truncated wide glyph must be cleared"
        );

        for cell in [first, second, trailing] {
            assert_eq!(cell.fgcolor(), vt100::Color::Idx(1));
            assert_eq!(cell.bgcolor(), vt100::Color::Idx(4));
        }
    }

    #[test]
    fn test_pane_check_status_completed() {
        let _pty_guard = lock_pty_test();
        let mut pane = test_pane("test-6", success_command());
        answer_cursor_position_query(pane.pty());

        assert_eq!(pane.status(), &PaneStatus::Running);

        let mut completed = false;
        for _ in 0..50 {
            if let Ok(status) = pane.check_status() {
                if *status != PaneStatus::Running {
                    completed = true;
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(100));
        }

        assert!(completed, "Process should have completed");
        assert_eq!(pane.status(), &PaneStatus::Completed(0));
    }

    /// Issue #3341: `PaneStatus` collapses every failure to `Completed(1)`,
    /// so the real exit code has to survive somewhere else. Without it, a
    /// sudden agent death cannot be told apart from an ordinary error exit.
    #[test]
    fn check_status_keeps_the_real_exit_code() {
        let _pty_guard = lock_pty_test();
        let mut pane = test_pane("test-exit-code", exit_code_command(7));

        let exit = wait_for_exit(&mut pane);

        assert_eq!(exit.exit_code, 7, "the child's real exit code must survive");
        assert_eq!(exit.signal, None, "an exit code is not a signal death");
        assert_eq!(
            pane.status(),
            &PaneStatus::Completed(1),
            "the display-facing status contract must not change"
        );
    }

    /// Issue #3341: a clean `exit 0` is the case with no other evidence at
    /// all, so the receipt must be recorded for success too.
    #[test]
    fn check_status_keeps_a_clean_exit_receipt() {
        let _pty_guard = lock_pty_test();
        let mut pane = test_pane("test-exit-clean", success_command());

        let exit = wait_for_exit(&mut pane);

        assert_eq!(exit.exit_code, 0);
        assert_eq!(exit.signal, None);
        assert_eq!(pane.status(), &PaneStatus::Completed(0));
        assert!(
            exit.observed_at
                .elapsed()
                .is_ok_and(|since| since < Duration::from_secs(60)),
            "the receipt must carry when the exit was observed"
        );
    }

    /// Issue #3341: signal death is the hypothesis a clean `exit 0` rules
    /// out, so the signal name has to be distinguishable from exit code 1.
    #[cfg(unix)]
    #[test]
    fn check_status_keeps_the_terminating_signal_name() {
        let _pty_guard = lock_pty_test();
        let mut pane = test_pane("test-exit-signal", self_terminate_command());

        let exit = wait_for_exit(&mut pane);

        assert!(
            exit.signal.is_some(),
            "a signalled child must report its signal, got {exit:?}"
        );
    }

    /// Issue #3341: the exit receipt is captured exactly once, on the
    /// `Running` → exited transition, so repeated polling cannot overwrite it
    /// with a later observation time or duplicate the log record.
    #[test]
    fn check_status_captures_the_exit_receipt_once() {
        let _pty_guard = lock_pty_test();
        let mut pane = test_pane("test-exit-once", exit_code_command(3));

        let first = wait_for_exit(&mut pane);
        // test-hygiene: allow-short-duration lets the clock advance so a re-stamp would differ; no ordering depends on it
        std::thread::sleep(Duration::from_millis(20));
        let _ = pane.check_status();

        assert_eq!(
            pane.last_exit(),
            Some(&first),
            "re-polling a reaped pane must not re-stamp the receipt"
        );
    }

    /// Issue #3341: a `mark_error` pane never waited on the child, so it has
    /// no exit evidence and must not fabricate any.
    #[test]
    fn display_only_error_leaves_no_exit_receipt() {
        let _pty_guard = lock_pty_test();
        let mut pane = test_pane("test-exit-display-error", sleep_command("60"));
        pane.mark_error("display-only failure");

        assert_eq!(pane.last_exit(), None);
        let _ = pane.kill();
    }

    /// Issue #3341: the final screen tail is the only readable trace of what
    /// the agent was doing when it died. `compose_agent_error_detail` (#3274)
    /// keeps it for `Error` exits only; the shared extraction lives here so a
    /// clean `Stopped` exit can log it too.
    #[test]
    fn screen_tail_returns_trailing_non_empty_lines() {
        let _pty_guard = lock_pty_test();
        let mut pane = test_pane("test-exit-tail", sleep_command("60"));
        pane.process_bytes(b"first\r\nsecond\r\n\r\nthird\r\n");

        assert_eq!(
            pane.screen_tail(2).as_deref(),
            Some("second third"),
            "blank rows must not consume the tail budget"
        );
        let _ = pane.kill();
    }

    #[test]
    fn screen_tail_text_preserves_the_requested_separator() {
        let screen = "first\n  second  \n\n third\n";
        assert_eq!(
            super::screen_tail_text(screen, 2, "\n").as_deref(),
            Some("second\nthird")
        );
        assert_eq!(
            super::screen_tail_text(screen, 2, " ").as_deref(),
            Some("second third")
        );
    }

    /// Issue #3341: gwt logged every `git` spawn but nothing at all for the
    /// agent PTY that matters most. A clean `exit 0` in particular reached no
    /// log line, and the final screen tail was kept only for `Error` exits, so
    /// there was nothing to read after a mid-turn death.
    #[test]
    fn child_exit_is_logged_with_the_receipt_and_screen_tail() {
        let _pty_guard = lock_pty_test();
        let capture = SummaryFieldCapture::default();
        let mut pane = test_pane("test-exit-log", success_command());
        pane.process_bytes(b"old output\r\nfirst\r\n second\r\n\r\nthird\r\n");

        {
            use tracing_subscriber::layer::SubscriberExt as _;
            let subscriber = tracing_subscriber::registry().with(capture.clone());
            tracing::subscriber::with_default(subscriber, || {
                let exit = wait_for_exit(&mut pane);
                assert!(exit.is_clean());
            });
        }

        assert_eq!(capture.field("kind").as_deref(), Some("agent"));
        assert_eq!(capture.field("phase").as_deref(), Some("end"));
        assert_eq!(capture.field("window_id").as_deref(), Some("test-exit-log"));
        assert_eq!(capture.field("exit_code").as_deref(), Some("0"));
        assert_eq!(capture.field("signal").as_deref(), Some("none"));
        assert_eq!(capture.field("success").as_deref(), Some("true"));
        assert!(
            capture
                .field("exited_at_unix_ms")
                .is_some_and(|value| value.parse::<u64>().is_ok_and(|millis| millis > 0)),
            "the exit record must carry when the exit was observed"
        );
        assert_eq!(
            capture.field("screen_tail").as_deref(),
            Some("first second third"),
            "a clean exit must still log the final screen tail"
        );
        assert_eq!(
            capture.count("exit_code"),
            1,
            "the exit must be logged exactly once"
        );
    }

    #[test]
    fn screen_tail_is_absent_for_a_blank_screen() {
        let _pty_guard = lock_pty_test();
        let pane = test_pane("test-exit-tail-blank", sleep_command("60"));

        assert_eq!(pane.screen_tail(3), None);
        let _ = pane.kill();
    }

    #[test]
    fn test_pane_mark_error() {
        let _pty_guard = lock_pty_test();
        let mut pane = test_pane("test-7", sleep_command("60"));

        pane.mark_error("test error");
        assert_eq!(pane.status(), &PaneStatus::Error("test error".to_string()));

        let _ = pane.kill();
    }

    #[test]
    fn test_pane_kill() {
        let _pty_guard = lock_pty_test();
        let pane = test_pane("test-8", sleep_command("60"));

        pane.kill().expect("kill should succeed");
    }

    #[test]
    fn test_pane_status_enum() {
        let running = PaneStatus::Running;
        let completed = PaneStatus::Completed(0);
        let error = PaneStatus::Error("fail".to_string());

        assert_eq!(running, PaneStatus::Running);
        assert_eq!(completed, PaneStatus::Completed(0));
        assert_ne!(PaneStatus::Completed(0), PaneStatus::Completed(1));
        assert_eq!(error, PaneStatus::Error("fail".to_string()));
    }

    /// PTY masters are the only terminals these tests open beyond the harness
    /// stdio, so the delta of this count is the `/dev/ptmx` count Issue #4142
    /// measures with `lsof`. Every PTY test in this binary holds
    /// [`lock_pty_test`], so the counts below are not raced by a sibling.
    #[cfg(unix)]
    fn open_tty_fds() -> usize {
        gwt_core::fd_limit::open_tty_fd_count().expect("unix exposes an fd table")
    }

    /// Poll `check_status` until the child is reaped, without attaching a
    /// reader — a reader clone is a descriptor of its own and would mask what
    /// these tests measure.
    #[cfg(unix)]
    fn wait_for_exit_without_reader(pane: &mut Pane) {
        // test-hygiene: allow-wall-clock-deadline HANG_GUARD only bounds a child that never exits; the observed status decides the verdict.
        let deadline = std::time::Instant::now() + gwt_core::deadline_budget::HANG_GUARD;
        loop {
            if pane
                .check_status()
                .is_ok_and(|status| *status != PaneStatus::Running)
            {
                return;
            }
            // test-hygiene: allow-wall-clock-deadline Reads the hang guard declared above.
            assert!(std::time::Instant::now() < deadline, "child did not exit");
            // test-hygiene: allow-short-duration polling interval inside a deadline loop; the bound is the deadline, not this sleep
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Issue #4142 AC-1.
    #[cfg(unix)]
    #[test]
    fn child_exit_releases_the_pty_descriptors_within_five_seconds() {
        let _pty_guard = lock_pty_test();
        let baseline = open_tty_fds();

        let mut pane = test_pane("fd-exit", success_command());
        let while_running = open_tty_fds();
        assert!(
            while_running > baseline,
            "spawning a pane must open PTY descriptors: {baseline} -> {while_running}"
        );

        wait_for_exit_without_reader(&mut pane);

        assert_eq!(
            open_tty_fds(),
            baseline,
            "the exited pane still holds PTY descriptors while it stays on screen"
        );
        // The pane is still alive and still reports its exit receipt.
        assert_ne!(pane.status(), &PaneStatus::Running);
        assert!(pane.last_exit().is_some());
    }

    /// Issue #4142 AC-4: the descriptor cost of a spawn/exit cycle must not
    /// accumulate. 300 cycles is past the launchd soft `RLIMIT_NOFILE` of 256,
    /// so a one-descriptor-per-cycle leak cannot stay invisible here.
    #[cfg(unix)]
    #[test]
    fn repeated_spawn_and_exit_cycles_do_not_accumulate_descriptors() {
        const CYCLES: usize = 300;
        const SAMPLE_EVERY: usize = 50;

        let _pty_guard = lock_pty_test();
        let baseline = open_tty_fds();
        let mut samples = Vec::new();

        for cycle in 0..CYCLES {
            let mut pane = test_pane(&format!("fd-cycle-{cycle}"), success_command());
            wait_for_exit_without_reader(&mut pane);
            drop(pane);
            if cycle % SAMPLE_EVERY == SAMPLE_EVERY - 1 {
                samples.push((cycle + 1, open_tty_fds()));
            }
        }

        assert!(
            samples.iter().all(|(_, open)| *open == baseline),
            "PTY descriptors grew across {CYCLES} spawn/exit cycles \
             (baseline {baseline}, samples {samples:?})"
        );
    }

    /// A tool that waits until its output is read does not read its input
    /// either. So what gwt types may never hold up the reading of the screen.
    #[test]
    fn the_screen_is_read_while_gwt_types() {
        let _pty_guard = lock_pty_test();
        let mut pane = test_pane("test-read-while-typing", sleep_command("60"));
        let pty = pane.shared_pty();
        let revision = pty.ordinary_input_revision().unwrap();
        let reservation = pty.reserve_input_transaction().unwrap();
        let menu = draw("❯ 1. Stop and wait\n  2. Add funds");
        let (read, was_read) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            reservation
                .with_unchanged_ordinary_input(revision, || {
                    let (pane, menu) = (&mut pane, &menu);
                    scope.spawn(move || {
                        pane.process_bytes(menu.as_bytes());
                        let _ = read.send(());
                    });
                    gwt_core::test_support::recv_event(&was_read, "the reader of the screen");
                    Ok(())
                })
                .unwrap();
        });
        drop(reservation);
        // The number still answers that menu, and is no draft.
        pty.write_input(b"1").unwrap();
        assert!(!pty.has_unsent_user_input());
        let _ = pane.kill();
    }

    /// agent-interruption-lifecycle FR-083: the arrows that go through a menu
    /// bring nothing into the input line.
    #[test]
    fn a_menu_left_with_esc_keeps_no_text_back() {
        let _pty_guard = lock_pty_test();
        let mut pane = test_pane("test-a-menu-left-with-esc", sleep_command("60"));
        let pty = pane.shared_pty();
        let empty = draw("› Explain this codebase\n\n  gpt-6 · 82% left");
        pane.process_bytes(empty.as_bytes());
        let reservation = pty.reserve_input_transaction().unwrap();
        reservation.write_input(b"Go on").unwrap();
        let menu = "Limit reached\n\n› 1. Stop and wait\n  2. Add funds\n\nEnter to confirm · Esc to cancel";
        pane.process_bytes(draw(menu).as_bytes());
        assert!(reservation.write_input(b"\r").is_err());
        drop(reservation);
        for key in ["\x1b[B", "\x1bOB", "\x1b"] {
            pty.write_input(key.as_bytes()).unwrap();
        }
        // The keys of a phone come this way.
        let reservation = pty.reserve_input_transaction().unwrap();
        for key in ["\x1b[B", "\x1b"] {
            reservation
                .write_ordinary_input_authorized(key.as_bytes(), |commit| commit(&mut || {}))
                .unwrap();
        }
        drop(reservation);
        pane.process_bytes(empty.as_bytes());
        let reservation = pty.reserve_input_transaction().unwrap();
        reservation.write_input(b"next").expect("nothing waits");
        drop(reservation);
        let _ = pane.kill();
    }
}
