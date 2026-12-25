//! One process startup, including overlapping work and input readiness (#3808).
//! Samples use the existing perf sink; absent milestones remain absent.

use std::{
    collections::{HashMap, HashSet},
    sync::{Mutex, OnceLock},
    time::Instant,
};

use gwt_core::timestamp::UtcTimestamp;
use serde::{Deserialize, Serialize};

use super::{summary::PerfLogRecord, PerfRecord};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartupPhase {
    ProcessStart,
    TrayReady,
    RuntimeInit,
    WorkspaceRestore,
    ProjectStateLoad,
    SessionLoad,
    BrowserInit,
    /// The frontend mounted its initial terminal surfaces.
    #[serde(alias = "canvas_ready")]
    SurfaceReady,
    FirstFrame,
    RestoreDrain,
    /// Issue #4520 AC-3: the restore drain's own phases, so a slow drain is
    /// attributable in the report rather than only in the tracing log.
    RestoreDrainResume,
    RestoreDrainPmEnsure,
    PtyStart,
    IndexRuntimeReady,
    ShellInteractive,
    TerminalInteractive,
    /// Issue #4378: one `git worktree list` run during startup. Unlike the
    /// milestones above it can repeat, so it is counted rather than missing.
    WorktreeInventory,
    /// Each logged Git completion during the startup observation window.
    GitCommand,
    /// Issue #4415: repository identity discovery, counted separately from
    /// other commands while remaining part of the overall Git totals.
    GitCommonDir,
    /// Issue #4520 AC-2: one GUI event-loop dispatch that blocked past
    /// [`EVENT_LOOP_STALL_MS`] during the startup observation window.
    EventLoopStall,
}

/// Issue #4520 AC-2: an event-loop dispatch longer than this is a stall.
pub const EVENT_LOOP_STALL_MS: f64 = 100.0;

/// Git commands and event-loop stalls are observed for this long after process
/// start, since background startup work can outlive the restore drain.
const STARTUP_OBSERVATION_MS: f64 = 600_000.0;

impl StartupPhase {
    pub fn name(self) -> &'static str {
        match self {
            Self::ProcessStart => "process_start",
            Self::TrayReady => "tray_ready",
            Self::RuntimeInit => "runtime_init",
            Self::WorkspaceRestore => "workspace_restore",
            Self::ProjectStateLoad => "project_state_load",
            Self::SessionLoad => "session_load",
            Self::BrowserInit => "browser_init",
            Self::SurfaceReady => "surface_ready",
            Self::FirstFrame => "first_frame",
            Self::RestoreDrain => "restore_drain",
            Self::RestoreDrainResume => "restore_drain_resume",
            Self::RestoreDrainPmEnsure => "restore_drain_pm_ensure",
            Self::PtyStart => "pty_start",
            Self::IndexRuntimeReady => "index_runtime_ready",
            Self::ShellInteractive => "shell_interactive",
            Self::TerminalInteractive => "terminal_interactive",
            Self::WorktreeInventory => "worktree_inventory",
            Self::GitCommand => "git_command",
            Self::GitCommonDir => "git_common_dir",
            Self::EventLoopStall => "event_loop_stall",
        }
    }

    const ALL: [Self; 14] = [
        Self::ProcessStart,
        Self::TrayReady,
        Self::RuntimeInit,
        Self::WorkspaceRestore,
        Self::ProjectStateLoad,
        Self::SessionLoad,
        Self::BrowserInit,
        Self::SurfaceReady,
        Self::FirstFrame,
        Self::RestoreDrain,
        Self::PtyStart,
        Self::IndexRuntimeReady,
        Self::ShellInteractive,
        Self::TerminalInteractive,
    ];
}

/// Metadata attached to a perf row, never terminal bytes or project paths.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StartupSample {
    pub startup_id: String,
    pub process_started_at: UtcTimestamp,
    pub phase: StartupPhase,
    pub start_ms: f64,
    pub restored_window_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_id: Option<String>,
    /// How many items the phase processed, e.g. Session files parsed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<usize>,
    #[serde(default)]
    pub git_spawn_count: u64,
    #[serde(default)]
    pub git_duration_ms: f64,
    /// The dispatch label of an [`StartupPhase::EventLoopStall`] row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<String>,
}

struct TerminalReadiness {
    started_ms: f64,
    restored: bool,
    frontend_ready: bool,
    pty_ready: bool,
}

