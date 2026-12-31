//! Developer Mode: detailed diagnostic records that never change what gwt
//! does (SPEC developer-mode, Issue #8214).
//!
//! Two stages sit on top of the always-on measurements. The *detail* stage
//! writes to the canonical log for as long as the setting is on. A *capture*
//! keeps the same records in memory for a limited time, and only the user can
//! save it as a file.
//!
//! What a record may hold is decided by type: [`Detail`] has numbers, enums and
//! names out of gwt's own source, and no field that could take a prompt, a
//! path, terminal text or a credential (FR-009, FR-010, FR-012).
//!
//! Callers never wait: a busy recorder, a full buffer or a slow disk loses the
//! record and counts the loss (FR-014, FR-015).

use std::{
    borrow::Cow,
    collections::{hash_map::RandomState, HashMap},
    hash::BuildHasher,
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering},
        Mutex, MutexGuard, TryLockError,
    },
    thread::ThreadId,
    time::{Duration, Instant},
};

pub use gwt_config::DeveloperCaptureScope as CaptureScope;
use gwt_config::{DeveloperModeConfig, Settings};
use gwt_core::{
    logging::{log_losses, with_established_log, DEVELOPER_LOG_TARGET},
    paths::gwt_logs_dir,
    timestamp::UtcTimestamp,
};
use serde::{Deserialize, Serialize};

use super::self_budget::SelfBudgetGovernor;

/// Longest capture the user can ask for. One capture runs at a time.
pub const MAX_CAPTURE_SECONDS: u64 = 600;
/// How long a reserved capture follows the start of gwt.
pub const STARTUP_CAPTURE_SECONDS: u64 = 120;
/// A full capture ends itself; what it already holds stays complete.
const MAX_CAPTURE_ENTRIES: usize = 20_000;
const CAPTURE_SCHEMA_VERSION: u32 = 1;
/// Distinct message targets one connection compares repeats for.
const MAX_SENT_TARGETS: usize = 512;

const DETAIL: u8 = 1;
const CAPTURE: u8 = 2;

/// Where a record was taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DetailSource {
    EventLoop,
    Operation,
    Route,
    Sent,
}

impl DetailSource {
    fn as_str(self) -> &'static str {
        match self {
            Self::EventLoop => "event_loop",
            Self::Operation => "operation",
            Self::Route => "route",
            Self::Sent => "sent",
        }
    }

    fn within(self, scope: CaptureScope) -> bool {
        match scope {
            CaptureScope::All => true,
            CaptureScope::EventLoop => self == Self::EventLoop,
            CaptureScope::Operations => self == Self::Operation,
            CaptureScope::Routes => self == Self::Route,
            CaptureScope::Sent => self == Self::Sent,
        }
    }
}

/// A name that comes from gwt's own source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct Name(Cow<'static, str>);

impl Name {
    const UNKNOWN: Self = Self(Cow::Borrowed("unknown"));

    pub const fn fixed(name: &'static str) -> Self {
        Self(Cow::Borrowed(name))
    }

    /// A gwtd operation, only when the catalog has it: an agent can send any
    /// text as an operation.
    fn operation(name: &str) -> Self {
        crate::cli::operation_catalog::names()
            .find(|known| *known == name)
            .map_or(Self::UNKNOWN, Self::fixed)
    }

    /// The variant name of a GUI event. Anything that is not an identifier did
    /// not come from the source.
    fn event(label: &str) -> Self {
        let identifier = !label.is_empty()
            && label.len() <= 64
            && label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b':'));
        if identifier {
            Self(Cow::Owned(label.to_owned()))
        } else {
            Self::UNKNOWN
        }
    }
}

/// CPU time beside elapsed time. Work that moved between threads has no single
/// CPU clock, and says so instead of guessing (FR-020).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Cpu {
    Micros(u64),
    Unattributed,
}

/// Whether a message repeated the previous one to the same screen (FR-019).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Repeat {
    Same,
    Changed,
    /// There was nothing to compare with. Not the same as "no repeats".
    NotCompared,
}

impl Repeat {
    fn as_str(self) -> &'static str {
        match self {
            Self::Same => "same",
            Self::Changed => "changed",
            Self::NotCompared => "not_compared",
        }
    }
}

/// One detailed record.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Detail {
    at: UtcTimestamp,
    source: DetailSource,
    name: Name,
    #[serde(skip_serializing_if = "Option::is_none")]
    phase: Option<Cow<'static, str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    elapsed_us: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cpu: Option<Cpu>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    repeat: Option<Repeat>,
}

impl Detail {
    fn new(source: DetailSource, name: Name) -> Self {
        Self {
            at: UtcTimestamp::now(),
            source,
            name,
            phase: None,
            elapsed_us: None,
            cpu: None,
            bytes: None,
            repeat: None,
        }
    }

    fn timed(source: DetailSource, name: Name, elapsed: Duration, cpu: Cpu) -> Self {
        Self {
            elapsed_us: Some(micros(elapsed)),
            cpu: Some(cpu),
            ..Self::new(source, name)
        }
    }

    fn write_to_log(&self) {
        let (cpu_us, cpu_unattributed) = match self.cpu {
            Some(Cpu::Micros(us)) => (Some(us), None),
            Some(Cpu::Unattributed) => (None, Some(true)),
            None => (None, None),
        };
        tracing::debug!(
            target: DEVELOPER_LOG_TARGET,
            source = self.source.as_str(),
            name = self.name.0.as_ref(),
            phase = self.phase.as_deref(),
            elapsed_us = self.elapsed_us,
            cpu_us,
            cpu_unattributed,
            bytes = self.bytes,
            repeat = self.repeat.map(Repeat::as_str),
            "developer detail"
        );
    }
}

fn micros(duration: Duration) -> u64 {
    u64::try_from(duration.as_micros()).unwrap_or(u64::MAX)
}

/// The detail a measurement was taken under, stamped on perf samples so that
/// they are not used for acceptance (FR-003).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Detail,
    Capture,
}

/// What a capture was started for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureTrigger {
    User,
    /// "Capture the next start once".
    Startup,
}

/// Why a capture stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureEnd {
    Time,
    Stopped,
    Full,
}

struct Capture {
    /// A record admitted to one capture never enters the next one.
    id: u64,
    scope: CaptureScope,
    trigger: CaptureTrigger,
    seconds: u64,
    started_at: UtcTimestamp,
    ends: Instant,
    ended: Option<(CaptureEnd, UtcTimestamp)>,
    entries: Vec<Detail>,
    /// Records lost while it ran; the counts at its start until it ends.
    lost: CaptureLosses,
}

