//! PTY output and status workers independent of the GUI event loop.
//!
//! The caller retains the pane and thread handles; workers report observations
//! through a sink without creating another runtime owner.

use std::{
    io::Read,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Condvar, Mutex,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use gwt_terminal::{pane::OWNER_QUERY_PREFIX_MAX_BYTES, pty::TerminalReply, Pane, PaneStatus};

use crate::WindowProcessStatus;

/// Bound each parse and GUI notification while allowing PTY bursts in one read.
pub const OUTPUT_BATCH_MAX_BYTES: usize = 64 * 1024;

/// Observations from one exact pane incarnation, before any GUI adaptation.
#[derive(Debug)]
pub enum PaneRuntimeEvent {
    Output {
        id: String,
        incarnation: u64,
        data: Vec<u8>,
        seq: u64,
        screen: Option<String>,
        screen_ansi: Option<Vec<u8>>,
        /// The position `screen` was read at. It may be ahead of `seq`.
        screen_seq: u64,
    },
    Status {
        id: String,
        incarnation: u64,
        status: WindowProcessStatus,
        detail: Option<String>,
        exit_confirmed: bool,
    },
}

impl PaneRuntimeEvent {
    /// The memory this observation keeps while it waits to be taken up.
    fn payload_bytes(&self) -> usize {
        match self {
            Self::Output {
                data,
                screen,
                screen_ansi,
                ..
            } => {
                data.len()
                    + screen.as_ref().map_or(0, String::len)
                    + screen_ansi.as_ref().map_or(0, Vec::len)
            }
            Self::Status { .. } => 0,
        }
    }
}

/// How much of one pane's output may wait for the owner before its reader
/// pauses, and how long the reader pauses at most before it goes on anyway.
const OUTPUT_WAITING_MAX_BYTES: usize = 4 * 1024 * 1024;
const OUTPUT_WAITING_PAUSE: Duration = Duration::from_millis(500);

/// The output of one pane that was handed to the owner and not taken up yet.
///
/// The owner's queue has no bound and carries control messages too, so it must
/// never refuse one. A program can print faster than a busy owner reads, and
/// what waits then is memory. The reader slows such a program down, as a slow
/// terminal would.
#[derive(Clone, Default)]
pub struct OutputWaiting(Arc<(Mutex<usize>, Condvar)>);

impl OutputWaiting {
    /// Wait for room, then count `event` until the returned value is dropped.
    /// A retired pane does not wait.
    pub fn hold(&self, event: &PaneRuntimeEvent, current: &AtomicBool) -> WaitingOutput {
        self.hold_bytes(
            event.payload_bytes(),
            OUTPUT_WAITING_MAX_BYTES,
            if current.load(Ordering::Acquire) {
                OUTPUT_WAITING_PAUSE
            } else {
                Duration::ZERO
            },
        )
    }

    fn hold_bytes(&self, bytes: usize, limit: usize, pause: Duration) -> WaitingOutput {
        let (waiting, taken) = &*self.0;
        let waiting = waiting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (mut waiting, _) = taken
            .wait_timeout_while(waiting, pause, |waiting| *waiting > limit)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *waiting += bytes;
        WaitingOutput {
            bytes,
            of: self.clone(),
        }
    }
}

/// One counted piece of [`OutputWaiting`].
pub struct WaitingOutput {
    bytes: usize,
    of: OutputWaiting,
}

impl Drop for WaitingOutput {
    fn drop(&mut self) {
        // Taken up, or thrown away with the queue: not waiting either way.
        let (waiting, taken) = &*self.of.0;
        *waiting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) -= self.bytes;
        taken.notify_one();
    }
}

/// The least time between two reports of one pane's output. An agent at work
/// redraws its spinner up to 30 times a second, and each report reads the whole
/// screen, sends it to the GUI and is looked through for prompts there.
/// The page is told no more often than this either. Output after a pause is
/// reported at once.
const OUTPUT_REPORT_INTERVAL: Duration = Duration::from_millis(150);