/// Clock-independent state, so readiness ordering and budgets are testable.
pub struct StartupRun {
    id: String,
    started_at: UtcTimestamp,
    restored_window_count: usize,
    seen: HashSet<StartupPhase>,
    terminals: HashMap<String, TerminalReadiness>,
}

impl StartupRun {
    pub fn new(started_at: UtcTimestamp) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            started_at,
            restored_window_count: 0,
            seen: HashSet::new(),
            terminals: HashMap::new(),
        }
    }

    pub fn set_restored_window_count(&mut self, count: usize) {
        self.restored_window_count = count;
    }

    pub fn phase(
        &mut self,
        phase: StartupPhase,
        start_ms: f64,
        duration_ms: f64,
    ) -> Option<PerfRecord> {
        self.counted_phase(phase, start_ms, duration_ms, None, (0, 0.0))
    }

    pub fn phase_with_git(
        &mut self,
        phase: StartupPhase,
        start_ms: f64,
        duration_ms: f64,
        git_spawn_count: u64,
        git_duration_ms: f64,
    ) -> Option<PerfRecord> {
        self.counted_phase(
            phase,
            start_ms,
            duration_ms,
            None,
            (git_spawn_count, git_duration_ms),
        )
    }

    /// Issue #4377 (AC-4): the Session ledger read on the startup thread and
    /// how many Session files it parsed there.
    pub fn session_load(
        &mut self,
        start_ms: f64,
        duration_ms: f64,
        count: usize,
    ) -> Option<PerfRecord> {
        self.counted_phase(
            StartupPhase::SessionLoad,
            start_ms,
            duration_ms,
            Some(count),
            (0, 0.0),
        )
    }

    fn counted_phase(
        &mut self,
        phase: StartupPhase,
        start_ms: f64,
        duration_ms: f64,
        count: Option<usize>,
        git_cost: (u64, f64),
    ) -> Option<PerfRecord> {
        if !start_ms.is_finite()
            || !duration_ms.is_finite()
            || start_ms < 0.0
            || duration_ms < 0.0
            || self.seen.contains(&phase)
        {
            return None;
        }
        self.seen.insert(phase);
        Some(self.sample(phase, start_ms, duration_ms, None, count, git_cost))
    }

    fn sample(
        &self,
        phase: StartupPhase,
        start_ms: f64,
        duration_ms: f64,
        window_id: Option<String>,
        count: Option<usize>,
        git_cost: (u64, f64),
    ) -> PerfRecord {
        PerfRecord::startup(
            StartupSample {
                startup_id: self.id.clone(),
                process_started_at: self.started_at,
                phase,
                start_ms,
                restored_window_count: self.restored_window_count,
                window_id,
                count,
                git_spawn_count: git_cost.0,
                git_duration_ms: git_cost.1,
                event: None,
            },
            duration_ms,
        )
    }

    pub fn track_terminal(&mut self, id: &str, started_ms: f64) {
        self.track_startup_terminal(id, started_ms, true);
    }

    fn track_startup_terminal(&mut self, id: &str, started_ms: f64, restored: bool) {
        // Later project opens and user launches are not part of this startup.
        if self.seen.contains(&StartupPhase::RestoreDrain) {
            return;
        }
        self.terminals
            .entry(id.to_owned())
            .or_insert(TerminalReadiness {
                started_ms,
                restored,
                frontend_ready: false,
                pty_ready: false,
            });
        // An automatically resumed PM can be admitted by the PM queue rather
        // than the general restore queue. Include that extra restored pane.
        self.restored_window_count = self.restored_window_count.max(
            self.terminals
                .values()
                .filter(|terminal| terminal.restored)
                .count(),
        );
    }

    pub fn terminal_ready(&mut self, id: &str, elapsed_ms: f64) -> Vec<PerfRecord> {
        let Some(terminal) = self.terminals.get_mut(id) else {
            return Vec::new();
        };
        terminal.frontend_ready = true;
        self.record_interactive(id, elapsed_ms)
            .into_iter()
            .collect()
    }

    pub fn pty_ready(&mut self, id: &str, elapsed_ms: f64) -> Vec<PerfRecord> {
        let Some(terminal) = self.terminals.get_mut(id) else {
            return Vec::new();
        };
        if terminal.pty_ready {
            return Vec::new();
        }
        terminal.pty_ready = true;
        let start_ms = terminal.started_ms;
        self.seen.insert(StartupPhase::PtyStart);
        let mut records = vec![self.sample(
            StartupPhase::PtyStart,
            start_ms,
            (elapsed_ms - start_ms).max(0.0),
            Some(super::sanitize_ui_action_field(id)),
            None,
            (0, 0.0),
        )];
        records.extend(self.record_interactive(id, elapsed_ms));
        records
    }

    fn record_interactive(&mut self, id: &str, elapsed_ms: f64) -> Option<PerfRecord> {
        let terminal = self.terminals.get(id)?;
        if !terminal.frontend_ready || !terminal.pty_ready {
            return None;
        }
        self.phase(StartupPhase::TerminalInteractive, 0.0, elapsed_ms)
    }

    pub fn forget_terminal(&mut self, id: &str) {
        self.terminals.remove(id);
    }

    /// Background startup work can outlive restore drain; record completed Git
    /// commands for the first ten minutes without counting phase overlap twice.
    fn git_command(&self, label: &str, elapsed_ms: f64, duration_ms: f64) -> Option<PerfRecord> {
        if !elapsed_ms.is_finite()
            || !(0.0..=STARTUP_OBSERVATION_MS).contains(&elapsed_ms)
            || !duration_ms.is_finite()
            || duration_ms < 0.0
        {
            return None;
        }
        let common_dir = label.starts_with("git rev-parse ")
            && label
                .split_whitespace()
                .any(|arg| arg == "--git-common-dir");
        Some(self.sample(
            if common_dir {
                StartupPhase::GitCommonDir
            } else {
                StartupPhase::GitCommand
            },
            (elapsed_ms - duration_ms).max(0.0),
            duration_ms,
            None,
            Some(1),
            (1, duration_ms),
        ))
    }

    /// Issue #4520 AC-2: one event-loop dispatch named `event` that ended at
    /// `elapsed_ms` after holding the loop for `duration_ms`. Rows repeat, and
    /// dispatches within the budget or after the observation window are not
    /// recorded.
    pub fn event_loop_stall(
        &self,
        event: &str,
        elapsed_ms: f64,
        duration_ms: f64,
    ) -> Option<PerfRecord> {
        if !elapsed_ms.is_finite()
            || !(0.0..=STARTUP_OBSERVATION_MS).contains(&elapsed_ms)
            || !duration_ms.is_finite()
            || duration_ms <= EVENT_LOOP_STALL_MS
        {
            return None;
        }
        Some(PerfRecord::startup(
            StartupSample {
                startup_id: self.id.clone(),
                process_started_at: self.started_at,
                phase: StartupPhase::EventLoopStall,
                start_ms: (elapsed_ms - duration_ms).max(0.0),
                restored_window_count: self.restored_window_count,
                window_id: None,
                count: None,
                git_spawn_count: 0,
                git_duration_ms: 0.0,
                event: Some(super::sanitize_ui_action_field(event)),
            },
            duration_ms,
        ))
    }

    /// Issue #4378 AC-4: one startup worktree listing. Rows repeat on purpose
    /// so the report shows how many listings ran. Listings after the restore
    /// drain belong to later project work, the boundary startup terminals use.
    pub fn worktree_inventory(&mut self, start_ms: f64, duration_ms: f64) -> Option<PerfRecord> {
        if self.seen.contains(&StartupPhase::RestoreDrain)
            || !start_ms.is_finite()
            || !duration_ms.is_finite()
            || start_ms < 0.0
            || duration_ms < 0.0
        {
            return None;
        }
        Some(self.sample(
            StartupPhase::WorktreeInventory,
            start_ms,
            duration_ms,
            None,
            None,
            (1, duration_ms),
        ))
    }
}