/// Records missing from a capture.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct CaptureLosses {
    /// Left out to stay within the CPU limit.
    pub thinned: u64,
    /// Lost because another thread was recording at that moment.
    pub busy: u64,
}

impl Capture {
    fn running(&self) -> bool {
        self.ended.is_none()
    }

    fn status(&self) -> CaptureStatus {
        CaptureStatus {
            scope: self.scope,
            trigger: self.trigger,
            started_at: self.started_at,
            seconds: self.seconds,
            ended: self.ended.map(|(end, _)| end),
            entries: self.entries.len(),
        }
    }
}

/// A capture as the settings show it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CaptureStatus {
    pub scope: CaptureScope,
    pub trigger: CaptureTrigger,
    pub started_at: UtcTimestamp,
    pub seconds: u64,
    /// `None` while it runs.
    pub ended: Option<CaptureEnd>,
    pub entries: usize,
}

/// Everything missing from the detailed records since gwt started.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Losses {
    pub thinned: u64,
    pub busy: u64,
    /// Lines the canonical log dropped or could not write, of every kind.
    /// `None`: this process has no canonical log, so nobody can tell.
    pub log: Option<gwt_core::logging::LogLosses>,
}

/// Developer Mode as the settings show it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DeveloperModeStatus {
    pub enabled: bool,
    pub capture_next_start: Option<CaptureScope>,
    pub capture: Option<CaptureStatus>,
    /// Records taken since gwt started.
    pub recorded: u64,
    pub losses: Losses,
    /// One record in this many is kept; more than 1 means the detailed records
    /// passed their CPU limit and were thinned.
    pub kept_one_in: u32,
    pub cpu_percent_limit: f64,
}

struct Inner {
    governor: SelfBudgetGovernor,
    cpu_percent_limit: f64,
    last_record: Option<Instant>,
    capture: Option<Capture>,
    captures: u64,
    /// The running capture came from this reservation, which is still saved.
    open_reservation: Option<CaptureScope>,
}

/// The recorder of one process.
struct Recorder {
    stage: AtomicU8,
    /// Counts the changes of `stage`, so that a repeat is never judged against
    /// a message from before a pause.
    epoch: AtomicU64,
    recorded: AtomicU64,
    thinned: AtomicU64,
    busy: AtomicU64,
    /// Cost of records not yet reported to the governor.
    unreported_cost_ns: AtomicU64,
    /// The process keeps no canonical log of its own.
    short_lived: AtomicBool,
    inner: Mutex<Inner>,
}

impl Recorder {
    fn new(config: &DeveloperModeConfig) -> Self {
        Self::with_governor(
            config.enabled,
            SelfBudgetGovernor::new(config.cpu_percent_limit),
            config.cpu_percent_limit,
        )
    }

    fn with_governor(enabled: bool, governor: SelfBudgetGovernor, cpu_percent_limit: f64) -> Self {
        Self {
            stage: AtomicU8::new(if enabled { DETAIL } else { 0 }),
            epoch: AtomicU64::new(0),
            recorded: AtomicU64::new(0),
            thinned: AtomicU64::new(0),
            busy: AtomicU64::new(0),
            unreported_cost_ns: AtomicU64::new(0),
            short_lived: AtomicBool::new(false),
            inner: Mutex::new(Inner {
                governor,
                cpu_percent_limit,
                last_record: None,
                capture: None,
                captures: 0,
                open_reservation: None,
            }),
        }
    }

    fn stage(&self) -> Option<Stage> {
        match self.stage.load(Ordering::Relaxed) {
            0 => None,
            stage if stage & CAPTURE != 0 => Some(Stage::Capture),
            _ => Some(Stage::Detail),
        }
    }

    fn set_stage(&self, bit: u8, on: bool) {
        if on {
            self.stage.fetch_or(bit, Ordering::Relaxed);
        } else {
            self.stage.fetch_and(!bit, Ordering::Relaxed);
        }
        self.epoch.fetch_add(1, Ordering::Relaxed);
    }