/// The same, after a report in which no more than one row read differently.
const REDRAW_LOOK_INTERVAL: Duration = Duration::from_millis(300);

/// The least time between two reports while still only that row moves: a status
/// line that counts or shimmers. That is most of what an agent at work prints,
/// and every report costs the owner and the GUI a whole screen (Issue #8121).
/// Anything else is reported as soon as [`REDRAW_LOOK_INTERVAL`] is over.
const REDRAW_REPORT_INTERVAL: Duration = Duration::from_millis(500);

/// The rows that read differently between two screens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChangedRows {
    /// Colors at most.
    None,
    One(usize),
    More,
}

impl ChangedRows {
    fn between(before: &str, screen: &str) -> Self {
        let (mut before, mut rows) = (before.lines(), screen.lines());
        let mut changed = Self::None;
        for row in 0.. {
            let (before, now) = (before.next(), rows.next());
            if before.is_none() && now.is_none() {
                break;
            }
            // The text ends at the last row that is not blank.
            if before.unwrap_or_default() != now.unwrap_or_default() {
                if changed != Self::None {
                    return Self::More;
                }
                changed = Self::One(row);
            }
        }
        changed
    }

    /// The least time from a report with these changes to the next one.
    fn interval(self) -> Duration {
        match self {
            Self::None | Self::One(_) => REDRAW_LOOK_INTERVAL,
            Self::More => OUTPUT_REPORT_INTERVAL,
        }
    }

    /// Whether nothing moved but what the report before was about already.
    fn only_goes_on(self, reported: Self) -> bool {
        self == Self::None || (matches!(self, Self::One(_)) && self == reported)
    }
}

/// Held output is cut into parts of this size, small enough for a few of them
/// to join again where the GUI is behind.
const OUTPUT_PART_MAX_BYTES: usize = OUTPUT_BATCH_MAX_BYTES / 4;

/// Someone who typed this recently sees the answer without that wait.
const OUTPUT_ANSWERS_INPUT: Duration = Duration::from_secs(1);

/// Between the thread that parses one pane's output and the one that reports it.
#[derive(Default)]
struct OutputHandoff {
    state: Mutex<HandoffState>,
    changed: Condvar,
}

#[derive(Default)]
struct HandoffState {
    /// The pane holds output that was not reported.
    held: bool,
    /// Report without waiting for the interval.
    urgent: bool,
    /// The parser needs the held output to be taken before it reads on.
    full: bool,
    ended: bool,
}