struct TimedRun {
    started: Instant,
    run: StartupRun,
}
static STARTUP: OnceLock<Mutex<TimedRun>> = OnceLock::new();

/// Install after the perf sink, retaining the instant captured at main entry.
pub fn begin(started: Instant) {
    let started_at = gwt_core::timestamp::UtcTimestamp::now()
        - time::Duration::try_from(started.elapsed()).unwrap_or_default();
    if STARTUP
        .set(Mutex::new(TimedRun {
            started,
            run: StartupRun::new(started_at),
        }))
        .is_ok()
    {
        record(StartupPhase::ProcessStart, started, 0.0);
        // Issue #4378 AC-4: every `git worktree list`, whichever caller runs it.
        gwt_git::worktree::set_worktree_list_observer(record_worktree_inventory);
        gwt_core::process::set_git_command_observer(record_git_command);
    }
}

fn record_git_command(label: &str, duration_ms: u64) {
    update(|run, elapsed| {
        run.git_command(label, elapsed, duration_ms as f64)
            .into_iter()
            .collect()
    });
}

fn update(action: impl FnOnce(&mut StartupRun, f64) -> Vec<PerfRecord>) {
    let Some(state) = STARTUP.get() else {
        return;
    };
    let records = {
        let Ok(mut state) = state.lock() else {
            return;
        };
        let elapsed_ms = state.started.elapsed().as_secs_f64() * 1_000.0;
        action(&mut state.run, elapsed_ms)
    };
    for record in records {
        super::global::record_startup_sample(&record);
    }
}