    /// For the settings and the start of gwt. Measured paths use `try_lock`.
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn try_lock(&self) -> Option<MutexGuard<'_, Inner>> {
        match self.inner.try_lock() {
            Ok(inner) => Some(inner),
            Err(TryLockError::Poisoned(error)) => Some(error.into_inner()),
            Err(TryLockError::WouldBlock) => {
                self.busy.fetch_add(1, Ordering::Relaxed);
                None
            }
        }
    }

    /// Take one record. `build` runs only for a record that is kept (AC-014).
    /// Says whether it was kept.
    fn record(&self, source: DetailSource, build: impl FnOnce() -> Detail) -> bool {
        self.stage.load(Ordering::Relaxed) != 0 && self.record_at(Instant::now(), source, build)
    }

    fn record_at(
        &self,
        started: Instant,
        source: DetailSource,
        build: impl FnOnce() -> Detail,
    ) -> bool {
        let Some(mut inner) = self.try_lock() else {
            return false;
        };
        self.end_due_capture(&mut inner, started);
        let to_log = self.stage.load(Ordering::Relaxed) & DETAIL != 0;
        let to_capture = |inner: &Inner| {
            inner
                .capture
                .as_ref()
                .filter(|capture| capture.running() && source.within(capture.scope))
                .map(|capture| capture.id)
        };
        if !to_log && to_capture(&inner).is_none() {
            return false;
        }
        let elapsed = inner
            .last_record
            .replace(started)
            .map(|previous| started.saturating_duration_since(previous))
            .unwrap_or_default();
        let before = inner.governor.sampling_divisor();
        let cost = Duration::from_nanos(self.unreported_cost_ns.swap(0, Ordering::Relaxed));
        inner.governor.observe_cost(cost, elapsed);
        let kept_one_in = inner.governor.sampling_divisor();
        let kept = inner.governor.should_sample();
        let captured = to_capture(&inner);
        drop(inner);

        if kept_one_in != before {
            tracing::debug!(
                target: DEVELOPER_LOG_TARGET,
                kept_one_in,
                reason = if kept_one_in > before { "cpu_limit" } else { "cpu_recovered" },
                thinned = self.thinned.load(Ordering::Relaxed),
                "developer detail rate changed"
            );
        }
        if !kept {
            self.thinned.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        let detail = build();
        if to_log && self.short_lived.load(Ordering::Relaxed) && log_losses().is_none() {
            // A gwtd command ends before a log of its own would pay off.
            with_established_log(&gwt_logs_dir(), || detail.write_to_log());
        } else if to_log {
            detail.write_to_log();
        }
        if let Some(capture) = captured {
            self.keep(detail, capture);
        }
        self.recorded.fetch_add(1, Ordering::Relaxed);
        let cost = u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX);
        self.unreported_cost_ns.fetch_add(cost, Ordering::Relaxed);
        true
    }

    fn keep(&self, detail: Detail, admitted_to: u64) {
        let Some(mut inner) = self.try_lock() else {
            return;
        };
        let Some(capture) = inner
            .capture
            .as_mut()
            .filter(|capture| capture.running() && capture.id == admitted_to)
        else {
            return;
        };
        capture.entries.push(detail);
        if capture.entries.len() >= MAX_CAPTURE_ENTRIES {
            self.end_capture(&mut inner, CaptureEnd::Full);
        }
    }

    fn losses(&self) -> CaptureLosses {
        CaptureLosses {
            thinned: self.thinned.load(Ordering::Relaxed),
            busy: self.busy.load(Ordering::Relaxed),
        }
    }

    fn end_due_capture(&self, inner: &mut Inner, now: Instant) {
        if inner
            .capture
            .as_ref()
            .is_some_and(|capture| capture.running() && now >= capture.ends)
        {
            self.end_capture(inner, CaptureEnd::Time);
        }
    }

    fn end_capture(&self, inner: &mut Inner, end: CaptureEnd) {
        let Some(capture) = inner.capture.as_mut().filter(|capture| capture.running()) else {
            return;
        };
        capture.ended = Some((end, UtcTimestamp::now()));
        let now = self.losses();
        capture.lost = CaptureLosses {
            thinned: now.thinned - capture.lost.thinned,
            busy: now.busy - capture.lost.busy,
        };
        self.set_stage(CAPTURE, false);
    }

    fn start_capture(
        &self,
        scope: CaptureScope,
        seconds: u64,
        trigger: CaptureTrigger,
    ) -> Result<(), String> {
        if !(1..=MAX_CAPTURE_SECONDS).contains(&seconds) {
            return Err(format!(
                "A capture can run for 1 to {MAX_CAPTURE_SECONDS} seconds."
            ));
        }
        let mut inner = self.lock();
        self.end_due_capture(&mut inner, Instant::now());
        match &inner.capture {
            Some(capture) if capture.running() => {
                return Err("A capture is already running. Stop it first.".into());
            }
            Some(_) => {
                return Err("The last capture is still here. Save or discard it first.".into());
            }
            None => {}
        }
        inner.captures += 1;
        inner.capture = Some(Capture {
            id: inner.captures,
            scope,
            trigger,
            seconds,
            started_at: UtcTimestamp::now(),
            ends: Instant::now() + Duration::from_secs(seconds),
            ended: None,
            entries: Vec::new(),
            lost: self.losses(),
        });
        self.set_stage(CAPTURE, true);
        Ok(())
    }

    fn stop_capture(&self) {
        self.end_capture(&mut self.lock(), CaptureEnd::Stopped);
    }

    fn discard_capture(&self) {
        let mut inner = self.lock();
        self.end_capture(&mut inner, CaptureEnd::Stopped);
        inner.capture = None;
    }

    fn capture_document(&self) -> Result<String, String> {
        let mut inner = self.lock();
        self.end_due_capture(&mut inner, Instant::now());
        let capture = inner
            .capture
            .as_ref()
            .ok_or("There is no capture to save.")?;
        let Some((ended, ended_at)) = capture.ended else {
            return Err("The capture is still running. Stop it first.".into());
        };
        let document = serde_json::json!({
            "kind": "gwt_developer_capture",
            "schema_version": CAPTURE_SCHEMA_VERSION,
            "gwt_version": env!("CARGO_PKG_VERSION"),
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "scope": capture.scope,
            "trigger": capture.trigger,
            "started_at": capture.started_at,
            "ended_at": ended_at,
            "ended": ended,
            "seconds": capture.seconds,
            "losses": capture.lost,
            "count": capture.entries.len(),
        });
        // One record to a line, so that a long capture can be read and searched.
        std::iter::once(serde_json::to_string(&document))
            .chain(capture.entries.iter().map(serde_json::to_string))
            .map(|line| line.map(|line| line + "\n"))
            .collect::<Result<String, _>>()
            .map_err(|error| error.to_string())
    }

    fn status(&self, saved: &DeveloperModeConfig) -> DeveloperModeStatus {
        let mut inner = self.lock();
        self.end_due_capture(&mut inner, Instant::now());
        let CaptureLosses { thinned, busy } = self.losses();
        DeveloperModeStatus {
            enabled: self.stage.load(Ordering::Relaxed) & DETAIL != 0,
            capture_next_start: saved.capture_next_start,
            capture: inner.capture.as_ref().map(Capture::status),
            recorded: self.recorded.load(Ordering::Relaxed),
            losses: Losses {
                thinned,
                busy,
                log: log_losses(),
            },
            kept_one_in: inner.governor.sampling_divisor(),
            cpu_percent_limit: inner.cpu_percent_limit,
        }
    }

    fn apply(&self, config: &DeveloperModeConfig) {
        let mut inner = self.lock();
        inner.governor = SelfBudgetGovernor::new(config.cpu_percent_limit);
        inner.cpu_percent_limit = config.cpu_percent_limit;
        self.set_stage(DETAIL, config.enabled);
    }
}

#[cfg(not(test))]
fn recorder() -> &'static Recorder {
    static RECORDER: std::sync::LazyLock<Recorder> =
        std::sync::LazyLock::new(|| Recorder::new(&DeveloperModeConfig::default()));
    &RECORDER
}

/// Tests of one binary run side by side, so each test thread has a recorder.
#[cfg(test)]
fn recorder() -> &'static Recorder {
    thread_local! {
        static RECORDER: &'static Recorder =
            Box::leak(Box::new(Recorder::new(&DeveloperModeConfig::default())));
    }
    RECORDER.with(|recorder| *recorder)
}

/// The stage in force, or `None` while Developer Mode records nothing.
pub fn stage() -> Option<Stage> {
    recorder().stage()
}

/// Apply the saved setting to this process.
pub(super) fn install(config: &DeveloperModeConfig) {
    recorder().apply(config);
}

/// Follow the settings in a process that runs one command and ends.
pub(super) fn install_short_lived(config: &DeveloperModeConfig) {
    install(config);
    recorder().short_lived.store(true, Ordering::Relaxed);
}

/// Begin the reserved capture. The reservation stays saved until
/// [`startup_claimed`]: a second gwt that hands over to the running one and
/// exits is not a start of gwt.
pub(super) fn begin_reserved_capture(config: &DeveloperModeConfig) {
    let Some(scope) = config.capture_next_start else {
        return;
    };
    let recorder = recorder();
    if recorder
        .start_capture(scope, STARTUP_CAPTURE_SECONDS, CaptureTrigger::Startup)
        .is_ok()
    {
        recorder.lock().open_reservation = Some(scope);
    }
}