impl OutputHandoff {
    fn state(&self) -> std::sync::MutexGuard<'_, HandoffState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Note held output, and wait for the report when no more may be held.
    fn note(&self, urgent: bool, full: bool) {
        let mut state = self.state();
        // While it waits for the interval, more output needs no wakeup.
        let wake = !state.held || (urgent && !state.urgent) || full;
        state.held = true;
        state.urgent |= urgent;
        state.full |= full;
        if wake {
            self.changed.notify_all();
        }
        while state.full {
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    /// Wait until held output is due, and say whether it is `pressing`, so that
    /// no longer interval may keep it. `None` once nothing follows.
    fn wait_until_due(&self, reported: Option<Instant>, interval: Duration) -> Option<bool> {
        let mut state = self.state();
        while !state.held && !state.ended {
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        while state.held && !state.urgent && !state.full && !state.ended {
            let Some(left) = reported
                .map(|reported| interval.saturating_sub(reported.elapsed()))
                .filter(|left| !left.is_zero())
            else {
                break;
            };
            (state, _) = self
                .changed
                .wait_timeout(state, left)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        // Output that is parsed from here on sets `held` again.
        let pressing = std::mem::take(&mut state.urgent) || state.full || state.ended;
        std::mem::take(&mut state.held).then_some(pressing)
    }

    /// The held output was looked at and stays for a later report.
    fn keep(&self) {
        self.state().held = true;
    }

    fn taken(&self) {
        let mut state = self.state();
        if std::mem::take(&mut state.full) {
            self.changed.notify_all();
        }
    }
}

/// Tells the reporting thread that nothing follows, also after a panic.
struct EndOfOutput(Arc<OutputHandoff>);

impl Drop for EndOfOutput {
    fn drop(&mut self) {
        self.0.state().ended = true;
        self.0.changed.notify_all();
    }
}

/// Parse PTY output and report it with its snapshot stream position.
///
/// Every read is parsed, and a terminal query answered, as soon as it arrives.
/// The reports are bounded to one each [`ChangedRows::interval`].
pub fn spawn_output_thread(
    id: String,
    incarnation: u64,
    pane: Arc<Mutex<Pane>>,
    current: Arc<AtomicBool>,
    sink: impl Fn(PaneRuntimeEvent) + Send + 'static,
) -> JoinHandle<()> {
    // Reserve the reader before the status worker can observe an immediate
    // exit and release descriptors. This clone still drains after release.
    let reader = pane
        .lock()
        .map_err(|error| error.to_string())
        .and_then(|pane| pane.reader().map_err(|error| error.to_string()));
    let dispatch = tracing::dispatcher::get_default(Clone::clone);
    gwt_core::named_thread::spawn("gwt-pane-output", move || {
        let _dispatch = tracing::dispatcher::set_default(&dispatch);
        let failed = |id: String, error: String| PaneRuntimeEvent::Status {
            id,
            incarnation,
            status: WindowProcessStatus::Error,
            detail: Some(error),
            exit_confirmed: false,
        };
        let reader = match reader {
            Ok(reader) => reader,
            Err(error) => {
                sink(failed(id, error));
                return;
            }
        };

        let handoff = Arc::new(OutputHandoff::default());
        let parser = {
            let (id, pane, handoff) = (id.clone(), pane.clone(), handoff.clone());
            let dispatch = dispatch.clone();
            gwt_core::named_thread::spawn("gwt-pane-reader", move || {
                let _dispatch = tracing::dispatcher::set_default(&dispatch);
                let _end = EndOfOutput(handoff.clone());
                parse_output(&id, incarnation, reader, &pane, &current, &handoff)
            })
        };
        let (mut reported, mut interval) = (None, OUTPUT_REPORT_INTERVAL);
        let (mut shown, mut changed) = (String::new(), ChangedRows::More);
        while let Some(pressing) = handoff.wait_until_due(reported, interval) {
            if !pressing && interval == REDRAW_LOOK_INTERVAL {
                let screen = pane.lock().map(|pane| pane.screen().contents());
                if screen
                    .is_ok_and(|screen| ChangedRows::between(&shown, &screen).only_goes_on(changed))
                {
                    interval = REDRAW_REPORT_INTERVAL;
                    handoff.keep();
                    continue;
                }
            }
            // Every part carries the screen after the last one: nobody reads
            // the busy pane again, and the parts can still join on their way.
            let held = pane.lock().ok().and_then(|mut pane| {
                let parts = pane.take_held_output();
                let screen = pane.screen();
                // The report before can have taken what this one was for.
                (!parts.is_empty()).then(|| (parts, screen.contents(), screen.contents_formatted()))
            });
            handoff.taken();
            let Some((parts, screen, screen_ansi)) = held else {
                continue;
            };
            reported = Some(Instant::now());
            changed = ChangedRows::between(&shown, &screen);
            interval = changed.interval();
            shown.clone_from(&screen);
            let screen_seq = parts.last().map_or(0, |(seq, _)| *seq);
            for (seq, data) in parts {
                sink(PaneRuntimeEvent::Output {
                    id: id.clone(),
                    incarnation,
                    data,
                    seq,
                    screen: Some(screen.clone()),
                    screen_ansi: Some(screen_ansi.clone()),
                    screen_seq,
                });
            }
        }
        match parser.join() {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                sink(failed(id, error));
                return;
            }
            Err(panic) => std::panic::resume_unwind(panic),
        }

        let status = pane
            .lock()
            .map_err(|error| error.to_string())
            .and_then(|mut pane| {
                let status = pane
                    .check_status()
                    .cloned()
                    .map_err(|error| error.to_string())?;
                // Exit confirmation belongs to this status observation. A
                // second process probe could observe an exit after a Running
                // status was copied and publish contradictory evidence.
                Ok((status, pane.last_exit().is_some()))
            });

        match status {
            Ok((status, exit_confirmed)) => {
                let (status, detail) = runtime_status_from_pane_status(&status);
                sink(PaneRuntimeEvent::Status {
                    id,
                    incarnation,
                    status,
                    detail,
                    exit_confirmed,
                });
            }
            Err(error) => {
                sink(PaneRuntimeEvent::Status {
                    id,
                    incarnation,
                    status: WindowProcessStatus::Error,
                    detail: Some(error),
                    exit_confirmed: false,
                });
            }
        }
    })
}

/// Read one pane's PTY to its end. The error is what the read or an answer to
/// the terminal failed with.
fn parse_output(
    id: &str,
    incarnation: u64,
    mut reader: impl Read,
    pane: &Mutex<Pane>,
    current: &AtomicBool,
    handoff: &OutputHandoff,
) -> Result<(), String> {
    // A read can release a withheld query prefix. Leave room for it in
    // the public chunk.
    let mut buffer = [0u8; OUTPUT_BATCH_MAX_BYTES - OWNER_QUERY_PREFIX_MAX_BYTES];
    loop {
        let read = reader
            .read(&mut buffer)
            .map_err(|error| error.to_string())?;
        let lock_started = Instant::now();
        let Ok(mut locked) = pane.lock() else {
            if read == 0 {
                return Ok(());
            }
            continue;
        };
        if read == 0 {
            let data = locked.finish_owner_output();
            if !data.is_empty() {
                locked.hold_output(data, OUTPUT_PART_MAX_BYTES);
                drop(locked);
                handoff.note(false, false);
            }
            return Ok(());
        }
        let lock_wait_us = lock_started.elapsed().as_micros() as u64;
        let parse_started = Instant::now();
        let output = locked.process_owner_output(&buffer[..read]);
        let held = locked.hold_output(output.data, OUTPUT_PART_MAX_BYTES);
        let pty = locked.shared_pty();
        let parse_us = parse_started.elapsed().as_micros() as u64;
        // Log only when the contention window is large enough
        // to plausibly starve a concurrent `write_input`. The
        // threshold keeps the log volume bounded during
        // normal output bursts while still surfacing the
        // lock-hold windows that matter for drop triage.
        if lock_wait_us > 500 || parse_us > 500 {
            tracing::debug!(
                target: "gwt_input_trace",
                stage = "reader_pane_lock",
                window_id = %id,
                lock_wait_us,
                parse_us,
                "reader thread held pane mutex (output parsing)"
            );
        }
        // Keep replies in stream order and never hold the pane
        // lock while waiting for its writer.
        let seq = locked.parsed_position();
        drop(locked);
        let report_count = output
            .replies
            .iter()
            .filter(|reply| matches!(reply, TerminalReply::CursorPosition(_)))
            .count();
        if report_count != 0 {
            tracing::debug!(
                target: "gwt_terminal_protocol",
                stage = "owner_cursor_response",
                window_id = id,
                incarnation,
                seq,
                report_count,
                "answering terminal cursor query"
            );
        }
        for reply in output.replies {
            if let Err(error) = pty.write_terminal_reply(reply, current) {
                if current.load(Ordering::Acquire) {
                    return Err(error.to_string());
                }
            }
        }
        let answers_input = pty
            .since_human_key()
            .is_some_and(|since| since < OUTPUT_ANSWERS_INPUT);
        handoff.note(answers_input, held >= OUTPUT_BATCH_MAX_BYTES);
    }
}

/// Observe process exit independently from the output reader reaching EOF.
pub fn spawn_status_thread(
    id: String,
    incarnation: u64,
    pane: Arc<Mutex<Pane>>,
    sink: impl Fn(PaneRuntimeEvent) + Send + 'static,
) -> JoinHandle<()> {
    gwt_core::named_thread::spawn("gwt-pane-status", move || {
        let pty = pane
            .lock()
            .map_err(|error| error.to_string())
            .map(|pane| pane.shared_pty());
        // The OS wait owns neither the pane mutex nor the child-state mutex.
        // PTY input, kill, and nonblocking probes can proceed while idle.
        let status = pty
            .and_then(|pty| pty.wait().map_err(|error| error.to_string()))
            .and_then(|_| {
                let mut pane = pane.lock().map_err(|error| error.to_string())?;
                let status = pane
                    .check_status()
                    .cloned()
                    .map_err(|error| error.to_string())?;
                // Descendants can keep the slave open after direct-child exit.
                // Terminate them so the reserved reader can drain to EOF.
                let _ = pane.kill();
                Ok(status)
            });

        match status {
            Ok(status) => {
                let (status, detail) = runtime_status_from_pane_status(&status);
                sink(PaneRuntimeEvent::Status {
                    id,
                    incarnation,
                    status,
                    detail,
                    exit_confirmed: true,
                });
            }
            Err(error) => {
                sink(PaneRuntimeEvent::Status {
                    id,
                    incarnation,
                    status: WindowProcessStatus::Error,
                    detail: Some(error),
                    exit_confirmed: false,
                });
            }
        }
    })
}

fn runtime_status_from_pane_status(status: &PaneStatus) -> (WindowProcessStatus, Option<String>) {
    match status {
        PaneStatus::Running => (WindowProcessStatus::Running, None),
        PaneStatus::Completed(0) => (
            crate::window_state::window_state_from_pane_status(status),
            Some("Process exited".to_string()),
        ),
        PaneStatus::Completed(code) => (
            crate::window_state::window_state_from_pane_status(status),
            Some(format!("Process exited with status {code}")),
        ),
        PaneStatus::Error(message) => (
            crate::window_state::window_state_from_pane_status(status),
            Some(message.clone()),
        ),
    }
}
#[cfg(test)]
mod tests {
    use std::{
        collections::HashMap,
        sync::{atomic::AtomicBool, mpsc, Arc, Mutex},
        time::{Duration, Instant},
    };

    use gwt_terminal::Pane;

    use super::{
        spawn_output_thread, spawn_status_thread, ChangedRows, OutputHandoff, OutputWaiting,
        PaneRuntimeEvent, OUTPUT_REPORT_INTERVAL, REDRAW_LOOK_INTERVAL, REDRAW_REPORT_INTERVAL,
    };

    #[test]
    fn status_worker_has_no_idle_polling_timer() {
        let source = include_str!("pane_runtime.rs");
        let worker = source
            .split("pub fn spawn_status_thread(")
            .nth(1)
            .unwrap()
            .split("fn runtime_status_from_pane_status(")
            .next()
            .unwrap();
        assert!(
            !worker.contains("thread::sleep"),
            "idle panes must block on child exit instead of waking a polling timer"
        );
    }

    #[test]
    fn output_nobody_takes_up_holds_its_reader_back() {
        let waiting = OutputWaiting::default();
        let first = waiting.hold_bytes(10, 5, Duration::ZERO);
        let (sender, receiver) = mpsc::channel();
        let reader = std::thread::spawn({
            let waiting = waiting.clone();
            move || {
                let next = waiting.hold_bytes(3, 5, gwt_core::deadline_budget::HANG_GUARD);
                sender.send(*waiting.0 .0.lock().unwrap()).unwrap();
                drop(next);
            }
        });
        drop(first);
        assert_eq!(
            receiver.recv().unwrap(),
            3,
            "it went on only when room was made"
        );
        reader.join().unwrap();
        assert_eq!(*waiting.0 .0.lock().unwrap(), 0);
    }

    #[test]
    fn an_owner_that_never_comes_back_does_not_stop_the_reader_for_good() {
        let waiting = OutputWaiting::default();
        let _first = waiting.hold_bytes(10, 5, Duration::ZERO);
        let _next = waiting.hold_bytes(3, 5, Duration::from_millis(100));
        assert_eq!(*waiting.0 .0.lock().unwrap(), 13);
    }

    #[test]
    fn waiting_output_counts_the_screens_it_carries() {
        let event = PaneRuntimeEvent::Output {
            id: "pane".into(),
            incarnation: 1,
            data: vec![0; 3],
            seq: 1,
            screen: Some("ab".into()),
            screen_ansi: Some(vec![0; 4]),
            screen_seq: 1,
        };
        assert_eq!(event.payload_bytes(), 9);
    }

    /// The first output is due at once, later output when the interval has
    /// passed, and what a person waits for or what fills the hold right away.
    #[test]
    fn output_is_due_at_once_or_after_the_interval() {
        let handoff = OutputHandoff::default();
        // test-hygiene: allow-wall-clock-deadline A moment in the past, which nothing waits for.
        let long_ago = || Instant::now().checked_sub(OUTPUT_REPORT_INTERVAL);
        handoff.note(false, false);
        let due = |reported| handoff.wait_until_due(reported, OUTPUT_REPORT_INTERVAL);
        assert_eq!(due(None), Some(false));
        handoff.note(false, false);
        assert_eq!(due(long_ago()), Some(false));
        // What was looked at only is still there.
        handoff.keep();
        assert_eq!(due(long_ago()), Some(false));
        // Neither of these waits: a report that is due an hour from now would.
        // test-hygiene: allow-wall-clock-deadline A wait until then would hang the test instead of passing late.
        let in_an_hour = Instant::now() + Duration::from_secs(3600);
        handoff.note(true, false);
        assert_eq!(due(Some(in_an_hour)), Some(true));
        std::thread::scope(|scope| {
            let parser = scope.spawn(|| handoff.note(false, true));
            assert_eq!(due(Some(in_an_hour)), Some(true));
            assert!(!parser.is_finished());
            handoff.taken();
            parser.join().unwrap();
        });
        // What is still held at the end is reported before the end is.
        handoff.note(false, false);
        handoff.state().ended = true;
        assert_eq!(due(Some(in_an_hour)), Some(true));
        assert_eq!(due(None), None);
    }

    /// Only a status line that counts or shimmers waits for the longer interval.
    /// Whatever else appears brings the shorter one back.
    #[test]
    fn a_report_that_changed_one_row_leaves_more_time_to_the_next() {
        let at_work = "first\nsecond\n\nWorking (12s)";
        for (screen, changed) in [
            (at_work, ChangedRows::None),
            ("first\nsecond\n\nWorking (13s)", ChangedRows::One(3)),
            (
                "first\nsecond\n\nWorking (12s)\none more row",
                ChangedRows::One(4),
            ),
            ("first\nsecond\n", ChangedRows::One(3)),
            ("", ChangedRows::More),
            ("second\nthird\n\nWorking (12s)", ChangedRows::More),
            (
                "first\nsecond\n\nAllow this command?\n1. Yes",
                ChangedRows::More,
            ),
        ] {
            assert_eq!(ChangedRows::between(at_work, screen), changed, "{screen}");
        }
        assert_eq!(ChangedRows::None.interval(), REDRAW_LOOK_INTERVAL);
        assert_eq!(ChangedRows::One(3).interval(), REDRAW_LOOK_INTERVAL);
        assert_eq!(ChangedRows::More.interval(), OUTPUT_REPORT_INTERVAL);

        // The row that moved before may wait longer. A row of text may not.
        let working = ChangedRows::One(3);
        assert!(ChangedRows::None.only_goes_on(ChangedRows::More));
        assert!(working.only_goes_on(working));
        assert!(!working.only_goes_on(ChangedRows::None));
        assert!(!ChangedRows::One(4).only_goes_on(working));
        assert!(!ChangedRows::More.only_goes_on(ChangedRows::More));
        assert!(OUTPUT_REPORT_INTERVAL < REDRAW_LOOK_INTERVAL);
        assert!(REDRAW_LOOK_INTERVAL < REDRAW_REPORT_INTERVAL);
    }

    /// A status line that keeps moving is reported at the longer interval, and
    /// a line of text beside it doesn't wait for that.
    #[cfg(unix)]
    #[test]
    fn text_beside_a_moving_status_line_does_not_wait_for_it() {
        let script = "tick() { i=0; while [ $i -lt 300 ]; do printf \"\\r%s\" $i; sleep 0.01; \
                      i=$((i+1)); done; }; tick; printf '\\n\\ntext\\033[2A'; tick";
        let pane = Arc::new(Mutex::new(
            Pane::new(
                "status".into(),
                "/bin/sh".into(),
                vec!["-c".into(), script.into()],
                80,
                24,
                HashMap::new(),
                None,
            )
            .unwrap(),
        ));
        let (sender, receiver) = mpsc::channel();
        let output = spawn_output_thread(
            "status".into(),
            1,
            pane,
            Arc::new(AtomicBool::new(true)),
            move |event| {
                let _ = sender.send((Instant::now(), event));
            },
        );
        let mut at = Vec::new();
        while let Ok((when, event)) = receiver.recv() {
            if let PaneRuntimeEvent::Output {
                seq,
                screen: Some(screen),
                screen_seq,
                ..
            } = event
            {
                if screen_seq == seq {
                    at.push((when, screen.contains("text")));
                }
            }
        }
        output.join().unwrap();
        // However slowly this ran, there are no more reports than the longer
        // interval allows, beside the first ones, the text and the end.
        let took = at.last().unwrap().0.duration_since(at[0].0);
        let allowed = took.as_millis() / REDRAW_REPORT_INTERVAL.as_millis() + 5;
        assert!(at.len() as u128 <= allowed, "{} > {allowed}", at.len());
        assert!(at.iter().any(|(_, text)| *text));
    }

    /// A spinner that redraws far more often than the interval is reported in
    /// few pieces, with every byte in its place.
    #[cfg(unix)]
    #[test]
    fn a_busy_pane_is_reported_in_few_pieces_without_losing_a_byte() {
        let script =
            "i=0; while [ $i -lt 60 ]; do printf \"<%s>\" $i; sleep 0.01; i=$((i+1)); done";
        let pane = Arc::new(Mutex::new(
            Pane::new(
                "busy".into(),
                "/bin/sh".into(),
                vec!["-c".into(), script.into()],
                80,
                24,
                HashMap::new(),
                None,
            )
            .unwrap(),
        ));
        let (sender, receiver) = mpsc::channel();
        let output = spawn_output_thread(
            "busy".into(),
            1,
            pane,
            Arc::new(AtomicBool::new(true)),
            move |event| {
                let _ = sender.send((Instant::now(), event));
            },
        );
        let mut bytes = Vec::new();
        let mut at = Vec::new();
        while let Ok((when, event)) = receiver.recv() {
            if let PaneRuntimeEvent::Output {
                data,
                seq,
                screen,
                screen_ansi,
                screen_seq,
                ..
            } = event
            {
                assert!(screen.is_some() && screen_ansi.is_some() && screen_seq >= seq);
                bytes.extend(data);
                // The parts of one report belong together.
                if screen_seq == seq {
                    at.push(when);
                }
            }
        }
        output.join().unwrap();
        let written: String = (0..60).map(|i| format!("<{i}>")).collect();
        assert_eq!(String::from_utf8_lossy(&bytes), written);
        // However slowly this ran, there is no more than one report for each
        // interval, beside the first and what the end leaves.
        let took = at.last().unwrap().duration_since(at[0]);
        let allowed = took.as_millis() / OUTPUT_REPORT_INTERVAL.as_millis() + 2;
        assert!(at.len() as u128 <= allowed, "{} > {allowed}", at.len());
    }

    #[test]
    fn workers_deliver_output_and_confirmed_exit_without_a_gui() {
        let temp = tempfile::tempdir().unwrap();
        let (command, args) = if cfg!(windows) {
            (
                "cmd",
                vec![
                    "/D",
                    "/S",
                    "/C",
                    "echo pane-worker-output & set /p pane_worker_input= & exit /B 7",
                ],
            )
        } else {
            (
                "/bin/sh",
                // The descendant keeps the slave open after the direct child
                // exits. Status must therefore advance independently of EOF,
                // then terminate the remaining group so output drains fully.
                vec![
                    "-c",
                    "(trap '' HUP; sleep 60) & printf pane-worker-output; read line; exit 7",
                ],
            )
        };
        let pane = Arc::new(Mutex::new(
            Pane::new(
                "pane-1".into(),
                command.into(),
                args.into_iter().map(str::to_owned).collect(),
                80,
                24,
                HashMap::new(),
                Some(temp.path().to_owned()),
            )
            .unwrap(),
        ));
        let (sender, receiver) = mpsc::channel();
        let output_sender = sender.clone();
        let output = spawn_output_thread(
            "pane-1".into(),
            42,
            pane.clone(),
            Arc::new(AtomicBool::new(true)),
            move |event| {
                let _ = output_sender.send(("output", event));
            },
        );
        let status = spawn_status_thread("pane-1".into(), 42, pane.clone(), move |event| {
            let _ = sender.send(("status", event));
        });
        let mut bytes = Vec::new();
        let mut sequences = Vec::new();
        let mut confirmed_exit = None;
        let mut identities = Vec::new();
        let mut exit_requested = false;
        // Keep the child alive until its output reader has demonstrably started.
        // Then drain both sinks to closure so the final sequence includes every chunk.
        // test-hygiene: allow-wall-clock-deadline Hang guard only; both workers closing their sinks ends the loop.
        while let Ok((source, event)) = receiver.recv_timeout(gwt_core::deadline_budget::HANG_GUARD)
        {
            match event {
                PaneRuntimeEvent::Output {
                    id,
                    incarnation,
                    data,
                    seq,
                    screen,
                    screen_ansi,
                    screen_seq,
                } => {
                    assert!(screen_seq >= seq);
                    assert!(data.len() <= super::OUTPUT_BATCH_MAX_BYTES);
                    assert!(screen.is_some(), "the parser worker supplies the screen");
                    assert!(
                        screen_ansi.is_some(),
                        "the parser worker supplies the same-sequence ANSI screen"
                    );
                    identities.push((id, incarnation));
                    bytes.extend(data);
                    sequences.push(seq);
                    if !exit_requested
                        && String::from_utf8_lossy(&bytes).contains("pane-worker-output")
                    {
                        pane.lock().unwrap().write_input(b"\r").unwrap();
                        exit_requested = true;
                    }
                }
                PaneRuntimeEvent::Status {
                    id,
                    incarnation,
                    status,
                    detail,
                    exit_confirmed,
                } => {
                    identities.push((id, incarnation));
                    if source == "status" && exit_confirmed {
                        confirmed_exit = Some((status, detail));
                    }
                }
            }
        }
        let _ = pane.lock().unwrap().kill();
        output.join().unwrap();
        status.join().unwrap();
        assert!(String::from_utf8_lossy(&bytes).contains("pane-worker-output"));
        assert!(!bytes.windows(4).any(|window| window == b"\x1b[6n"));
        assert!(identities
            .iter()
            .all(|(id, incarnation)| id == "pane-1" && *incarnation == 42));
        assert!(!sequences.is_empty());
        assert!(sequences.iter().all(|seq| *seq > 0));
        assert!(sequences.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(
            sequences.last().copied(),
            Some(pane.lock().unwrap().output_seq())
        );
        // PaneStatus preserves the existing failed/successful projection;
        // the exact OS exit code remains on the pane receipt.
        assert_eq!(pane.lock().unwrap().last_exit().unwrap().exit_code, 7);
        assert_eq!(
            confirmed_exit,
            Some((
                crate::WindowProcessStatus::Error,
                Some("Process exited with status 1".into())
            ))
        );
    }
}