fn record(phase: StartupPhase, started: Instant, duration_ms: f64) {
    record_at(started, |run, offset| run.phase(phase, offset, duration_ms));
}

fn record_at(started: Instant, action: impl FnOnce(&mut StartupRun, f64) -> Option<PerfRecord>) {
    let Some(state) = STARTUP.get() else {
        return;
    };
    let offset = match state.lock() {
        Ok(state) => {
            started
                .saturating_duration_since(state.started)
                .as_secs_f64()
                * 1_000.0
        }
        Err(_) => return,
    };
    update(|run, _| action(run, offset).into_iter().collect());
}

/// Record the startup Session read that began at `started` and parsed
/// `count` Session files on the startup thread.
pub fn session_load(started: Instant, count: usize) {
    let duration_ms = started.elapsed().as_secs_f64() * 1_000.0;
    record_at(started, |run, offset| {
        run.session_load(offset, duration_ms, count)
    });
}

/// Issue #4378 AC-4: record one worktree listing that began at `started`.
pub fn record_worktree_inventory(started: Instant) {
    let duration_ms = started.elapsed().as_secs_f64() * 1_000.0;
    record_at(started, |run, offset| {
        run.worktree_inventory(offset, duration_ms)
    });
}

/// Issue #4520 AC-2: record a GUI event-loop dispatch that just finished
/// after holding the loop for `duration_ms`.
pub fn event_loop_stall(event: &str, duration_ms: f64) {
    update(|run, elapsed| {
        run.event_loop_stall(event, elapsed, duration_ms)
            .into_iter()
            .collect()
    });
}

pub fn mark(phase: StartupPhase) {
    update(|run, elapsed| run.phase(phase, 0.0, elapsed).into_iter().collect());
}

pub fn first_frame(navigation_ms: f64) {
    update(|run, elapsed| {
        let mut records = Vec::new();
        if navigation_ms.is_finite() && navigation_ms >= 0.0 {
            records.extend(run.phase(
                StartupPhase::BrowserInit,
                (elapsed - navigation_ms).max(0.0),
                navigation_ms,
            ));
        }
        records.extend(run.phase(StartupPhase::FirstFrame, 0.0, elapsed));
        records
    });
}

pub fn set_restored_window_count(count: usize) {
    update(|run, _| {
        run.set_restored_window_count(count);
        Vec::new()
    });
}

pub fn track_terminal(id: &str) {
    update(|run, elapsed| {
        run.track_terminal(id, elapsed);
        Vec::new()
    });
}

/// A fresh automatic PM is part of startup input readiness, but not a restore.
pub fn track_new_terminal(id: &str) {
    update(|run, elapsed| {
        run.track_startup_terminal(id, elapsed, false);
        Vec::new()
    });
}

pub fn terminal_ready(id: &str) {
    update(|run, elapsed| run.terminal_ready(id, elapsed));
}
pub fn pty_ready(id: &str) {
    update(|run, elapsed| run.pty_ready(id, elapsed));
}
pub fn forget_terminal(id: &str) {
    update(|run, _| {
        run.forget_terminal(id);
        Vec::new()
    });
}

pub struct PhaseTimer {
    phase: StartupPhase,
    started: Instant,
    git_count: u64,
    git_duration_ms: u64,
}
impl PhaseTimer {
    pub fn start(phase: StartupPhase) -> Self {
        Self {
            phase,
            started: Instant::now(),
            git_count: gwt_core::process::thread_git_spawn_count(),
            git_duration_ms: gwt_core::process::thread_git_duration_ms(),
        }
    }
}
impl Drop for PhaseTimer {
    fn drop(&mut self) {
        let count = gwt_core::process::thread_git_spawn_count().saturating_sub(self.git_count);
        let git_ms =
            gwt_core::process::thread_git_duration_ms().saturating_sub(self.git_duration_ms);
        record_at(self.started, |run, offset| {
            run.phase_with_git(
                self.phase,
                offset,
                self.started.elapsed().as_secs_f64() * 1_000.0,
                count,
                git_ms as f64,
            )
        });
    }
}