/// This process is the gwt that keeps running, so the reservation is used up
/// (FR-008). A reservation that cannot be cleared would capture every start:
/// without the clearing there is no capture either.
pub(super) fn startup_claimed() {
    let recorder = recorder();
    let Some(scope) = recorder.lock().open_reservation.take() else {
        return;
    };
    let mut still_reserved = false;
    let cleared = Settings::update_global(|settings| {
        let reservation = &mut settings.developer_mode.capture_next_start;
        still_reserved = *reservation == Some(scope);
        if still_reserved {
            *reservation = None;
        }
        Ok(())
    });
    if let Err(error) = cleared {
        recorder.discard_capture();
        tracing::warn!(%error, "the startup capture was dropped: its reservation could not be cleared");
    } else if !still_reserved {
        // Taken back or replaced after this process read it. The new one stands.
        recorder.discard_capture();
    }
}

/// Turn the detail stage on or off, now and for later starts (FR-007).
pub fn set_enabled(enabled: bool) -> Result<(), String> {
    save(|config| config.enabled = enabled)?;
    recorder().set_stage(DETAIL, enabled);
    Ok(())
}

/// Reserve a capture of the next start, or take the reservation back.
pub fn reserve_next_start(scope: Option<CaptureScope>) -> Result<(), String> {
    save(|config| config.capture_next_start = scope)
}

fn save(change: impl FnOnce(&mut DeveloperModeConfig)) -> Result<(), String> {
    Settings::update_global(|settings| {
        change(&mut settings.developer_mode);
        Ok(())
    })
    .map_err(|error| error.to_string())
}

pub fn status() -> DeveloperModeStatus {
    let saved = Settings::load().unwrap_or_default().developer_mode;
    recorder().status(&saved)
}

/// Keep detailed records in memory for `seconds`, with or without the detail
/// stage. gwt writes them nowhere.
pub fn start_capture(scope: CaptureScope, seconds: u64) -> Result<(), String> {
    recorder().start_capture(scope, seconds, CaptureTrigger::User)
}

pub fn stop_capture() {
    recorder().stop_capture();
}

pub fn discard_capture() {
    recorder().discard_capture();
}

/// The finished capture as JSON lines, one header and one line per record. The
/// user reads it and saves it in the browser; gwt writes no file (FR-013).
pub fn capture_document() -> Result<String, String> {
    recorder().capture_document()
}

/// What the settings screen asks for. Every request gets one [`Reply`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Request {
    Status,
    SetEnabled {
        enabled: bool,
    },
    ReserveNextStart {
        scope: Option<CaptureScope>,
    },
    StartCapture {
        scope: CaptureScope,
        seconds: u64,
    },
    StopCapture,
    DiscardCapture,
    /// The whole text of the finished capture.
    Document,
}

impl Request {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::SetEnabled { .. } => "set_enabled",
            Self::ReserveNextStart { .. } => "reserve_next_start",
            Self::StartCapture { .. } => "start_capture",
            Self::StopCapture => "stop_capture",
            Self::DiscardCapture => "discard_capture",
            Self::Document => "document",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Reply {
    pub status: DeveloperModeStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub document: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Do what the screen asked and say how things stand afterwards. Reads and
/// writes the settings file, so callers run it off the event loop.
pub fn answer(request: Request) -> Reply {
    let mut document = None;
    let done = match request {
        Request::Status => Ok(()),
        Request::SetEnabled { enabled } => set_enabled(enabled),
        Request::ReserveNextStart { scope } => reserve_next_start(scope),
        Request::StartCapture { scope, seconds } => start_capture(scope, seconds),
        Request::StopCapture => {
            stop_capture();
            Ok(())
        }
        Request::DiscardCapture => {
            discard_capture();
            Ok(())
        }
        Request::Document => capture_document().map(|text| document = Some(text)),
    };
    Reply {
        status: status(),
        document,
        error: done.err(),
    }
}

/// The CPU clock of the thread a measurement began on.
#[derive(Debug, Clone, Copy)]
pub(super) struct CpuClock {
    thread: ThreadId,
    used: Duration,
}

impl CpuClock {
    /// `None` while Developer Mode records nothing: reading the clock is part
    /// of the detail.
    pub(super) fn start() -> Option<Self> {
        stage()?;
        Some(Self {
            thread: std::thread::current().id(),
            used: thread_cpu_time()?,
        })
    }

    pub(super) fn since(clock: Option<Self>) -> Cpu {
        clock
            .filter(|clock| clock.thread == std::thread::current().id())
            .and_then(|clock| Some(thread_cpu_time()?.saturating_sub(clock.used)))
            .map_or(Cpu::Unattributed, |used| Cpu::Micros(micros(used)))
    }
}

#[cfg(unix)]
fn thread_cpu_time() -> Option<Duration> {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `time` is a valid output pointer for this thread's own clock.
    let read = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut time) };
    (read == 0).then(|| {
        Duration::new(
            u64::try_from(time.tv_sec).unwrap_or_default(),
            u32::try_from(time.tv_nsec).unwrap_or_default(),
        )
    })
}

