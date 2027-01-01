//! Bootstrap / startup auto-resume split out of `app_runtime/mod.rs` for
//! SPEC-3064 Phase 1 (Pass 2).
//!
//! Owns:
//! - [`AppRuntime::bootstrap`] (one-shot startup work: retroactive merge
//!   migration, recovery-session restore queueing, ingest kicks)
//! - The startup auto-resume queue and its freshness helpers
//!   ([`AppRuntime::queue_startup_auto_resume_sessions`],
//!   [`AppRuntime::startup_auto_resume_ready_events`],
//!   `startup_auto_resume_is_fresh`,
//!   `mark_auto_resume_source_completed`, ...)
//! - Restoring open-project windows / paused placeholders
//!   ([`AppRuntime::restore_open_project_windows`],
//!   [`AppRuntime::spawn_restored_agent_session`])
//! - Late runtime wiring setters ([`AppRuntime::set_agent_capability_issuer`],
//!   [`AppRuntime::set_server_url`], [`AppRuntime::set_usage_refresh`])
//!
//! Behavior-preserving move: `AppRuntime::new` and
//! `PendingStartupAutoResumeSession` stay in `mod.rs`.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    thread::JoinHandle,
    time::Instant,
};

use gwt::session_history::{SessionNotResumedReason, SessionNotResumedView};

use super::continuation::ActiveOwnerLiveness;
#[cfg(test)]
use super::launch_config_from_persisted_session;
use super::terminal_convergence::{RestoreAdmission, TerminalCloseReason};
use super::{
    combined_window_id, execute_orphan_intake_worktree_prune, plan_orphan_intake_worktree_prune,
    plan_orphan_intake_worktree_prune_from_inventory, same_worktree_path,
    should_auto_start_restored_window, workspace_resume_context_for_work_item,
    AgentCapabilityIssuer, AppRuntime, OrphanIntakePrunePlan, OutboundEvent,
    PendingStartupAutoResumeSession, PreparedProjectWindowRestore, WindowPreset,
    WindowProcessStatus, WorkspaceResumeContext,
};

/// SPEC-3214 T-006: per-repo cap on orphaned intake worktrees reaped per
/// startup so a pathological pile-up cannot stall boot.
const MAX_STARTUP_INTAKE_PRUNE: usize = 32;

/// Issue #4375 AC-4: a restore-drain phase that held the GUI event loop for at
/// least this long is reported by name, so a startup stall is attributable to
/// the phase that caused it instead of only to the dispatch total.
const RESTORE_DRAIN_PHASE_STALL_MS: u64 = 100;

/// The warning text for a restore drain whose phases blocked the GUI event
/// loop, or `None` when every phase stayed inside the budget.
///
/// Split out from the logger so the threshold is directly testable, the same
/// shape `gui_event_loop_stall_warning` uses for whole dispatches.
pub(super) fn restore_drain_stall_warning(phases: &[(&str, u64)]) -> Option<String> {
    let stalled = phases
        .iter()
        .filter(|(_, elapsed_ms)| *elapsed_ms >= RESTORE_DRAIN_PHASE_STALL_MS)
        .map(|(phase, elapsed_ms)| format!("{phase} {elapsed_ms}ms"))
        .collect::<Vec<_>>();
    (!stalled.is_empty()).then(|| {
        format!(
            "restore_drain blocked the GUI event loop: {}",
            stalled.join(", ")
        )
    })
}

/// Issue #4375 AC-4: record the restore drain's own breakdown on the same
/// `gwt.frontend.timing` target the event-loop stall warnings use, so the
/// dispatch total and the phases inside it read as one series.
fn log_restore_drain_breakdown(resumed_sessions: usize, resume_ms: u64, pm_ensure_ms: u64) {
    let phases = [("resume", resume_ms), ("pm_ensure", pm_ensure_ms)];
    match restore_drain_stall_warning(&phases) {
        Some(message) => tracing::warn!(
            target: "gwt.frontend.timing",
            event = "StartupAutoResumeReady",
            resumed_sessions,
            resume_ms,
            pm_ensure_ms,
            "{message}"
        ),
        None => tracing::debug!(
            target: "gwt.frontend.timing",
            event = "StartupAutoResumeReady",
            resumed_sessions,
            resume_ms,
            pm_ensure_ms,
            "restore_drain phase breakdown"
        ),
    }
}
const STARTUP_AUTO_RESUME_STALE_AFTER_SECS: i64 = 24 * 60 * 60;

#[cfg(test)]
thread_local! {
    /// Issue #5379: Project admission reads the policy, the Work items and the
    /// Session lineage from disk. Counted per thread so a test can prove the
    /// GUI thread never evaluates it.
    static STARTUP_ADMISSION_EVALUATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn startup_admission_evaluations() -> usize {
    STARTUP_ADMISSION_EVALUATIONS.with(|count| count.get())
}

/// Project admission for one queued startup restore. File I/O only.
fn startup_auto_resume_admitted(project_root: &Path, session: &gwt_agent::Session) -> bool {
    #[cfg(test)]
    STARTUP_ADMISSION_EVALUATIONS.with(|count| count.set(count.get() + 1));
    gwt::project_execution_policy::admission(
        project_root,
        &gwt::project_execution_policy::session_lineage(project_root, session),
    )
    .is_ok()
}

/// Issue #5379: admission verdicts for the queued startup restores, computed
/// on the blocking worker. A Session whose tab closed meanwhile stays queued,
/// exactly as a policy-deferred one does.
#[derive(Debug, Clone)]
pub(crate) struct StartupAutoResumeAdmissionPrepared {
    pub(crate) sessions: Vec<(PendingStartupAutoResumeSession, bool)>,
}

fn evaluate_startup_auto_resume_admission(
    candidates: Vec<(PendingStartupAutoResumeSession, Option<PathBuf>)>,
) -> Vec<(PendingStartupAutoResumeSession, bool)> {
    candidates
        .into_iter()
        .map(|(pending, project_root)| {
            let admitted = project_root
                .as_deref()
                .is_some_and(|root| startup_auto_resume_admitted(root, &pending.session));
            (pending, admitted)
        })
        .collect()
}

/// Issue #4143 (AC-3): who asked for a restore.
///
/// An automatic restore spawns a window nobody is looking at, so a failure
/// before PTY start leaves an empty error pane that the next generation
/// restores again. A user-requested restart is the opposite: the operator is
/// waiting for exactly that diagnostic, so the pane stays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RestoreOrigin {
    /// Startup auto-resume or the Open Project restore sweep.
    Automatic,
    /// The operator pressed Restart on this exact window.
    UserRequested,
}