#[derive(Debug, Serialize)]
pub struct StartupPhaseResult {
    pub phase: StartupPhase,
    pub start_ms: f64,
    pub duration_ms: f64,
    pub end_ms: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<usize>,
    pub git_spawn_count: u64,
    pub git_duration_ms: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct StartupReport {
    pub startup_id: String,
    pub process_started_at: UtcTimestamp,
    pub restored_window_count: usize,
    pub phases: Vec<StartupPhaseResult>,
    pub missing_phases: Vec<StartupPhase>,
    pub first_frame_budget_ms: f64,
    pub first_frame_within_budget: Option<bool>,
    pub tray_budget_ms: f64,
    pub tray_within_budget: Option<bool>,
    /// Issue #4378 AC-4: `git worktree list` runs during startup and their
    /// total cost. Each run is also a `worktree_inventory` row in `phases`.
    pub worktree_inventory_count: usize,
    pub worktree_inventory_ms: f64,
    /// Independent completion totals, excluding overlapping phase/inventory rows.
    pub git_spawn_count: u64,
    pub git_duration_ms: f64,
    /// Issue #4415: common-directory subprocesses only, including fallbacks.
    pub git_common_dir_count: usize,
    pub git_common_dir_ms: f64,
    /// Issue #4520 AC-2: event-loop dispatches that blocked past 100 ms, and
    /// the longest one. Each is also an `event_loop_stall` row in `phases`.
    pub event_loop_stall_count: usize,
    pub event_loop_stall_max_ms: f64,
    /// Developer Mode was recording details, so this start is no evidence for
    /// or against a budget (SPEC developer-mode FR-003).
    pub developer_mode: bool,
}

pub fn latest_startup(records: &[PerfLogRecord]) -> Option<StartupReport> {
    let newest = records
        .iter()
        .filter_map(|record| record.startup.as_ref())
        .max_by_key(|sample| sample.process_started_at)?;
    let samples = records
        .iter()
        .filter_map(|record| {
            let sample = record.startup.as_ref()?;
            (record.record_type == "startup_phase"
                && sample.startup_id == newest.startup_id
                && record.value.is_finite()
                && record.value >= 0.0
                && sample.start_ms.is_finite()
                && sample.start_ms >= 0.0)
                .then_some((record, sample))
        })
        .collect::<Vec<_>>();
    let restored_window_count = samples
        .iter()
        .map(|(_, sample)| sample.restored_window_count)
        .max()
        .unwrap_or(0);
    let phases = samples
        .iter()
        .map(|(record, sample)| StartupPhaseResult {
            phase: sample.phase,
            start_ms: sample.start_ms,
            duration_ms: record.value,
            end_ms: sample.start_ms + record.value,
            window_id: sample.window_id.clone(),
            count: sample.count,
            git_spawn_count: sample.git_spawn_count,
            git_duration_ms: sample.git_duration_ms,
            event: sample.event.clone(),
        })
        .collect::<Vec<_>>();
    let first_frame_budget_ms = if restored_window_count == 0 {
        2_000.0
    } else {
        5_000.0
    };
    let first_frame_within_budget = phases
        .iter()
        .find(|phase| phase.phase == StartupPhase::FirstFrame)
        .map(|phase| phase.end_ms <= first_frame_budget_ms);
    let missing_phases = StartupPhase::ALL
        .into_iter()
        .filter(|phase| !phases.iter().any(|present| present.phase == *phase))
        .collect();
    let tray_budget_ms = 2_000.0;
    let tray_within_budget = phases
        .iter()
        .find(|phase| phase.phase == StartupPhase::TrayReady)
        .map(|phase| phase.end_ms <= tray_budget_ms);
    let inventory = phases
        .iter()
        .filter(|phase| phase.phase == StartupPhase::WorktreeInventory);
    let worktree_inventory_count = inventory.clone().count();
    let worktree_inventory_ms = inventory.map(|phase| phase.duration_ms).sum();
    let git_commands = phases.iter().filter(|phase| {
        matches!(
            phase.phase,
            StartupPhase::GitCommand | StartupPhase::GitCommonDir
        )
    });
    let git_spawn_count = git_commands.clone().count() as u64;
    let git_duration_ms = git_commands.map(|phase| phase.duration_ms).sum();
    let common_dir = phases
        .iter()
        .filter(|phase| phase.phase == StartupPhase::GitCommonDir);
    let git_common_dir_count = common_dir.clone().count();
    let git_common_dir_ms = common_dir.fold(0.0, |total, phase| total + phase.duration_ms);
    let stalls = phases
        .iter()
        .filter(|phase| phase.phase == StartupPhase::EventLoopStall);
    let event_loop_stall_count = stalls.clone().count();
    let event_loop_stall_max_ms = stalls.map(|phase| phase.duration_ms).fold(0.0, f64::max);
    Some(StartupReport {
        startup_id: newest.startup_id.clone(),
        process_started_at: newest.process_started_at,
        restored_window_count,
        phases,
        missing_phases,
        first_frame_budget_ms,
        first_frame_within_budget,
        tray_budget_ms,
        tray_within_budget,
        worktree_inventory_count,
        worktree_inventory_ms,
        git_spawn_count,
        git_duration_ms,
        git_common_dir_count,
        git_common_dir_ms,
        event_loop_stall_count,
        event_loop_stall_max_ms,
        developer_mode: samples
            .iter()
            .any(|(record, _)| record.developer_mode.is_some()),
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn startup_git_commands_repeat_after_restore_and_total_without_phase_overlap() {
        let mut run = StartupRun::new(gwt_core::timestamp::UtcTimestamp::now());
        let records = [
            run.phase_with_git(StartupPhase::ProjectStateLoad, 0.0, 500.0, 2, 300.0)
                .unwrap(),
            run.worktree_inventory(100.0, 200.0).unwrap(),
            run.git_command(
                "git rev-parse --path-format=absolute --git-common-dir",
                300.0,
                200.0,
            )
            .unwrap(),
            run.phase(StartupPhase::RestoreDrain, 0.0, 500.0).unwrap(),
            run.git_command("git status", 700.0, 100.0).unwrap(),
        ];
        assert!(run
            .git_command("git rev-parse --git-common-dir", 600_001.0, 10.0)
            .is_none());
        let report =
            latest_startup(&records.into_iter().map(read_record).collect::<Vec<_>>()).unwrap();
        assert_eq!(report.git_spawn_count, 2);
        assert_eq!(report.git_duration_ms, 300.0);
        assert_eq!(report.git_common_dir_count, 1);
        assert_eq!(report.git_common_dir_ms, 200.0);
        assert!(!report.missing_phases.contains(&StartupPhase::GitCommand));
        let git = report
            .phases
            .iter()
            .filter(|phase| {
                matches!(
                    phase.phase,
                    StartupPhase::GitCommand | StartupPhase::GitCommonDir
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(git.len(), 2);
        assert_eq!(
            (git[0].start_ms, git[0].end_ms, git[0].count),
            (100.0, 300.0, Some(1))
        );
    }

    #[test]
    fn startup_phase_reports_git_cost_and_tray_budget() {
        let mut run = super::StartupRun::new(gwt_core::timestamp::UtcTimestamp::now());
        let record = run
            .phase_with_git(super::StartupPhase::ProjectStateLoad, 50.0, 400.0, 3, 210.0)
            .unwrap();
        let tray = run
            .phase(super::StartupPhase::TrayReady, 0.0, 1900.0)
            .unwrap();
        let report = super::latest_startup(&[read_record(record), read_record(tray)]).unwrap();
        assert_eq!(report.phases[0].git_spawn_count, 3);
        assert_eq!(report.phases[0].git_duration_ms, 210.0);
        assert_eq!(report.tray_within_budget, Some(true));
        assert!(!report.missing_phases.contains(&StartupPhase::GitCommand));
        let serialized = serde_json::to_value(&report).unwrap();
        assert_eq!(serialized["git_common_dir_count"], 0);
        assert_eq!(serialized["git_common_dir_ms"], 0.0);
        assert!(!report.git_common_dir_ms.is_sign_negative());
    }

    #[test]
    fn first_input_can_be_ready_in_a_new_pm_before_restored_terminals() {
        let mut run = super::StartupRun::new(gwt_core::timestamp::UtcTimestamp::now());
        run.track_terminal("restored", 0.0);
        run.track_startup_terminal("new-pm", 10.0, false);
        assert!(run.terminal_ready("new-pm", 20.0).is_empty());
        let records = run.pty_ready("new-pm", 30.0);
        let report =
            super::latest_startup(&records.into_iter().map(read_record).collect::<Vec<_>>())
                .unwrap();
        assert_eq!(report.restored_window_count, 1);
        assert_eq!(
            report
                .phases
                .iter()
                .find(|p| p.phase == super::StartupPhase::TerminalInteractive)
                .unwrap()
                .end_ms,
            30.0,
        );
    }

    use crate::perf::{
        startup::{latest_startup, StartupPhase, StartupRun},
        summary::{read_records, PerfFilter, PerfLogRecord},
        PerfRecord, PerfSink,
    };

    use gwt_config::PerfConfig;
    use gwt_core::test_support::ScopedGwtHome;

    fn read_record(record: PerfRecord) -> PerfLogRecord {
        serde_json::from_value(serde_json::to_value(record).unwrap()).unwrap()
    }

    /// Issue #4377 (AC-4): the startup breakdown names the session ledger
    /// load and how many Session files it parsed on the startup thread.
    #[test]
    fn session_load_phase_carries_the_parsed_session_count() {
        let mut run =
            StartupRun::new(gwt_core::timestamp::UtcTimestamp::from_timestamp(100, 0).unwrap());
        let record = run.session_load(30.0, 12.0, 7).unwrap();
        let report = latest_startup(&[read_record(record)]).unwrap();
        let phase = report
            .phases
            .iter()
            .find(|p| p.phase == StartupPhase::SessionLoad)
            .unwrap();
        assert_eq!(
            (phase.start_ms, phase.duration_ms, phase.count),
            (30.0, 12.0, Some(7))
        );
        assert!(!report.missing_phases.contains(&StartupPhase::SessionLoad));
    }

    #[test]
    fn startup_roundtrip_keeps_phase_offsets_restore_count_and_frame_budget() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let mut sink = PerfSink::from_config(&PerfConfig::default()).unwrap();
        let mut run =
            StartupRun::new(gwt_core::timestamp::UtcTimestamp::from_timestamp(100, 0).unwrap());
        run.set_restored_window_count(3);
        sink.append(&run.phase(StartupPhase::RuntimeInit, 50.0, 20.0).unwrap())
            .unwrap();
        sink.append(&run.phase(StartupPhase::FirstFrame, 0.0, 4_900.0).unwrap())
            .unwrap();

        let report = latest_startup(&read_records(&PerfFilter::default()).unwrap()).unwrap();
        assert_eq!(report.restored_window_count, 3);
        assert_eq!(report.first_frame_budget_ms, 5_000.0);
        assert_eq!(report.first_frame_within_budget, Some(true));
        let runtime = report
            .phases
            .iter()
            .find(|p| p.phase == StartupPhase::RuntimeInit)
            .unwrap();
        assert_eq!(
            (runtime.start_ms, runtime.duration_ms, runtime.end_ms),
            (50.0, 20.0, 70.0)
        );
        assert!(report
            .missing_phases
            .contains(&StartupPhase::IndexRuntimeReady));
    }

    #[test]
    fn latest_startup_excludes_late_samples_from_an_older_process_and_marks_missing_frame() {
        let mut old =
            StartupRun::new(gwt_core::timestamp::UtcTimestamp::from_timestamp(100, 0).unwrap());
        let mut new =
            StartupRun::new(gwt_core::timestamp::UtcTimestamp::from_timestamp(200, 0).unwrap());
        let mut records = vec![
            read_record(old.phase(StartupPhase::FirstFrame, 0.0, 100.0).unwrap()),
            read_record(new.phase(StartupPhase::ProcessStart, 0.0, 0.0).unwrap()),
            read_record(
                old.phase(StartupPhase::IndexRuntimeReady, 0.0, 150_000.0)
                    .unwrap(),
            ),
        ];
        let report = latest_startup(&records).unwrap();
        assert_eq!(report.first_frame_within_budget, None);
        assert!(report.missing_phases.contains(&StartupPhase::FirstFrame));
        records.push(read_record(
            new.phase(StartupPhase::FirstFrame, 0.0, 2_001.0).unwrap(),
        ));
        let report = latest_startup(&records).unwrap();
        assert_eq!(report.first_frame_budget_ms, 2_000.0);
        assert_eq!(report.first_frame_within_budget, Some(false));
    }

    /// Issue #4378 AC-4: every startup worktree listing is its own row, so the
    /// report shows how many ran and what they cost. Listings after the
    /// restore drain belong to later project work and are not counted.
    #[test]
    fn startup_report_counts_worktree_inventory_listings_until_restore_drain() {
        let mut run = StartupRun::new(gwt_core::timestamp::UtcTimestamp::now());
        let records = [
            run.worktree_inventory(100.0, 250.0).unwrap(),
            run.worktree_inventory(900.0, 240.0).unwrap(),
            run.phase(StartupPhase::RestoreDrain, 0.0, 3_000.0).unwrap(),
        ];
        assert!(run.worktree_inventory(4_000.0, 260.0).is_none());

        let records = records.into_iter().map(read_record).collect::<Vec<_>>();
        let report = latest_startup(&records).unwrap();
        assert_eq!(report.worktree_inventory_count, 2);
        assert_eq!(report.worktree_inventory_ms, 490.0);
    }

    /// Issue #4520 AC-2 / AC-3: the restore drain's phases and every event-loop
    /// dispatch that blocked past 100 ms reach the startup report, not only
    /// the tracing log.
    #[test]
    fn startup_report_carries_restore_drain_breakdown_and_event_loop_stalls() {
        let mut run = StartupRun::new(gwt_core::timestamp::UtcTimestamp::now());
        let records = [
            run.phase_with_git(StartupPhase::RestoreDrainResume, 1_000.0, 20.0, 0, 0.0)
                .unwrap(),
            run.phase_with_git(
                StartupPhase::RestoreDrainPmEnsure,
                1_020.0,
                3_687.0,
                2,
                3_600.0,
            )
            .unwrap(),
            run.phase(StartupPhase::RestoreDrain, 1_000.0, 3_707.0)
                .unwrap(),
            run.event_loop_stall("StartupAutoResumeReady", 4_707.0, 3_707.0)
                .unwrap(),
            run.event_loop_stall("WorkMergeStatus", 9_000.0, 150.0)
                .unwrap(),
        ];
        assert!(run.event_loop_stall("Refresh", 9_500.0, 100.0).is_none());
        assert!(run.event_loop_stall("Late", 600_001.0, 500.0).is_none());

        let records = records.into_iter().map(read_record).collect::<Vec<_>>();
        let report = latest_startup(&records).unwrap();
        let pm_ensure = report
            .phases
            .iter()
            .find(|p| p.phase == StartupPhase::RestoreDrainPmEnsure)
            .unwrap();
        assert_eq!(
            (
                pm_ensure.start_ms,
                pm_ensure.duration_ms,
                pm_ensure.git_spawn_count
            ),
            (1_020.0, 3_687.0, 2)
        );
        assert!(report
            .phases
            .iter()
            .any(|p| p.phase == StartupPhase::RestoreDrainResume));
        let stalls = report
            .phases
            .iter()
            .filter(|p| p.phase == StartupPhase::EventLoopStall)
            .collect::<Vec<_>>();
        assert_eq!(stalls.len(), 2);
        assert_eq!(stalls[0].event.as_deref(), Some("StartupAutoResumeReady"));
        assert_eq!((stalls[0].start_ms, stalls[0].end_ms), (1_000.0, 4_707.0));
        assert_eq!(report.event_loop_stall_count, 2);
        assert_eq!(report.event_loop_stall_max_ms, 3_707.0);
    }

    #[test]
    fn terminal_interactive_requires_frontend_and_pty_in_either_order_without_waiting_for_a_key() {
        for frontend_first in [true, false] {
            let mut run = StartupRun::new(gwt_core::timestamp::UtcTimestamp::now());
            run.track_terminal("restored", 100.0);
            let first = if frontend_first {
                run.terminal_ready("restored", 200.0)
            } else {
                run.pty_ready("restored", 200.0)
            };
            assert!(!first
                .iter()
                .map(|r| serde_json::to_value(r).unwrap())
                .any(|r| { r["startup"]["phase"] == "terminal_interactive" }));
            let second = if frontend_first {
                run.pty_ready("restored", 300.0)
            } else {
                run.terminal_ready("restored", 300.0)
            };
            let records = first
                .into_iter()
                .chain(second)
                .map(read_record)
                .collect::<Vec<_>>();
            let report = latest_startup(&records).unwrap();
            let interactive = report
                .phases
                .iter()
                .find(|p| p.phase == StartupPhase::TerminalInteractive)
                .unwrap();
            assert_eq!(interactive.end_ms, 300.0);
            assert!(run.terminal_ready("restored", 400.0).is_empty());
            assert!(run.terminal_ready("unrelated", 400.0).is_empty());
        }
    }
}