#[cfg(windows)]
fn thread_cpu_time() -> Option<Duration> {
    use windows::Win32::{
        Foundation::FILETIME,
        System::Threading::{GetCurrentThread, GetThreadTimes},
    };
    let (mut created, mut exited, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    // SAFETY: every output pointer is valid, and the pseudo handle denotes the
    // calling thread and must not be closed.
    unsafe {
        GetThreadTimes(
            GetCurrentThread(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    }
    .ok()?;
    let ticks =
        |time: FILETIME| (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
    Some(Duration::from_nanos((ticks(kernel) + ticks(user)) * 100))
}

/// One event handled on the GUI event loop.
pub(super) fn record_event(label: &str, elapsed: Duration) {
    recorder().record(DetailSource::EventLoop, || {
        // The timer reports only elapsed time.
        Detail::timed(
            DetailSource::EventLoop,
            Name::event(label),
            elapsed,
            Cpu::Unattributed,
        )
    });
}

pub(super) fn record_operation(operation: &str, elapsed: Duration) {
    recorder().record(DetailSource::Operation, || {
        Detail::timed(
            DetailSource::Operation,
            Name::operation(operation),
            elapsed,
            Cpu::Unattributed,
        )
    });
}

pub(super) fn record_route(
    route: super::PerfRoute,
    phase: Option<Cow<'static, str>>,
    elapsed: Duration,
    cpu: Cpu,
) {
    recorder().record(DetailSource::Route, || Detail {
        phase,
        ..Detail::timed(DetailSource::Route, Name::fixed(route.name()), elapsed, cpu)
    });
}

/// What one screen was sent last, as keyed hashes that never leave the process.
#[derive(Default)]
pub struct SentLedger(Mutex<SentHashes>);

#[derive(Default)]
struct SentHashes {
    epoch: u64,
    key: RandomState,
    last: HashMap<u64, u64>,
}

impl SentLedger {
    /// Nobody looked at this message, so the next one has nothing to be
    /// compared with.
    fn skip(&self, kind: &str, target: Option<&str>) {
        let mut hashes = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !hashes.last.is_empty() {
            let slot = hashes.key.hash_one((kind, target));
            hashes.last.remove(&slot);
        }
    }

    fn compare(&self, epoch: u64, kind: &str, target: Option<&str>, payload: &str) -> Repeat {
        // Terminal output is a stream: two equal chunks are not a resend.
        if kind == "terminal_output" {
            return Repeat::NotCompared;
        }
        let mut hashes = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if hashes.epoch != epoch || hashes.last.len() >= MAX_SENT_TARGETS {
            hashes.last.clear();
            hashes.epoch = epoch;
        }
        let slot = hashes.key.hash_one((kind, target));
        let hash = hashes.key.hash_one(payload);
        match hashes.last.insert(slot, hash) {
            None => Repeat::NotCompared,
            Some(previous) if previous == hash => Repeat::Same,
            Some(_) => Repeat::Changed,
        }
    }
}

/// One message about to go to a screen: its kind, its size on the wire and
/// whether its content repeats the previous one of that kind. The content
/// itself is only hashed.
pub fn record_sent(
    ledger: &SentLedger,
    kind: &'static str,
    target: Option<&str>,
    content: &str,
    wire_bytes: usize,
) {
    let recorder = recorder();
    let kept = recorder.record(DetailSource::Sent, || Detail {
        bytes: Some(wire_bytes as u64),
        repeat: Some(ledger.compare(
            recorder.epoch.load(Ordering::Relaxed),
            kind,
            target,
            content,
        )),
        ..Detail::new(DetailSource::Sent, Name::fixed(kind))
    });
    if !kept && recorder.stage().is_some() {
        ledger.skip(kind, target);
    }
}

/// End this test thread's capture and say what it holds: names and sizes.
#[cfg(test)]
pub(crate) fn stop_and_list() -> Vec<(String, Option<u64>)> {
    stop_capture();
    let inner = recorder().lock();
    inner.capture.as_ref().map_or_else(Vec::new, |capture| {
        capture
            .entries
            .iter()
            .map(|entry| (entry.name.0.to_string(), entry.bytes))
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::perf::{dispatch::DispatchCollector, PerfRoute, RouteTimer};
    use gwt_core::test_support::ScopedGwtHome;
    use std::{
        io::{self, Write},
        path::Path,
        sync::Arc,
    };

    /// A home, and everything this thread writes to the canonical log.
    struct Fixture {
        home: tempfile::TempDir,
        log: Arc<Mutex<Vec<u8>>>,
        _gwt_home: ScopedGwtHome,
        _subscriber: tracing::subscriber::DefaultGuard,
    }

    #[derive(Clone)]
    struct LogBuffer(Arc<Mutex<Vec<u8>>>);

    impl Write for LogBuffer {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Fixture {
        fn new() -> Self {
            let home = tempfile::tempdir().unwrap();
            let log = Arc::new(Mutex::new(Vec::new()));
            let buffer = LogBuffer(log.clone());
            let subscriber = tracing_subscriber::fmt()
                .json()
                .with_max_level(tracing::Level::DEBUG)
                .with_writer(move || buffer.clone())
                .finish();
            Self {
                _gwt_home: ScopedGwtHome::set(home.path()),
                home,
                log,
                _subscriber: tracing::subscriber::set_default(subscriber),
            }
        }

        fn log(&self) -> String {
            String::from_utf8(self.log.lock().unwrap().clone()).unwrap()
        }

        fn details(&self) -> Vec<serde_json::Value> {
            self.log()
                .lines()
                .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
                .filter(|line| line["target"] == DEVELOPER_LOG_TARGET)
                .map(|line| line["fields"].clone())
                .collect()
        }

        fn files(&self) -> Vec<String> {
            fn walk(dir: &Path, found: &mut Vec<String>) {
                for entry in std::fs::read_dir(dir).unwrap().flatten() {
                    if entry.file_type().unwrap().is_dir() {
                        walk(&entry.path(), found);
                    } else {
                        found.push(entry.file_name().into_string().unwrap());
                    }
                }
            }
            let mut found = Vec::new();
            walk(self.home.path(), &mut found);
            found
        }
    }

    fn any_detail() -> Detail {
        Detail::new(DetailSource::Route, Name::fixed("search"))
    }

    /// The header line of the finished capture, then its records.
    fn captured() -> Vec<serde_json::Value> {
        capture_document()
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    #[test]
    fn a_record_never_enters_a_capture_that_began_after_it() {
        let _fixture = Fixture::new();
        start_capture(CaptureScope::Sent, 60).unwrap();
        recorder().record(DetailSource::Sent, || {
            // While the record is built, the user starts over with other data.
            discard_capture();
            start_capture(CaptureScope::Routes, 60).unwrap();
            any_detail()
        });
        assert_eq!(stop_and_list(), []);
    }

    #[test]
    fn a_message_nobody_looked_at_breaks_the_comparison() {
        let fixture = Fixture::new();
        set_enabled(true).unwrap();
        let ledger = SentLedger::default();
        let send = |text| record_sent(&ledger, "status", None, text, text.len());
        send("a");
        {
            // Another thread is recording: "b" is lost.
            let _busy = recorder().lock();
            send("b");
        }
        send("a");
        send("a");
        let repeats: Vec<_> = fixture
            .details()
            .iter()
            .map(|detail| detail["repeat"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(repeats, ["not_compared", "not_compared", "same"]);
    }

    #[test]
    fn every_way_to_time_a_route_phase_is_recorded_once() {
        let fixture = Fixture::new();
        set_enabled(true).unwrap();
        let mut clock = crate::perf::RoutePhaseClock::start(PerfRoute::Search);
        clock.mark("runtime");
        clock.mark_total("launch_thread");
        crate::perf::record_route_phase(PerfRoute::Search, "admission", Duration::ZERO);
        crate::perf::record_route_phase_part(PerfRoute::Search, "runner", "query", Duration::ZERO);
        let phases: Vec<_> = fixture
            .details()
            .iter()
            .map(|detail| detail["phase"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(
            phases,
            ["runtime", "launch_thread", "admission", "runner.query"]
        );
    }

    #[test]
    fn a_command_that_runs_once_adds_to_the_log_gwt_keeps_and_never_makes_one() {
        let fixture = Fixture::new();
        install_short_lived(&DeveloperModeConfig {
            enabled: true,
            ..Default::default()
        });
        record_operation("issue.view", Duration::from_secs(1));
        assert_eq!(fixture.files(), Vec::<String>::new());

        let log = gwt_core::logging::current_log_file(&gwt_logs_dir());
        std::fs::create_dir_all(gwt_logs_dir()).unwrap();
        std::fs::write(&log, "").unwrap();
        record_operation("issue.view", Duration::from_secs(1));
        let line: serde_json::Value =
            serde_json::from_str(std::fs::read_to_string(&log).unwrap().trim()).unwrap();
        assert_eq!(line["target"], DEVELOPER_LOG_TARGET);
        assert_eq!(line["fields"]["name"], "issue.view");
        assert_eq!(line["fields"]["elapsed_us"], 1_000_000);
    }

    #[test]
    fn a_reservation_changed_during_the_start_is_kept_and_the_old_one_captures_nothing() {
        let _fixture = Fixture::new();
        reserve_next_start(Some(CaptureScope::All)).unwrap();
        begin_reserved_capture(&Settings::load().unwrap().developer_mode);
        reserve_next_start(Some(CaptureScope::Routes)).unwrap();
        startup_claimed();
        assert_eq!(status().capture, None);
        assert_eq!(status().capture_next_start, Some(CaptureScope::Routes));
    }

    #[test]
    fn nothing_is_built_or_written_until_it_is_turned_on() {
        let fixture = Fixture::new();
        assert_eq!(stage(), None);
        recorder().record(DetailSource::Route, || panic!("built while off"));
        record_operation("issue.view", Duration::from_secs(1));
        assert!(CpuClock::start().is_none());

        assert_eq!(status().recorded, 0);
        assert!(fixture.details().is_empty());
        assert!(fixture.files().is_empty());
    }

    #[test]
    fn the_setting_survives_a_restart_and_writes_only_to_the_canonical_log() {
        let fixture = Fixture::new();
        set_enabled(true).unwrap();
        let saved = fixture.files();

        // A new process reads what was saved.
        install(&DeveloperModeConfig::default());
        assert_eq!(stage(), None);
        install(&Settings::load().unwrap().developer_mode);
        assert_eq!(stage(), Some(Stage::Detail));

        drop(RouteTimer::start(PerfRoute::Search));
        crate::perf::RoutePhaseClock::start(PerfRoute::Search).mark("runtime");
        DispatchCollector::start().record("Frontend", Duration::from_secs(1), None, Instant::now());

        let details = fixture.details();
        let named = |index: usize| {
            (
                details[index]["source"].as_str().unwrap().to_owned(),
                details[index]["name"].as_str().unwrap().to_owned(),
            )
        };
        assert_eq!(details.len(), 3, "{details:?}");
        assert_eq!(named(0), ("route".into(), "search".into()));
        assert!(details[0]["cpu_us"].is_u64(), "{details:?}");
        assert_eq!(details[1]["phase"], "runtime");
        assert_eq!(named(2), ("event_loop".into(), "Frontend".into()));
        assert_eq!(details[2]["elapsed_us"], 1_000_000);
        assert_eq!(details[2]["cpu_unattributed"], true);
        assert_eq!(fixture.files(), saved);

        set_enabled(false).unwrap();
        assert!(!Settings::load().unwrap().developer_mode.enabled);
        assert_eq!(stage(), None);
    }

    /// developer-mode AC-002: the same requests, with nothing recorded, with
    /// the detail stage, and with a capture on top of it.
    #[test]
    fn requests_are_answered_and_sent_the_same_whether_it_is_on_or_off() {
        use gwt_github::{
            client::{FetchResult, IssueClient},
            IssueNumber,
        };
        let work = |stage: Option<Stage>| {
            let fixture = Fixture::new();
            if stage.is_some() {
                set_enabled(true).unwrap();
            }
            if stage == Some(Stage::Capture) {
                start_capture(CaptureScope::All, 60).unwrap();
            }
            assert_eq!(super::stage(), stage);
            let recorded = status().recorded;

            let repo = fixture.home.path().join("repo");
            std::fs::create_dir_all(&repo).unwrap();
            for args in [
                vec!["init", "--quiet"],
                vec![
                    "remote",
                    "add",
                    "origin",
                    "https://github.com/example/repo.git",
                ],
            ] {
                let git = gwt_core::test_support::fixture_git_command(&repo)
                    .args(args)
                    .status();
                assert!(git.unwrap().success());
            }
            let mut env = crate::cli::TestEnv::new(repo.clone());
            let mut ask = |operation: &str, params: serde_json::Value| {
                env.stdin = serde_json::json!({
                    "schema_version": 1,
                    "operation": operation,
                    "params": params,
                })
                .to_string();
                env.stdout.clear();
                let code = crate::cli::dispatch(&mut env, &["gwtd".to_string()]);
                assert_eq!(
                    code,
                    0,
                    "{operation}: {:?}",
                    String::from_utf8(env.stderr.clone())
                );
                // The rest of an answer names the home, and each run has its own.
                let answer: serde_json::Value = serde_json::from_slice(&env.stdout).unwrap();
                [answer["output"].clone(), answer["data"].clone()]
            };
            let mut answers = Vec::new();
            for title in ["Login fails", "Logo is old"] {
                let issue = serde_json::json!({ "title": title, "body": "See above." });
                answers.push(ask("issue.create", issue));
            }
            let edit = serde_json::json!({ "number": 1, "body": "A cookie expired." });
            answers.push(ask("issue.edit", edit));
            // Its answer has the time in it; the queue it leaves is compared.
            let order = serde_json::json!({ "numbers": [2, 1] });
            ask("scheduler.queue.push", order);
            let view = serde_json::json!({ "number": 1, "refresh": true });
            answers.push(ask("issue.view", view));

            let taken = status().recorded - recorded;
            assert_eq!(taken > 0, stage.is_some(), "{taken} records");
            let issues = [1, 2].map(|number| {
                let FetchResult::Updated(issue) =
                    env.client.fetch(IssueNumber(number), None).unwrap()
                else {
                    panic!("a fresh fetch");
                };
                (issue.title, issue.body, issue.labels)
            });
            let queue: Vec<_> =
                crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(&repo))
                    .unwrap()
                    .terminal_queues[&crate::process::current_hostname()]
                    .entries
                    .iter()
                    .map(|entry| entry.number)
                    .collect();
            (answers, queue, env.client.call_log(), issues)
        };
        let off = work(None);
        assert_eq!(off.1.len(), 2, "both wait in the queue");
        for stage in [Stage::Detail, Stage::Capture] {
            assert_eq!(work(Some(stage)), off, "{stage:?}");
        }
    }

    /// developer-mode AC-011 (FR-013). The whole traffic of a child process
    /// goes to a proxy of this test, so any connection it opens is seen.
    #[test]
    fn nothing_leaves_this_computer_while_records_are_taken_and_saved() {
        use std::{
            io::{BufRead, BufReader},
            net::{TcpListener, TcpStream},
        };
        const TEST: &str = "perf::developer::tests::\
            nothing_leaves_this_computer_while_records_are_taken_and_saved";
        const CHILD: &str = "GWT_DEVELOPER_MODE_TRAFFIC_CHILD";
        if std::env::var_os(CHILD).is_some() {
            let _fixture = Fixture::new();
            let ask = |request| {
                let reply = answer(request);
                assert_eq!(reply.error, None);
                reply.document
            };
            let scope = CaptureScope::All;
            ask(Request::SetEnabled { enabled: true });
            ask(Request::ReserveNextStart { scope: Some(scope) });
            ask(Request::StartCapture { scope, seconds: 60 });
            drop(RouteTimer::start(PerfRoute::Search));
            record_operation("issue.view", Duration::from_secs(1));
            record_event("Frontend", Duration::ZERO);
            record_sent(&SentLedger::default(), "status", None, "text", 4);
            ask(Request::StopCapture);
            let document = ask(Request::Document).unwrap();
            assert_eq!(document.lines().count(), 5, "{document}");
            ask(Request::DiscardCapture);
            ask(Request::SetEnabled { enabled: false });
            return;
        }

        const DONE: &str = "done\n";
        let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = proxy.local_addr().unwrap();
        let seen = std::thread::spawn(move || {
            let mut requests = Vec::new();
            loop {
                let (stream, _) = proxy.accept().unwrap();
                let mut request = String::new();
                let _ = BufReader::new(stream).read_line(&mut request);
                if request == DONE {
                    return requests;
                }
                requests.push(request);
            }
        });
        let mut child = gwt_core::process::hidden_command(std::env::current_exe().unwrap());
        child
            .args(["--exact", TEST, "--nocapture"])
            .env(CHILD, "1")
            // `gh` may start: its connection ends at the proxy too.
            .env("GWT_TEST_GH_SANDBOX", "1")
            .env_remove("NO_PROXY")
            .env_remove("no_proxy");
        for scheme in ["HTTP", "HTTPS", "ALL"] {
            let name = format!("{scheme}_PROXY");
            child.env(name.to_lowercase(), format!("http://{address}"));
            child.env(name, format!("http://{address}"));
        }
        let output = child.output().unwrap();
        TcpStream::connect(address)
            .unwrap()
            .write_all(DONE.as_bytes())
            .unwrap();
        assert_eq!(seen.join().unwrap(), Vec::<String>::new());
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn no_record_holds_text_that_came_from_outside_the_source() {
        const SECRET: &str = "ghp_developerModeSecret0123456789";
        let fixture = Fixture::new();
        set_enabled(true).unwrap();
        start_capture(CaptureScope::All, 60).unwrap();

        record_operation(SECRET, Duration::from_secs(1));
        record_event(&format!("{SECRET} /home/person/project"), Duration::ZERO);
        let ledger = SentLedger::default();
        record_sent(
            &ledger,
            "terminal_snapshot",
            Some(SECRET),
            SECRET,
            SECRET.len(),
        );

        let text = fixture.log();
        stop_capture();
        let document = capture_document().unwrap();
        for written in [&text, &document] {
            assert!(!written.contains(SECRET), "{written}");
            assert!(!written.contains("/home/person"), "{written}");
        }
        let details = fixture.details();
        assert_eq!(details[0]["name"], "unknown");
        assert_eq!(details[1]["name"], "unknown");
        assert_eq!(details[2]["bytes"], SECRET.len());
        assert_eq!(captured()[0]["count"], 3);
    }

    #[test]
    fn a_repeat_is_told_apart_from_a_message_nobody_compared() {
        let ledger = SentLedger::default();
        let compare = |epoch, kind, target, payload| ledger.compare(epoch, kind, target, payload);
        assert_eq!(compare(1, "status", Some("a"), "x"), Repeat::NotCompared);
        assert_eq!(compare(1, "status", Some("a"), "x"), Repeat::Same);
        assert_eq!(compare(1, "status", Some("b"), "x"), Repeat::NotCompared);
        assert_eq!(compare(1, "status", Some("a"), "y"), Repeat::Changed);
        // A pause in between leaves nothing to compare with.
        assert_eq!(compare(2, "status", Some("a"), "y"), Repeat::NotCompared);
        assert_eq!(
            compare(2, "terminal_output", None, "y"),
            Repeat::NotCompared
        );
        assert_eq!(
            compare(2, "terminal_output", None, "y"),
            Repeat::NotCompared
        );
    }

    #[test]
    fn cpu_time_is_not_guessed_for_work_that_moved_to_another_thread() {
        let _fixture = Fixture::new();
        set_enabled(true).unwrap();
        let clock = CpuClock::start().unwrap();
        assert!(matches!(CpuClock::since(Some(clock)), Cpu::Micros(_)));
        let elsewhere = std::thread::spawn(move || CpuClock::since(Some(clock)))
            .join()
            .unwrap();
        assert_eq!(elsewhere, Cpu::Unattributed);
        assert_eq!(CpuClock::since(None), Cpu::Unattributed);
    }

    #[test]
    fn the_details_thin_out_when_they_cost_more_than_their_share() {
        let fixture = Fixture::new();
        let window = Duration::from_secs(1);
        let recorder =
            Recorder::with_governor(true, SelfBudgetGovernor::with_window(1.0, window), 1.0);
        let mut now = Instant::now();
        let mut built = 0;
        for _ in 0..200 {
            // A whole window after the last record, all of it spent on recording.
            now += window;
            recorder
                .unreported_cost_ns
                .fetch_add(1_000_000_000, Ordering::Relaxed);
            recorder.record_at(now, DetailSource::Route, || {
                built += 1;
                any_detail()
            });
        }

        let status = recorder.status(&DeveloperModeConfig::default());
        assert!(status.kept_one_in > 1, "{status:?}");
        assert_eq!(status.recorded, built);
        assert_eq!(status.recorded + status.losses.thinned, 200);
        assert!(status.losses.thinned > 100, "{status:?}");
        let changes: Vec<_> = fixture
            .details()
            .into_iter()
            .filter(|fields| fields["reason"] == "cpu_limit")
            .collect();
        assert_eq!(changes[0]["kept_one_in"], 2);
    }

    #[test]
    fn a_busy_recorder_loses_the_record_and_never_holds_the_caller() {
        let recorder = Recorder::new(&DeveloperModeConfig {
            enabled: true,
            ..DeveloperModeConfig::default()
        });
        let held = recorder.lock();
        // Would deadlock if it waited.
        recorder.record(DetailSource::Route, any_detail);
        drop(held);
        let status = recorder.status(&DeveloperModeConfig::default());
        assert_eq!((status.recorded, status.losses.busy), (0, 1));
    }

    #[test]
    fn a_capture_keeps_its_scope_in_memory_until_the_user_saves_it() {
        let fixture = Fixture::new();
        assert!(start_capture(CaptureScope::Routes, 0).is_err());
        assert!(start_capture(CaptureScope::Routes, MAX_CAPTURE_SECONDS + 1).is_err());
        start_capture(CaptureScope::Routes, 60).unwrap();
        assert!(start_capture(CaptureScope::All, 60).is_err());
        assert_eq!(stage(), Some(Stage::Capture));

        drop(RouteTimer::start(PerfRoute::Search));
        record_operation("issue.view", Duration::from_secs(1));
        assert!(capture_document().is_err(), "still running");
        stop_capture();
        assert_eq!(stage(), None);
        drop(RouteTimer::start(PerfRoute::Search));

        // The detail stage is off, so the log has nothing.
        assert!(fixture.details().is_empty());
        assert!(fixture.files().is_empty());
        let document = captured();
        assert_eq!(document[0]["count"], 1);
        assert_eq!(document[0]["ended"], "stopped");
        assert_eq!(document.len(), 2);
        assert_eq!(document[1]["name"], "search");
        assert!(
            start_capture(CaptureScope::All, 60).is_err(),
            "not discarded"
        );
        discard_capture();
        assert!(capture_document().is_err());
        start_capture(CaptureScope::All, 60).unwrap();
    }

    #[test]
    fn a_capture_ends_by_itself() {
        let _fixture = Fixture::new();
        start_capture(CaptureScope::All, 60).unwrap();
        recorder().lock().capture.as_mut().unwrap().ends = Instant::now();
        assert_eq!(status().capture.unwrap().ended, Some(CaptureEnd::Time));
        assert_eq!(stage(), None);

        discard_capture();
        start_capture(CaptureScope::All, 60).unwrap();
        recorder().lock().capture.as_mut().unwrap().entries =
            vec![any_detail(); MAX_CAPTURE_ENTRIES - 1];
        record_operation("issue.view", Duration::from_secs(1));
        record_operation("issue.view", Duration::from_secs(1));
        let capture = status().capture.unwrap();
        assert_eq!(capture.ended, Some(CaptureEnd::Full));
        assert_eq!(capture.entries, MAX_CAPTURE_ENTRIES);
    }

    #[test]
    fn a_reserved_capture_is_used_by_one_start_only() {
        let _fixture = Fixture::new();
        reserve_next_start(Some(CaptureScope::EventLoop)).unwrap();
        let start = || {
            discard_capture();
            begin_reserved_capture(&Settings::load().unwrap().developer_mode);
            status().capture
        };

        // A gwt that hands over to the running one leaves it reserved.
        assert_eq!(start().unwrap().trigger, CaptureTrigger::Startup);
        assert!(status().capture_next_start.is_some());

        assert_eq!(start().unwrap().scope, CaptureScope::EventLoop);
        let _collector = DispatchCollector::start();
        assert!(status().capture.is_some(), "it runs on past the start");
        assert_eq!(status().capture_next_start, None);
        assert_eq!(start(), None);
    }

    #[test]
    fn a_reservation_that_cannot_be_cleared_captures_nothing() {
        let fixture = Fixture::new();
        reserve_next_start(Some(CaptureScope::All)).unwrap();
        begin_reserved_capture(&Settings::load().unwrap().developer_mode);
        let config = Settings::global_config_path().unwrap();
        std::fs::write(&config, "developer_mode = 1").unwrap();

        startup_claimed();
        assert_eq!(
            recorder().lock().capture.as_ref().map(Capture::status),
            None
        );
        assert!(fixture.log().contains("could not be cleared"));
    }

    #[test]
    fn the_screen_gets_one_answer_with_the_state_after_its_request() {
        let _fixture = Fixture::new();
        let ask = |request: serde_json::Value| {
            serde_json::to_value(answer(serde_json::from_value(request).unwrap())).unwrap()
        };
        let on = ask(serde_json::json!({ "action": "set_enabled", "enabled": true }));
        assert_eq!(on["status"]["enabled"], true);
        assert_eq!(on["status"]["losses"]["log"], serde_json::Value::Null);
        assert_eq!(on.get("error"), None);
        let reserved = ask(serde_json::json!({ "action": "reserve_next_start", "scope": "all" }));
        assert_eq!(reserved["status"]["capture_next_start"], "all");

        let start = serde_json::json!({ "action": "start_capture", "scope": "all", "seconds": 60 });
        assert_eq!(
            ask(start.clone())["status"]["capture"]["ended"],
            serde_json::Value::Null
        );
        assert!(ask(start)["error"]
            .as_str()
            .unwrap()
            .contains("already running"));
        assert!(ask(serde_json::json!({ "action": "document" }))
            .get("document")
            .is_none());
        ask(serde_json::json!({ "action": "stop_capture" }));
        let document = ask(serde_json::json!({ "action": "document" }));
        assert!(document["document"]
            .as_str()
            .unwrap()
            .contains("gwt_developer_capture"));
        let discarded = ask(serde_json::json!({ "action": "discard_capture" }));
        assert_eq!(discarded["status"]["capture"], serde_json::Value::Null);
    }

    #[test]
    fn a_measurement_taken_under_developer_mode_says_so() {
        let _fixture = Fixture::new();
        let sample = || {
            serde_json::to_value(crate::perf::PerfRecord::sample(
                UtcTimestamp::now(),
                crate::perf::PerfStream::Ui,
                "route:search",
                1.0,
                crate::perf::PerfUnit::Milliseconds,
            ))
            .unwrap()
        };
        let plain = sample();
        assert_eq!(plain.get("developer_mode"), None);
        set_enabled(true).unwrap();
        let detailed = sample();
        assert_eq!(detailed["developer_mode"], "detail");
        start_capture(CaptureScope::All, 60).unwrap();
        assert_eq!(sample()["developer_mode"], "capture");

        let records: Vec<crate::perf::summary::PerfLogRecord> = [plain, detailed]
            .into_iter()
            .map(|record| serde_json::from_value(record).unwrap())
            .collect();
        let summary =
            crate::perf::summary::summarize(&records, &crate::perf::PerfBudgets::default(), None);
        assert_eq!(
            (
                summary.targets[0].count,
                summary.targets[0].developer_mode_count
            ),
            (2, 1)
        );
    }
}