/// Issue #4143 (AC-2): why one persisted Session was not restored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RestoreRefusal {
    IntakePruned,
    WorktreeMissing,
    LaunchNotStarted,
    WindowClosed,
    WindowNotOpen,
    /// The agent was interrupted again after its one automatic resume.
    InterruptedRepeatedly,
    NotAutoResumeCandidate,
    Stale,
    /// The Session carries no conversation handle gwt could hand the agent
    /// CLI, so restoring it can only produce an idle pane.
    NoResumeSession,
    DuplicateResumeSession,
    /// Issue #4441 (AC-2): a newer window for the same owner Issue is already
    /// coming back. Every relaunch mints a fresh conversation handle, so the
    /// native-session dedupe above never collapses a relaunch history.
    DuplicateOwnerIssue,
    LandedWorktree,
    EmptyLandedWorktree,
    DiagnosticWindow,
    WorktreeAlreadyRestoring,
    ClosedWorkDiagnostic,
    /// Issue #4802 (AC-4): the linked execution reached Completed. The Work
    /// is finished even while a settlement obligation is open, so its agent
    /// is not restarted; the placeholder is kept as the diagnostic.
    CompletedWork,
    /// Canonical terminal Work cannot resume in the old Session. Keep its
    /// placeholder for the Monitor's existing fresh-launch recovery.
    FreshSessionRequired,
    AlreadyRunning,
    NoProjectTab,
    TabNotRestorable,
    /// The linked Work is canonically terminal.
    TerminalWork(TerminalCloseReason),
    /// Issue #4441 (AC-3): Issues is holding this row (an operator
    /// stop, a launch failure, or a `needs_human` park). Unlike a terminal
    /// Work this is reversible, so the placeholder is kept.
    MonitorHold(&'static str),
    /// The canonical Work facts could not be read, so "still live" could not
    /// be established. The placeholder is kept.
    TerminalFactsUnreadable(&'static str),
}

impl RestoreRefusal {
    pub(super) fn label(self) -> String {
        match self {
            Self::IntakePruned => "intake_pruned".to_string(),
            Self::WorktreeMissing => "worktree_missing".to_string(),
            Self::LaunchNotStarted => "launch_not_started".to_string(),
            Self::WindowClosed => "window_closed".to_string(),
            Self::WindowNotOpen => "window_not_open".to_string(),
            Self::InterruptedRepeatedly => "interrupted_repeatedly".to_string(),
            Self::NotAutoResumeCandidate => "not_auto_resume_candidate".to_string(),
            Self::Stale => "stale".to_string(),
            Self::NoResumeSession => "no_resume_session".to_string(),
            Self::DuplicateResumeSession => "duplicate_resume_session".to_string(),
            Self::DuplicateOwnerIssue => "duplicate_owner_issue".to_string(),
            Self::LandedWorktree => "landed_worktree".to_string(),
            Self::EmptyLandedWorktree => "empty_landed_worktree".to_string(),
            Self::DiagnosticWindow => "diagnostic_window_retained".to_string(),
            Self::WorktreeAlreadyRestoring => "worktree_already_restoring".to_string(),
            Self::ClosedWorkDiagnostic => "closed_work_diagnostic_retained".to_string(),
            Self::CompletedWork => "completed_work_retained".to_string(),
            Self::FreshSessionRequired => "fresh_session_required".to_string(),
            Self::AlreadyRunning => "already_running".to_string(),
            Self::NoProjectTab => "no_project_tab".to_string(),
            Self::TabNotRestorable => "tab_not_restorable".to_string(),
            Self::TerminalWork(reason) => format!("terminal_work:{}", reason.as_str()),
            Self::MonitorHold(cause) => format!("monitor_hold:{cause}"),
            Self::TerminalFactsUnreadable(cause) => format!("terminal_facts_unreadable:{cause}"),
        }
    }

    pub(super) fn from_owner_code(code: &str) -> Self {
        match code {
            "settled_execution" => Self::TerminalWork(TerminalCloseReason::SettledExecution),
            "closed_issue" => Self::TerminalWork(TerminalCloseReason::ClosedIssue),
            "closed_issue_bookkeeping_warning" => {
                Self::TerminalWork(TerminalCloseReason::ClosedIssueBookkeepingWarning)
            }
            "revoked_launch" => Self::TerminalWork(TerminalCloseReason::RevokedLaunch),
            "lost_ownership" => Self::TerminalWork(TerminalCloseReason::LostOwnership),
            "monitor_stopped" => Self::MonitorHold("monitor_stopped"),
            "closed_work_diagnostic_retained" => Self::ClosedWorkDiagnostic,
            "completed_work_retained" => Self::CompletedWork,
            "fresh_session_required" => Self::FreshSessionRequired,
            "no_resume_session" => Self::NoResumeSession,
            "landed_worktree" => Self::LandedWorktree,
            "empty_landed_worktree" => Self::EmptyLandedWorktree,
            "worktree_already_restoring" => Self::WorktreeAlreadyRestoring,
            "worktree_missing" => Self::WorktreeMissing,
            "window_closed" => Self::WindowNotOpen,
            "interrupted_repeatedly" => Self::InterruptedRepeatedly,
            "needs_human" => Self::MonitorHold("needs_human"),
            "failure_hold" => Self::MonitorHold("failure_hold"),
            "launch_revoked" => Self::MonitorHold("launch_revoked"),
            "no_monitor_row" => Self::MonitorHold("no_monitor_row"),
            "restore_wait_ended" => Self::MonitorHold("restore_wait_ended"),
            "execution_blocked" => Self::MonitorHold("execution_blocked"),
            "session_unreadable" => Self::TerminalFactsUnreadable("session_unreadable"),
            "monitor_unreadable" => Self::TerminalFactsUnreadable("monitor_unreadable"),
            "execution_unreadable" => Self::TerminalFactsUnreadable("execution_unreadable"),
            "window_error" => Self::DiagnosticWindow,
            "execution_session_mismatch" => {
                Self::TerminalFactsUnreadable("execution_session_mismatch")
            }
            "work_authority_unreadable" => {
                Self::TerminalFactsUnreadable("work_authority_unreadable")
            }
            _ => Self::LaunchNotStarted,
        }
    }

    /// The reason a person is told, when there is something to tell. Finished
    /// work, a closed pane and an agent that is back already need no word, and
    /// a failed launch has its own detail.
    fn told_reason(self) -> Option<SessionNotResumedReason> {
        use SessionNotResumedReason as Reason;
        Some(match self {
            Self::WorktreeMissing => Reason::PlaceMissing,
            Self::InterruptedRepeatedly => Reason::InterruptedRepeatedly,
            Self::Stale => Reason::TooOld,
            Self::NoResumeSession => Reason::NoConversation,
            Self::FreshSessionRequired => Reason::NeedsNewConversation,
            Self::DuplicateResumeSession | Self::DuplicateOwnerIssue => Reason::NewerAgent,
            Self::TerminalFactsUnreadable(_) => Reason::RecordUnreadable,
            Self::MonitorHold(cause) => match cause {
                "monitor_stopped" => Reason::AutomaticStopped,
                "needs_human" => Reason::WaitsForPerson,
                "failure_hold" => Reason::EarlierFailure,
                "execution_blocked" => Reason::Blocked,
                _ => Reason::PlaceInQueueLost,
            },
            Self::IntakePruned
            | Self::LaunchNotStarted
            | Self::WindowClosed
            | Self::WindowNotOpen
            | Self::NotAutoResumeCandidate
            | Self::LandedWorktree
            | Self::EmptyLandedWorktree
            | Self::DiagnosticWindow
            | Self::WorktreeAlreadyRestoring
            | Self::ClosedWorkDiagnostic
            | Self::CompletedWork
            | Self::AlreadyRunning
            | Self::NoProjectTab
            | Self::TabNotRestorable
            | Self::TerminalWork(_) => return None,
        })
    }

    /// True for decisions taken about a window the user actually left open.
    ///
    /// The earlier filters walk every Session TOML this machine ever wrote
    /// (thousands after months of work), so they report at `debug` and let the
    /// startup summary carry their counts.
    fn is_candidate_decision(self) -> bool {
        !matches!(
            self,
            Self::IntakePruned
                | Self::WorktreeMissing
                | Self::WindowNotOpen
                | Self::NotAutoResumeCandidate
                | Self::Stale
        )
    }
}

/// Issue #4143 (AC-2 / AC-4): per-target restore decisions plus the one-line
/// startup summary that tells the operator why fewer windows were restored.
///
/// The log times its own sweep: it is created when the sweep starts, and
/// Issue #4305 (AC-5) defers the summary until the asynchronous spawns settle,
/// so nothing outside has to carry the start instant alongside it.
#[derive(Debug)]
pub(crate) struct RestoreAdmissionLog {
    counts: std::collections::BTreeMap<String, usize>,
    suppressed: usize,
    started_at: Instant,
    /// Refusals the screens have not been told yet.
    told: Vec<SessionNotResumedView>,
}

impl Default for RestoreAdmissionLog {
    fn default() -> Self {
        Self {
            counts: std::collections::BTreeMap::new(),
            suppressed: 0,
            started_at: Instant::now(),
            told: Vec::new(),
        }
    }
}

/// One restore sweep remains pending until every prepared window has either
/// installed its PTY or finished without one.
#[derive(Debug)]
pub(crate) struct PendingRestoreSummary {
    scope: &'static str,
    pending: HashSet<String>,
    restored: usize,
    admission: RestoreAdmissionLog,
    waiting_for_policy: bool,
}

impl RestoreAdmissionLog {
    pub(super) fn refuse(&mut self, session_id: &str, refusal: RestoreRefusal) {
        let reason = refusal.label();
        if refusal.is_candidate_decision() {
            tracing::info!(
                target: "gwt.restore.admission",
                session_id,
                reason = %reason,
                "session restore refused"
            );
        } else {
            tracing::debug!(
                target: "gwt.restore.admission",
                session_id,
                reason = %reason,
                "session restore refused"
            );
        }
        *self.counts.entry(reason).or_default() += 1;
        self.suppressed += 1;
        self.told.extend(
            refusal
                .told_reason()
                .map(|reason| SessionNotResumedView::now(session_id, reason)),
        );
    }

    /// `reason=count` pairs, ordered, or `none` when nothing was suppressed.
    pub(super) fn reasons(&self) -> String {
        if self.counts.is_empty() {
            return "none".to_string();
        }
        self.counts
            .iter()
            .map(|(reason, count)| format!("{reason}={count}"))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Issue #4441 (AC-5): the restored count and how long the sweep took, on
    /// the same line as the refusal breakdown, so "restore is what made startup
    /// slow" is a measurement next time rather than an inference.
    pub(super) fn emit_summary(&self, scope: &str, restored: usize) {
        tracing::info!(
            target: "gwt.restore.admission",
            scope,
            restored,
            skipped = self.suppressed,
            suppressed = self.suppressed,
            elapsed_ms = self.started_at.elapsed().as_millis() as u64,
            reasons = %self.reasons(),
            "session restore admission summary"
        );
    }
}

/// An Issues seat whose window this host will not bring back.
struct RefusedIssueSeat {
    project_root: PathBuf,
    session_id: String,
    reason: String,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct StartupGenerationReaperSummary {
    pub inspected: usize,
    pub reaped: usize,
    pub replayed: usize,
    pub protected: usize,
    pub unchanged: usize,
    pub failures: usize,
}

pub(super) fn prepare_open_project_window_restores(
    workspace: &gwt::PersistedWindowRegistry,
    sessions_dir: &Path,
    project_kind: gwt::ProjectKind,
    migration_pending: bool,
) -> Vec<PreparedProjectWindowRestore> {
    if project_kind != gwt::ProjectKind::Git || migration_pending {
        return Vec::new();
    }

    workspace
        .windows
        .iter()
        .filter(|window| {
            window.preset.requires_process()
                && window.status == WindowProcessStatus::Stopped
                // A seat without work comes back when the person restarts it.
                && !window.released
        })
        .filter_map(|window| {
            if crate::runtime_support::window_is_agent_pane(window) {
                let session_id = window.session_id.as_deref()?;
                let path = sessions_dir.join(format!("{session_id}.toml"));
                let session = gwt_agent::Session::load(&path).ok()?;
                let project_state_root = session
                    .project_state_root
                    .as_deref()
                    .unwrap_or(&session.worktree_path);
                // Keep invalid destinations in the prepared sweep so the
                // runtime can include their refusal in its single summary.
                let workspace_resume_context = session.worktree_path.is_dir().then(|| {
                    workspace_resume_context_for_work_item(
                        project_state_root,
                        Some(session.branch.as_str()),
                        &session.worktree_path,
                    )
                });
                Some(PreparedProjectWindowRestore::Agent {
                    window_id: window.id.clone(),
                    session: Box::new(session),
                    workspace_resume_context,
                })
            } else {
                Some(PreparedProjectWindowRestore::Process {
                    window_id: window.id.clone(),
                    preset: window.preset,
                })
            }
        })
        .collect()
}

pub(super) fn spawn_startup_orphan_intake_prune_with<T, F>(
    jobs: Vec<T>,
    mut prune: F,
) -> Option<JoinHandle<()>>
where
    T: Send + 'static,
    F: FnMut(T) -> usize + Send + 'static,
{
    if jobs.is_empty() {
        return None;
    }
    std::thread::Builder::new()
        .name("gwt-startup-intake-recovery".to_string())
        .spawn(move || {
            for job in jobs {
                let _ = prune(job);
            }
        })
        .ok()
}

fn spawn_startup_orphan_intake_prune(plans: Vec<(PathBuf, OrphanIntakePrunePlan)>) {
    let _ = spawn_startup_orphan_intake_prune_with(plans, |(project_root, plan)| {
        let pruned = execute_orphan_intake_worktree_prune(plan, MAX_STARTUP_INTAKE_PRUNE);
        if pruned > 0 {
            tracing::info!(
                project_root = %project_root.display(),
                pruned,
                "reaped orphaned ephemeral intake worktrees on startup"
            );
        }
        pruned
    });
}

pub(super) fn session_project_scope_hash(session: &gwt_agent::Session) -> Option<String> {
    session
        .repo_hash
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .or_else(|| {
            session
                .worktree_path
                .exists()
                .then(|| gwt_core::paths::project_scope_hash(&session.worktree_path).to_string())
        })
}

fn startup_auto_resume_is_fresh(
    session: &gwt_agent::Session,
    now: gwt_core::timestamp::UtcTimestamp,
) -> bool {
    now.signed_duration_since(session.last_activity_at)
        <= time::Duration::seconds(STARTUP_AUTO_RESUME_STALE_AFTER_SECS)
}

/// Issue #4441 (AC-4): everything the startup-restore selection predicate
/// consumes about one persisted Session, as plain facts.
///
/// Each field is read once by the caller so
/// [`startup_restore_selection`] stays pure and directly testable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct StartupRestoreFacts {
    /// This startup is about to remove the Session's worktree as an orphaned
    /// ephemeral intake.
    pub intake_pruned: bool,
    pub worktree_exists: bool,
    /// A `Stopped` agent placeholder for this Session survives in a project
    /// tab's saved window catalog, i.e. nobody explicitly closed that window (Issue #2942).
    pub has_placeholder: bool,
    /// [`startup_auto_resume_window_was_open`].
    pub window_was_open: bool,
    /// [`gwt_agent::Session::interrupted_repeatedly`].
    pub interrupted_repeatedly: bool,
    /// [`gwt_agent::Session::exact_auto_resume_candidate`].
    pub auto_resume_candidate: bool,
    /// The project was open when an in-place update began (Issue #4038 AC-4).
    pub resumes_after_update: bool,
    /// [`startup_auto_resume_is_fresh`].
    pub fresh: bool,
    pub has_resume_session: bool,
    /// Another Session already claimed the same conversation handle.
    pub duplicate_resume_session: bool,
    /// Issue #4441 (AC-2): the scheduler launched this window without anybody
    /// asking, a newer window for the same owner Issue is already admitted, and
    /// this one holds no assignment of its own (Issue #8949). A window a person
    /// opened is never a duplicate (execution-gate-removal FR-006).
    pub duplicate_owner_issue: bool,
    pub already_running: bool,
}

/// Issue #4441 (AC-1 / AC-2 / AC-4): the one place that decides which windows
/// come back at startup.
///
/// The rule is "the windows that were open at the last exit", approximated by
/// the two durable facts gwt actually has: the Session's
/// `restore_window_on_startup` flag and its `last_activity_at`. There is no
/// exit-time snapshot to consult.
///
/// Before this, a surviving placeholder was *unconditional* permission to
/// restore — the flag, the resumability check, and the 24-hour bound were all
/// skipped for it (Issue #2942). Agent panes never close themselves, so the
/// placeholder set is the set of launches this machine ever performed, and a
/// startup restored all of them: 72 windows, 55 of them stuck in `starting`,
/// #4257 restored eight times over.
///
/// Only [`StartupRestoreFacts::auto_resume_candidate`] stays placeholder-aware.
/// It rejects a `Stopped` Session, and a window the user left open whose agent
/// merely drifted to `Stopped` on an idle timeout is exactly what Issue #2942
/// exists to bring back; the flag and the freshness bound already keep a
/// settled or long-abandoned one out.
///
/// This decides *which candidates are considered*. The exclusions that depend
/// on the state of the linked Work — a closed Issue, a merged PR, a settled
/// execution, a held Monitor row — are the other half, and they all live in
/// [`AppRuntime::restore_admission`] over
/// [`super::terminal_convergence::classify_terminal_window`].
pub(super) fn startup_restore_selection(facts: StartupRestoreFacts) -> Result<(), RestoreRefusal> {
    if facts.intake_pruned {
        return Err(RestoreRefusal::IntakePruned);
    }
    // SPEC-2359 G: a worktree that no longer exists on this machine (moved
    // machines, deleted repo, a path from another OS) cannot be auto-resumed.
    if !facts.worktree_exists {
        return Err(RestoreRefusal::WorktreeMissing);
    }
    if !facts.window_was_open {
        return Err(RestoreRefusal::WindowNotOpen);
    }
    if !facts.has_placeholder && !facts.auto_resume_candidate {
        return Err(RestoreRefusal::NotAutoResumeCandidate);
    }
    if !facts.resumes_after_update && !facts.fresh {
        return Err(RestoreRefusal::Stale);
    }
    if facts.interrupted_repeatedly {
        return Err(RestoreRefusal::InterruptedRepeatedly);
    }
    // Issue #4143 (AC-2): a Session with no conversation handle cannot be
    // resumed, so restoring it only produces a pane that sits idle.
    if !facts.has_resume_session {
        return Err(RestoreRefusal::NoResumeSession);
    }
    if facts.duplicate_resume_session {
        return Err(RestoreRefusal::DuplicateResumeSession);
    }
    if facts.duplicate_owner_issue {
        return Err(RestoreRefusal::DuplicateOwnerIssue);
    }
    if facts.already_running {
        return Err(RestoreRefusal::AlreadyRunning);
    }
    Ok(())
}

fn startup_auto_resume_window_was_open(session: &gwt_agent::Session) -> bool {
    if session.restore_window_on_startup {
        return true;
    }
    // Compatibility for sessions saved before the explicit GUI restore flag
    // existed, and for files already migrated once with that flag defaulted.
    session.status != gwt_agent::AgentStatus::Stopped && !session.ended_mid_turn()
}

/// Whether Issues holds a seat for the restore of this Session.
fn holds_issue_seat(session: &gwt_agent::Session) -> bool {
    session.linked_issue_number.is_some()
        && session.launch_route == gwt_agent::LaunchRoute::Autonomous
        && !session.review_dispatch
}

/// A durable status is not process evidence. Even Waiting/Unknown holders
/// must reach the exact stage, which protects live runtimes and in-flight
/// launches. Missing or unreadable records still fail closed.
fn durable_holder_admits_exact_stage(sessions_dir: &Path, session_id: &str) -> bool {
    matches!(
        gwt_agent::inspect_session_path(&sessions_dir.join(format!("{session_id}.toml"))),
        gwt_agent::SessionPathState::Present(_)
    )
}

/// How the reaper reports owner ledgers it cannot inspect.
///
/// Startup reports each one once at `warn`; the scan cadence would repeat the
/// same permanent set (owners whose worktree was deleted) every tick, so it
/// reports them at `debug` and lets the summary count carry the signal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GenerationReaperFailureLog {
    Warn,
    Debug,
}

/// Issue #4075: keep gwt's recommended Codex keys in the host Codex config.
///
/// Runs once per GUI startup against `$CODEX_HOME/config.toml` (default
/// `~/.codex/config.toml`). Only absent keys are written, so an explicit user
/// value is never overridden and a settled config is never rewritten. Failures
/// (unparseable config, permission) never block startup: they are logged and
/// appended to the host error ledger so `errors.list` shows the path and cause.
///
/// Issue #4229: the key is shaped for the `codex` on `PATH`, which is what the
/// user runs (`codex login` included) and may be older than the codex gwt
/// launches. Probing it spawns `codex --version`, so callers run this off the
/// startup path.
pub(super) fn ensure_codex_recommended_config_at_startup(config_path: &Path) {
    let path_codex = gwt_agent::AgentDetector::detect_by_command("codex");
    let schema = codex_features_schema_for_path_codex(path_codex.as_ref());
    tracing::debug!(
        path_codex_version = ?path_codex.as_ref().and_then(|codex| codex.version.as_deref()),
        ?schema,
        "Codex features schema resolved from the PATH codex"
    );
    ensure_codex_recommended_config_at_path(config_path, schema);
}

pub(super) fn codex_config_path_for_startup() -> PathBuf {
    codex_home_for_startup(gwt_core::env::var_os("CODEX_HOME")).join("config.toml")
}

/// Issue #4229: the `features` schema of the `codex` on `PATH`, which is not
/// necessarily the codex gwt launches.
///
/// No codex on `PATH` leaves only the gwt launch target reading the config, so
/// tables are fine. A codex whose version cannot be read is treated as too old:
/// writing the table would risk making its whole config unloadable.
pub(super) fn codex_features_schema_for_path_codex(
    path_codex: Option<&gwt_agent::DetectedAgent>,
) -> gwt_skills::CodexFeaturesSchema {
    let Some(path_codex) = path_codex else {
        return gwt_skills::CodexFeaturesSchema::AcceptsTables;
    };
    let min = semver::Version::parse(gwt_skills::CODEX_FEATURE_TABLE_MIN_VERSION)
        .expect("valid Codex feature table boundary");
    let accepts_tables = path_codex
        .version
        .as_deref()
        .into_iter()
        .flat_map(str::split_whitespace)
        .find_map(|token| semver::Version::parse(token.trim_start_matches('v')).ok())
        .is_some_and(|version| version >= min);
    if accepts_tables {
        gwt_skills::CodexFeaturesSchema::AcceptsTables
    } else {
        gwt_skills::CodexFeaturesSchema::BooleansOnly
    }
}

pub(super) fn ensure_codex_recommended_config_at_path(
    config_path: &Path,
    schema: gwt_skills::CodexFeaturesSchema,
) {
    match gwt_skills::ensure_codex_context_management_experimental_mode(config_path, schema) {
        Ok(report) => match report.outcome {
            gwt_skills::CodexManagedConfigOutcome::Skipped
            | gwt_skills::CodexManagedConfigOutcome::Repaired => {
                tracing::info!(
                    config = %report.config_path.display(),
                    outcome = ?report.outcome,
                    key = gwt_skills::CODEX_CONTEXT_MANAGEMENT_EXPERIMENTAL_MODE_KEY,
                    min_codex = gwt_skills::CODEX_FEATURE_TABLE_MIN_VERSION,
                    "Codex managed config key withheld: the codex on PATH cannot load a features table"
                );
            }
            gwt_skills::CodexManagedConfigOutcome::Written
            | gwt_skills::CodexManagedConfigOutcome::Preserved => {
                tracing::debug!(
                    config = %report.config_path.display(),
                    outcome = ?report.outcome,
                    key = gwt_skills::CODEX_CONTEXT_MANAGEMENT_EXPERIMENTAL_MODE_KEY,
                    "Codex managed config key ensured at startup"
                );
            }
        },
        Err(error) => {
            tracing::warn!(
                config = %config_path.display(),
                %error,
                "Codex managed config write failed at startup; continuing"
            );
            gwt::error_report::report_host_error(
                gwt_core::error_ledger::ErrorKind::OperationRefusal,
                format!(
                    "Codex managed config write refused: could not set {} in {}: {error}",
                    gwt_skills::CODEX_CONTEXT_MANAGEMENT_EXPERIMENTAL_MODE_KEY,
                    config_path.display()
                ),
            );
        }
    }
}

/// `CODEX_HOME` when set and non-empty, otherwise `<home>/.codex` derived from
/// the same home directory that owns `~/.gwt`.
pub(super) fn codex_home_for_startup(env_codex_home: Option<std::ffi::OsString>) -> PathBuf {
    if let Some(codex_home) = env_codex_home.filter(|value| !value.is_empty()) {
        return PathBuf::from(codex_home);
    }
    let gwt_home = gwt_core::paths::gwt_home();
    match gwt_home.parent() {
        Some(home) => home.join(".codex"),
        None => gwt_home.join(".codex"),
    }
}

#[cfg(test)]
pub(super) use gwt::project_runtime::installation::mark_auto_resume_source_completed;

impl AppRuntime {
    pub(crate) fn bootstrap(&mut self) {
        let _phase = gwt::perf::startup::PhaseTimer::start(
            gwt::perf::startup::StartupPhase::ProjectStateLoad,
        );
        // Issue #8111 AC-1: how much of the startup project-state load was
        // Work projection I/O on this thread.
        let _projection_io =
            gwt::perf::ProjectionIoPhases::for_route(gwt::perf::PerfRoute::Startup);
        if let Err(error) = self.blocking_tasks.try_spawn(|| {
            if let Err(error) = gwt::execution_environments::adopt_signed_in_accounts() {
                tracing::warn!(%error, "Could not import signed-in execution accounts");
            }
        }) {
            tracing::warn!(%error, "Execution account import could not be scheduled");
        }
        self.schedule_sign_in_removal();
        // Issue #4378 AC-1: list each project's worktrees once. The startup
        // ingest, its reconcile and the orphan intake prune plan reuse this
        // inventory instead of listing again (one `git worktree list` is
        // ~250 ms at 235 worktrees). Issue #4398 AC-3: the same listing is
        // kept on the runtime so the startup index status probe takes it.
        let mut startup_worktree_inventories = std::collections::HashMap::new();
        let startup_worktrees = self
            .tabs
            .iter()
            .flat_map(|tab| {
                match gwt::worktree_inventory::enumerate_worktrees(&tab.project_root, None) {
                    Ok(entries) => {
                        // The inventory already resolved this root. Reuse it
                        // when restored Sessions are associated with the tab.
                        if let Some(main) = entries.iter().find(|entry| {
                            entry.kind == gwt::worktree_inventory::WorktreeEntryKind::BareMain
                        }) {
                            let _ = tab.main_worktree_root_cache.set(main.path.clone());
                        }
                        let paths: Vec<PathBuf> =
                            entries.iter().map(|entry| entry.path.clone()).collect();
                        startup_worktree_inventories
                            .insert(tab.project_root.clone(), std::sync::Arc::new(entries));
                        paths
                    }
                    Err(error) => {
                        tracing::warn!(
                            project_root = %tab.project_root.display(),
                            %error,
                            "startup worktree inventory failed"
                        );
                        vec![tab.project_root.clone()]
                    }
                }
            })
            .collect::<Vec<_>>();
        let startup_inventories = startup_worktree_inventories.clone();
        self.startup_worktree_inventories = startup_worktree_inventories;
        // #8653: keep the inventory for reconciliation and generation cleanup.
        // Hook preparation belongs to the resolved launch, including restores.

        // Issue #4075: managed Codex config keys, fail-open. Issue #4229: the
        // pass probes `codex --version` (~0.6s), so it runs off the startup
        // path; the config path is resolved here, under the current home.
        let codex_config_path = codex_config_path_for_startup();
        if let Err(error) = self
            .blocking_tasks
            .try_spawn(move || ensure_codex_recommended_config_at_startup(&codex_config_path))
        {
            tracing::warn!(%error, "Codex managed config pass could not be scheduled");
        }

        // Fresh linked-owner launch authority is durable in the Session and
        // owner ledger, while readiness capabilities are intentionally
        // process-local. Reconcile that durable pair before startup migrations
        // or auto-resume can observe a partial Activated/Aborted transaction.

        // SPEC-2359 US-37 / FR-119 / FR-123: One-shot retroactive migration to
        // mark historical merged `work/*` Start Work Workspaces as Done so the
        // Workspace Overview Completed column reflects past completions on the
        // first startup after auto-done emission lands. The scan is idempotent
        // per `work_item_id` and skips silently when journal / work_events
        // files are missing or unreadable.
        let now = gwt_core::timestamp::UtcTimestamp::now();
        let mut orphan_intake_prune_plans = Vec::new();
        for tab in &self.tabs {
            let Some(context) = self.project_context_for_root(&tab.project_root) else {
                continue;
            };
            let proxy = self.proxy.for_project(context);
            let inventory = startup_inventories.get(&tab.project_root).cloned();
            // Stop the writer chain on a load failure. Legacy layouts require
            // an intermediate upgrade; malformed Works may still recover through
            // the complete-source intake below (Issue #4925).
            let prepared = (|| {
                gwt_core::workspace_projection::retroactive_auto_done_scan(&tab.project_root, now)?;
                // SPEC-2359 US-39 and W-16: schema backfill and legacy mega-item
                // decomposition precede intake/reconcile, preserving their order.
                gwt_core::workspace_projection_migration::migrate_workspace_projection_for_repo(
                    &tab.project_root,
                )?;
                gwt_core::workspace_projection::decompose_legacy_multi_branch_work_items(
                    &tab.project_root,
                )?;
                Ok::<_, gwt_core::GwtError>(())
            })();
            match prepared {
                Ok(()) => {}
                Err(error) => {
                    let error = crate::workspace_state_load_error(&tab.project_root, error);
                    let can_rebuild = error.kind
                        == gwt_core::WorkspaceStateLoadErrorKind::Malformed
                        && error.path
                            == gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(
                                &tab.project_root,
                            );
                    proxy.send(crate::UserEvent::WorkspaceStateLoadFailed {
                        project_root: tab.project_root.clone(),
                        error,
                    });
                    if can_rebuild {
                        self.spawn_work_events_ingest_with_inventory(
                            tab.project_root.clone(),
                            true,
                            inventory,
                        );
                    }
                    continue;
                }
            }
            // SPEC-2359 W-16 (FR-387): cross-machine work events intake.
            // Supersedes the one-shot `rebuild_work_items_from_events_for_repo`
            // migration gate — the intake is a permanently-installed idempotent
            // consumer over the same (and more) sources. Runs on a background
            // thread; its completion event then runs the worktree reconcile
            // (intake → reconcile order) and the merge scan.
            self.spawn_work_events_ingest_with_inventory(
                tab.project_root.clone(),
                true,
                inventory.clone(),
            );
            // Snapshot candidates before the GUI becomes interactive, then
            // inspect/remove only that fixed set on a recovery worker. A new
            // intake launched after startup can never enter this plan.
            let plan = match inventory.as_deref() {
                Some(entries) => {
                    plan_orphan_intake_worktree_prune_from_inventory(&tab.project_root, entries)
                }
                None => plan_orphan_intake_worktree_prune(&tab.project_root),
            };
            if let Some(plan) = plan {
                orphan_intake_prune_plans.push((tab.project_root.clone(), plan));
            }
        }
        let planned_orphan_intake_paths = orphan_intake_prune_plans
            .iter()
            .flat_map(|(_, plan)| plan.detached_worktree_paths().iter().cloned())
            .collect::<HashSet<_>>();
        // Issue #4038 (AC-4 / AC-5): if this launch is the tail of an update
        // apply, settle the resume marker first so the auto-resume queue below
        // can bypass the freshness gate for the projects that were open.
        self.settle_update_resume_marker_at_bootstrap(now);
        self.queue_startup_auto_resume_sessions(&planned_orphan_intake_paths);
        // SPEC-2359 W-37 / Issue #3735: restore selection is the protection
        // producer, so it completes before the reaper snapshots it. Issue
        // #4378 AC-2: the reaper runs on the blocking worker; Issues
        // launch deliveries wait for its completion event instead of the
        // startup path waiting for the reaper.
        self.spawn_startup_generation_reaper(&startup_worktrees);
        spawn_startup_orphan_intake_prune(orphan_intake_prune_plans);

        gwt::perf::startup::set_restored_window_count(
            self.pending_startup_auto_resume_sessions.len()
                + self
                    .tabs
                    .iter()
                    .flat_map(|tab| tab.workspace.persisted().windows.iter())
                    .filter(|window| should_auto_start_restored_window(window))
                    .count(),
        );
        // SPEC-3431 FR-002: tabs already open at launch get their resident PM
        // pane once the frontend surfaces are ready (the same startup deferral
        // rule that keeps Agent PTYs behind surface initialization).
        // Projects opened later get it from `open_project_path_events`.
        self.pending_startup_pm_tabs = self.tabs.iter().map(|tab| tab.id.clone()).collect();
        let _ = self.persist();
    }

    /// Start prepared process restores after the GUI owns its daemon subscribers.
    /// Continue resumes here without waiting for a browser surface-ready event.
    pub(crate) fn resume_bootstrapped_runtimes(&mut self) {
        let windows = self
            .tabs
            .iter()
            .flat_map(|tab| {
                tab.workspace
                    .persisted()
                    .windows
                    .clone()
                    .into_iter()
                    .map(|window| (tab.id.clone(), window))
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        for (tab_id, window) in windows {
            if !should_auto_start_restored_window(&window) {
                continue;
            }
            if self.tab(&tab_id).is_some_and(|tab| {
                gwt::project_execution_policy::actual_open(&tab.project_root).unwrap_or(false)
            }) {
                gwt::perf::startup::track_terminal(&combined_window_id(&tab_id, &window.id));
                let _ = self.start_window(&tab_id, &window.id, window.preset);
            } else if let Some(context) = self.project_context(&tab_id) {
                if let Some(state) = self.project_state_mut(&context) {
                    state.project_views.deferred_restores.push(
                        PreparedProjectWindowRestore::Process {
                            window_id: window.id,
                            preset: window.preset,
                        },
                    );
                }
            }
        }
        if self.tabs.iter().any(|tab| {
            gwt_core::project_execution_policy::load(&tab.project_root)
                .ok()
                .is_some_and(|policy| {
                    policy.choice == Some(gwt_core::project_execution_policy::Choice::Continue)
                })
        }) {
            let events = self.startup_auto_resume_ready_events();
            self.proxy.send(crate::UserEvent::Dispatch(events));
        }
    }

    pub(super) fn queue_startup_auto_resume_sessions(
        &mut self,
        planned_orphan_intake_paths: &HashSet<PathBuf>,
    ) {
        self.pending_startup_auto_resume_sessions.clear();
        let mut sessions = self.load_recovery_sessions();
        // Issue #8949: seats with an assignment share their Issue. They come
        // first, so a window left over from an earlier launch, however recent,
        // is collapsed into them and never restored because of them.
        let assigned: HashSet<String> = self
            .tabs
            .iter()
            .filter(|tab| tab.kind == gwt::ProjectKind::Git && !tab.migration_pending)
            .flat_map(|tab| gwt::agent_names::assigned_restore_sessions(&tab.project_root))
            .collect();
        sessions.sort_by(|left, right| {
            assigned
                .contains(&right.id)
                .cmp(&assigned.contains(&left.id))
                .then_with(|| right.last_activity_at.cmp(&left.last_activity_at))
                .then_with(|| left.id.cmp(&right.id))
        });

        let now = gwt_core::timestamp::UtcTimestamp::now();
        let mut resumed_native_sessions = std::collections::HashSet::new();
        let mut restored_owner_issues = std::collections::HashSet::new();
        let mut resume_tabs = HashMap::new();
        let mut admission = RestoreAdmissionLog::default();
        let mut refused_seats = Vec::new();
        for session in sessions {
            // The startup prune plan is the authoritative fixed snapshot of
            // detached intake paths that are about to be removed. Exclude
            // those exact worktrees before dispatching the prune worker so a
            // persisted Session/placeholder cannot race remove_force with an
            // auto-resume launch. Use path identity rather than the
            // `.intake-*` basename: a branch-backed worktree may legitimately
            // share that name, and Windows/symlink aliases may differ
            // textually while resolving to the same worktree.
            let intake_pruned = planned_orphan_intake_paths
                .iter()
                .any(|planned| same_worktree_path(planned, &session.worktree_path));
            let placeholder_tab = self.paused_placeholder_tab_for_session(&session.id);
            let worktree_exists = session.worktree_path.is_dir();
            let window_was_open = startup_auto_resume_window_was_open(&session);
            let fresh = startup_auto_resume_is_fresh(&session, now);
            // Issue #4038 (AC-4): sessions of a project that was open when the
            // update apply began resume regardless of age — the gap was the
            // update, not the operator walking away.
            // After an update every Session ever saved passes here. Only one
            // that nothing but its age refuses asks which project it is of.
            let resumes_after_update = !self.update_resume_tab_ids.is_empty()
                && !intake_pruned
                && worktree_exists
                && window_was_open
                && !fresh
                && resume_tabs
                    .entry((session.worktree_path.clone(), session.repo_hash.clone()))
                    .or_insert_with(|| self.auto_resume_tab_id_for_session(&session))
                    .as_ref()
                    .is_some_and(|tab_id| self.update_resume_tab_ids.contains(tab_id));
            let native_session_id = session.exact_resume_session_id().map(str::to_string);
            let already_running = self
                .active_agent_sessions
                .values()
                .any(|active| active.session_id == session.id);
            let selection = startup_restore_selection(StartupRestoreFacts {
                intake_pruned,
                // Issue #4305 (AC-1): the worktree must still be a directory on
                // this machine. A leftover file at that path is not a worktree,
                // and a Session restored onto one cannot do any work.
                worktree_exists,
                has_placeholder: placeholder_tab.is_some(),
                window_was_open,
                interrupted_repeatedly: session.interrupted_repeatedly()
                    && !gwt::pm_registry::is_pm_worktree(&session.worktree_path),
                auto_resume_candidate: session.exact_auto_resume_candidate(),
                resumes_after_update,
                fresh,
                has_resume_session: native_session_id.is_some(),
                duplicate_resume_session: native_session_id
                    .as_deref()
                    .is_some_and(|native| resumed_native_sessions.contains(native)),
                duplicate_owner_issue: session.launch_route == gwt_agent::LaunchRoute::Autonomous
                    && !assigned.contains(&session.id)
                    && session
                        .linked_issue_number
                        .is_some_and(|issue| restored_owner_issues.contains(&issue)),
                already_running,
            });
            // A live pane already owns its conversation, so it claims the
            // handle exactly as an admitted restore does — otherwise a second
            // Session carrying the same handle would be free to resume it.
            if matches!(selection, Ok(()) | Err(RestoreRefusal::AlreadyRunning)) {
                if let Some(native) = native_session_id {
                    resumed_native_sessions.insert(native);
                }
            }
            if let Err(refusal) = selection {
                if refusal != RestoreRefusal::NoResumeSession {
                    if refusal != RestoreRefusal::AlreadyRunning && holds_issue_seat(&session) {
                        let tab_id = placeholder_tab
                            .or_else(|| self.auto_resume_tab_id_for_session(&session));
                        refused_seats.extend(
                            tab_id.and_then(|tab| self.refused_issue_seat(&tab, &session, refusal)),
                        );
                    }
                    admission.refuse(&session.id, refusal);
                    // Every Session this computer ever saved passes here. Only
                    // one whose window was still open is missed by anyone.
                    if !window_was_open {
                        admission.told.retain(|view| view.session_id != session.id);
                    }
                    continue;
                }
            }
            let Some(tab_id) =
                placeholder_tab.or_else(|| self.auto_resume_tab_id_for_session(&session))
            else {
                admission.refuse(&session.id, RestoreRefusal::NoProjectTab);
                continue;
            };
            let Some(tab) = self.tab(&tab_id) else {
                admission.refuse(&session.id, RestoreRefusal::NoProjectTab);
                continue;
            };
            if tab.kind != gwt::ProjectKind::Git || tab.migration_pending {
                refused_seats.extend(self.refused_issue_seat(
                    &tab_id,
                    &session,
                    RestoreRefusal::TabNotRestorable,
                ));
                admission.refuse(&session.id, RestoreRefusal::TabNotRestorable);
                continue;
            }
            // Canonical Work/native-conversation admission and source retirement
            // run in RestoreSavedSession under the fixed project owner. This
            // sweep only deduplicates immutable saved-source routing intents.
            if self.restore_source_is_reserved(&session) {
                admission.refuse(&session.id, RestoreRefusal::WorktreeAlreadyRestoring);
                continue;
            }
            let project_state_root = session
                .project_state_root
                .as_deref()
                .unwrap_or(&session.worktree_path);
            let workspace_resume_context = Some(workspace_resume_context_for_work_item(
                project_state_root,
                Some(session.branch.as_str()),
                &session.worktree_path,
            ));
            // Issue #4441 (AC-2): claim the owner Issue only once a window for
            // it is actually coming back, so a refused candidate never fences
            // an older window that would have been admitted.
            if let Some(issue) = session.linked_issue_number {
                restored_owner_issues.insert(issue);
            }
            self.pending_startup_auto_resume_sessions
                .push(PendingStartupAutoResumeSession {
                    tab_id,
                    session,
                    workspace_resume_context,
                });
        }
        // Issue #4143 (AC-4) / Issue #4305 (AC-5): the surface-ready drain owns
        // the one summary line the operator reads. Queueing is not restoring —
        // a worktree may disappear after preparation, and the PTY spawn that
        // actually restores a window completes asynchronously — so the counts
        // are only final once every prepared window has settled.
        // No page is open yet; each one reads this with its first state.
        self.keep_not_resumed(&mut admission);
        self.pending_startup_restore_log = Some(admission);
        self.report_refused_issue_seats(refused_seats);
    }

    /// The Issues seat of `session`, when this host will not restore it.
    fn refused_issue_seat(
        &self,
        tab_id: &str,
        session: &gwt_agent::Session,
        refusal: RestoreRefusal,
    ) -> Option<RefusedIssueSeat> {
        holds_issue_seat(session)
            .then(|| self.tab(tab_id))
            .flatten()
            .map(|tab| RefusedIssueSeat {
                project_root: tab.project_root.clone(),
                session_id: session.id.clone(),
                reason: refusal.label(),
            })
    }

    /// Issue #8938 (AC-4): a refusal decided here never reaches the project
    /// owner, so tell Issues to stop holding the seat for its restore.
    fn report_refused_issue_seats(&self, seats: Vec<RefusedIssueSeat>) {
        if seats.is_empty() {
            return;
        }
        let mut by_project = std::collections::BTreeMap::<PathBuf, Vec<(String, String)>>::new();
        for seat in seats {
            by_project
                .entry(seat.project_root)
                .or_default()
                .push((seat.session_id, seat.reason));
        }
        // The wait's own deadline still ends it when this cannot be recorded.
        if let Err(error) = self.blocking_tasks.try_spawn(move || {
            for (root, refused) in by_project {
                if let Err(error) = gwt::refuse_issue_restores(&root, &refused) {
                    tracing::warn!(%error, "refused restores not reported to Issues");
                }
            }
        }) {
            tracing::warn!(%error, "refused restore report could not be scheduled");
        }
    }

    /// Whether some restore of `session_id` is still on its way or done.
    fn restore_is_pending_or_live(&self, session_id: &str) -> bool {
        self.pending_auto_resume_sources
            .values()
            .any(|source| source == session_id)
            || self
                .active_agent_sessions
                .values()
                .any(|active| active.session_id == session_id)
    }

    fn restore_source_is_reserved(&self, session: &gwt_agent::Session) -> bool {
        // Deduplicate routing intents. The physical owner alone reserves a
        // worktree after classifying requests that retire without a PTY.
        self.active_agent_sessions
            .values()
            .any(|active| active.session_id == session.id)
            || self
                .pending_startup_auto_resume_sessions
                .iter()
                .any(|pending| pending.session.id == session.id)
            || self
                .pending_auto_resume_sources
                .iter()
                .any(|(window, source)| {
                    self.window_lookup.contains_key(window) && source == &session.id
                })
    }

    /// Issue #4143 (AC-2): decide whether automatic restore may spawn
    /// `session`.
    ///
    /// Admission is affirmative: the linked Work must be readably non-terminal
    /// *and* the Session must carry a conversation the agent CLI can resume.
    /// The terminal check runs first so a used-up window is still cleaned up
    /// (restore-disabled, placeholder removed) even when its conversation is
    /// also unresumable.
    #[cfg(test)]
    pub(super) fn restore_admission(
        &self,
        session: &gwt_agent::Session,
        project_root: &Path,
        window_id: Option<&str>,
    ) -> Result<(), RestoreRefusal> {
        if window_id.and_then(|id| self.window_status(id)) == Some(WindowProcessStatus::Error) {
            return Err(RestoreRefusal::DiagnosticWindow);
        }
        // Preserve terminal cleanup before applying spawn-only refusals.
        let completed_work = self.work_terminality_refusal(session, project_root, window_id)?;
        // Reopened #4143 AC-6: queued and in-flight restores reserve their
        // worktree before a PTY attaches and enters active_agent_sessions.
        let worktree = &session.worktree_path;
        if self
            .active_agent_sessions
            .values()
            .any(|active| same_worktree_path(&active.worktree_path, worktree))
            || self
                .pending_startup_auto_resume_sessions
                .iter()
                .any(|pending| same_worktree_path(&pending.session.worktree_path, worktree))
            || self
                .pending_auto_resume_sources
                .iter()
                .any(|(window, source)| {
                    self.window_lookup.contains_key(window)
                        && gwt_agent::Session::load(
                            &self.sessions_dir.join(format!("{source}.toml")),
                        )
                        .is_ok_and(|pending| same_worktree_path(&pending.worktree_path, worktree))
                })
        {
            return Err(RestoreRefusal::WorktreeAlreadyRestoring);
        }
        // Reopened #4143 AC-5: retaining a stopped diagnostic does not
        // authorize starting its process again after the branch has landed.
        // Resolve only the local remote-tracking ref; startup never fetches.
        // The resident PM is a continuing conversation on a detached base,
        // not an Issue branch whose commits can mark its work as landed.
        if let Some(reason) = gwt::project_runtime::installation::landed_restore_refusal(
            session,
            project_root,
            self.restore_placeholder_is_known_empty(session, window_id),
        ) {
            return Err(if reason == "empty_landed_worktree" {
                RestoreRefusal::EmptyLandedWorktree
            } else {
                RestoreRefusal::LandedWorktree
            });
        }
        if completed_work {
            return Err(RestoreRefusal::CompletedWork);
        }
        if launch_config_from_persisted_session(session).session_mode
            != gwt_agent::SessionMode::Resume
        {
            return Err(RestoreRefusal::NoResumeSession);
        }
        Ok(())
    }

    /// The Work-terminality half of [`Self::restore_admission`]. `Ok(true)`
    /// is the spawn-only `CompletedWork` refusal of Issue #4802 (AC-4), which
    /// the caller reports after the more specific worktree answers.
    #[cfg(test)]
    fn work_terminality_refusal(
        &self,
        session: &gwt_agent::Session,
        project_root: &Path,
        window_id: Option<&str>,
    ) -> Result<bool, RestoreRefusal> {
        match self.restore_work_terminality(session, project_root, window_id) {
            RestoreAdmission::RefuseTerminal(reason) => Err(RestoreRefusal::TerminalWork(reason)),
            RestoreAdmission::RefuseUnprovable(cause) => {
                Err(RestoreRefusal::TerminalFactsUnreadable(cause))
            }
            RestoreAdmission::RefuseRetainedTerminal => Err(RestoreRefusal::ClosedWorkDiagnostic),
            RestoreAdmission::RefuseHeld(cause) => Err(RestoreRefusal::MonitorHold(cause)),
            RestoreAdmission::RefuseCompletedWork => Ok(true),
            RestoreAdmission::RefuseFreshSession => Err(RestoreRefusal::FreshSessionRequired),
            RestoreAdmission::Admit => Ok(false),
        }
    }

    /// Only discard a provably empty placeholder. An unknown execution,
    /// prior failure, or any text/runtime belongs to the operator to inspect.
    #[cfg(test)]
    fn restore_placeholder_is_known_empty(
        &self,
        session: &gwt_agent::Session,
        window_id: Option<&str>,
    ) -> bool {
        let Some(id) = window_id else { return false };
        let Some(address) = self.window_lookup.get(id) else {
            return false;
        };
        let Some(window) = self
            .tab(&address.tab_id)
            .and_then(|tab| tab.workspace.window(&address.raw_id))
        else {
            return false;
        };
        session.linked_issue_number.is_none()
            && session.execution_binding.is_none()
            && window.linked_issue_number.is_none()
            && window.status == WindowProcessStatus::Stopped
            && matches!(
                session.status,
                gwt_agent::AgentStatus::Idle | gwt_agent::AgentStatus::Stopped
            )
            && session.last_exit_code.is_none_or(|code| code == 0)
            && session.last_exit_signal.is_none()
            && !self.runtimes.contains_key(id)
            && self
                .window_details
                .get(id)
                .is_none_or(|text| text.trim().is_empty())
            && self
                .launch_error_terminal_details
                .get(id)
                .is_none_or(|text| text.trim().is_empty())
            && window
                .dynamic_title_detail
                .as_ref()
                .is_none_or(|text| text.trim().is_empty())
            && gwt::cli::execution_state::diagnose_for_projection(
                &session.worktree_path,
                Some(&session.id),
            )
            .ecr_status
                == gwt::cli::execution_state::ExecutionDiagnosisState::Missing
    }

    /// Reap every integrity-valid stale Active owner visible in the fixed
    /// startup worktree inventory. The canonical non-local liveness predicate
    /// is a conservative prefilter; the execution-state coordinator then
    /// re-proves the complete Session/runtime identity under its leases.
    pub(super) fn reap_startup_defunct_active_generations(
        &self,
        startup_worktrees: &[PathBuf],
    ) -> StartupGenerationReaperSummary {
        let (protected_exact_sessions, protected_unknown_session_ids) =
            self.startup_reaper_protection();
        reap_defunct_active_generations(
            &self.sessions_dir,
            startup_worktrees,
            &protected_exact_sessions,
            &protected_unknown_session_ids,
            GenerationReaperFailureLog::Warn,
        )
    }

    /// Issue #4378 AC-2: run the startup reaper on the blocking worker. The
    /// restore protection set is snapshotted here, so the worker judges exactly
    /// the sessions this startup is about to restore. Issues launch
    /// deliveries wait for both its result and surface-ready restore registration.
    pub(super) fn spawn_startup_generation_reaper(&mut self, startup_worktrees: &[PathBuf]) {
        let (protected_exact_sessions, protected_unknown_session_ids) =
            self.startup_reaper_protection();
        let sessions_dir = self.sessions_dir.clone();
        let worktrees = startup_worktrees.to_vec();
        let proxy = self.proxy.clone();
        self.deferred_scheduler_launches = Some(Vec::new());
        self.startup_generation_reaper_pending = true;
        if let Err(error) = self.blocking_tasks.try_spawn(move || {
            reap_defunct_active_generations(
                &sessions_dir,
                &worktrees,
                &protected_exact_sessions,
                &protected_unknown_session_ids,
                GenerationReaperFailureLog::Warn,
            );
            proxy.send(crate::UserEvent::StartupGenerationReaperCompleted);
        }) {
            tracing::warn!(
                %error,
                "startup generation reaper could not be scheduled; running it inline"
            );
            self.reap_startup_defunct_active_generations(startup_worktrees);
            self.startup_generation_reaper_pending = false;
        }
    }

    /// Keep the source protected through queue drain and asynchronous launch
    /// preparation. Its binding can be refreshed before the launch handshake,
    /// so protection follows the admitted Session id, not a stale binding.
    pub(super) fn restoring_session_ids(&self) -> HashSet<String> {
        self.pending_startup_auto_resume_sessions
            .iter()
            .map(|pending| pending.session.id.clone())
            .chain(self.startup_admission_session_ids.iter().cloned())
            .chain(self.restore_launch_windows.values().flatten().cloned())
            .collect()
    }

    fn startup_reaper_protection(
        &self,
    ) -> (Vec<gwt_agent::SessionExecutionIdentity>, HashSet<String>) {
        let mut protected_exact_sessions = Vec::new();
        let mut protected_unknown_session_ids = HashSet::new();
        for pending in &self.pending_startup_auto_resume_sessions {
            match gwt_agent::SessionExecutionIdentity::from_session(&pending.session) {
                Ok(Some(identity)) => protected_exact_sessions.push(identity),
                Ok(None) | Err(_) => {
                    protected_unknown_session_ids.insert(pending.session.id.clone());
                }
            }
        }
        (protected_exact_sessions, protected_unknown_session_ids)
    }
}

/// Reap every integrity-valid stale Active owner visible in a worktree
/// inventory. The canonical non-local liveness predicate is a conservative
/// prefilter; the execution-state coordinator then re-proves the complete
/// Session/runtime identity under its leases.
///
/// Issue #3934: this is a free function so Issues scan can run the
/// same recovery on its own worker thread. A holder that dies mid-execution
/// used to hold its owner's generation until the next GUI restart, which in
/// practice meant forever: the queue kept refusing the owner and the only
/// recovery left was registering the work under a fresh Issue number.
pub(super) fn reap_defunct_active_generations(
    sessions_dir: &Path,
    worktrees: &[PathBuf],
    protected_exact_sessions: &[gwt_agent::SessionExecutionIdentity],
    protected_unknown_session_ids: &HashSet<String>,
    failure_log: GenerationReaperFailureLog,
) -> StartupGenerationReaperSummary {
    reap_inspected_generations(
        sessions_dir,
        || gwt::cli::execution_state::inspect_startup_active_generation_ledgers(worktrees),
        protected_exact_sessions,
        protected_unknown_session_ids,
        failure_log,
    )
}

/// [`reap_defunct_active_generations`] for a caller with its own way to look
/// at the owners.
pub(super) fn reap_inspected_generations(
    sessions_dir: &Path,
    inspect: impl FnOnce() -> gwt::cli::execution_state::StartupActiveGenerationScan,
    protected_exact_sessions: &[gwt_agent::SessionExecutionIdentity],
    protected_unknown_session_ids: &HashSet<String>,
    failure_log: GenerationReaperFailureLog,
) -> StartupGenerationReaperSummary {
    let started_at = std::time::Instant::now();
    let scan = inspect();
    let mut summary = StartupGenerationReaperSummary {
        failures: scan.failures.len(),
        ..StartupGenerationReaperSummary::default()
    };
    for failure in &scan.failures {
        match failure_log {
            GenerationReaperFailureLog::Warn => tracing::warn!(
                path = %failure.path.display(),
                error = %failure.message,
                "startup Active generation owner inspection failed closed"
            ),
            GenerationReaperFailureLog::Debug => tracing::debug!(
                path = %failure.path.display(),
                error = %failure.message,
                "scan Active generation owner inspection failed closed"
            ),
        }
    }

    let liveness_by_session = super::continuation::classify_nonlocal_active_owner_liveness_batch_at(
        sessions_dir,
        scan.candidates
            .iter()
            .filter(|candidate| candidate.replay_operation_id.is_none())
            .map(|candidate| candidate.session_id.as_str()),
    );

    for candidate in scan.candidates {
        summary.inspected += 1;
        if candidate.replay_operation_id.is_some() {
            match gwt::cli::execution_state::repair_startup_defunct_active_generation(&candidate) {
                Ok(gwt::cli::execution_state::StartupActiveGenerationReapOutcome::Replayed) => {
                    summary.replayed += 1;
                }
                Ok(_) => {
                    summary.unchanged += 1;
                }
                Err(error) => {
                    summary.failures += 1;
                    tracing::warn!(
                        owner_kind = candidate.owner.kind.as_str(),
                        owner_number = candidate.owner.number,
                        generation_id = %candidate.generation_id,
                        %error,
                        "startup Active generation replay failed closed"
                    );
                }
            }
            continue;
        }
        if protected_unknown_session_ids.contains(&candidate.session_id) {
            summary.protected += 1;
            continue;
        }
        let liveness = liveness_by_session
            .get(&candidate.session_id)
            .copied()
            .unwrap_or(ActiveOwnerLiveness::Unknown);
        // Issue #3934: the coarse prefilter only decides what is worth the
        // exact revalidation below; it must not be the reason a holder is
        // never looked at. It reports `Unknown` for a durably Idle Session,
        // which is exactly the state a closed agent window leaves behind,
        // so admit every durable state the exact stage is allowed to
        // reclaim and let that stage make the decision.
        if !matches!(liveness, ActiveOwnerLiveness::Stale(_))
            && !durable_holder_admits_exact_stage(sessions_dir, &candidate.session_id)
        {
            summary.unchanged += 1;
            continue;
        }
        if gwt::persistence::waits_at_a_limit(&candidate.worktree, &candidate.session_id) {
            summary.protected += 1;
            continue;
        }
        let exact_holder = match gwt::cli::execution_state::startup_candidate_holder_identity(
            sessions_dir,
            &candidate,
        ) {
            Ok(Some(identity)) => identity,
            Ok(None) => {
                summary.unchanged += 1;
                continue;
            }
            Err(error) => {
                summary.failures += 1;
                tracing::warn!(
                    owner_kind = candidate.owner.kind.as_str(),
                    owner_number = candidate.owner.number,
                    generation_id = %candidate.generation_id,
                    %error,
                    "startup Active generation exact holder inspection failed closed"
                );
                continue;
            }
        };
        // A queued routing draft cannot protect a Work that the owner must
        // restore in a fresh Session. Unknown sources retain their protection.
        let terminal_restore = protected_exact_sessions.contains(&exact_holder)
            && match gwt_agent::inspect_session_path(
                &sessions_dir.join(format!("{}.toml", candidate.session_id)),
            ) {
                gwt_agent::SessionPathState::Present(session)
                    if session.id == candidate.session_id
                        && same_worktree_path(&session.worktree_path, &candidate.worktree)
                        && gwt_agent::SessionExecutionIdentity::from_session(&session)
                            .ok()
                            .flatten()
                            .as_ref()
                            == Some(&exact_holder) =>
                {
                    gwt::project_runtime::installation::restore_saved_session_work_terminality(
                        &session,
                        session
                            .project_state_root
                            .as_deref()
                            .unwrap_or(&candidate.worktree),
                        None,
                    ) == RestoreAdmission::RefuseFreshSession
                }
                _ => false,
            };
        let eligible_protection = terminal_restore.then(|| {
            protected_exact_sessions
                .iter()
                .filter(|holder| *holder != &exact_holder)
                .cloned()
                .collect::<Vec<_>>()
        });
        match gwt::cli::execution_state::reap_startup_defunct_active_generation(
            &candidate,
            sessions_dir,
            &exact_holder,
            eligible_protection
                .as_deref()
                .unwrap_or(protected_exact_sessions),
        ) {
            Ok(gwt::cli::execution_state::StartupActiveGenerationReapOutcome::Reaped) => {
                summary.reaped += 1;
            }
            Ok(gwt::cli::execution_state::StartupActiveGenerationReapOutcome::Replayed) => {
                summary.replayed += 1;
            }
            Ok(gwt::cli::execution_state::StartupActiveGenerationReapOutcome::Protected) => {
                summary.protected += 1;
            }
            Ok(gwt::cli::execution_state::StartupActiveGenerationReapOutcome::Unchanged) => {
                summary.unchanged += 1;
            }
            Err(error) => {
                summary.failures += 1;
                tracing::warn!(
                    owner_kind = candidate.owner.kind.as_str(),
                    owner_number = candidate.owner.number,
                    generation_id = %candidate.generation_id,
                    %error,
                    "startup Active generation reap failed closed"
                );
            }
        }
    }
    tracing::info!(
        inspected = summary.inspected,
        reaped = summary.reaped,
        replayed = summary.replayed,
        protected = summary.protected,
        unchanged = summary.unchanged,
        failures = summary.failures,
        roots_scanned = scan.roots_scanned,
        owners_inspected = scan.owners_inspected,
        duration_ms = u64::try_from(started_at.elapsed().as_millis()).unwrap_or(u64::MAX),
        "startup Active generation reaper completed"
    );
    summary
}

impl AppRuntime {
    fn defer_restore_summary(
        &mut self,
        scope: &'static str,
        previous_windows: &HashSet<String>,
        restored: usize,
        mut admission: RestoreAdmissionLog,
    ) -> Vec<OutboundEvent> {
        let told = self.tell_not_resumed(&mut admission);
        let pending = self
            .restore_launch_windows
            .keys()
            .filter(|id| !previous_windows.contains(*id))
            .cloned()
            .collect::<HashSet<_>>();
        if pending.is_empty() {
            admission.emit_summary(scope, restored);
        } else {
            self.pending_restore_summaries.push(PendingRestoreSummary {
                scope,
                pending,
                restored,
                admission,
                waiting_for_policy: false,
            });
        }
        told
    }

    /// Keep what `admission` refused for the screens.
    fn keep_not_resumed(&mut self, admission: &mut RestoreAdmissionLog) -> HashSet<String> {
        let told = std::mem::take(&mut admission.told);
        let sessions = told.iter().map(|view| view.session_id.clone()).collect();
        self.not_resumed
            .extend(told.into_iter().map(|view| (view.session_id.clone(), view)));
        sessions
    }

    /// Keep what `admission` refused, and send it to the projects whose
    /// windows it concerns.
    fn tell_not_resumed(&mut self, admission: &mut RestoreAdmissionLog) -> Vec<OutboundEvent> {
        let sessions = self.keep_not_resumed(admission);
        if sessions.is_empty() {
            return Vec::new();
        }
        self.project_contexts()
            .into_iter()
            .filter(|context| {
                self.tab(&context.tab_id).is_some_and(|tab| {
                    tab.workspace.persisted().windows.iter().any(|window| {
                        window
                            .session_id
                            .as_ref()
                            .is_some_and(|id| sessions.contains(id))
                    })
                })
            })
            .map(|context| self.workspace_state_broadcast(&context))
            .collect()
    }

    pub(super) fn record_restore_window_outcome(
        &mut self,
        window_id: &str,
        outcome: Result<(), RestoreRefusal>,
    ) -> Vec<OutboundEvent> {
        let Some(index) = self
            .pending_restore_summaries
            .iter()
            .position(|summary| summary.pending.contains(window_id))
        else {
            return Vec::new();
        };
        let summary = &mut self.pending_restore_summaries[index];
        summary.pending.remove(window_id);
        match outcome {
            Ok(()) => summary.restored += 1,
            Err(reason) => {
                let session_id = self
                    .restore_launch_windows
                    .get(window_id)
                    .and_then(Option::as_deref)
                    .unwrap_or(window_id);
                summary.admission.refuse(session_id, reason);
            }
        }
        let mut summary = self.pending_restore_summaries.remove(index);
        let told = self.tell_not_resumed(&mut summary.admission);
        if summary.pending.is_empty() && !summary.waiting_for_policy {
            summary
                .admission
                .emit_summary(summary.scope, summary.restored);
        } else {
            self.pending_restore_summaries.insert(index, summary);
        }
        told
    }

    pub(super) fn startup_auto_resume_ready_events(&mut self) -> Vec<OutboundEvent> {
        if self.every_start_waits_for_agent_updates() {
            return Vec::new();
        }
        self.requeue_held_pms();
        gwt::perf::startup::mark(gwt::perf::startup::StartupPhase::SurfaceReady);
        // The restore drain phase closes in the drain's tail: startup
        // terminal tracking stops at that boundary, and the admitted restores
        // now spawn after the worker's verdict returns.
        if self.startup_restore_drain_phase.is_none() {
            self.startup_restore_drain_phase = Some(gwt::perf::startup::PhaseTimer::start(
                gwt::perf::startup::StartupPhase::RestoreDrain,
            ));
        }
        // Issue #4038 (AC-4 / AC-5): the notification center is a frontend
        // sink, so the bootstrap-time settle is recorded here, on the first
        // surface-ready round trip, where a client is guaranteed to listen.
        let mut events = self.update_resume_notice_events();
        for context in self.project_contexts() {
            if self.waits_for_running_seats(&context) {
                continue;
            }
            let restores = self.project_state_mut(&context).and_then(|state| {
                (state.project_views.is_open() && !state.project_views.deferred_restores.is_empty())
                    .then(|| std::mem::take(&mut state.project_views.deferred_restores))
            });
            if let Some(restores) = restores {
                events
                    .extend(self.restore_prepared_open_project_windows(&context.tab_id, restores));
            }
        }

        if !self.startup_admission_session_ids.is_empty() {
            // A newly accepted view can supersede the worker's policy facts.
            // Retain one notification until its deferred Sessions are requeued.
            self.startup_auto_resume_ready_pending = true;
            return events;
        }
        let mut pending = std::mem::take(&mut self.pending_startup_auto_resume_sessions);
        pending.retain(|item| {
            let waits = self
                .project_context(&item.tab_id)
                .is_some_and(|context| self.waits_for_running_seats(&context))
                || self.start_waits_for_agent_update(Some(item.session.agent_id.command()));
            if waits {
                self.pending_startup_auto_resume_sessions.push(item.clone());
            }
            !waits
        });
        if pending.is_empty() {
            events.extend(self.startup_auto_resume_admitted_events(Vec::new()));
            return events;
        }
        // Keep the same protection while the worker owns the queue. Otherwise
        // a concurrent scan can settle these sessions before admission (#8121).
        self.startup_admission_session_ids =
            pending.iter().map(|item| item.session.id.clone()).collect();
        // Issue #5379: Project admission reads the policy, the Work items and
        // the Session lineage from disk for every queued Session, and a
        // policy-deferred Session is re-evaluated on every surface-ready round
        // trip. Evaluate on the blocking worker; only the verdicts return.
        let candidates = pending
            .into_iter()
            .map(|pending| {
                let project_root = self
                    .tab(&pending.tab_id)
                    .map(|tab| tab.project_root.clone());
                (pending, project_root)
            })
            .collect::<Vec<_>>();
        let candidates = std::sync::Arc::new(std::sync::Mutex::new(Some(candidates)));
        let worker_candidates = std::sync::Arc::clone(&candidates);
        let proxy = self.proxy.clone();
        if let Err(error) = self.blocking_tasks.try_spawn(move || {
            let Some(candidates) = worker_candidates
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
            else {
                return;
            };
            proxy.send(crate::UserEvent::StartupAutoResumeAdmissionPrepared(
                Box::new(StartupAutoResumeAdmissionPrepared {
                    sessions: evaluate_startup_auto_resume_admission(candidates),
                }),
            ));
        }) {
            tracing::warn!(
                %error,
                "startup auto-resume admission worker unavailable; evaluating inline"
            );
            let candidates = candidates
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
                .unwrap_or_default();
            events.extend(self.startup_auto_resume_admission_prepared_events(
                StartupAutoResumeAdmissionPrepared {
                    sessions: evaluate_startup_auto_resume_admission(candidates),
                },
            ));
        }
        events
    }

    /// Blocking-worker verdicts for the queued startup restores.
    pub(crate) fn startup_auto_resume_admission_prepared_events(
        &mut self,
        prepared: StartupAutoResumeAdmissionPrepared,
    ) -> Vec<OutboundEvent> {
        self.startup_admission_session_ids.clear();
        let ready_pending = std::mem::take(&mut self.startup_auto_resume_ready_pending);
        // Maintenance may have started while the worker ran; the deferred
        // surface-ready drain evaluates these again afterwards.
        let all_wait = self.every_start_waits_for_agent_updates();
        let mut ready = Vec::new();
        for (pending, admitted) in prepared.sessions {
            if all_wait
                || self.start_waits_for_agent_update(Some(pending.session.agent_id.command()))
            {
                self.pending_startup_auto_resume_sessions.push(pending);
            } else {
                ready.push((pending, admitted));
            }
        }
        if all_wait {
            return Vec::new();
        }
        let mut events = self.startup_auto_resume_admitted_events(ready);
        if ready_pending && !self.pending_startup_auto_resume_sessions.is_empty() {
            events.extend(self.startup_auto_resume_ready_events());
        }
        events
    }

    /// #8552 D-6: give the resident PM first use of its project. A decided
    /// Issue may continue after the same 30 s budget as daemon startup.
    /// A second surface-ready notification must not extend the deadline.
    fn defer_issue_restore_for_pm(
        &mut self,
        tab_id: &str,
        session: &gwt_agent::Session,
        opening: bool,
    ) -> bool {
        let Some(issue) = session.linked_issue_number else {
            return false;
        };
        if session.launch_route != gwt_agent::LaunchRoute::Autonomous {
            return false;
        }
        let Some(context) = self.project_context(tab_id) else {
            return false;
        };
        if self
            .pm_session_for_root(&context.project_root)
            .and_then(|session| self.live_pm_window_id(session))
            .is_some()
        {
            return false;
        }
        let starting = opening
            || self.pending_startup_pm_tabs.iter().any(|tab| tab == tab_id)
            || self.pm_waits_for_agent_update(tab_id);
        let state = self.project_state_mut(&context).expect("current project");
        if !starting && state.startup_pm_wait_until.is_none() {
            return false;
        }
        state.startup_pm_wait_issues.insert(issue);
        if state.startup_pm_wait_until.is_some() {
            return true;
        }
        let deadline = Instant::now() + std::time::Duration::from_secs(30);
        state.startup_pm_wait_until = Some(deadline);
        #[cfg(not(test))]
        let super::BlockingTaskSpawner::Tokio(handle, _) = &self.blocking_tasks;
        #[cfg(test)]
        let super::BlockingTaskSpawner::Tokio(handle, _) = &self.blocking_tasks
        else {
            return true;
        };
        let proxy = self.proxy.clone();
        handle.spawn(async move {
            tokio::time::sleep_until(deadline.into()).await;
            proxy.send(crate::UserEvent::GuiSliceContinue);
        });
        true
    }

    pub(crate) fn retry_startup_pm_waits(&mut self, now: Instant) -> Vec<OutboundEvent> {
        let ready = self
            .project_states
            .values()
            .filter_map(|state| {
                let deadline = state.startup_pm_wait_until?;
                let live = state
                    .pm_sessions
                    .get(&state.context.project_root)
                    .and_then(|session| self.live_pm_window_id(session))
                    .is_some();
                (live || now >= deadline).then(|| state.context.clone())
            })
            .collect::<Vec<_>>();
        if ready.is_empty() {
            return Vec::new();
        }
        for context in ready {
            if let Some(state) = self.project_state_mut(&context) {
                state.startup_pm_wait_until = None;
            }
        }
        // Recheck project consent, session lineage and maintenance policy.
        self.startup_auto_resume_ready_events()
    }

    /// PM sessions go through restore before ensure so the singleton gate
    /// sees the existing launch. Issue sessions follow after PM readiness.
    fn startup_auto_resume_admitted_events(
        &mut self,
        pending: Vec<(PendingStartupAutoResumeSession, bool)>,
    ) -> Vec<OutboundEvent> {
        let mut events = Vec::new();
        let resume_started = Instant::now();
        let resume_phase = gwt::perf::startup::PhaseTimer::start(
            gwt::perf::startup::StartupPhase::RestoreDrainResume,
        );
        let total = pending.len();
        // Issue #4143 (AC-4): exactly one summary line per startup. Only the
        // drain that follows a queued sweep has something to report; a later
        // surface-ready round trip must stay silent instead of emitting an
        // empty second line.
        let previous_summary = self
            .pending_restore_summaries
            .iter()
            .position(|summary| summary.scope == "startup restore")
            .map(|index| self.pending_restore_summaries.remove(index));
        let queued_log = self.pending_startup_restore_log.take();
        let queued_sweep = queued_log.is_some() || previous_summary.is_some();
        let mut summary = previous_summary.unwrap_or_else(|| PendingRestoreSummary {
            scope: "startup restore",
            pending: HashSet::new(),
            restored: 0,
            admission: queued_log.unwrap_or_default(),
            waiting_for_policy: false,
        });
        let previous_windows: HashSet<_> = self.restore_launch_windows.keys().cloned().collect();
        let mut refused_seats = Vec::new();
        for (pending_session, admitted) in pending {
            if !admitted {
                self.pending_startup_auto_resume_sessions
                    .push(pending_session);
                continue;
            }
            // Keep the per-Issue delivery fence until admission succeeds.
            // No delivery may overtake the pending source restore.
            let released = pending_session
                .session
                .linked_issue_number
                .is_some_and(|issue| {
                    self.project_context(&pending_session.tab_id)
                        .and_then(|context| self.project_state_mut(&context))
                        .is_some_and(|state| {
                            state.startup_pm_wait_issues.remove(&issue)
                                && state.startup_pm_wait_until.is_none()
                        })
                });
            if self
                .active_agent_sessions
                .values()
                .any(|active| active.session_id == pending_session.session.id)
            {
                summary
                    .admission
                    .refuse(&pending_session.session.id, RestoreRefusal::AlreadyRunning);
                continue;
            }
            if !pending_session.session.worktree_path.is_dir() {
                refused_seats.extend(self.refused_issue_seat(
                    &pending_session.tab_id,
                    &pending_session.session,
                    RestoreRefusal::WorktreeMissing,
                ));
                summary
                    .admission
                    .refuse(&pending_session.session.id, RestoreRefusal::WorktreeMissing);
                continue;
            }
            if !released
                && self.defer_issue_restore_for_pm(
                    &pending_session.tab_id,
                    &pending_session.session,
                    false,
                )
            {
                self.pending_startup_auto_resume_sessions
                    .push(pending_session);
                continue;
            }
            if self
                .pm_restore_is_left_to_its_start(&pending_session.tab_id, &pending_session.session)
            {
                continue;
            }
            let session_id = pending_session.session.id.clone();
            let seat = self.refused_issue_seat(
                &pending_session.tab_id,
                &pending_session.session,
                RestoreRefusal::LaunchNotStarted,
            );
            let pending_before = self.pending_auto_resume_sources.len();
            let mut spawned = self.spawn_restored_agent_session(
                &pending_session.tab_id,
                pending_session.session,
                pending_session.workspace_resume_context,
                RestoreOrigin::Automatic,
            );
            if self.pending_auto_resume_sources.len() == pending_before {
                refused_seats
                    .extend(seat.filter(|seat| !self.restore_is_pending_or_live(&seat.session_id)));
                summary
                    .admission
                    .refuse(&session_id, RestoreRefusal::LaunchNotStarted);
            }
            events.append(&mut spawned);
        }
        self.report_refused_issue_seats(refused_seats);
        events.extend(self.tell_not_resumed(&mut summary.admission));
        if queued_sweep {
            summary.pending.extend(
                self.restore_launch_windows
                    .keys()
                    .filter(|id| !previous_windows.contains(*id))
                    .cloned(),
            );
            summary.waiting_for_policy = !self.pending_startup_auto_resume_sessions.is_empty();
            if summary.pending.is_empty() && !summary.waiting_for_policy {
                summary
                    .admission
                    .emit_summary(summary.scope, summary.restored);
            } else {
                self.pending_restore_summaries.push(summary);
            }
        }
        let resume_ms = resume_started.elapsed().as_millis() as u64;
        drop(resume_phase);

        let pm_ensure_started = Instant::now();
        let pm_ensure_phase = gwt::perf::startup::PhaseTimer::start(
            gwt::perf::startup::StartupPhase::RestoreDrainPmEnsure,
        );
        events.extend(self.startup_pm_ensure_ready_events());
        let pm_ensure_ms = pm_ensure_started.elapsed().as_millis() as u64;
        drop(pm_ensure_phase);

        // Issue #4375 AC-4: the drain's internals, not just its total.
        log_restore_drain_breakdown(total, resume_ms, pm_ensure_ms);
        events.extend(self.drain_startup_scheduler_launches());
        drop(self.startup_restore_drain_phase.take());
        events
    }

    /// SPEC-3431 FR-002: drain the bootstrap-queued PM ensure once the surfaces
    /// is ready. Runs after the auto-resume drain so a resumable PM session
    /// (which the resume queue may already have restarted) is seen as live by
    /// the singleton gate instead of being spawned twice.
    fn startup_pm_ensure_ready_events(&mut self) -> Vec<OutboundEvent> {
        let mut budget = super::GuiSliceBudget::production();
        self.startup_pm_ensure_slice(&mut budget)
    }

    /// Issue #7702: ensure one slice of queued PM tabs, then continue on the
    /// next event-loop turn so terminal input is not stuck behind the rest.
    pub(crate) fn startup_pm_ensure_slice(
        &mut self,
        budget: &mut super::GuiSliceBudget,
    ) -> Vec<OutboundEvent> {
        if self.pending_startup_pm_tabs.is_empty() {
            return Vec::new();
        }
        let tabs = std::mem::take(&mut self.pending_startup_pm_tabs);
        tracing::info!(
            tabs = tabs.len(),
            "PM ensure: surfaces ready, draining queue"
        );
        let mut events = Vec::new();
        let mut remainder = Vec::new();
        let mut processed = false;
        for tab_id in tabs {
            if !budget.allow_another() {
                remainder.push(tab_id);
                continue;
            }
            budget.record();
            if self.start_pm_after_seat_wait(&tab_id) || self.pm_start_waits_for_update(&tab_id) {
                continue;
            }
            processed = true;
            let trigger = self.queued_pm_ensure_trigger(&tab_id);
            events.extend(self.ensure_pm_agent_for_tab(&tab_id, trigger));
        }
        if processed {
            for state in self.project_states.values() {
                for window_id in state.pending_pm_launches.keys() {
                    gwt::perf::startup::track_new_terminal(window_id);
                }
            }
        }
        if !remainder.is_empty() {
            let mut pending = std::mem::take(&mut self.pending_startup_pm_tabs);
            remainder.append(&mut pending);
            self.pending_startup_pm_tabs = remainder;
            self.queue_gui_slice_continue();
        }
        events
    }

    /// Spawn a single restored agent window from a persisted session. Shared by
    /// startup auto-resume and the Open Project restore path so both honor the
    /// "restore everything the user did not explicitly close" rule. Records the
    /// source session in `pending_auto_resume_sources` so the lifecycle handler
    /// retires the old session once the resumed window reports its own id.
    pub(super) fn spawn_restored_agent_session(
        &mut self,
        tab_id: &str,
        session: gwt_agent::Session,
        workspace_resume_context: Option<WorkspaceResumeContext>,
        origin: RestoreOrigin,
    ) -> Vec<OutboundEvent> {
        // Preparation and surface readiness are asynchronous. Recheck the cwd
        // at the shared spawn boundary, including an explicit user restart.
        if !session.worktree_path.is_dir() {
            let mut admission = RestoreAdmissionLog::default();
            admission.refuse(&session.id, RestoreRefusal::WorktreeMissing);
            return self.tell_not_resumed(&mut admission);
        }
        // This is a new attempt, so the last answer no longer holds.
        self.not_resumed.remove(&session.id);
        self.spawn_prepared_restored_agent_session(
            tab_id,
            session,
            workspace_resume_context,
            origin,
        )
    }

    pub(super) fn spawn_prepared_restored_agent_session(
        &mut self,
        tab_id: &str,
        session: gwt_agent::Session,
        workspace_resume_context: Option<WorkspaceResumeContext>,
        origin: RestoreOrigin,
    ) -> Vec<OutboundEvent> {
        let source_reserved = self.restore_source_is_reserved(&session);
        if origin == RestoreOrigin::UserRequested {
            let active = self
                .active_agent_sessions
                .values()
                .find(|active| active.session_id == session.id);
            let runtime = active.and_then(|active| self.runtimes.get(&active.window_id));
            tracing::info!(target: "gwt.restart.diagnostic", stage = "restore_routing",
                tab_id, source_session_id = %session.id, source_reserved,
                active_window_id = ?active.map(|active| active.window_id.as_str()),
                runtime_present = runtime.is_some(), status = ?runtime.map(|runtime| runtime.status),
                exit_confirmed = ?runtime.map(|runtime| runtime.exit_confirmed),
                owner_pane_id = ?runtime.map(|runtime| runtime.owner_pane_id.as_str()),
                incarnation = ?runtime.map(|runtime| runtime.incarnation),
                owner_pid = ?runtime.map(|runtime| runtime.owner_identity.pid),
                owner_started_at = ?runtime.map(|runtime| runtime.owner_identity.host_started_at),
                active_matches = self.active_agent_sessions.values().filter(|active| active.session_id == session.id).count(),
                pending_startup_matches = self.pending_startup_auto_resume_sessions.iter().filter(|pending| pending.session.id == session.id).count(),
                pending_source_matches = self.pending_auto_resume_sources.iter().filter(|(window, source)| self.window_lookup.contains_key(*window) && *source == &session.id).count(),
                "saved Session restart routing");
        }
        // Keep the source reservation while an exact terminal restart is
        // routed to the physical owner, which alone may retire its predecessor.
        let retained_restart = origin == RestoreOrigin::UserRequested
            && !self
                .pending_startup_auto_resume_sessions
                .iter()
                .any(|p| p.session.id == session.id)
            && !self
                .pending_auto_resume_sources
                .iter()
                .any(|(id, source)| self.window_lookup.contains_key(id) && source == &session.id)
            && {
                let mut active = self
                    .active_agent_sessions
                    .values()
                    .filter(|active| active.session_id == session.id);
                active.next().is_some_and(|active| {
                    active.tab_id == tab_id
                        && self.runtimes.get(&active.window_id).is_some_and(|runtime| {
                            runtime.exit_confirmed
                                && matches!(
                                    runtime.status,
                                    WindowProcessStatus::Error
                                        | WindowProcessStatus::Stopped
                                        | WindowProcessStatus::Interrupted
                                )
                        })
                }) && active.next().is_none()
            };
        if source_reserved && !retained_restart {
            return Vec::new();
        }
        let Some(context) = self.project_context(tab_id) else {
            return Vec::new();
        };
        let Some(tab) = self.tab_mut(tab_id) else {
            return Vec::new();
        };
        // Reuse the saved layout alias. The owner alone decides source admission,
        // member/name migration, native conversation reuse, and retirement.
        let placeholder_existed = tab.workspace.persisted().windows.iter().any(|window| {
            crate::runtime_support::window_is_agent_pane(window)
                && window.session_id.as_deref() == Some(session.id.as_str())
        });
        let raw_id = tab
            .workspace
            .persisted()
            .windows
            .iter()
            .find(|window| {
                crate::runtime_support::window_is_agent_pane(window)
                    && window.session_id.as_deref() == Some(session.id.as_str())
            })
            .map(|window| window.id.clone())
            .unwrap_or_else(|| {
                tab.workspace
                    .add_window_with_title(WindowPreset::Agent, session.display_name.clone(), true)
                    .id
            });
        if !placeholder_existed {
            tab.workspace
                .set_session_id(&raw_id, Some(session.id.clone()));
            tab.workspace
                .set_agent_name(&raw_id, session.agent_name.clone());
            tab.workspace
                .set_agent_id(&raw_id, session.agent_id.command().to_string());
            if let Some(purpose) = workspace_resume_context
                .as_ref()
                .and_then(WorkspaceResumeContext::purpose_title)
            {
                let _ = tab.workspace.set_purpose_title(&raw_id, Some(purpose));
            }
        }
        self.register_window(tab_id, &raw_id);
        let window_id = combined_window_id(tab_id, &raw_id);
        let generation = self
            .window_lifecycle_generations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&window_id)
            .copied();
        if origin == RestoreOrigin::Automatic {
            gwt::perf::startup::track_terminal(&window_id);
            self.restore_launch_windows
                .insert(window_id.clone(), Some(session.id.clone()));
        }
        self.pending_auto_resume_sources
            .insert(window_id.clone(), session.id.clone());
        let queued = if origin == RestoreOrigin::Automatic {
            self.queue_project_owner_cold_restore(
                &context,
                window_id.clone(),
                generation,
                session.id.clone(),
                placeholder_existed,
            )
        } else {
            self.queue_project_owner_restore(
                &context,
                window_id.clone(),
                generation,
                Box::new(session.clone()),
                gwt_agent::SessionLaunchOrigin::UserRestart,
                placeholder_existed,
            )
        };
        match queued {
            Ok(events) => events,
            Err(error) => {
                self.pending_auto_resume_sources.remove(&window_id);
                self.record_restore_window_outcome(
                    &window_id,
                    Err(RestoreRefusal::LaunchNotStarted),
                );
                self.restore_launch_windows.remove(&window_id);
                self.restore_launch_error_events(tab_id, &session, origin, error)
            }
        }
    }

    fn restore_launch_error_events(
        &mut self,
        tab_id: &str,
        session: &gwt_agent::Session,
        origin: RestoreOrigin,
        error: String,
    ) -> Vec<OutboundEvent> {
        tracing::warn!(session_id = %session.id, %error, "failed to spawn restored agent window");
        let placeholder = self.tab(tab_id).and_then(|tab| {
            tab.workspace
                .persisted()
                .windows
                .iter()
                .find(|window| {
                    crate::runtime_support::window_is_agent_pane(window)
                        && window.session_id.as_deref() == Some(session.id.as_str())
                })
                .map(|window| window.id.clone())
        });
        let mut events = Vec::new();
        if let Some(raw_id) = &placeholder {
            let window_id = combined_window_id(tab_id, raw_id);
            self.set_window_status(tab_id, raw_id, WindowProcessStatus::Error);
            self.window_details.insert(window_id.clone(), error.clone());
            let _ = self.persist();
            events.extend(self.status_events(
                window_id,
                WindowProcessStatus::Error,
                Some(error.clone()),
            ));
        }
        events.extend(self.restore_launch_failure_notification_events(
            tab_id,
            session,
            origin,
            placeholder.is_some(),
            error,
        ));
        events
    }

    pub(super) fn restore_launch_failure_notification_events(
        &self,
        tab_id: &str,
        session: &gwt_agent::Session,
        origin: RestoreOrigin,
        placeholder_existed: bool,
        error: String,
    ) -> Vec<OutboundEvent> {
        let mut events = Vec::new();
        // The Project Manager starts again with a new conversation, and its
        // own notice says why.
        if origin == RestoreOrigin::Automatic
            && gwt::refuses_conversation_account(&error)
            && gwt::pm_registry::is_canonical_pm_worktree(&session.worktree_path)
        {
            return events;
        }
        if let Some(context) = self.project_context(tab_id) {
            let event = if origin == RestoreOrigin::Automatic {
                gwt::BackendEvent::SchedulerToast {
                    host_notice: false,
                    notification_transition: None,
                    notification_transition_id: None,
                    level: "error".into(),
                    message: format!("Agent restore failed: {error}"),
                    issue_number: session.linked_issue_number,
                }
            } else if !placeholder_existed {
                gwt::BackendEvent::LaunchWizardOpenError {
                    title: "Agent restore".into(),
                    message: error,
                }
            } else {
                return events;
            };
            events.push(
                OutboundEvent::project(context.project_key, event)
                    .with_error_project_root(&context.project_root),
            );
        }
        events
    }

    /// SPEC-2356 安心 Addendum (FR-044): relaunch a stopped/errored `Agent`
    /// window in place. Reuses the same persisted-Session resume primitive the
    /// startup window restore uses ([`Self::spawn_restored_agent_session`]),
    /// which removes the paused placeholder and re-spawns the agent into the
    /// reused window id, preserving the window and appending to its prior
    /// output. A window that cannot be restarted returns the reason instead
    /// of spawning a blank agent (SPEC #3340 FR-012).
    pub(crate) fn restart_agent_window_in_place(
        &mut self,
        tab_id: &str,
        raw_id: &str,
    ) -> Result<Vec<OutboundEvent>, &'static str> {
        let Some(session_id) = self
            .tab(tab_id)
            .and_then(|tab| tab.workspace.window(raw_id))
            .and_then(|window| window.session_id.clone())
        else {
            return Err("This window has no saved agent session to restart.");
        };
        let Some(session) =
            gwt_agent::session_ledger::load_session_candidate(&self.sessions_dir, &session_id)
        else {
            return Err("The saved agent session could not be read.");
        };
        if !session.worktree_path.is_dir() {
            return Err("The agent worktree no longer exists.");
        }
        let project_state_root = session
            .project_state_root
            .as_deref()
            .unwrap_or(&session.worktree_path);
        let workspace_resume_context = Some(workspace_resume_context_for_work_item(
            project_state_root,
            Some(session.branch.as_str()),
            &session.worktree_path,
        ));
        let mut events = self
            .project_context(tab_id)
            .map(|context| self.workspace_state_broadcast(&context))
            .into_iter()
            .collect::<Vec<_>>();
        let spawned = self.spawn_restored_agent_session(
            tab_id,
            session,
            workspace_resume_context,
            RestoreOrigin::UserRequested,
        );
        // An admitted restart reserves this window for the Session, and a
        // failed launch reports its own Error status. Neither means the
        // Session is being restored somewhere else.
        let window_id = combined_window_id(tab_id, raw_id);
        if spawned.is_empty()
            && self.pending_auto_resume_sources.get(&window_id) != Some(&session_id)
        {
            return Err("The agent session is already being restored.");
        }
        events.extend(spawned);
        Ok(events)
    }

    /// Restore every process window the user did not explicitly close in a
    /// freshly opened/restored project tab in focused tests (Issue #2942). Closing a window
    /// removes it from the persisted workspace, so the persisted process
    /// windows are exactly the set to restart: agents resume via their native
    /// session id (or launch fresh when none exists), and non-agent process
    /// windows (e.g. Shell) launch fresh. Runs synchronously because each
    /// placeholder already carries its Session identity, so no frontend layout
    /// round-trip is required. The startup `bootstrap` queue only covers tabs
    /// open at launch, so projects opened via Open Project / Reopen Recent were
    /// never restored before this path existed.
    #[cfg(test)]
    pub(super) fn restore_open_project_windows(&mut self, tab_id: &str) -> Vec<OutboundEvent> {
        let restores = match self.tab(tab_id) {
            Some(tab) => prepare_open_project_window_restores(
                tab.workspace.persisted(),
                &self.sessions_dir,
                tab.kind,
                tab.migration_pending,
            ),
            _ => return Vec::new(),
        };

        self.restore_prepared_open_project_windows(tab_id, restores)
    }

    pub(super) fn restore_prepared_open_project_windows(
        &mut self,
        tab_id: &str,
        restores: Vec<PreparedProjectWindowRestore>,
    ) -> Vec<OutboundEvent> {
        let context = self.project_context(tab_id);
        let seat_wait = context
            .as_ref()
            .is_some_and(|context| self.waits_for_running_seats(context));
        let all_wait = self.every_start_waits_for_agent_updates() || seat_wait;
        let (held, restores): (Vec<_>, Vec<_>) = restores
            .into_iter()
            .partition(|restore| all_wait || self.restore_waits_for_agent_update(tab_id, restore));
        if !held.is_empty() {
            if let Some(state) = context.and_then(|context| self.project_state_mut(&context)) {
                state.project_views.deferred_restores.extend(held);
            }
        }
        if all_wait {
            return Vec::new();
        }
        let mut events = Vec::new();
        let mut admission = RestoreAdmissionLog::default();
        let mut restored = 0usize;
        let mut refused_seats = Vec::new();
        let previous_windows = self.restore_launch_windows.keys().cloned().collect();
        for restore in restores {
            let window_id = match &restore {
                PreparedProjectWindowRestore::Agent { window_id, .. }
                | PreparedProjectWindowRestore::Process { window_id, .. } => window_id,
            };
            let combined = combined_window_id(tab_id, window_id);
            // A window with a live PTY/runtime is already running (e.g. when an
            // already-open project tab is re-selected); only paused placeholders
            // should be restarted. `window_lookup` is the registry of known
            // windows, not the set of running ones, so it must not gate here.
            if !self.tracked_window_exists(&combined) || self.runtimes.contains_key(&combined) {
                continue;
            }
            match restore {
                PreparedProjectWindowRestore::Agent {
                    session,
                    workspace_resume_context,
                    ..
                } => {
                    if !session.worktree_path.is_dir() {
                        refused_seats.extend(self.refused_issue_seat(
                            tab_id,
                            &session,
                            RestoreRefusal::WorktreeMissing,
                        ));
                        admission.refuse(&session.id, RestoreRefusal::WorktreeMissing);
                        continue;
                    }
                    if self
                        .active_agent_sessions
                        .values()
                        .any(|active| active.session_id == session.id)
                    {
                        continue;
                    }
                    if self.restore_source_is_reserved(&session) {
                        admission.refuse(&session.id, RestoreRefusal::WorktreeAlreadyRestoring);
                        continue;
                    }
                    if self.defer_issue_restore_for_pm(tab_id, &session, true) {
                        self.pending_startup_auto_resume_sessions.push(
                            PendingStartupAutoResumeSession {
                                tab_id: tab_id.to_string(),
                                session: *session,
                                workspace_resume_context,
                            },
                        );
                        continue;
                    }
                    if self.pm_restore_is_left_to_its_start(tab_id, &session) {
                        continue;
                    }
                    let session_id = session.id.clone();
                    let seat =
                        self.refused_issue_seat(tab_id, &session, RestoreRefusal::LaunchNotStarted);
                    let pending_before = self.pending_auto_resume_sources.len();
                    let mut spawned = self.spawn_restored_agent_session(
                        tab_id,
                        *session,
                        workspace_resume_context,
                        RestoreOrigin::Automatic,
                    );
                    if self.pending_auto_resume_sources.len() == pending_before {
                        refused_seats.extend(
                            seat.filter(|seat| !self.restore_is_pending_or_live(&seat.session_id)),
                        );
                        admission.refuse(&session_id, RestoreRefusal::LaunchNotStarted);
                    }
                    events.append(&mut spawned);
                }
                PreparedProjectWindowRestore::Process { window_id, preset } => {
                    // Issue #4143 (AC-3): a restored process window spends a PTY
                    // too, so its pre-PTY failure must not persist either.
                    self.restore_launch_windows.insert(combined.clone(), None);
                    events.extend(self.start_window(tab_id, &window_id, preset));
                    if self.runtimes.contains_key(&combined) {
                        restored += 1;
                    } else {
                        self.restore_launch_windows.remove(&combined);
                        admission.refuse(&window_id, RestoreRefusal::LaunchNotStarted);
                    }
                }
            }
        }
        self.report_refused_issue_seats(refused_seats);
        events.extend(self.defer_restore_summary(
            "open project restore",
            &previous_windows,
            restored,
            admission,
        ));
        events
    }

    fn restore_waits_for_agent_update(
        &mut self,
        tab_id: &str,
        restore: &PreparedProjectWindowRestore,
    ) -> bool {
        let agent = match restore {
            PreparedProjectWindowRestore::Agent { session, .. } => {
                Some(session.agent_id.command().to_string())
            }
            PreparedProjectWindowRestore::Process { preset, .. } if !preset.is_agent_terminal() => {
                return false;
            }
            PreparedProjectWindowRestore::Process { window_id, preset } => self
                .tab(tab_id)
                .and_then(|tab| tab.workspace.window(window_id))
                .and_then(|window| window.agent_id.clone())
                .or_else(|| preset.command_name().map(str::to_string)),
        };
        self.start_waits_for_agent_update(agent.as_deref())
    }

    /// Find the tab holding a persisted, paused (`Stopped`) agent placeholder
    /// window backed by `session_id`. Its presence proves the user did not
    /// explicitly close that window (Issue #2942), so the session must restore
    /// regardless of status drift or age.
    fn paused_placeholder_tab_for_session(&self, session_id: &str) -> Option<String> {
        self.tabs
            .iter()
            .filter(|tab| tab.kind == gwt::ProjectKind::Git && !tab.migration_pending)
            .find(|tab| {
                tab.workspace.persisted().windows.iter().any(|window| {
                    matches!(
                        window.status,
                        WindowProcessStatus::Stopped | WindowProcessStatus::Error
                    ) && crate::runtime_support::window_is_agent_pane(window)
                        && window.session_id.as_deref() == Some(session_id)
                })
            })
            .map(|tab| tab.id.clone())
    }

    fn auto_resume_tab_id_for_session(&self, session: &gwt_agent::Session) -> Option<String> {
        if let Some(tab) = self.tabs.iter().find(|tab| {
            tab.kind == gwt::ProjectKind::Git
                && !tab.migration_pending
                && same_worktree_path(&tab.project_root, &session.worktree_path)
        }) {
            return Some(tab.id.clone());
        }

        // Issue #2942: a session's worktree belongs to the tab whose project
        // shares the same main worktree root (the gwt workspace home / bare
        // layout root). `repo_hash` / `project_scope_hash` differ between a
        // workspace-home project_root and its linked worktrees, so scope-hash
        // equality alone fails to associate worktree-backed agent sessions with
        // the parent tab and they never auto-resume on startup.
        // Git cannot be asked from a worktree that is gone.
        let session_root = session
            .worktree_path
            .is_dir()
            .then(|| gwt_git::worktree::main_worktree_root(&session.worktree_path).ok())
            .flatten();
        if let Some(session_root) = session_root {
            if let Some(tab) = self.tabs.iter().find(|tab| {
                tab.kind == gwt::ProjectKind::Git
                    && !tab.migration_pending
                    && same_worktree_path(&tab.main_worktree_root(), &session_root)
            }) {
                return Some(tab.id.clone());
            }
        }

        let session_scope = session_project_scope_hash(session)?;
        self.tabs
            .iter()
            .find(|tab| {
                tab.kind == gwt::ProjectKind::Git
                    && !tab.migration_pending
                    && gwt_core::paths::project_scope_hash(&tab.project_root).to_string()
                        == session_scope
            })
            .map(|tab| tab.id.clone())
    }

    /// Issue #4038 (AC-3): the projects to record in the resume marker when an
    /// update apply begins. `update_drain` reports whether Issues
    /// of that project holds new launches (#4037), read from the disk-owned
    /// prefs so the settling bootstrap releases exactly the holds that were
    /// raised.
    pub(crate) fn update_resume_projects(&self) -> Vec<gwt_core::update::UpdateResumeProject> {
        let mut seen = HashSet::new();
        self.tabs
            .iter()
            .filter(|tab| tab.kind == gwt::ProjectKind::Git)
            .filter_map(|tab| {
                let hash = gwt_core::paths::project_scope_hash(&tab.project_root).to_string();
                let update_drain = gwt::load_scheduler_prefs(
                    &gwt::scheduler_prefs_path_for_repo_path(&tab.project_root),
                )
                .map(|prefs| prefs.update_drain.is_some())
                .unwrap_or(false);
                seen.insert(hash.clone())
                    .then_some(gwt_core::update::UpdateResumeProject { hash, update_drain })
            })
            .collect()
    }

    /// Issue #4038 (AC-4 / AC-5): clear the `update_drain` hold (#4037) of
    /// every marker project that raised one, through the same disk-owned
    /// prefs transaction the monitor controls use, so Issues
    /// admits launches again whether or not the update actually applied.
    /// Returns the hashes whose hold was released.
    fn release_update_drain_holds(
        &self,
        projects: &[gwt_core::update::UpdateResumeProject],
    ) -> Vec<String> {
        let recovery_baseline = gwt::SchedulerPrefs::recovery_default();
        let mut released = Vec::new();
        for project in projects.iter().filter(|project| project.update_drain) {
            let Some(tab) = self.tabs.iter().find(|tab| {
                tab.kind == gwt::ProjectKind::Git
                    && gwt_core::paths::project_scope_hash(&tab.project_root).as_str()
                        == project.hash
            }) else {
                tracing::warn!(
                    target: "gwt::startup",
                    project_hash = %project.hash,
                    "update resume marker names a drained project that is no longer open; \
                     its update_drain hold is left for issue.monitor.config.set"
                );
                continue;
            };
            let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&tab.project_root);
            match gwt::mutate_scheduler_prefs_recovering(&prefs_path, &recovery_baseline, |prefs| {
                prefs.update_drain = None
            }) {
                Ok(_) => released.push(project.hash.clone()),
                Err(error) => tracing::warn!(
                    target: "gwt::startup",
                    project_hash = %project.hash,
                    %error,
                    "failed to release the update_drain hold after the update restart"
                ),
            }
        }
        released
    }

    /// Issue #4038 (AC-4 / AC-5): consume `~/.gwt/update-resume/marker.json`.
    /// Success (running `to_version`) and version mismatch (#3807) both
    /// release the projects' `update_drain` holds and queue a notice; only
    /// success bypasses the auto-resume freshness gate. Idempotent: a settled
    /// marker is gone; a failed attempt stays only in the apply result.
    fn settle_update_resume_marker_at_bootstrap(&mut self, now: gwt_core::timestamp::UtcTimestamp) {
        let Some(settlement) =
            gwt_core::update::settle_update_resume_marker(env!("CARGO_PKG_VERSION"), now)
        else {
            if let Some(marker) = gwt_core::update::update_awaiting_os_restart() {
                // The apply is over for gwt, so its projects go on meanwhile.
                self.update_drain_released_projects =
                    self.release_update_drain_holds(&marker.projects);
                self.pending_update_resume_notice = Some((
                    "warn".to_string(),
                    gwt_core::update::os_restart_notice(&marker.to_version),
                ));
                return;
            }
            if let Some(result) = gwt_core::update::take_cli_update_resume_notice() {
                let level = match result.outcome {
                    gwt_core::update::UpdateApplyOutcome::Success => "info",
                    gwt_core::update::UpdateApplyOutcome::Failure => "error",
                };
                self.pending_update_resume_notice = Some((level.to_string(), result.notice()));
            }
            return;
        };
        let marker_projects = settlement
            .marker
            .projects
            .iter()
            .map(|project| project.hash.clone())
            .collect::<HashSet<_>>();
        self.update_drain_released_projects =
            self.release_update_drain_holds(&settlement.marker.projects);
        let applied = matches!(
            settlement.outcome,
            gwt_core::update::UpdateResumeOutcome::Applied
        );
        self.update_resume_tab_ids = if applied {
            self.tabs
                .iter()
                .filter(|tab| {
                    marker_projects
                        .contains(gwt_core::paths::project_scope_hash(&tab.project_root).as_str())
                })
                .map(|tab| tab.id.clone())
                .collect()
        } else {
            HashSet::new()
        };
        let level = match settlement.outcome {
            gwt_core::update::UpdateResumeOutcome::VersionMismatch { .. } => "error",
            _ => "info",
        };
        tracing::info!(
            target: "gwt::startup",
            outcome = ?settlement.outcome,
            to_version = %settlement.marker.to_version,
            attempt = settlement.marker.attempt,
            released_projects = self.update_drain_released_projects.len(),
            resumed_tabs = self.update_resume_tab_ids.len(),
            "settled update resume marker"
        );
        self.pending_update_resume_notice = Some((level.to_string(), settlement.notice()));
    }

    fn update_resume_notice_events(&mut self) -> Vec<OutboundEvent> {
        self.pending_update_resume_notice
            .take()
            .map(|(level, message)| vec![OutboundEvent::global_update_notice(level, message)])
            .unwrap_or_default()
    }

    /// Issue #4377: read on the startup thread only the Sessions startup may
    /// restore — one a paused placeholder still references, or one whose file
    /// changed inside the freshness window (a file is never older than the
    /// `last_activity_at` it records, and an older orphan is refused as
    /// `Stale` anyway). Update-resumed projects bypass freshness, so they read
    /// every Session. The owner of each project judges the rest at its own
    /// start, keeping this one independent of the stopped-Session count.
    pub(super) fn load_recovery_sessions(&self) -> Vec<gwt_agent::Session> {
        let started = std::time::Instant::now();
        let Ok(entries) = std::fs::read_dir(&self.sessions_dir) else {
            return Vec::new();
        };
        let fresh_after = std::time::SystemTime::now().checked_sub(std::time::Duration::from_secs(
            STARTUP_AUTO_RESUME_STALE_AFTER_SECS.unsigned_abs(),
        ));
        let read_all = !self.update_resume_tab_ids.is_empty();
        let mut candidates = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("toml") {
                continue;
            }
            let Some(session_id) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            let fresh = entry
                .metadata()
                .and_then(|metadata| metadata.modified())
                .map_or(true, |modified| {
                    fresh_after.is_none_or(|after| modified >= after)
                });
            if read_all
                || fresh
                || self
                    .paused_placeholder_tab_for_session(session_id)
                    .is_some()
            {
                candidates.push(session_id.to_string());
            }
        }

        // Update restart may read the entire ledger. Files have independent
        // locks, so bound parallel parsing while retaining the recovery barrier
        // before restore selection and the generation reaper.
        let workers = std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(4)
            .min(candidates.len().div_ceil(64).max(1));
        let sessions_dir = &self.sessions_dir;
        let load = |ids: &[String]| {
            ids.iter()
                .filter_map(|id| Self::load_recovery_session(sessions_dir, id))
                .collect::<Vec<_>>()
        };
        let sessions = if workers == 1 {
            load(&candidates)
        } else {
            std::thread::scope(|scope| {
                let handles = candidates
                    .chunks(candidates.len().div_ceil(workers))
                    .map(|ids| scope.spawn(move || load(ids)))
                    .collect::<Vec<_>>();
                handles
                    .into_iter()
                    .flat_map(|handle| handle.join().expect("Session recovery worker panicked"))
                    .collect()
            })
        };
        gwt::perf::startup::session_load(started, candidates.len());
        sessions
    }

    fn load_recovery_session(sessions_dir: &Path, session_id: &str) -> Option<gwt_agent::Session> {
        if gwt::session_launch::durable_launch_recovery_exists(sessions_dir, session_id)
            .unwrap_or_else(|error| {
                tracing::warn!(%session_id, error_kind = ?error.kind(), %error,
                "excluding restored Session with unreadable launch recovery receipt");
                true
            })
        {
            return None;
        }
        gwt_agent::session_ledger::load_session_candidate(sessions_dir, session_id)
    }

    pub(crate) fn set_agent_capability_issuer(&mut self, issuer: AgentCapabilityIssuer) {
        self.agent_capability_issuer = Some(issuer);
    }

    /// SPEC-2785 FR-E: capture the embedded server URL after the axum bind
    /// completes so `open_server_url_events` can reject mismatched origin
    /// requests before invoking the OS opener.
    pub(crate) fn set_server_url(&mut self, url: String) {
        self.server_url = Some(url);
    }

    /// SPEC-2970: wire the usage poller's refresh handle so frontend toggles
    /// can request an immediate re-poll.
    pub(crate) fn set_usage_refresh(
        &mut self,
        refresh: std::sync::Arc<crate::usage_poller::UsageRefresh>,
    ) {
        self.usage_refresh = Some(refresh);
    }
}
