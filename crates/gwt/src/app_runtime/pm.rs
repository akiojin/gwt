//! Resident PM pane lifecycle (SPEC-3431): the GUI-side singleton gate.
//!
//! The project owner commits physical PM delivery and completed-lifecycle
//! registration changes through `gwt::pm_registry`. This coordinator consumes
//! its fenced pane projection and drives the existing ensure flow:
//! live PM → focus, stale registration → resume the same conversation,
//! nothing registered → fresh silent spawn (branchless, explicit PM
//! worktree, `$gwt-pm` bootstrap prompt).
//!
//! The gwt-pm guidance skill that prompt resolves against is written by
//! `managed_assets::materialize_managed_gwt_assets_for_targets` — the single
//! writer, keyed on the canonical PM worktree path. Fresh spawn, resume,
//! crash respawn, and every later refresh funnel through it, so this module
//! never materializes the skill itself.
//!
//! Fresh spawns read the project's own `PmSettings::launch_profile` and fall
//! back to a fixed default. They deliberately avoid the Launch Wizard profile
//! machinery: those profiles are derived from unrelated launches and do not
//! exist at all on a fresh project (Issues bootstrap trap), and the
//! PM must come up regardless.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use gwt::conversation_move::{conversation_move, ConversationMove};
use gwt::persistence::WindowProcessStatus;
// Issue #3632: every prompt this module injects closes with the one canonical
// reporting clause the Stop-gate continuation also uses; see
// `pm_registry::PM_CYCLE_REPORTING_CLAUSE` for why it is shared.
use gwt::pm_registry::{
    self, PmLaunchProfile, PmRegistration, PM_CYCLE_REPORTING_CLAUSE,
    PM_GWTD_EXECUTION_WAKE_CLAUSE, PM_REQUEST_TASK_WAKE_CLAUSE, PM_STEERING_WAKE_CLAUSE,
};
use gwt::project_runtime::pm_delivery::{
    pm_status_from_launch_prefs, pm_wake_runtime_is_busy, PmPeriodicWakeInput, PmWakeInput,
    PmWakeWrite,
};

use crate::UserEvent;

use super::startup::RestoreOrigin;
use super::{
    AppRuntime, BackendEvent, FrontendEvent, OutboundEvent, WindowPreset, WorkspaceResumeContext,
};

/// Why a PM begins a new conversation, as its chat says it.
const STARTED_OVER: &str = "You asked for a new conversation.";
const CONVERSATION_GONE: &str = "The earlier conversation is no longer on this computer.";

/// SPEC-3431 T-093 (FR-012): a wake the monitor-event path decided on — which
/// pane receives the prompt and what it says. The window id is only ever the
/// registered PM session's live pane, resolved inside the decision; no caller
/// can point the wake anywhere else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PmWakeDecision {
    project_root: PathBuf,
    wake_id: Option<String>,
    pub(crate) window_id: String,
    pub(crate) prompt: String,
    idle_notifications: std::collections::BTreeMap<String, IdleNotice>,
    // Display-only owner outcome. The owner rechecks its exact retained writer.
    unconfirmed: bool,
    periodic_input: Option<PmPeriodicWakeInput>,
}

/// The name of a task as the PM hears it, with why its turn was cut off.
fn idle_label(
    window: &gwt::PersistedWindowState,
    early_stop: Option<&str>,
    reminder: Option<&gwt::idle_watch::Reminder>,
) -> String {
    let title = window.purpose_title.as_deref().unwrap_or(&window.title);
    let title: String = title
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|ch| !ch.is_control())
        .take(96)
        .collect();
    let mut label = match window.linked_issue_number {
        Some(number) => format!("{title} (#{number})"),
        None => title,
    };
    if let Some(reminder) = reminder {
        label.push_str(&reminder.words());
    }
    if let Some(reason) = early_stop {
        label.push_str(": ");
        label.push_str(reason);
    }
    label
}

/// What the PM hears of one agent that rests.
#[derive(Debug, Clone, PartialEq, Eq)]
struct IdleNotice {
    label: String,
    /// It heard of this stop before (FR-224).
    again: bool,
}

/// Issue #3932: retain pane-scoped edges independently of the single composer
/// slot used by other wakes. At most one retry and delivery are outstanding.
#[derive(Default)]
pub(crate) struct AgentIdleWakes {
    running: HashSet<String>,
    pending: std::collections::BTreeMap<String, IdleNotice>,
    /// The agents at rest, also after the PM was told of them (FR-224).
    watch: gwt::idle_watch::IdleWatch,
    retry_scheduled: bool,
    delivery_in_flight: Option<PmIdleWakeInFlight>,
    failed_delivery: Option<(PmWakeDelivery, u8)>,
    periodic_stall: Option<PmPeriodicWakeStall>,
    /// The first of the ticks in a row that found an earlier wake in their way.
    held_since: Option<String>,
    retry_backoff_steps: u8,
}

impl AgentIdleWakes {
    /// The wait before the next retry of a notification the PM could not
    /// take: 1, 2, 4, then 8 seconds. A busy PM stays busy for minutes, and
    /// every retry re-reads the PM and Issues state on the UI thread (#8121).
    fn next_retry_delay(&mut self) -> Duration {
        let delay = Duration::from_secs(1 << self.retry_backoff_steps);
        self.retry_backoff_steps = (self.retry_backoff_steps + 1).min(3);
        delay
    }

    /// A new idle edge or a delivered notification starts over at one second.
    fn reset_retry_delay(&mut self) {
        self.retry_backoff_steps = 0;
    }
}

/// A PM whose agent exits before it records a conversation cannot be resumed,
/// so every exit starts a new Session under a new registration, which begins
/// its crash count at zero. Count those restarts here and make them wait like
/// repeated crashes, or a broken agent is started again every few seconds.
#[derive(Default)]
pub(crate) struct PmFallbackRestarts {
    count: usize,
    last: Option<Instant>,
    not_before: Option<Instant>,
    /// The refused Session of a restart that waits. Its registration is already
    /// released, so only this still leads back to a conversation that the agent
    /// can resume. Dropped as soon as any PM start goes ahead.
    deferred_source: Option<String>,
    /// The Session whose place the next Project Manager takes. Its registration
    /// is released before the start, which can fail, so it is kept until one is
    /// registered: that one reads the handover, whichever start it was.
    left_behind: Option<LeftBehind>,
    /// The start on its way was asked for. Any other ends with the setting.
    asked_for: bool,
    /// The next start is one that waited for the person's answer to a notice.
    after_an_answer: bool,
}

struct LeftBehind {
    session: String,
    /// Nothing has spoken against its conversation yet, so the next start goes
    /// on with it, and does not only read the handover.
    goes_on: bool,
}

/// The PMs that wait for the person's answer to Claude Code's notice
/// (agent-management FR-261).
#[derive(Default)]
pub(crate) struct PmsWithoutAnAnswer {
    pub(super) tabs: std::collections::BTreeSet<String>,
    /// What the open screens ask.
    pub(super) asked: Option<gwt::bypass_notice::BypassQuestion>,
}

impl PmFallbackRestarts {
    /// Record one restart. `false` means it has to wait.
    fn admit(&mut self, now: Instant) -> bool {
        let healthy = Duration::from_secs(pm_registry::PM_HEALTHY_UPTIME_SECS.unsigned_abs());
        if self
            .last
            .is_none_or(|last| now.saturating_duration_since(last) >= healthy)
        {
            self.count = 0;
        }
        self.count += 1;
        self.last = Some(now);
        let ladder = pm_registry::PM_CRASH_BACKOFF_SECS;
        let wait = Duration::from_secs(ladder[self.count.min(ladder.len()) - 1].unsigned_abs());
        self.not_before = (!wait.is_zero()).then(|| now + wait);
        self.not_before.is_none()
    }

    #[cfg(test)]
    pub(super) fn end_wait(&mut self) {
        self.not_before = None;
    }

    /// As if `by` had gone by.
    #[cfg(test)]
    pub(super) fn let_time_pass(&mut self, by: Duration) {
        // A clock that began later than `by` ago keeps the start it counts.
        self.last = self.last.map(|at| at.checked_sub(by).unwrap_or(at));
        self.not_before = self.not_before.and_then(|at| at.checked_sub(by));
    }

    pub(super) fn left_behind(&self) -> Option<&str> {
        Some(&self.left_behind.as_ref()?.session)
    }

    /// The left conversation, where the next start goes on with it.
    fn goes_on(&self) -> Option<&str> {
        let left = self.left_behind.as_ref().filter(|left| left.goes_on)?;
        Some(&left.session)
    }

    pub(super) fn is_waiting(&self, now: Instant) -> bool {
        self.not_before.is_some_and(|at| now < at)
    }
}

#[cfg(test)]
mod fallback_restart_tests {
    use super::*;

    #[test]
    fn repeated_restarts_wait_longer_until_the_pm_stays_up() {
        let start = Instant::now();
        let at = |secs| start + Duration::from_secs(secs);
        let mut restarts = PmFallbackRestarts::default();
        assert!(restarts.admit(at(0)));
        assert!(!restarts.admit(at(4)));
        assert!(restarts.is_waiting(at(33)) && !restarts.is_waiting(at(34)));
        assert!(!restarts.admit(at(40)));
        assert!(restarts.is_waiting(at(159)) && !restarts.is_waiting(at(160)));
        for _ in 0..3 {
            assert!(!restarts.admit(at(200)));
        }
        assert!(restarts.is_waiting(at(499)) && !restarts.is_waiting(at(500)));
        // Ten minutes without another failed restart starts a new series.
        assert!(restarts.admit(at(800)));
        assert!(!restarts.is_waiting(at(800)));
    }
}

/// Issue #7694: the current run of periodic ticks that did not reach the PM.
struct PmPeriodicWakeStall {
    since: String,
    reason: &'static str,
    detail: Option<String>,
    reported: bool,
}

/// Issue #7694 AC-3: why one periodic tick produced no wake. Every variant
/// used to be an indistinguishable silent `None`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PmPeriodicWakeSkip {
    /// The project is closed or its PM settings cannot be read.
    Unavailable,
    /// Paused, unregistered, or working: no wake is owed.
    NotOwed,
    /// The previous wake's own stamp still covers this tick.
    WithinInterval,
    DeliveryInFlight,
    HeldWake,
    NoLivePane,
    /// Words of a person wait there, not sent.
    InputNotQuiet,
    /// A person wrote there a moment ago, and sent or cleared it.
    TypedLately,
    PaneBusy,
    LoopStateUnwritable,
}

impl PmPeriodicWakeSkip {
    /// The recorded reason, or `None` when the tick says nothing about a stall.
    fn stall_reason(self) -> Option<&'static str> {
        match self {
            Self::Unavailable | Self::NotOwed | Self::WithinInterval => None,
            Self::DeliveryInFlight => Some("delivery_in_flight"),
            Self::HeldWake => Some("held_wake"),
            Self::NoLivePane => Some("no_live_pane"),
            Self::InputNotQuiet => Some(pm_registry::PM_WAKE_STALL_INPUT),
            Self::TypedLately => Some("typed_lately"),
            Self::PaneBusy => Some("pane_busy"),
            Self::LoopStateUnwritable => Some("loop_state_unwritable"),
        }
    }
}

impl PmWakeDecision {
    /// A wake that was held is thrown away, so the PM never saw what it was
    /// for and still has to look.
    fn was_dropped(&self) {
        if self.periodic_input.is_some() {
            gwt::pm_quiet::missed(&self.project_root);
        }
    }

    fn periodic_input_matches(
        &self,
        runtime: Option<&super::WindowRuntime>,
        session: Option<&str>,
        interval_secs: u64,
    ) -> bool {
        self.periodic_input.as_ref().is_none_or(|input| {
            runtime.is_some_and(|runtime| {
                session == Some(input.session_id.as_str())
                    && input.incarnation == Some(runtime.incarnation)
                    && input.revision.is_some()
                    && runtime.quiet_input_revision(Duration::from_secs(interval_secs))
                        == input.revision
            })
        })
    }
    #[cfg(test)]
    pub(crate) fn delivery_prompt(&self) -> String {
        gwt::project_runtime::pm_delivery::pm_wake_delivery_prompt(
            &self.project_root,
            &self.prompt,
            !self.idle_notifications.is_empty(),
        )
    }
}

#[derive(Clone)]
struct PmWakeCancellation {
    client: gwt::project_runtime::client::ProjectRuntimeClient,
    owner_pane_id: String,
    incarnation: u64,
    host_instance_id: String,
    operation_id: String,
}

struct PmIdleWakeInFlight {
    window_id: String,
    permit: Arc<AtomicBool>,
    dispatched: Arc<AtomicBool>,
    cancellation: Option<PmWakeCancellation>,
}

impl PmIdleWakeInFlight {
    fn cancel(&self, tasks: &super::BlockingTaskSpawner) {
        self.permit.store(false, Ordering::Release);
        if !self.dispatched.load(Ordering::Acquire) {
            return;
        }
        let Some(captured) = self.cancellation.clone() else {
            return;
        };
        if let Err(error) = tasks.try_spawn(move || {
            let result = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|error| error.to_string())
                .and_then(|runtime| {
                    runtime.block_on(captured.client.command(
                        gwt::project_runtime::events::OwnerCommand::CancelPmWake {
                            id: captured.owner_pane_id,
                            incarnation: captured.incarnation,
                            host_instance_id: captured.host_instance_id,
                            operation_id: captured.operation_id,
                        },
                    ))
                });
            if let Err(error) = result {
                tracing::warn!(%error, "PM idle wake cancellation could not reach its exact owner");
            }
        }) {
            tracing::warn!(%error, "PM idle wake cancellation could not be queued");
        }
    }
}

#[derive(Clone)]
pub(crate) struct PmWakeDelivery {
    pub(super) context: super::ProjectContext,
    pub(super) decision: PmWakeDecision,
    pub(super) owner_pane_id: String,
    pub(super) incarnation: u64,
    pub(super) owner_identity: gwt::daemon_subscriber::ProjectOwnerIdentity,
    pub(super) result: Result<PmWakeWrite, String>,
    /// Issue #7694: what the owner observed when it did not commit the wake.
    pub(super) detail: Option<String>,
}

impl std::fmt::Debug for PmWakeDelivery {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PmWakeDelivery")
            .field("window_id", &self.decision.window_id)
            .field("result", &self.result)
            .finish_non_exhaustive()
    }
}

/// The Session `agents.json` names as the project's PM.
pub(super) fn registered_session(project_root: &Path) -> Option<String> {
    pm_registry::load_pm_prefs(&pm_registry::pm_prefs_path_for_repo_path(project_root))
        .ok()?
        .registration
        .map(|registration| registration.session_id)
}

/// Issue #8526: a row that waits for a decision to start is the PM's own. When
/// the work fails, the row leaves this state while it runs and returns to it,
/// so each new wait is a new signal.
fn waits_for_assignment(item: &gwt::SchedulerInboxItem) -> bool {
    item.exclusion_reason
        .as_deref()
        .is_some_and(|reason| reason.starts_with(gwt::scheduler::ASSIGNMENT_REQUIRED))
}

/// What one monitor inbox snapshot contributes to the wake decision: every
/// issue the monitor is holding, plus an extra marker for the rows a human
/// must look at. A signal string appearing for the first time is "new
/// activity"; the sets are compared, never interpreted.
fn pm_wake_signals(inbox: &[gwt::SchedulerInboxItem]) -> std::collections::BTreeSet<String> {
    let mut signals = std::collections::BTreeSet::new();
    for item in inbox {
        signals.insert(format!("issue:{}", item.issue.number));
        if item.state == gwt::MonitorInboxState::NeedsHuman {
            signals.insert(format!("needs_human:{}", item.issue.number));
        }
        if matches!(
            item.state,
            gwt::MonitorInboxState::LaunchFailed | gwt::MonitorInboxState::AgentFailed
        ) {
            signals.insert(format!("failed:{}", item.issue.number));
        }
        if item
            .exclusion_reason
            .as_deref()
            .is_some_and(|reason| reason.starts_with(gwt::scheduler::ISSUE_ABSENT))
        {
            signals.insert(format!("issue_gone:{}", item.issue.number));
        }
        // One signal for the tool, however many Issues wait for it.
        if let Some(tool) = matches!(
            item.state,
            gwt::MonitorInboxState::Queued | gwt::MonitorInboxState::Launched
        )
        .then_some(item.error_message.as_deref())
        .flatten()
        .and_then(|message| message.split_once(gwt::scheduler::TOOL_SIGN_IN_REFUSAL))
        .and_then(|(_, message)| message.split('\'').nth(1))
        {
            signals.insert(format!("tool_sign_in:{tool}"));
        }
        if waits_for_assignment(item) {
            signals.insert(format!("assign:{}", item.issue.number));
        }
        // managed-hooks-v2 FR-065: each change is news of its own.
        if let Some(change) = &item.criteria_change {
            signals.insert(format!(
                "criteria_changed:{} at {} ({})",
                item.issue.number,
                change.noticed_at,
                change.describe()
            ));
        }
    }
    signals
}

/// The open questions of agents and of other people's PMs, and the open
/// concerns, that wait for the PM.
pub(super) fn pm_standing_durable_work(project_root: &Path) -> std::collections::BTreeSet<String> {
    let mut waiting: std::collections::BTreeSet<String> =
        gwt::project_runtime::pm_delivery::open_board_escalation_ids(project_root)
            .into_iter()
            .collect();
    match gwt_core::concern::unresolved_concern_ids(project_root) {
        Ok(concerns) => waiting.extend(concerns),
        Err(error) => {
            tracing::warn!(
                %error,
                project_root = %project_root.display(),
                "PM periodic wake retained after Concern store read failure"
            );
            waiting.insert("concerns could not be read".into());
        }
    }
    // What an audit found waits for its answer, too.
    match gwt_core::pm_audit::load(project_root) {
        Ok(audits) => waiting.extend(
            gwt_core::pm_audit::unanswered(&audits)
                .into_iter()
                .map(|(_, finding)| finding.id.clone()),
        ),
        Err(error) => tracing::warn!(%error, "the audits could not be read for the PM's tick"),
    }
    waiting.extend(gwt::request_task_sharing::questions::waiting_for_the_pm(
        project_root,
    ));
    waiting.extend(answers_for_an_ended_agent(project_root));
    waiting
}

/// pm-agent FR-229: an agent that asked the user and freed its place goes on
/// only when the Project Manager queues its Issue again, so the answer is news
/// for the PM.
fn answers_for_an_ended_agent(project_root: &Path) -> Vec<String> {
    use gwt_core::decision_queue::{pending_deliveries, Waiter};
    let deliveries = match pending_deliveries(project_root) {
        Ok(deliveries) if deliveries.is_empty() => return Vec::new(),
        Ok(deliveries) => deliveries,
        Err(error) => {
            tracing::warn!(%error, "the answers could not be read for the PM's tick");
            return Vec::new();
        }
    };
    let path = gwt::scheduler_prefs_path_for_repo_path(project_root);
    let Ok(prefs) = gwt::load_scheduler_prefs(&path) else {
        return Vec::new();
    };
    prefs
        .autonomous_records
        .iter()
        .filter_map(|record| {
            let ended = record.work_failure.as_ref()?.session_id.as_deref()?;
            deliveries
                .iter()
                .find(|delivery| {
                    matches!(&delivery.waiter, Waiter::Session { session_id } if session_id == ended)
                })
                .map(|delivery| {
                    format!("answered:{}:{}", record.issue_number, delivery.decision_id)
                })
        })
        .collect()
}

/// What a round of the Project Manager starts with, beside its first sentence.
pub(super) fn supervision_prompt(instruction: &str) -> String {
    format!(
        "{instruction} {PM_REQUEST_TASK_WAKE_CLAUSE} {PM_STEERING_WAKE_CLAUSE} {PM_GWTD_EXECUTION_WAKE_CLAUSE} \
         {PM_CYCLE_REPORTING_CLAUSE}\r",
    )
}

/// A PM that took up a prompt or a wake just now is busy with it: the next wake
/// is only for one that is quiet on both clocks.
fn pm_wake_loop_is_quiet(state: &pm_registry::PmLoopState, interval_secs: u64, now: &str) -> bool {
    let instant_is_quiet = |instant: Option<&str>| {
        let Some(instant) = instant else {
            return true;
        };
        match (
            gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(now),
            gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(instant),
        ) {
            (Ok(now_t), Ok(instant_t)) => {
                (now_t - instant_t).whole_seconds()
                    >= i64::try_from(interval_secs).unwrap_or(i64::MAX)
            }
            _ => true,
        }
    };
    instant_is_quiet(state.last_user_prompt_at.as_deref())
        && instant_is_quiet(state.last_wake_at.as_deref())
}

/// Issue #4258: how many loop intervals a Running PM pane may hold a wake.
/// The newest loop clock marks when the current turn began, so a pane still
/// Running past this bound has most likely missed its Stop hook (#3809) and
/// would otherwise never be woken again.
const PM_WAKE_BUSY_DEFER_MAX_INTERVALS: u64 = 3;

/// Issue #7664: machine capacity refusals that clear without the operator.
/// The same set the Issues launch path requeues on (`owner.rs`).
fn pm_launch_refusal_is_transient(detail: &str) -> bool {
    [
        "Machine Agent capacity observation is unavailable;",
        "Machine Agent census is uncertain;",
    ]
    .iter()
    .any(|refusal| detail.contains(refusal))
}

/// A PM that waits to come back, for room or for its place.
pub(crate) struct PmToBringBack {
    pub(super) session: String,
    /// The setting was on when this was noted, so turning it off ends the wait.
    /// Otherwise it was open when gwt closed, or somebody asked for it.
    by_the_setting: bool,
}

impl PmToBringBack {
    fn of(prefs: &pm_registry::PmPrefs) -> Option<Self> {
        prefs.registration.as_ref().map(|registration| Self {
            session: registration.session_id.clone(),
            by_the_setting: prefs.settings.auto_start,
        })
    }
}

/// Why a PM that moves to another account has to wait.
pub(super) const THE_LAST_PM_STILL_RUNS: &str = "The program of the last Project Manager is still running. The Project Manager can start once it has ended.";

/// After a crash of gwt, what the last PM had started can outlive it for a
/// moment, or its older window is looked at first. The next look finds the
/// place free, and the conversation goes on.
fn pm_place_may_be_taken(detail: &str) -> bool {
    [
        "PM conversation retains live or unknown runtime evidence",
        "The saved Session worktree already has a live or pending owner pane",
        "the canonical PM worktree is still closing or requires reconciliation",
        "retains a live or unknown reservation",
    ]
    .iter()
    .any(|refusal| detail.contains(refusal))
}

/// Whether `detail` passes by itself, or after a step of the person. It says
/// nothing against the conversation.
pub(super) fn pm_refusal_is_for_now(detail: &str) -> bool {
    pm_launch_refusal_is_transient(detail) || pm_refusal_started_nothing(detail)
}

/// Whether `detail` refused a start before its Session began. Each next start
/// meets the same check again, so no second PM comes of it, also where the owner
/// cannot confirm the cleanup.
pub(super) fn pm_refusal_started_nothing(detail: &str) -> bool {
    pm_place_may_be_taken(detail) || AppRuntime::a_step_comes_first(detail)
}

/// Who asked for the PM.
///
/// SPEC-3431 FR-002's `auto_start` opt-out scopes to "opening a project starts
/// the PM automatically". It is not a lock on the user: FR-021 requires the PM
/// launcher to start a stopped PM when clicked, and FR-003 promises a crash
/// resumes. Collapsing both into one gate leaves the launcher and the Restart
/// button silently dead with no way back short of editing agents.json by hand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PmEnsureTrigger {
    /// Project open / startup restore. Honours the opt-out.
    Automatic,
    /// Launcher click or crash recovery. Ignores the opt-out.
    Explicit,
    /// Profile restart after the predecessor registration was deliberately
    /// cleared. The accepted close still finalizes in the background, but its
    /// generic anti-respawn fence must not suppress this requested successor.
    Restart(Option<String>),
    /// The same, where the person asked to leave the conversation behind.
    StartOver,
    /// A single retry after a refused resume. Explain the chosen path only
    /// after checking for a surviving registration.
    RestartFallback(String),
}

/// Issue #4375: the spawn a PM worktree preparation is holding up.
///
/// Preparing the worktree is Git work — `git worktree add` for a first spawn,
/// `git fetch` plus a detached checkout for every refresh — and its cost scales
/// with the repository's worktree count. Running it inline held the tao event
/// loop for seconds during the surface-ready restore drain, so the preparation
/// moves to a blocking worker and the spawn it gates is replayed from this
/// payload when the worker reports back.
#[derive(Debug, Clone)]
pub(crate) enum PmWorktreeContinuation {
    /// A fresh silent spawn into the canonical PM worktree. The dedicated
    /// detached worktree (research R-10) is created here; its lifecycle is
    /// bound to the PM registration.
    FreshSpawn {
        restart_source: Option<String>,
        /// Why no conversation is carried on, where that is known already.
        left_behind: Option<String>,
        tab_id: String,
        project_root: PathBuf,
    },
    /// A persisted PM session resuming in the worktree it already owns.
    ResumeSession {
        tab_id: String,
        /// The tab's repository, which keys the in-flight gate. The Git work
        /// itself targets the session's own worktree.
        project_root: PathBuf,
        session: Box<gwt_agent::Session>,
        workspace_resume_context: Option<WorkspaceResumeContext>,
        origin: RestoreOrigin,
        /// SPEC-3431 FR-001: whether the resumed pane must be recorded in
        /// `pending_pm_launches`, so launch completion rewrites `agents.json` to
        /// name the successor session. Only the ensure path asks for this; the
        /// startup restore drain deliberately leaves the registration alone.
        register_pm_launch: bool,
    },
}

impl PmWorktreeContinuation {
    pub(crate) fn tab_id(&self) -> &str {
        match self {
            Self::FreshSpawn { tab_id, .. } | Self::ResumeSession { tab_id, .. } => tab_id,
        }
    }

    /// The repository this preparation holds, i.e. the in-flight gate's key.
    pub(crate) fn project_root(&self) -> &Path {
        match self {
            Self::FreshSpawn { project_root, .. } | Self::ResumeSession { project_root, .. } => {
                project_root
            }
        }
    }

    /// Run the Git-backed preparation and report the prepared PM worktree.
    ///
    /// Called on a blocking worker, never on the GUI event loop.
    pub(crate) fn prepare(&self) -> Result<PathBuf, String> {
        match self {
            Self::FreshSpawn { project_root, .. } => {
                pm_registry::refresh_pm_worktree_for_repo_path(project_root)
                    .map(|outcome| outcome.worktree)
                    .map_err(|error| error.to_string())
            }
            Self::ResumeSession {
                project_root,
                session,
                ..
            } => pm_registry::refresh_pm_worktree_to_resume(project_root, &session.worktree_path)
                .map(|()| session.worktree_path.clone())
                .map_err(|error| error.to_string()),
        }
    }
}

pub(super) struct PmProfileEdit {
    pub project_key: Option<String>,
    pub member_id: Option<String>,
    pub request_id: Option<String>,
    pub expected_profile_revision: Option<String>,
    pub profile: PmLaunchProfile,
}

fn restart_rejected(project_key: &str, reason: &str) -> BackendEvent {
    tracing::warn!(project_key, reason, "PM restart declined");
    BackendEvent::PmRestartRejected {
        project_key: project_key.to_owned(),
        message: format!("Restart request declined. {reason}"),
    }
}

pub(super) fn rejected_member_settings_events(
    client_id: &crate::ClientId,
    project_key: &str,
    event: &FrontendEvent,
) -> Option<Vec<OutboundEvent>> {
    let event = match event {
        FrontendEvent::RestartPmAgent { .. } => restart_rejected(
            project_key,
            "The active project changed. Reopen Agents and try again.",
        ),
        FrontendEvent::SetPmLaunchProfile {
            member_id,
            request_id,
            ..
        } => BackendEvent::PmLaunchProfileResult {
            project_key: project_key.to_string(),
            member_id: member_id.clone(),
            request_id: request_id.clone(),
            success: false,
            field: Some("profile".into()),
            message: Some(
                "The current project is unavailable. Reload the project's PM profile and retry."
                    .into(),
            ),
            retryable: true,
            profile_revision: None,
            profile: None,
        },
        FrontendEvent::AgentRoster {
            action: gwt::agent_names::AgentRosterAction::SetTuning(_),
            request_id,
            ..
        } => BackendEvent::AgentRosterError {
            project_key: project_key.to_string(),
            request_id: request_id.clone(),
            message: "The current project is unavailable. Reload registered members and retry."
                .into(),
        },
        _ => return None,
    };
    Some(vec![OutboundEvent::reply(client_id, event)])
}

impl AppRuntime {
    /// Ensure the resident PM pane for this project. Focus the existing pane,
    /// resume a stale registration when materializable, or start one PM.
    pub(crate) fn ensure_pm_agent_for_tab(
        &mut self,
        tab_id: &str,
        trigger: PmEnsureTrigger,
    ) -> Vec<OutboundEvent> {
        #[cfg(test)]
        if !test_gate::PM_ENSURE_ENABLED.with(|cell| cell.get()) {
            return Vec::new();
        }
        let mut events = self.ensure_pm_agent_events(tab_id, trigger);
        // FR-026: the ensure gate is where the PM's live state changes, so it
        // is also where the settings panel learns about it. Skipped ensures
        // (opt-out, non-Git tab, backoff floor) still report — "not running"
        // is exactly the state the panel has to show.
        if let Some(context) = self.project_context(tab_id) {
            events.extend(self.pm_status_broadcast_events(&context));
        }
        events
    }

    fn ensure_pm_agent_events(
        &mut self,
        tab_id: &str,
        trigger: PmEnsureTrigger,
    ) -> Vec<OutboundEvent> {
        let Some(tab) = self.tab(tab_id) else {
            tracing::info!(tab_id, "PM ensure skipped: no such tab");
            return Vec::new();
        };
        if tab.kind != gwt::ProjectKind::Git || tab.migration_pending {
            tracing::info!(
                tab_id,
                migration_pending = tab.migration_pending,
                "PM ensure skipped: tab is not a migration-clear Git project"
            );
            // #4486 AC-7: a Restart re-runs this exact refusal, so the panel
            // has to say so instead of offering a button that does nothing.
            Self::record_pm_start_block(
                &tab.project_root,
                pm_registry::PmStartBlockKind::MigrationPending,
                if tab.kind != gwt::ProjectKind::Git {
                    "The PM cannot start in this project. Open a Git project to use the PM."
                        .to_string()
                } else {
                    "The PM cannot start until project migration finishes. Complete the migration before starting the PM.".to_string()
                },
            );
            return Vec::new();
        }
        // Turned off, the overall PM is not brought back by a crash recovery or
        // a restart of gwt (#8152).
        if tab.is_overall_pm_home() && !gwt::overall_pm::enabled() {
            return Vec::new();
        }
        let project_root = tab.project_root.clone();
        if let Some(state) = self.project_state_for_root_mut(&project_root) {
            state.pm_start_waits_until = None;
        }
        if !matches!(
            trigger,
            PmEnsureTrigger::Restart(_)
                | PmEnsureTrigger::StartOver
                | PmEnsureTrigger::RestartFallback(_)
        ) && self
            .project_state_for_root(&project_root)
            .is_some_and(|state| state.pending_pm_closes.contains_key(&project_root))
        {
            tracing::info!(
                project_root = %project_root.display(),
                "PM ensure skipped while explicit pane close is finalizing"
            );
            return Vec::new();
        }
        let prefs_path = pm_registry::pm_prefs_path_for_repo_path(&project_root);
        let prefs = match pm_registry::load_pm_prefs(&prefs_path) {
            Ok(prefs) => prefs,
            Err(error) => {
                tracing::warn!(
                    path = %prefs_path.display(),
                    %error,
                    "failed to load PM prefs; skipping PM ensure"
                );
                // #4486 AC-7: an unreadable agents.json refuses every Restart the
                // same way. Recording it is best-effort for the same reason it
                // is needed — the file may be the thing that is broken.
                Self::record_pm_start_block(
                    &project_root,
                    pm_registry::PmStartBlockKind::PrefsUnreadable,
                    format!("{} could not be read: {error}", prefs_path.display()),
                );
                return Vec::new();
            }
        };
        match pm_registry::pending_pm_review(&prefs_path) {
            Ok(None) => {}
            Ok(Some(review)) => {
                tracing::warn!(path = %prefs_path.display(), reason = %review.reason, "PM registration needs review in Settings, under PM");
                Self::record_pm_start_block(
                    &project_root,
                    pm_registry::PmStartBlockKind::RegistrationReview,
                    review.reason,
                );
                return Vec::new();
            }
            Err(error) => {
                tracing::warn!(path = %prefs_path.display(), %error, "could not read PM registration review");
                Self::record_pm_start_block(
                    &project_root,
                    pm_registry::PmStartBlockKind::PrefsUnreadable,
                    format!("{} could not be read: {error}", prefs_path.display()),
                );
                return Vec::new();
            }
        }
        let mut lineage = vec!["pm".to_string()];
        lineage.extend(
            prefs
                .registration
                .as_ref()
                .map(|registration| format!("session:{}", registration.session_id)),
        );
        if let Err(reason) = self
            .project_context(tab_id)
            .ok_or_else(|| "Project context is unavailable".to_string())
            .and_then(|context| self.project_execution_admission(&context, &lineage))
        {
            tracing::info!(project_root = %project_root.display(), %reason, "PM ensure withheld by Project execution policy");
            return Vec::new();
        }
        let registered_session = if let Some(registration) = &prefs.registration {
            let ownership = self
                .check_pm_window_owner(tab_id, &registration.session_id)
                .and_then(|()| {
                    gwt::agent_registry::load_pm_for_restore(
                        &project_root,
                        &self.sessions_dir,
                        registration,
                    )
                });
            match ownership {
                Ok(saved) => saved,
                Err(error) => {
                    tracing::warn!(%error, "PM registration needs repair in Settings, under PM");
                    self.sync_pm_session_cache(&project_root, None);
                    Self::record_pm_start_block(
                        &project_root,
                        pm_registry::PmStartBlockKind::RegistrationReview,
                        if gwt::overall_pm::is_home(&project_root) {
                            error.to_string()
                        } else {
                            format!("{error} Choose the conversation again in Settings, under PM.")
                        },
                    );
                    return Vec::new();
                }
            }
        } else {
            None
        };
        self.sync_pm_session_cache(&project_root, prefs.registration.as_ref());
        // Cold restore may be accepted before the GUI first reads the PM prefs.
        // Preserve any newer request's existing projection authority.
        if !self
            .project_state_for_root(&project_root)
            .is_some_and(|state| {
                state
                    .pending_pm_launches
                    .values()
                    .any(|root| root == &project_root)
            })
        {
            if let Some(registration) = prefs.registration.as_ref() {
                self.mark_pm_resume_launches(tab_id, &HashSet::new(), &registration.session_id);
            }
        }
        if trigger == PmEnsureTrigger::Automatic && !self.pm_starts_by_itself(&project_root, &prefs)
        {
            if let Some(deadline) = self
                .project_state_for_root_mut(&project_root)
                .and_then(|state| state.startup_pm_wait_until.as_mut())
            {
                *deadline = std::time::Instant::now();
                self.queue_gui_slice_continue();
            }
            tracing::info!(
                project_root = %project_root.display(),
                "PM ensure skipped: auto_start is disabled on this machine"
            );
            // It can have waited until now, or when gwt closed.
            return match self.project_context(tab_id) {
                Some(context) if Self::forget_that_the_last_pm_runs(&project_root) => {
                    self.pm_status_broadcast_events(&context)
                }
                _ => Vec::new(),
            };
        }
        if let Some(window_id) = prefs
            .registration
            .as_ref()
            .and_then(|registration| self.live_pm_window_id(&registration.session_id))
        {
            // It can have come back without the look that was to start it.
            if let Some(state) = self.project_state_for_root_mut(&project_root) {
                state.pm_to_bring_back = None;
            }
            Self::forget_that_the_last_pm_runs(&project_root);
            // FR-019: the PM launcher must always land the user on the PM, so
            // focusing selects its rail surface.
            return self.focus_existing_live_work_agent_events(&window_id);
        }
        // Issue #3607 AC-1/AC-2: the singleton is per *repository*, not per
        // project store. One repository can own two stores after a scope split
        // (#3466), and each store's `agents.json` registration is
        // invisible to the other, so both auto-started and two PMs ended up
        // rewriting one repository's Issues order and launch orders.
        // Refusing here rather than at registration keeps the second store from
        // ever spawning the pane.
        if let Some(window_id) = self.live_pm_window_id_in_another_store(&project_root) {
            // #4486 AC-7: the refusing condition lives in the *other* store, so
            // nothing the operator does in this project's panel can clear it.
            // `repository_registrations` already carries the session id that
            // `pm.stop` needs; the block is what points at it.
            Self::record_pm_start_block(
                &project_root,
                pm_registry::PmStartBlockKind::AnotherStoreOwnsThePm,
                "another project store in this repository already owns the resident PM".to_string(),
            );
            return self.focus_existing_live_work_agent_events(&window_id);
        }
        // FR-003: automatic restores respect crash backoff. An explicit
        // launch or Restart can start a stopped PM immediately (FR-021).
        if trigger == PmEnsureTrigger::Automatic {
            if self.pm_fallback_restart_is_waiting(tab_id) {
                return Vec::new();
            }
            if let Some(registration) = &prefs.registration {
                let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds();
                if !pm_registry::pm_respawn_allowed(registration, &now) {
                    self.retry_pm_later(tab_id);
                    return Vec::new();
                }
            }
        }
        let registered_session =
            registered_session.filter(|session| session.worktree_path.exists());
        // A Restart goes by the same order, and its launch chooses the account.
        if matches!(
            trigger,
            PmEnsureTrigger::Automatic | PmEnsureTrigger::Explicit
        ) {
            if let Some(events) = self.start_pm_where_there_is_room(tab_id, &project_root, &prefs) {
                return events;
            }
        }
        if let Some(state) = self.project_state_for_root_mut(&project_root) {
            state.pm_to_bring_back = None;
            state.pm_fallback_restarts.deferred_source = None;
            state.pm_fallback_restarts.after_an_answer = false;
            state.pm_fallback_restarts.asked_for = trigger != PmEnsureTrigger::Automatic;
            if trigger != PmEnsureTrigger::Automatic {
                state.pm_place_looks = Default::default();
            }
        }
        // This start takes the place of the one that waits. Left there, it
        // would bring back a Project Manager that is closed meanwhile.
        if trigger != PmEnsureTrigger::Automatic {
            self.pending_pm_launch_retry_tabs
                .retain(|tab| tab != tab_id);
        }
        self.pms_without_an_answer.tabs.remove(tab_id);
        Self::clear_pm_start_block(&project_root);
        let mut events = Vec::new();
        if let PmEnsureTrigger::RestartFallback(reason) = &trigger {
            if let Some(context) = self.project_context(tab_id) {
                events.push(Self::pm_restart_notice(
                    &context,
                    reason,
                    registered_session.is_some(),
                ));
            }
        }
        if let Some(session) = registered_session {
            events.extend(self.resume_registered_pm_session(tab_id, &project_root, session));
        } else {
            // A new conversation that was asked for takes nothing over.
            let asked = matches!(
                trigger,
                PmEnsureTrigger::Restart(_) | PmEnsureTrigger::StartOver
            );
            let (restart_source, left_behind) = match trigger {
                PmEnsureTrigger::Restart(source) if prefs.registration.is_none() => (source, None),
                PmEnsureTrigger::StartOver => (None, Some(STARTED_OVER.to_string())),
                PmEnsureTrigger::RestartFallback(reason) => (None, Some(reason)),
                _ if prefs.registration.is_some() => (None, Some(CONVERSATION_GONE.to_string())),
                _ => (self.conversation_that_goes_on(&project_root), None),
            };
            if asked {
                if let Some(state) = self.project_state_for_root_mut(&project_root) {
                    state.pm_fallback_restarts.left_behind =
                        restart_source.clone().map(|session| LeftBehind {
                            session,
                            goes_on: true,
                        });
                }
            }
            events.extend(self.spawn_pm_agent(tab_id, &project_root, restart_source, left_behind));
        }
        events
    }

    /// launch-resolver FR-039: do not start this PM on an account that is known
    /// to be at its limit. Its conversation goes on where there is room, and
    /// while there is none, the PM is not started. `None` where nothing speaks
    /// against the start.
    fn start_pm_where_there_is_room(
        &mut self,
        tab_id: &str,
        project_root: &Path,
        prefs: &pm_registry::PmPrefs,
    ) -> Option<Vec<OutboundEvent>> {
        use pm_registry::ProjectManagerStart;
        match self.pm_start_now(project_root, prefs) {
            ProjectManagerStart::Now => None,
            // Its conversation is given up before its successor starts, and that
            // one is refused while the tool still runs.
            ProjectManagerStart::Elsewhere if self.the_last_pm_still_runs(prefs) => {
                let context = self.project_context(tab_id)?;
                tracing::info!(
                    project_root = %project_root.display(),
                    "the tool of the last Project Manager still runs; looking again later"
                );
                self.wait_for_the_last_pm_to_end(&context, prefs);
                if let Some(deadline) = self
                    .project_state_for_root_mut(project_root)
                    .and_then(|state| state.startup_pm_wait_until.as_mut())
                {
                    *deadline = Instant::now();
                }
                self.queue_gui_slice_continue();
                Some(self.pm_status_broadcast_events(&context))
            }
            ProjectManagerStart::Elsewhere => {
                // The window it had before gwt closed goes with the move.
                let left = self.pm_window_left_open(tab_id, prefs);
                if let (Some(window), Some(state)) =
                    (&left, self.project_state_for_root_mut(project_root))
                {
                    state.failed_pm_windows.insert(window.clone());
                }
                let moved = self.move_pm_off_its_limit(project_root);
                if let (None, Some(window), Some(state)) =
                    (&moved, &left, self.project_state_for_root_mut(project_root))
                {
                    state.failed_pm_windows.remove(window);
                }
                moved
            }
            // Nobody comes back to a PM that gwt does not start by itself.
            ProjectManagerStart::WaitsUntil(_)
                if !self.pm_starts_by_itself(project_root, prefs) =>
            {
                None
            }
            ProjectManagerStart::WaitsUntil(until) => {
                let state = self.project_state_for_root_mut(project_root)?;
                state.pm_start_waits_until = Some(until);
                // It waits for this now, and for nothing said before.
                Self::clear_pm_start_block(project_root);
                // What the startup holds back for the PM does not wait for this.
                if let Some(deadline) = state.startup_pm_wait_until.as_mut() {
                    *deadline = Instant::now();
                }
                tracing::info!(
                    project_root = %project_root.display(),
                    until = %until.to_rfc3339(),
                    "every account the Project Manager can use is at its usage limit; it starts when one is back"
                );
                if !self
                    .pending_pm_launch_retry_tabs
                    .iter()
                    .any(|tab| tab == tab_id)
                {
                    self.pending_pm_launch_retry_tabs.push(tab_id.to_owned());
                }
                self.queue_gui_slice_continue();
                Some(Vec::new())
            }
        }
    }

    /// The tool of the last PM can outlive a crash of gwt. No window of this gwt
    /// shows it then.
    fn the_last_pm_still_runs(&self, prefs: &pm_registry::PmPrefs) -> bool {
        prefs.registration.as_ref().is_some_and(|registration| {
            self.live_pm_window_id(&registration.session_id).is_none()
                && gwt::agent_registry::pm_conversation_is_running(
                    &self.sessions_dir,
                    &registration.session_id,
                )
        })
    }

    fn wait_for_the_last_pm_to_end(
        &mut self,
        context: &super::ProjectContext,
        prefs: &pm_registry::PmPrefs,
    ) {
        self.look_again_for_the_pm_place(context, prefs);
        // A reason from before would stay in its place.
        Self::clear_pm_start_block(&context.project_root);
        Self::record_pm_start_block(
            &context.project_root,
            pm_registry::PmStartBlockKind::LaunchFailed,
            THE_LAST_PM_STILL_RUNS.to_string(),
        );
    }

    /// Nobody waits for it any more. Whether anybody was told that it runs.
    fn forget_that_the_last_pm_runs(project_root: &Path) -> bool {
        let prefs = pm_registry::pm_prefs_path_for_repo_path(project_root);
        let block = pm_registry::load_pm_prefs(&prefs)
            .ok()
            .and_then(|prefs| prefs.start_block);
        let told = block.is_some_and(|block| block.reason == THE_LAST_PM_STILL_RUNS);
        if told {
            Self::clear_pm_start_block(project_root);
        }
        told
    }

    fn pm_window_left_open(&self, tab_id: &str, prefs: &pm_registry::PmPrefs) -> Option<String> {
        let session = &prefs.registration.as_ref()?.session_id;
        self.project_window_of_session(self.project_key_for_tab(tab_id)?, session)
    }

    /// launch-resolver FR-039: a restore goes on with a Session just where it
    /// was. Where that is known to be used up, the start of the Project Manager
    /// comes instead, which looks for room first.
    pub(super) fn pm_restore_is_left_to_its_start(
        &mut self,
        tab_id: &str,
        session: &gwt_agent::Session,
    ) -> bool {
        let Some(root) = self.tab(tab_id).map(|tab| tab.project_root.clone()) else {
            return false;
        };
        let prefs = pm_registry::load_pm_prefs(&pm_registry::pm_prefs_path_for_repo_path(&root));
        let is_its_own = |prefs: &pm_registry::PmPrefs| {
            let registration = prefs.registration.as_ref();
            registration.is_some_and(|registration| registration.session_id == session.id)
        };
        let Some(prefs) = prefs.ok().filter(is_its_own) else {
            return false;
        };
        if self.pm_start_now(&root, &prefs) == pm_registry::ProjectManagerStart::Now {
            // Said before gwt closed, it would hide why this one fails.
            Self::forget_that_the_last_pm_runs(&root);
            return false;
        }
        if let Some(state) = self.project_state_for_root_mut(&root) {
            state.pm_to_bring_back = PmToBringBack::of(&prefs);
        }
        if !self.pending_startup_pm_tabs.iter().any(|tab| tab == tab_id) {
            self.pending_startup_pm_tabs.push(tab_id.to_owned());
            self.queue_gui_slice_continue();
        }
        true
    }

    /// Whether gwt starts this PM without being asked: the setting says so, or
    /// it was open when gwt closed and waits for room to come back.
    fn pm_starts_by_itself(&self, root: &Path, prefs: &pm_registry::PmPrefs) -> bool {
        let comes_back = |state: &super::ProjectRuntimeState| {
            let registration = prefs.registration.as_ref();
            let waits = state.pm_to_bring_back.as_ref().zip(registration);
            // The setting can have gone off since, also from a terminal.
            waits.is_some_and(|(pm, registration)| {
                pm.session == registration.session_id && !pm.by_the_setting
            })
        };
        prefs.settings.auto_start || self.project_state_for_root(root).is_some_and(comes_back)
    }

    /// The place of this PM is still taken. It can also be another gwt that keeps
    /// it, so look less and less often. Whoever asked for this PM, it comes back
    /// once the place is free.
    fn look_again_for_the_pm_place(
        &mut self,
        context: &super::ProjectContext,
        prefs: &pm_registry::PmPrefs,
    ) {
        if let Some(state) = self.project_state_mut(context) {
            state.pm_place_looks.admit(Instant::now());
        }
        self.bring_the_pm_back_later(context, prefs);
    }

    /// Also where gwt starts no PM by itself: somebody asked for this one.
    fn bring_the_pm_back_later(
        &mut self,
        context: &super::ProjectContext,
        prefs: &pm_registry::PmPrefs,
    ) {
        if let Some(state) = self.project_state_mut(context) {
            state.pm_to_bring_back = PmToBringBack::of(prefs);
        }
        self.retry_pm_later(&context.tab_id);
    }

    /// The person closed the window of a PM that waits to come back. Whatever the
    /// setting says, it stays away until somebody or the next start of gwt asks
    /// for it.
    pub(super) fn keep_closed_pm_away(&mut self, context: &super::ProjectContext, id: &str) {
        let session = id
            .strip_prefix(&format!("{}::", context.tab_id))
            .and_then(|window| self.tab(&context.tab_id)?.workspace.window(window))
            .and_then(|window| window.session_id.clone());
        let registered = self.pm_session_for_root(&context.project_root).cloned();
        let was_the_pm = session.is_some() && session == registered;
        // It waits for room, or for a place that is still taken. gwt closes a
        // failed window itself only after it has taken it off this list.
        let given_up = self.project_state_mut(context).filter(|state| {
            let waits_for_room = state.pm_start_waits_until.is_some();
            let to_bring_back = state.pm_to_bring_back.as_ref().map(|pm| &pm.session);
            let comes_back = session.is_some() && to_bring_back == session.as_ref();
            comes_back
                || was_the_pm && waits_for_room
                || state.pm_place_looks.count > 0 && was_the_pm
                || state.failed_pm_windows.contains(id)
                    && (state.pm_place_looks.count > 0
                        || state.pm_fallback_restarts.goes_on().is_some())
        });
        if let Some(state) = given_up {
            state.pm_place_looks = Default::default();
            state.pm_start_waits_until = None;
            state.pm_to_bring_back = None;
            state.pm_fallback_restarts.deferred_source = None;
            self.drop_pm_held_for_agent_update(&context.tab_id);
            self.pending_pm_launch_retry_tabs
                .retain(|tab| *tab != context.tab_id);
            self.pending_startup_pm_tabs
                .retain(|tab| *tab != context.tab_id);
            Self::forget_that_the_last_pm_runs(&context.project_root);
        }
    }

    fn pm_start_now(
        &self,
        project_root: &Path,
        prefs: &pm_registry::PmPrefs,
    ) -> pm_registry::ProjectManagerStart {
        let conversation = prefs.registration.as_ref().and_then(|registration| {
            Self::pm_runs_on(&self.sessions_dir, &registration.session_id)
        });
        pm_registry::project_manager_start(
            project_root,
            &prefs.settings.launch_profile_or_default().agent_id,
            conversation.as_ref(),
        )
    }

    /// Until when a PM that does not run was not started, because every
    /// account is at its limit.
    pub(super) fn pm_start_waits(&self, project_root: &Path) -> Option<gwt::pm_limit::PmLimit> {
        let state = self.project_state_for_root(project_root)?;
        let is_live = || {
            self.pm_session_for_root(project_root)
                .and_then(|session| self.live_pm_window_id(session))
                .is_some()
        };
        let returns_at = state
            .pm_start_waits_until
            .filter(|_| !self.starts_a_pm(state) && !is_live());
        returns_at.map(|at| gwt::pm_limit::PmLimit {
            returns_at: Some(at),
        })
    }

    /// #4486 AC-7: persist why the PM did not start, for the refusals a
    /// Restart cannot clear.
    ///
    /// Best-effort by design. The gate's job is to report the block, not to
    /// fail a second way when the project store is itself the problem — a
    /// `PrefsUnreadable` block would otherwise be the one that can never be
    /// written.
    fn record_pm_start_block(
        project_root: &Path,
        kind: pm_registry::PmStartBlockKind,
        reason: String,
    ) {
        let prefs_path = pm_registry::pm_prefs_path_for_repo_path(project_root);
        if let Err(error) = pm_registry::record_pm_start_block(
            &prefs_path,
            pm_registry::PmStartBlock::new(kind, reason),
        ) {
            tracing::warn!(%error, "failed to record the PM start block");
        }
    }

    /// Best-effort for the same reason: the PM runs, only its chat says less.
    fn record_new_conversation(project_root: &Path, reason: Option<String>) {
        let prefs_path = pm_registry::pm_prefs_path_for_repo_path(project_root);
        if let Err(error) = pm_registry::record_new_conversation(&prefs_path, reason) {
            tracing::warn!(%error, "failed to record the PM's new conversation");
        }
    }

    /// Issue #7542: a PM launch failed, so this project has no PM. Report it
    /// as a PM failure in the log, the error ledger notification, and the PM
    /// settings panel, with the operation that recovers it. Always `true`.
    pub(super) fn record_pm_launch_failure(
        &mut self,
        context: &super::ProjectContext,
        window_id: &str,
        detail: &str,
    ) -> bool {
        // Issue #7664: right after an update the machine Agent capacity
        // observation is briefly unavailable. That refusal clears by itself,
        // so retry the PM on the scheduled tick instead of giving up.
        if pm_launch_refusal_is_transient(detail) {
            let prefs = pm_registry::pm_prefs_path_for_repo_path(&context.project_root);
            let prefs = pm_registry::load_pm_prefs(&prefs).unwrap_or_default();
            self.bring_the_pm_back_later(context, &prefs);
        }
        if pm_place_may_be_taken(detail) {
            let prefs = pm_registry::pm_prefs_path_for_repo_path(&context.project_root);
            let prefs = pm_registry::load_pm_prefs(&prefs).unwrap_or_default();
            self.look_again_for_the_pm_place(context, &prefs);
        }
        if let Some(tool) = Self::missing_tool(detail) {
            self.hold_pm_until_its_tool_is_installed(context, window_id, tool);
        } else if gwt::bypass_notice::waits_for_the_answer(detail) {
            if let Some(state) = self.project_state_mut(context) {
                state.pending_pm_launches.remove(window_id);
            }
            Self::record_pm_start_block(
                &context.project_root,
                pm_registry::PmStartBlockKind::LaunchFailed,
                Self::user_facing_launch_error_detail(detail),
            );
            // The conversation goes on after the answer.
            if let Some(state) = self.project_state_mut(context) {
                let restarts = &mut state.pm_fallback_restarts;
                let source = restarts.left_behind().map(str::to_string);
                restarts.deferred_source = restarts.deferred_source.take().or(source);
            }
            self.hold_pm_until_the_notice_is_answered(&context.tab_id);
        } else {
            self.report_pm_launch_failure(context, window_id, detail);
        }
        true
    }

    /// The conversation of a start that was refused only for now.
    pub(super) fn conversation_that_goes_on(&self, project_root: &Path) -> Option<String> {
        let state = self.project_state_for_root(project_root)?;
        state.pm_fallback_restarts.goes_on().map(str::to_string)
    }

    /// The next PM starts a new conversation and reads the handover of this one.
    pub(super) fn give_up_the_left_conversation(&mut self, project_root: &Path) {
        let state = self.project_state_for_root_mut(project_root);
        if let Some(left) = state.and_then(|state| state.pm_fallback_restarts.left_behind.as_mut())
        {
            left.goes_on = false;
        }
    }

    /// Whether `detail` names a step of the person that comes before this
    /// start. It says nothing against the conversation, which goes on after it.
    pub(super) fn a_step_comes_first(detail: &str) -> bool {
        Self::missing_tool(detail).is_some() || gwt::bypass_notice::waits_for_the_answer(detail)
    }

    /// agent-management FR-261: the PM starts once the person has answered, also
    /// where it was asked for by hand and nothing starts it by itself.
    fn hold_pm_until_the_notice_is_answered(&mut self, tab_id: &str) {
        let Some(root) = self.tab(tab_id).map(|tab| tab.project_root.clone()) else {
            return;
        };
        tracing::info!(
            project_root = %root.display(),
            "the Project Manager waits for the answer to Claude Code's notice"
        );
        if let Some(state) = self.project_state_for_root_mut(&root) {
            state.pm_fallback_restarts.after_an_answer = true;
        }
        self.pms_without_an_answer.tabs.insert(tab_id.to_string());
        for event in self.bypass_question_events() {
            self.proxy.send(UserEvent::Dispatch(vec![event]));
        }
    }

    pub(crate) fn bypass_notice_answered(&mut self) -> Vec<OutboundEvent> {
        self.start_pms_that_need_no_answer();
        // Another window may still show it.
        self.show_bypass_question(gwt::bypass_notice::question())
    }

    /// Start the PMs that have an account to start on again: the person
    /// answered, here or in Claude Code itself, or changed the accounts. Where
    /// something else is in the way now, the start says what.
    pub(crate) fn start_pms_that_need_no_answer(&mut self) {
        if self.pms_without_an_answer.tabs.is_empty() {
            return;
        }
        let nothing_asked = gwt::bypass_notice::question().is_none();
        let mut waiting = std::mem::take(&mut self.pms_without_an_answer.tabs);
        let mut queued = false;
        waiting.retain(|tab_id| {
            let Some(root) = self.tab(tab_id).map(|tab| tab.project_root.clone()) else {
                return false;
            };
            let prefs =
                pm_registry::load_pm_prefs(&pm_registry::pm_prefs_path_for_repo_path(&root));
            let has_a_place = nothing_asked
                || prefs.is_ok_and(|prefs| {
                    let profile = prefs.settings.launch_profile_with_agent_defaults(&root);
                    pm_registry::project_manager_has_a_place(&root, &profile.agent_id)
                });
            if has_a_place && !self.pending_startup_pm_tabs.contains(tab_id) {
                self.pending_startup_pm_tabs.push(tab_id.clone());
                queued = true;
            }
            !has_a_place
        });
        self.pms_without_an_answer.tabs = waiting;
        if queued {
            self.queue_gui_slice_continue();
        }
    }

    /// clean-environment-bootstrap FR-003: a tool that is not there yet is a
    /// step still to take, not an error. It is said once, where the PM would
    /// be, and the PM starts after the step.
    fn hold_pm_until_its_tool_is_installed(
        &mut self,
        context: &super::ProjectContext,
        window_id: &str,
        tool: &gwt_agent::BuiltinAgentDescriptor,
    ) {
        if let Some(state) = self.project_state_mut(context) {
            state.pending_pm_launches.remove(window_id);
        }
        tracing::info!(
            project_root = %context.project_root.display(),
            tool = tool.display_name,
            "the Project Manager waits until its tool is installed"
        );
        let by_hand = tool
            .official_install_command()
            .map(|command| format!(" Or run `{command}` and choose Try again."))
            .unwrap_or_default();
        Self::record_pm_start_block(
            &context.project_root,
            pm_registry::PmStartBlockKind::LaunchFailed,
            format!(
                "{} is not installed on this computer. Install it under Tools and accounts, and the PM starts by itself.{by_hand}",
                tool.display_name
            ),
        );
        if !self.pm_tabs_without_a_tool.contains(&context.tab_id) {
            self.pm_tabs_without_a_tool.push(context.tab_id.to_string());
        }
    }

    /// clean-environment-bootstrap FR-002 and AC-007: start the PMs that waited
    /// for a tool this list shows as installed. Which tool a PM runs on can have
    /// changed since, so it is asked again. The start is the automatic one, so
    /// it honours the opt-out.
    pub(super) fn start_pms_whose_tool_is_installed(
        &mut self,
        tools: &[gwt::protocol::SupportedAgentView],
    ) {
        let mut waiting = std::mem::take(&mut self.pm_tabs_without_a_tool);
        let mut queued = false;
        waiting.retain(|tab_id| {
            let Some(root) = self.tab(tab_id).map(|tab| tab.project_root.clone()) else {
                return false;
            };
            let Ok(prefs) =
                pm_registry::load_pm_prefs(&pm_registry::pm_prefs_path_for_repo_path(&root))
            else {
                return true;
            };
            let profile = prefs.settings.launch_profile_with_agent_defaults(&root);
            let place = pm_registry::project_manager_place(&root, &profile.agent_id, None);
            let needed = super::agent_maintenance::catalog_tool(Some(&place.tool));
            if !tools
                .iter()
                .any(|tool| tool.installed && needed == Some(tool.id.as_str()))
            {
                return true;
            }
            if !self.pending_startup_pm_tabs.contains(tab_id) {
                tracing::info!(
                    project_root = %root.display(),
                    tool = %place.tool,
                    "PM ensure: its tool is installed now"
                );
                self.pending_startup_pm_tabs.push(tab_id.clone());
                queued = true;
            }
            false
        });
        self.pm_tabs_without_a_tool = waiting;
        if queued {
            self.queue_gui_slice_continue();
        }
    }

    /// Issue #8623: the automatic resume of the registered PM failed for a
    /// reason a retry cannot change — the saved Session lost its restore mark,
    /// has no conversation handle, or names no usable conversation account.
    /// Keeping the registration only makes every later automatic start resume
    /// it and fail the same way, so release it and let the caller take the
    /// Restart path: that resumes the saved conversation when the agent still
    /// can, and starts a new one when it cannot.
    ///
    /// A stale automatic restore is not a failure of the current PM. Re-read
    /// the current registration through the automatic gate, respecting opt-out.
    pub(super) fn pm_ensure_after_restore_refusal(
        &mut self,
        context: &super::ProjectContext,
        window_id: &str,
        detail: &str,
        refusal: Option<&super::RemoteRestoreRefusal>,
        feedback: Option<&super::RestoreLaunchFeedback>,
    ) -> Option<PmEnsureTrigger> {
        let feedback = feedback
            .filter(|feedback| feedback.origin == super::startup::RestoreOrigin::Automatic)?;
        // A tool that is not installed says nothing about the conversation,
        // which goes on once the tool is back.
        if pm_launch_refusal_is_transient(detail)
            || pm_place_may_be_taken(detail)
            || refusal.is_some_and(|refusal| refusal.retryable)
            || Self::missing_tool(detail).is_some()
        {
            return None;
        }
        // Nor does a question about its account. Where another one is free, the
        // PM goes on there.
        if gwt::bypass_notice::waits_for_the_answer(detail) {
            let prefs = pm_registry::pm_prefs_path_for_repo_path(&context.project_root);
            let another = pm_registry::load_pm_prefs(&prefs).is_ok_and(|prefs| {
                let root = &context.project_root;
                let profile = prefs.settings.launch_profile_with_agent_defaults(root);
                pm_registry::project_manager_has_a_place(root, &profile.agent_id)
            });
            if !another {
                return None;
            }
        }
        if refusal.is_some_and(|reason| {
            reason.code == "unregistered_pm"
                && reason.source_session_id == feedback.source_session_id
        }) {
            self.project_state_mut(context)?
                .pending_pm_launches
                .remove(window_id);
            return Some(PmEnsureTrigger::Automatic);
        }
        let prefs_path = pm_registry::pm_prefs_path_for_repo_path(&context.project_root);
        match pm_registry::deregister_pm(&prefs_path, &feedback.source_session_id) {
            Ok((_, true)) => {}
            Ok((_, false)) => return None,
            Err(error) => {
                tracing::warn!(%error, "failed to release an unresumable PM registration");
                return None;
            }
        }
        self.sync_pm_session_cache(&context.project_root, None);
        let restart_now = self.project_state_mut(context).is_none_or(|state| {
            state.pending_pm_launches.remove(window_id);
            let restarts = &mut state.pm_fallback_restarts;
            let restart_now = restarts.admit(Instant::now());
            restarts.deferred_source = (!restart_now).then(|| feedback.source_session_id.clone());
            restart_now
        });
        if !restart_now {
            tracing::warn!(
                project_root = %context.project_root.display(),
                session_id = %feedback.source_session_id,
                error = %Self::user_facing_launch_error_detail(detail),
                "the Project Manager keeps ending before it can be resumed; waiting before the next start"
            );
            if !self.pending_pm_launch_retry_tabs.contains(&context.tab_id) {
                self.pending_pm_launch_retry_tabs
                    .push(context.tab_id.to_string());
            }
            return None;
        }
        tracing::warn!(
            project_root = %context.project_root.display(),
            session_id = %feedback.source_session_id,
            error = %Self::user_facing_launch_error_detail(detail),
            "the registered Project Manager could not be resumed; restarting it"
        );
        Some(PmEnsureTrigger::Restart(Some(
            feedback.source_session_id.clone(),
        )))
    }

    pub(super) fn report_pm_launch_failure(
        &mut self,
        context: &super::ProjectContext,
        window_id: &str,
        detail: &str,
    ) {
        // Issue #7696: the launch has ended. Its Error window may stay open,
        // but it must not read as a PM launch still in flight, or the retry
        // below defers itself on every tick until a human closes that window.
        if let Some(state) = self.project_state_mut(context) {
            state.pending_pm_launches.remove(window_id);
            state.failed_pm_windows.insert(window_id.to_owned());
        }
        let raw = detail;
        let detail = Self::user_facing_launch_error_detail(detail);
        if self.pm_place_is_still_taken(context, raw) {
            tracing::info!(project_root = %context.project_root.display(), window_id, error = %raw,
                "the place of the Project Manager is still taken; looking again later");
            Self::record_pm_start_block(
                &context.project_root,
                pm_registry::PmStartBlockKind::LaunchFailed,
                detail,
            );
            return;
        }
        tracing::error!(
            project_root = %context.project_root.display(),
            window_id,
            error = %raw,
            "Project Manager failed to start; this project has no running PM"
        );
        Self::record_pm_start_block(
            &context.project_root,
            pm_registry::PmStartBlockKind::LaunchFailed,
            detail.clone(),
        );
        gwt::error_report::report_error_and_publish(
            gwt_core::error_ledger::ErrorKind::LaunchFailure,
            format!(
                "Project Manager failed to start; this project has no running PM: {detail}. {}",
                pm_registry::PmStartBlockKind::LaunchFailed.required_operation()
            ),
            gwt_core::error_ledger::ErrorTarget {
                window_id: Some(window_id.to_string()),
                project_root: Some(context.project_root.display().to_string()),
                ..Default::default()
            },
        );
    }

    /// Said once already: the later looks have nothing new to tell.
    pub(super) fn pm_place_is_still_taken(
        &self,
        context: &super::ProjectContext,
        detail: &str,
    ) -> bool {
        pm_place_may_be_taken(detail)
            && self
                .project_state(context)
                .is_some_and(|state| state.pm_place_looks.count > 1)
    }

    fn pm_fallback_restart_is_waiting(&self, tab_id: &str) -> bool {
        self.project_context(tab_id).is_some_and(|context| {
            self.project_state(&context)
                .is_some_and(|state| state.pm_fallback_restarts.is_waiting(Instant::now()))
        })
    }

    /// How a queued PM tab starts: the Restart that had to wait, once its wait is
    /// over, or an ordinary automatic start.
    pub(crate) fn queued_pm_ensure_trigger(&mut self, tab_id: &str) -> PmEnsureTrigger {
        if self.pm_fallback_restart_is_waiting(tab_id) {
            return PmEnsureTrigger::Automatic;
        }
        let Some(context) = self.project_context(tab_id) else {
            return PmEnsureTrigger::Automatic;
        };
        let Some(state) = self.project_state_mut(&context) else {
            return PmEnsureTrigger::Automatic;
        };
        let restarts = &mut state.pm_fallback_restarts;
        let answered = std::mem::take(&mut restarts.after_an_answer);
        match restarts.deferred_source.take() {
            Some(source) => PmEnsureTrigger::Restart(Some(source)),
            None if answered => PmEnsureTrigger::Explicit,
            None => PmEnsureTrigger::Automatic,
        }
    }

    /// Issue #7664: queue the automatic PM ensure again for every tab whose
    /// PM launch was refused for a transient capacity reason. Each refusal
    /// earns one retry; a new transient refusal queues the next one. A closed
    /// tab or an already-live PM is dropped, and a PM launch still in flight
    /// keeps its tab for the next tick.
    pub(crate) fn retry_transient_pm_launch_failures(&mut self) {
        self.start_pms_that_need_no_answer();
        let tabs = std::mem::take(&mut self.pending_pm_launch_retry_tabs);
        let mut queued = false;
        for tab_id in tabs {
            let Some(root) = self.tab(&tab_id).map(|tab| tab.project_root.clone()) else {
                continue;
            };
            if self.pm_fallback_restart_is_waiting(&tab_id)
                || self.project_state_for_root(&root).is_some_and(|state| {
                    self.starts_a_pm(state)
                        || state
                            .pending_pm_launches
                            .values()
                            .any(|pending| pending == &root)
                })
            {
                self.pending_pm_launch_retry_tabs.push(tab_id);
                continue;
            }
            let prefs =
                pm_registry::load_pm_prefs(&pm_registry::pm_prefs_path_for_repo_path(&root)).ok();
            let live = prefs
                .as_ref()
                .and_then(|prefs| prefs.registration.as_ref())
                .is_some_and(|registration| {
                    self.live_pm_window_id(&registration.session_id).is_some()
                });
            if live {
                // It can have come back without this wait.
                if let Some(state) = self.project_state_for_root_mut(&root) {
                    state.pm_start_waits_until = None;
                    state.pm_to_bring_back = None;
                    state.pm_place_looks = Default::default();
                }
                Self::forget_that_the_last_pm_runs(&root);
                continue;
            }
            if self.pending_startup_pm_tabs.contains(&tab_id) {
                continue;
            }
            if self
                .project_state_for_root(&root)
                .is_some_and(|state| state.pm_place_looks.is_waiting(Instant::now()))
            {
                self.pending_pm_launch_retry_tabs.push(tab_id);
                continue;
            }
            // Its wait after a crash is not over.
            let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds();
            let waits = prefs
                .as_ref()
                .filter(|prefs| self.pm_starts_by_itself(&root, prefs))
                .and_then(|prefs| prefs.registration.as_ref())
                .is_some_and(|registration| !pm_registry::pm_respawn_allowed(registration, &now));
            if waits {
                self.pending_pm_launch_retry_tabs.push(tab_id);
                continue;
            }
            // Another account can have room before the time that was named, and
            // that time can move.
            if self.pm_start_waits(&root).is_some() {
                // Turned off since, it is not started any more.
                let start = prefs
                    .filter(|prefs| self.pm_starts_by_itself(&root, prefs))
                    .map(|prefs| self.pm_start_now(&root, &prefs));
                if let Some(pm_registry::ProjectManagerStart::WaitsUntil(until)) = start {
                    if let Some(state) = self.project_state_for_root_mut(&root) {
                        state.pm_start_waits_until = Some(until);
                    }
                    self.pending_pm_launch_retry_tabs.push(tab_id);
                    continue;
                }
            }
            tracing::info!(
                project_root = %root.display(),
                "PM ensure: retrying after a start that had to wait"
            );
            self.pending_startup_pm_tabs.push(tab_id);
            queued = true;
        }
        if queued {
            self.queue_gui_slice_continue();
        }
    }

    /// Whether the automatic start of this PM waits for an agent update. The
    /// saved conversation goes on in the tool it runs on; a new one chooses its
    /// tool later, in [`Self::spawn_prepared_pm_agent`].
    pub(super) fn pm_start_waits_for_update(&mut self, tab_id: &str) -> bool {
        if !self.agent_maintenance.busy {
            return false;
        }
        let waits = self.every_start_waits_for_agent_updates()
            || self
                .tab(tab_id)
                .map(|tab| pm_registry::pm_prefs_path_for_repo_path(&tab.project_root))
                .and_then(|path| pm_registry::load_pm_prefs(&path).ok())
                .and_then(|prefs| prefs.registration)
                .is_some_and(|registration| {
                    self.start_waits_for_agent_update(Some(&registration.agent_id))
                });
        if waits {
            self.hold_pm_for_agent_update(tab_id);
        }
        waits
    }

    /// Drop a recorded block once the gate reaches a live, resumed, or
    /// spawning PM, so it never outlives its cause.
    fn clear_pm_start_block(project_root: &Path) {
        let prefs_path = pm_registry::pm_prefs_path_for_repo_path(project_root);
        if let Err(error) = pm_registry::clear_pm_start_block(&prefs_path) {
            tracing::warn!(%error, "failed to clear the PM start block");
        }
    }

    // The same evidence that protects an accepted restart from a duplicate.
    pub(super) fn pm_start_in_flight(&self, context: &super::ProjectContext) -> bool {
        self.project_state(context)
            .is_some_and(|state| self.starts_a_pm(state))
    }

    pub(super) fn starts_a_pm(&self, state: &super::ProjectRuntimeState) -> bool {
        let project_root = &state.context.project_root;
        state
            .pending_pm_worktree_preparations
            .contains(project_root)
            || state.pending_pm_launches.iter().any(|(window_id, root)| {
                root == project_root
                    && self
                        .pending_launch_completions
                        .get(window_id)
                        .is_some_and(|launch| {
                            launch.launch_in_flight && launch.current.load(Ordering::Acquire)
                        })
            })
    }

    /// Apply the GUI's current launch state at publication, including delayed
    /// roster and hydration replies. Never promote a stale registration.
    pub(super) fn project_pm_starting(
        &self,
        context: &super::ProjectContext,
        event: &mut BackendEvent,
    ) {
        if let BackendEvent::PmStatus {
            project_key,
            available: true,
            is_running: false,
            start_block: None,
            is_starting,
            ..
        } = event
        {
            *is_starting =
                project_key == context.project_key.as_str() && self.pm_start_in_flight(context);
        }
    }

    /// Capture only the current project's proven live registration before an async Read.
    pub(super) fn pm_status_read_capture(
        &self,
        context: &super::ProjectContext,
    ) -> Option<(PathBuf, Option<PmRegistration>)> {
        let root = self.pm_project_root(context)?;
        let running = pm_registry::load_pm_prefs(&pm_registry::pm_prefs_path_for_repo_path(&root))
            .ok()
            .and_then(|prefs| prefs.registration)
            .filter(|registration| {
                self.live_pm_for_tab(&context.tab_id, &registration.session_id)
                    .is_some()
            });
        Some((root, running))
    }

    /// Issue #7869 AC-1: the PM settings snapshot for one hydrating client.
    /// The snapshot takes the PM prefs and Agent registry locks, which a
    /// daemon worker may hold, so it is read off the GUI event loop and
    /// published under the same epoch fence as Agent roster reads. A resend
    /// while the read runs joins it (AC-2).
    pub(crate) fn pm_status_reply_events(
        &self,
        context: &super::ProjectContext,
        client_id: &str,
    ) -> Vec<OutboundEvent> {
        let Some((root, running)) = self.pm_status_read_capture(context) else {
            return vec![OutboundEvent::reply(
                client_id,
                self.pm_status_event(context),
            )];
        };
        let Some(pm_status_epoch) = self.project_state_for_tab(&context.tab_id).map(|state| {
            (
                state.context.clone(),
                state.pm_status_epoch.load(Ordering::SeqCst),
            )
        }) else {
            return Vec::new();
        };
        let key = format!("pm-status\0{client_id}\0{}", context.project_key);
        let reads = self.coalesced_reads.clone();
        if !reads.begin(&key) {
            return Vec::new();
        }
        let worker_key = key.clone();
        let worker_reads = reads.clone();
        let sessions_dir = self.sessions_dir.clone();
        let proxy = self.proxy.clone();
        let reply_to = client_id.to_string();
        let worker_context = context.clone();
        // Issue #8639 AC-3: a first PM status that arrives late must be
        // explainable from the log — queued behind other work, or reading
        // under the PM and registry locks a daemon worker holds.
        let requested = std::time::Instant::now();
        let spawned = self.blocking_tasks.try_spawn(move || {
            let queue_wait_ms = requested.elapsed().as_millis();
            worker_reads.run(&worker_key, || {
                let read_started = std::time::Instant::now();
                let status = pm_status_from_launch_prefs(
                    &sessions_dir,
                    &root,
                    &pm_registry::PmPrefs::default(),
                    running.as_ref(),
                );
                tracing::info!(
                    client_id = %reply_to,
                    queue_wait_ms,
                    read_ms = read_started.elapsed().as_millis(),
                    "PM status reply prepared"
                );
                let mut events = vec![OutboundEvent::reply(&reply_to, status)];
                match pm_registry::take_pm_settings_migration_notice(&root) {
                    Ok(Some(message)) => events.push(OutboundEvent::reply(
                        &reply_to,
                        BackendEvent::SchedulerToast {
                            host_notice: false,
                            notification_transition: None,
                            notification_transition_id: None,
                            level: "info".into(),
                            message,
                            issue_number: None,
                        },
                    )),
                    Ok(None) => {}
                    Err(error) => tracing::warn!(%error, "could not publish PM settings migration"),
                }
                proxy.send(UserEvent::AgentRosterDispatchPrepared {
                    context: worker_context.clone(),
                    pm_status_epoch: Some(pm_status_epoch.clone()),
                    events,
                });
            });
        });
        if let Err(error) = spawned {
            reads.abandon(&key);
            tracing::warn!(%error, "could not read the PM status for a hydrating client");
        }
        Vec::new()
    }

    /// SPEC-3431 FR-026: the PM settings snapshot for the active project tab.
    ///
    /// A non-Git or missing active tab produces an explicit unavailable
    /// snapshot. Shared Settings windows can outlive a project tab, so silence
    /// would leak the previous project's values into the new scope.
    pub(crate) fn pm_status_event(&self, context: &super::ProjectContext) -> BackendEvent {
        let Some(project_root) = self.pm_project_root(context) else {
            let loop_interval_secs = pm_registry::PM_LOOP_INTERVAL_DEFAULT_SECS;
            return BackendEvent::PmStatus {
                project_key: context.project_key.to_string(),
                configured_member_id: None,
                configured_member_name: None,
                running_member_id: None,
                running_session_id: None,
                roster_revision_decimal: None,
                profile_revision: None,
                available: false,
                auto_start: true,
                paused: false,
                loop_interval_secs,
                loop_interval_secs_decimal: loop_interval_secs.to_string(),
                agent_options: Vec::new(),
                configured_agent_id: String::new(),
                configured_model: None,
                configured_reasoning: None,
                configured_codex_speed: None,
                configured_fast_mode: None,
                running_agent_id: None,
                running_model: None,
                running_reasoning: None,
                is_running: false,
                is_starting: false,
                // No project in scope, so there is no store to have blocked.
                start_block: None,
            };
        };
        let prefs_path = pm_registry::pm_prefs_path_for_repo_path(&project_root);
        let prefs = pm_registry::load_pm_prefs(&prefs_path).unwrap_or_default();
        // Liveness is the pane registry's answer, not the file's: a
        // registration whose pane is gone is a stale record, and reporting it
        // as running would make the panel offer a restart for nothing.
        let running = prefs.registration.as_ref().filter(|registration| {
            self.live_pm_for_tab(&context.tab_id, &registration.session_id)
                .is_some()
        });
        let mut status =
            pm_status_from_launch_prefs(&self.sessions_dir, &project_root, &prefs, running);
        self.project_pm_starting(context, &mut status);
        status
    }

    /// The PM settings snapshot as a broadcast, for the call sites that change
    /// PM state. Every PM state transition must pass through here — the panel
    /// has no other source of truth, so a silent transition leaves it stale.
    pub(crate) fn pm_status_broadcast_events(
        &self,
        context: &super::ProjectContext,
    ) -> Vec<OutboundEvent> {
        if self.project_context_is_current(context) {
            if let Some(state) = self.project_state_for_tab(&context.tab_id) {
                state.pm_status_epoch.fetch_add(1, Ordering::SeqCst);
            }
        }
        vec![OutboundEvent::project(
            context.project_key.clone(),
            self.pm_status_event(context),
        )]
    }

    pub(super) fn pm_repair_events(
        &self,
        context: &super::ProjectContext,
        client_id: &crate::ClientId,
        project_key: String,
        change: Option<(String, Option<String>)>,
    ) -> Vec<OutboundEvent> {
        let refuse = |message: &str| {
            vec![OutboundEvent::reply(
                client_id,
                BackendEvent::PmRepair {
                    project_key: context.project_key.to_string(),
                    state: Default::default(),
                    error: Some(message.into()),
                    saved: false,
                },
            )]
        };
        let Some(root) = self
            .pm_project_root(context)
            .filter(|_| project_key == context.project_key.as_str())
        else {
            return refuse("The active project changed. Reopen Agents and try again.");
        };
        if self.project_state(context).is_some_and(|s| {
            s.pending_pm_worktree_preparations.contains(&root)
                || s.pending_pm_launches
                    .values()
                    .any(|pending| pending == &root)
        }) {
            return refuse("The Project Manager is starting. Wait for startup to finish.");
        }
        let sessions = self.sessions_dir.clone();
        let context = context.clone();
        let proxy = self.proxy.clone();
        let reply_to = client_id.clone();
        let spawned = self.blocking_tasks.try_spawn(move || {
            let writing = change.is_some();
            let result = match change {
                None => gwt::agent_registry::pm_repair_state(&root, &sessions),
                Some((revision, session)) => gwt::agent_registry::repair_pm_registration(
                    &root,
                    &sessions,
                    &revision,
                    session.as_deref(),
                )
                .map(|()| Default::default()),
            };
            let error = result.as_ref().err().map(ToString::to_string);
            proxy.send(UserEvent::PmRepairPrepared {
                context,
                client_id: reply_to,
                event: BackendEvent::PmRepair {
                    project_key,
                    saved: writing && result.is_ok(),
                    state: result.unwrap_or_default(),
                    error,
                },
            });
        });
        if spawned.is_err() {
            return refuse("The project is busy. Try again.");
        }
        Vec::new()
    }

    pub(crate) fn pm_repair_prepared_events(
        &mut self,
        context: &super::ProjectContext,
        client_id: &crate::ClientId,
        event: BackendEvent,
    ) -> Vec<OutboundEvent> {
        if !self.project_context_is_current(context) {
            return Vec::new();
        }
        let saved = matches!(event, BackendEvent::PmRepair { saved: true, .. });
        let mut events = vec![OutboundEvent::reply(client_id, event)];
        if saved {
            let path = pm_registry::pm_prefs_path_for_repo_path(&context.project_root);
            if let Ok(prefs) = pm_registry::load_pm_prefs(&path) {
                self.sync_pm_session_cache(&context.project_root, prefs.registration.as_ref());
            }
            events.extend(self.pm_status_broadcast_events(context));
            self.refresh_agent_roster_for_project(context);
        }
        events
    }

    pub(super) fn pm_project_root(&self, context: &super::ProjectContext) -> Option<PathBuf> {
        if !self.project_context_is_current(context) {
            return None;
        }
        self.tab(&context.tab_id)
            .filter(|tab| tab.kind == gwt::ProjectKind::Git)
            .map(|tab| tab.project_root.clone())
    }

    /// SPEC-3431 FR-026/FR-002: persist the auto-start opt-out.
    ///
    /// Deliberately does not touch the running pane. The flag decides whether
    /// opening the project starts a PM; treating it as a stop switch would end
    /// a conversation the user only meant to stop auto-starting next time.
    pub(crate) fn set_pm_auto_start_events(
        &mut self,
        context: &super::ProjectContext,
        enabled: bool,
    ) -> Vec<OutboundEvent> {
        let Some(project_root) = self.pm_project_root(context) else {
            return Vec::new();
        };
        if let Err(error) = pm_registry::set_pm_auto_start(&project_root, enabled) {
            tracing::warn!(%error, "failed to persist the PM auto-start setting");
            return Vec::new();
        }
        if let Some(state) = self.project_state_mut(context).filter(|_| !enabled) {
            state.pm_to_bring_back = None;
            Self::forget_that_the_last_pm_runs(&project_root);
        }
        self.pm_status_broadcast_events(context)
    }

    pub(crate) fn set_pm_paused_events(
        &mut self,
        context: &super::ProjectContext,
        paused: bool,
    ) -> Vec<OutboundEvent> {
        let Some(project_root) = self.pm_project_root(context) else {
            return Vec::new();
        };
        if let Err(error) = pm_registry::set_pm_paused(&project_root, paused) {
            tracing::warn!(%error, "failed to persist the PM pause setting");
            return Vec::new();
        }
        self.pm_status_broadcast_events(context)
    }

    /// SPEC-3431 FR-132: persist the machine's resident-loop interval.
    ///
    /// Reject before resolving or opening the preferences file so an invalid
    /// wire value cannot enter the shared read-modify-write path. A committed
    /// write changes only the interval; the live PM and its registration keep
    /// running and reload the preference on their next loop/wake evaluation.
    pub(crate) fn set_pm_loop_interval_events(
        &mut self,
        context: &super::ProjectContext,
        loop_interval_secs: u64,
    ) -> Vec<OutboundEvent> {
        if loop_interval_secs < pm_registry::PM_LOOP_INTERVAL_MIN_SECS {
            tracing::warn!(
                loop_interval_secs,
                minimum = pm_registry::PM_LOOP_INTERVAL_MIN_SECS,
                "rejected PM loop interval below the minimum"
            );
            return Vec::new();
        }
        let Some(project_root) = self.pm_project_root(context) else {
            return Vec::new();
        };
        let prefs_path = pm_registry::pm_prefs_path_for_repo_path(&project_root);
        if let Err(error) = pm_registry::mutate_pm_prefs(&prefs_path, |prefs| {
            prefs.settings.loop_interval_secs = loop_interval_secs;
        }) {
            tracing::warn!(%error, "failed to persist the PM loop interval");
            return Vec::new();
        }
        self.pm_status_broadcast_events(context)
    }

    /// SPEC-3431 FR-026: persist what the next PM start runs as.
    ///
    /// An agent without a managed `gwt-pm` skills mirror is refused rather than
    /// stored: `PmSettings::launch_profile_or_default` would silently fall back
    /// at launch time, leaving the panel claiming a configuration the PM never
    /// actually uses. The running pane is untouched — applying the change is
    /// [`Self::restart_pm_agent_events`].
    pub(super) fn set_pm_launch_profile_events(
        &mut self,
        context: &super::ProjectContext,
        client_id: &crate::ClientId,
        edit: PmProfileEdit,
    ) -> Vec<OutboundEvent> {
        let PmProfileEdit {
            project_key,
            member_id,
            request_id,
            expected_profile_revision,
            profile,
        } = edit;
        let root = self.pm_project_root(context);
        let qualified = project_key.as_deref() == Some(context.project_key.as_str())
            && member_id.as_deref().is_some_and(|id| !id.is_empty())
            && request_id
                .as_deref()
                .is_some_and(|id| !id.trim().is_empty())
            && expected_profile_revision
                .as_deref()
                .is_some_and(|revision| !revision.is_empty());
        let result = if qualified {
            root.as_ref()
                .ok_or_else(|| {
                    std::io::Error::other("The current PM project is unavailable; reload")
                })
                .and_then(|root| {
                    pm_registry::set_selected_pm_profile(
                        root,
                        member_id.as_deref().expect("qualified"),
                        expected_profile_revision.as_deref().expect("qualified"),
                        profile,
                    )
                })
        } else {
            Err(std::io::Error::other("Load the current configured PM and profile before saving; project, member, request and profile preconditions are required"))
        };
        let success = result.is_ok();
        let error = result.as_ref().err().map(ToString::to_string);
        // Even failures may carry a trustworthy current profile, never another selected member's.
        let snapshot = match result {
            Ok(prefs) => Some(prefs),
            Err(_) => root
                .as_ref()
                .zip(member_id.as_deref())
                .and_then(|(root, member)| {
                    pm_registry::selected_pm_profile_snapshot(root, member).ok()
                }),
        };
        let event = BackendEvent::PmLaunchProfileResult {
            project_key: context.project_key.to_string(),
            member_id,
            request_id,
            success,
            field: error.as_ref().map(|_| "profile".into()),
            message: error,
            retryable: !success,
            profile_revision: snapshot.as_ref().map(pm_registry::pm_profile_revision),
            profile: snapshot
                .as_ref()
                .map(|prefs| prefs.settings.launch_profile_or_default()),
        };
        let mut events = vec![OutboundEvent::reply(client_id, event)];
        events.extend(self.pm_status_broadcast_events(context));
        events
    }

    /// SPEC-3431 FR-026: apply the configured profile by restarting the PM.
    ///
    /// Deregisters first, on purpose: the close path treats a registered PM's
    /// close as an intentional stop and reaps a clean PM worktree with it
    /// (T-016). A restart is not a stop — the worktree holds the PM's own
    /// notes — so clearing the registration up front makes that reap a no-op
    /// and leaves the worktree for the successor.
    pub(crate) fn restart_pm_agent_events(
        &mut self,
        context: &super::ProjectContext,
        client_id: &crate::ClientId,
        new_conversation: bool,
    ) -> Vec<OutboundEvent> {
        self.restart_pm(context, new_conversation)
            .unwrap_or_else(|reason| {
                vec![OutboundEvent::reply(
                    client_id,
                    restart_rejected(context.project_key.as_str(), &reason),
                )]
            })
    }

    /// Issue #9052 (launch-resolver FR-026): between two replies, take the
    /// Project Manager off a contract with little left, or a tool that already
    /// answers with a smaller model, while another place can take it.
    pub(super) fn move_pm_off_its_limit(
        &mut self,
        project_root: &Path,
    ) -> Option<Vec<OutboundEvent>> {
        let prefs =
            pm_registry::load_pm_prefs(&pm_registry::pm_prefs_path_for_repo_path(project_root))
                .ok()?;
        let registration = prefs.registration.as_ref()?;
        let stopped = self
            .live_pm_window_id(&registration.session_id)
            .and_then(|window| self.window_quota_wait(&window));
        if let Some(limit) = stopped {
            gwt::conversation_move::note_limit(
                &registration.session_id,
                limit.returns_at,
                gwt_core::timestamp::UtcTimestamp::now(),
            );
        }
        let running = Self::pm_runs_on(&self.sessions_dir, &registration.session_id)?;
        let (next, one_more_reply) = pm_registry::project_manager_next_place(
            project_root,
            &prefs.settings.launch_profile_or_default().agent_id,
            &running,
        )?;
        // One that starts over there writes down what the next one has to know
        // while this contract can still answer.
        let session = Self::saved_session(&self.sessions_dir, &registration.session_id)?;
        if one_more_reply
            && conversation_move(&session, &next.tool, next.account.as_deref(), next.left)
                == ConversationMove::StartOver
            && !gwt::conversation_move::may_end(
                &registration.session_id,
                gwt_core::timestamp::UtcTimestamp::now(),
            )
        {
            return None;
        }
        let context = self.project_context_for_root(project_root)?;
        tracing::info!(
            from = %running.tool,
            to = %next.tool,
            lowered = running.lowered,
            "the Project Manager moves before its usage limit stops it"
        );
        match self.restart_pm(&context, false) {
            Ok(events) => Some(events),
            Err(reason) => {
                tracing::warn!(reason, "the Project Manager could not move");
                None
            }
        }
    }

    fn saved_session(sessions: &Path, id: &str) -> Option<gwt_agent::Session> {
        gwt_agent::Session::load(&sessions.join(format!("{id}.toml"))).ok()
    }

    /// Where the saved Session of a Project Manager ran.
    fn pm_runs_on(sessions: &Path, session_id: &str) -> Option<pm_registry::ProjectManagerRuns> {
        let session = Self::saved_session(sessions, session_id)?;
        Some(pm_registry::ProjectManagerRuns {
            tool: session.agent_id.command().to_string(),
            account: session.execution_account.map(|account| account.account_id),
            // One that stands at its limit cannot answer at all.
            lowered: session
                .model_substitution
                .is_some_and(|substitution| substitution.used.is_some())
                || gwt::conversation_move::is_at_limit(
                    session_id,
                    gwt_core::timestamp::UtcTimestamp::now(),
                ),
        })
    }

    pub(super) fn restart_pm(
        &mut self,
        context: &super::ProjectContext,
        new_conversation: bool,
    ) -> Result<Vec<OutboundEvent>, String> {
        let refuse = |reason: &str| Err(reason.to_string());
        let Some(project_root) = self.pm_project_root(context) else {
            return refuse("The active project changed. Reopen Agents and try again.");
        };
        let tab_id = context.tab_id.clone();
        if self.tab(&tab_id).is_some_and(|tab| tab.migration_pending) {
            return refuse("Finish the project migration and reopen the project.");
        }
        // Restart clears registration before preparing the worktree. A second
        // click cannot change the queued choice or the owner's accepted draft.
        if self.pm_start_in_flight(context) {
            return refuse("The Project Manager is already starting. Wait for startup to finish and try again.");
        }
        if let Err(reason) = self.project_execution_admission(context, &["pm".into()]) {
            return refuse(&format!(
                "{reason} Check that the project is started before retrying."
            ));
        }
        let prefs_path = pm_registry::pm_prefs_path_for_repo_path(&project_root);
        let registration = match pm_registry::load_pm_prefs(&prefs_path) {
            // Its successor would be refused, with the conversation given up.
            Ok(prefs) if self.the_last_pm_still_runs(&prefs) => {
                // A look that is still to come starts no PM that nobody waits for.
                let waits = self.pending_pm_launch_retry_tabs.contains(&tab_id)
                    && self.pm_starts_by_itself(&project_root, &prefs);
                if !new_conversation && !waits {
                    self.wait_for_the_last_pm_to_end(context, &prefs);
                }
                return refuse(THE_LAST_PM_STILL_RUNS);
            }
            Ok(prefs) => prefs.registration,
            Err(error) => {
                return refuse(&format!(
                    "Cannot read PM settings: {error}. Reload Agents and retry."
                ))
            }
        };
        let mut events = Vec::new();
        // An earlier restart can have released the registration and failed.
        let mut restart_source = self
            .project_state(context)
            .filter(|_| !new_conversation)
            .and_then(|state| state.pm_fallback_restarts.left_behind())
            .map(str::to_string);
        match pm_registry::pending_pm_review(&prefs_path) {
            Ok(Some(review)) if new_conversation && registration.is_none() => {
                if let Err(error) = pm_registry::set_aside_pm_review(&prefs_path, &review) {
                    return refuse(&format!("Cannot set aside the unverified registration: {error}. Reopen Agents and retry."));
                }
            }
            Ok(Some(_)) => {
                return refuse(
                    "Choose the conversation again in Settings, under PM, before restarting.",
                )
            }
            Err(error) => {
                return refuse(&format!(
                    "Cannot check PM registration: {error}. Reopen Agents and retry."
                ))
            }
            Ok(None) => {}
        }
        if let Some(registration) = registration {
            if let Err(error) = self
                .check_pm_window_owner(&tab_id, &registration.session_id)
                .and_then(|()| {
                    gwt::agent_registry::take_pm_for_restart(
                        &project_root,
                        &self.sessions_dir,
                        &registration,
                    )
                })
            {
                return refuse(&format!("Cannot clear PM registration: {error} Choose the conversation again in Settings, under PM, before retrying."));
            }
            self.sync_pm_session_cache(&project_root, None);
            if let Some(window_id) = self.live_pm_window_id(&registration.session_id) {
                events.extend(self.close_window_events(&window_id));
            }
            if !new_conversation {
                restart_source = Some(registration.session_id);
            }
        }
        let trigger = if new_conversation {
            PmEnsureTrigger::StartOver
        } else {
            PmEnsureTrigger::Restart(restart_source)
        };
        // The ensure gate broadcasts the post-restart pm_status itself, so the
        // panel is refreshed exactly once rather than twice per restart.
        events.extend(self.ensure_pm_agent_for_tab(&tab_id, trigger));
        Ok(events)
    }

    /// SPEC-3431 T-093 (FR-012): decide whether this inbox snapshot must wake
    /// the resident PM, using `now` as the quiet-loop clock.
    ///
    /// The first snapshot per project is a baseline — GUI startup must not
    /// replay a long-lived backlog as if it just happened. After that, a
    /// signal never seen before wakes the PM iff the Monitor is enabled, a
    /// registered PM pane is live, and the resident loop has gone quiet.
    /// A delta suppressed only by an active loop or a busy PM pane (Issue
    /// #4258) is retained (not consumed), so a loop that dies inside its
    /// floor is still revived by the next snapshot and a turn in progress
    /// gets the accumulated signals once it is Idle; every other outcome
    /// consumes the delta.
    pub(crate) fn pm_wake_decision_at(
        &mut self,
        project_root: &Path,
        inbox: &[gwt::SchedulerInboxItem],
        now: &str,
    ) -> Option<PmWakeDecision> {
        let context = self.project_context_for_root(project_root)?;
        let prefs_path = pm_registry::pm_prefs_path_for_repo_path(project_root);
        let prefs = pm_registry::load_pm_prefs(&prefs_path).ok()?;
        if prefs.settings.paused {
            return None;
        }
        if self.retry_held_pm_wake(project_root) {
            return None;
        }
        if self
            .project_state(&context)?
            .pm_agent_idle_wakes
            .delivery_in_flight
            .is_some()
        {
            return None;
        }
        let mut signals = pm_wake_signals(inbox);
        signals.extend(self.project_state(&context)?.question_premises.signals());
        let Some(seen) = self.project_state(&context)?.pm_wake_seen.get(project_root) else {
            self.project_state_mut(&context)?
                .pm_wake_seen
                .insert(project_root.to_path_buf(), signals);
            return None;
        };
        let fresh: Vec<String> = signals.difference(seen).cloned().collect();
        if fresh.is_empty() {
            self.project_state_mut(&context)?
                .pm_wake_seen
                .insert(project_root.to_path_buf(), signals);
            return None;
        }
        // Monitor off = the user parked the project (the Stop-gate driver's
        // rule). Consume the delta: re-enabling is a GUI action with a human
        // present, not a moment to replay stale news.
        let monitor_prefs_path = gwt::scheduler_prefs_path_for_repo_path(project_root);
        let monitor_enabled = gwt::load_scheduler_prefs(&monitor_prefs_path)
            .map(|prefs| prefs.enabled)
            .unwrap_or(false);
        if !monitor_enabled {
            self.project_state_mut(&context)?
                .pm_wake_seen
                .insert(project_root.to_path_buf(), signals);
            return None;
        }
        let Some(registration) = prefs.registration else {
            // No PM to wake; a later PM start reads status in its bootstrap.
            self.project_state_mut(&context)?
                .pm_wake_seen
                .insert(project_root.to_path_buf(), signals);
            return None;
        };
        let Some(window_id) = self.live_pm_for_tab(&context.tab_id, &registration.session_id)
        else {
            // A dead PM is the crash-resume path's job, never the wake's.
            self.project_state_mut(&context)?
                .pm_wake_seen
                .insert(project_root.to_path_buf(), signals);
            return None;
        };
        let interval_secs = prefs.settings.loop_interval_secs_clamped();
        let loop_path = pm_registry::pm_loop_state_path_for_repo_path(project_root);
        let loop_state = pm_registry::load_pm_loop_state(&loop_path).unwrap_or_default();
        if !pm_wake_loop_is_quiet(&loop_state, interval_secs, now)
            || self.pm_wake_pane_is_busy(&window_id, &loop_state, interval_secs, now)
        {
            // Actively looping or mid-turn: its own next cycle reconciles
            // this. Keep the delta so a floor-stopped loop is revived by the
            // next snapshot.
            return None;
        }
        self.project_state_mut(&context)?
            .pm_wake_seen
            .insert(project_root.to_path_buf(), signals);
        // The stamp keeps the periodic wake from stacking a second prompt in
        // the same window.
        let wake_id = Some(uuid::Uuid::new_v4().to_string());
        if let Err(error) = pm_registry::save_pm_loop_state(
            &loop_path,
            &pm_registry::PmLoopState {
                last_wake_at: Some(now.to_string()),
                last_wake_id: wake_id.clone(),
                in_round: true,
                ..pm_registry::PmLoopState::default()
            },
        ) {
            tracing::warn!(%error, "PM wake could not be recorded");
            return None;
        }
        let mut reasons = fresh;
        reasons.truncate(5);
        Some(PmWakeDecision {
            periodic_input: None,
            project_root: project_root.to_path_buf(),
            wake_id,
            window_id,
            unconfirmed: false,
            idle_notifications: Default::default(),
            prompt: format!(
                "{}{}). Reconcile now: fresh \
                 `issue.monitor.status`, triage new items, inventory PRs with `pr.list` \
                 (stale/SUPERSEDED/owner-closed rows: digest, never auto-close). \
                 {PM_REQUEST_TASK_WAKE_CLAUSE} {PM_STEERING_WAKE_CLAUSE} {PM_GWTD_EXECUTION_WAKE_CLAUSE} \
                 {PM_CYCLE_REPORTING_CLAUSE}\r",
                pm_registry::PM_ACTIVITY_WAKE_PREFIX,
                reasons.join(", "),
            ),
        })
    }

    fn pm_agent_early_stop(&self, window_id: &str, current: WindowProcessStatus) -> Option<&str> {
        if matches!(
            current,
            WindowProcessStatus::Waiting | WindowProcessStatus::Idle
        ) {
            if let Some(reason) = self.window_early_stops.get(window_id) {
                return Some(reason);
            }
        }
        if current != WindowProcessStatus::Waiting
            || self.window_approval_waiting.contains_key(window_id)
            || self.provider_quota_holds.contains_key(window_id)
        {
            return None;
        }
        self.provider_api_error_holds
            .get(window_id)
            .filter(|error| error.is_codex_at_capacity() || error.is_codex_interrupted())
            .map(|error| error.summary.as_str())
    }

    /// Keep why the turn of `window_id` ended. A new reason comes from a turn
    /// that ran, also when the pane read as waiting before the reason came.
    pub(super) fn observe_early_stop(&mut self, window_id: &str, reason: Option<String>) {
        let Some(reason) = reason else {
            self.window_early_stops.remove(window_id);
            return;
        };
        let before = self
            .window_early_stops
            .insert(window_id.to_string(), reason.clone());
        if before.as_ref() == Some(&reason) {
            return;
        }
        let context = self
            .window_lookup
            .get(window_id)
            .and_then(|address| self.project_context(&address.tab_id));
        if let Some(state) = context.and_then(|context| self.project_state_mut(&context)) {
            state
                .pm_agent_idle_wakes
                .running
                .insert(window_id.to_string());
        }
    }

    /// Observe the final composed edge, after approval and quota overlays.
    /// Arm only on an observed running hook; the launch-time Running placeholder
    /// followed by SessionStart is not a finished Agent turn.
    pub(super) fn observe_pm_agent_idle_transition(
        &mut self,
        window_id: &str,
        current: WindowProcessStatus,
    ) {
        let Some(address) = self.window_lookup.get(window_id) else {
            return;
        };
        let Some(tab) = self.tab(&address.tab_id) else {
            return;
        };
        let Some(window) = tab.workspace.window(&address.raw_id) else {
            return;
        };
        let context = self.project_context_for_root(&tab.project_root);
        let observed_running = current == WindowProcessStatus::Running
            && self.window_hook_states.get(window_id) == Some(&WindowProcessStatus::Running);
        let early_stop = self.pm_agent_early_stop(window_id, current);
        let needs_wake = current == WindowProcessStatus::Idle || early_stop.is_some();
        let notice = (window.preset == WindowPreset::Agent && needs_wake).then(|| IdleNotice {
            label: idle_label(window, early_stop, None),
            again: false,
        });
        let Some(context) = context else { return };
        let wake_tasks = self.blocking_tasks.clone();
        let Some(state) = self.project_state_mut(&context) else {
            return;
        };
        if current != WindowProcessStatus::Idle {
            if let Some(delivery) = &state.pm_agent_idle_wakes.delivery_in_flight {
                if delivery.window_id == window_id {
                    delivery.cancel(&wake_tasks);
                }
            }
        }
        let was_running = state.pm_agent_idle_wakes.running.remove(window_id);
        if observed_running {
            state
                .pm_agent_idle_wakes
                .running
                .insert(window_id.to_string());
        }
        if !needs_wake {
            state.pm_agent_idle_wakes.pending.remove(window_id);
            state.pm_agent_idle_wakes.watch.forget(window_id);
        } else if let Some(notice) = notice.filter(|_| was_running) {
            state
                .pm_agent_idle_wakes
                .pending
                .insert(window_id.to_string(), notice);
            state.pm_agent_idle_wakes.reset_retry_delay();
        }
        self.request_pm_agent_idle_wake(&context, false);
        if current == WindowProcessStatus::Idle
            || self.project_state(&context).is_some_and(|state| {
                state
                    .pending_pm_wakes
                    .get(window_id)
                    .is_some_and(|wake| wake.unconfirmed)
            })
        {
            self.flush_pending_pm_wake(window_id);
        }
    }

    pub(super) fn forget_pm_agent_idle_window(&mut self, window_id: &str) {
        let wake_tasks = self.blocking_tasks.clone();
        for state in self.project_states.values_mut() {
            if let Some(delivery) = &state.pm_agent_idle_wakes.delivery_in_flight {
                if delivery.window_id == window_id {
                    delivery.cancel(&wake_tasks);
                }
            }
            state.pm_agent_idle_wakes.running.remove(window_id);
            state.pm_agent_idle_wakes.pending.remove(window_id);
            state.pm_agent_idle_wakes.watch.forget(window_id);
        }
    }

    /// Name the agents again that ended their turn, that the PM heard of and
    /// that nobody moved on (FR-224). gwt looks at every scheduled tick; the PM
    /// is woken only for one that is due.
    pub(super) fn remind_pm_of_agents_left(
        &mut self,
        project_root: &Path,
        now: &str,
        tick: &gwt::pm_quiet::Tick,
    ) {
        use gwt::idle_watch::Rest;
        let Some(context) = self.project_context_for_root(project_root) else {
            return;
        };
        let paused =
            pm_registry::load_pm_prefs(&pm_registry::pm_prefs_path_for_repo_path(project_root))
                .map_or(true, |prefs| prefs.settings.paused);
        if paused {
            return;
        }
        let at_rest = self.agents_at_rest(&context, tick);
        let Some(state) = self.project_state_mut(&context) else {
            return;
        };
        let wakes = &mut state.pm_agent_idle_wakes;
        let rests: std::collections::BTreeMap<String, Rest> = (at_rest.keys())
            .map(|id| {
                let rest = if wakes.pending.contains_key(id) {
                    Rest::BeingTold
                } else {
                    at_rest[id]
                };
                (id.clone(), rest)
            })
            .collect();
        let due = wakes.watch.look(now, &rests);
        if due.is_empty() {
            return;
        }
        let notices: Vec<_> = (due.into_iter())
            .filter_map(|(id, reminder)| {
                let address = self.window_lookup.get(&id)?;
                let window = (self.tab(&address.tab_id)?.workspace).window(&address.raw_id)?;
                let early_stop = self
                    .window_status(&id)
                    .and_then(|status| self.pm_agent_early_stop(&id, status));
                let label = idle_label(window, early_stop, Some(&reminder));
                Some((id, IdleNotice { label, again: true }))
            })
            .collect();
        tracing::info!(
            agents = notices.len(),
            "the PM is reminded of agents that nobody moved on"
        );
        if let Some(state) = self.project_state_mut(&context) {
            state.pm_agent_idle_wakes.pending.extend(notices);
            state.pm_agent_idle_wakes.reset_retry_delay();
        }
        self.request_pm_agent_idle_wake(&context, false);
    }

    /// The agents of this project's Issues that have a process and no turn.
    /// One without an Issue belongs to the person who started it.
    fn agents_at_rest(
        &self,
        context: &super::ProjectContext,
        tick: &gwt::pm_quiet::Tick,
    ) -> std::collections::BTreeMap<String, gwt::idle_watch::Rest> {
        use gwt::idle_watch::Rest;
        use gwt::task_state::{TaskPause, TaskState};
        let Some(tab) = self.tab(&context.tab_id) else {
            return Default::default();
        };
        let mut at_rest = std::collections::BTreeMap::new();
        for window in &tab.workspace.persisted().windows {
            let Some(issue) = window.linked_issue_number else {
                continue;
            };
            let id = super::combined_window_id(&tab.id, &window.id);
            let Some(status) = self.window_status(&id) else {
                continue;
            };
            let early_stop = self.pm_agent_early_stop(&id, status).is_some();
            if !crate::runtime_support::window_is_agent_pane(window)
                || !(status == WindowProcessStatus::Idle || early_stop)
                || !self.window_has_a_process(&id)
                || self.scheduler_review_dispatch_windows.contains(&id)
                || self.window_is_pm(&context.project_root, &id, window)
            {
                continue;
            }
            // The one decision of how a task stands also says whether anybody
            // has the next move.
            let nobody_moves =
                self.task_standing(&context.project_key, issue)
                    .is_some_and(|standing| match standing.state {
                        TaskState::Running => standing.pause == Some(TaskPause::Idle),
                        TaskState::Stuck => early_stop,
                        _ => false,
                    });
            let rest = if nobody_moves && !tick.rests_for_a_reason(issue) {
                Rest::Left
            } else {
                Rest::Explained
            };
            at_rest.insert(id, rest);
        }
        at_rest
    }

    fn request_pm_agent_idle_wake(&mut self, context: &super::ProjectContext, delayed: bool) {
        let Some(state) = self.project_state_mut(context) else {
            return;
        };
        if state.pm_agent_idle_wakes.pending.is_empty() || state.pm_agent_idle_wakes.retry_scheduled
        {
            return;
        }
        state.pm_agent_idle_wakes.retry_scheduled = true;
        let delay = if delayed {
            state.pm_agent_idle_wakes.next_retry_delay()
        } else {
            Duration::ZERO
        };
        let context = context.clone();
        let proxy = self.proxy.clone();
        if !delayed {
            proxy.send(UserEvent::PmAgentIdleWake { context });
        } else if let Err(error) = thread::Builder::new()
            .name("gwt-agent-idle-wake".into())
            .spawn({
                let context = context.clone();
                move || {
                    thread::sleep(delay);
                    proxy.send(UserEvent::PmAgentIdleWake { context });
                }
            })
        {
            if let Some(state) = self.project_state_mut(&context) {
                state.pm_agent_idle_wakes.retry_scheduled = false;
            }
            tracing::warn!(%error, "could not schedule retained Agent idle wake");
        }
    }

    pub(crate) fn pm_agent_idle_wake_decision_at(
        &mut self,
        project_root: &Path,
        now: &str,
    ) -> Option<PmWakeDecision> {
        let context = self.project_context_for_root(project_root)?;
        let state = self.project_state(&context)?;
        if state.pm_agent_idle_wakes.pending.is_empty()
            || state.pm_agent_idle_wakes.delivery_in_flight.is_some()
        {
            return None;
        }
        let enabled =
            gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(project_root))
                .map(|prefs| prefs.enabled)
                .unwrap_or(false);
        let prefs =
            pm_registry::load_pm_prefs(&pm_registry::pm_prefs_path_for_repo_path(project_root))
                .ok()?;
        if prefs.settings.paused {
            return None;
        }
        let pm_window = prefs.registration.as_ref().and_then(|registration| {
            self.live_pm_for_tab(&context.tab_id, &registration.session_id)
        });
        let Some(window_id) = pm_window.filter(|_| enabled) else {
            self.project_state_mut(&context)?
                .pm_agent_idle_wakes
                .pending
                .clear();
            return None;
        };
        let stale: Vec<_> = self
            .project_state(&context)?
            .pm_agent_idle_wakes
            .pending
            .keys()
            .filter(|id| {
                **id == window_id
                    || self.window_status(id).is_none_or(|status| {
                        status != WindowProcessStatus::Idle
                            && self.pm_agent_early_stop(id, status).is_none()
                    })
            })
            .cloned()
            .collect();
        for id in stale {
            self.project_state_mut(&context)?
                .pm_agent_idle_wakes
                .pending
                .remove(&id);
        }
        let loop_state = pm_registry::load_pm_loop_state(
            &pm_registry::pm_loop_state_path_for_repo_path(project_root),
        )
        .ok()?;
        if self
            .project_state(&context)?
            .pending_pm_wakes
            .get(&window_id)
            .is_some_and(|wake| wake.wake_id != loop_state.last_wake_id && !wake.unconfirmed)
        {
            let dropped = self
                .project_state_mut(&context)?
                .pending_pm_wakes
                .remove(&window_id);
            if let Some(dropped) = dropped {
                dropped.was_dropped();
            }
        }
        // A real busy turn must finish; the old stuck-Running override is not
        // permission to inject a new Agent idle notification into that turn.
        if !pm_wake_loop_is_quiet(
            &loop_state,
            prefs.settings.loop_interval_secs_clamped(),
            now,
        ) || matches!(
            self.window_status(&window_id),
            Some(WindowProcessStatus::Running | WindowProcessStatus::Waiting)
        ) || self.pane_has_unsent_user_input(&window_id)
            || self
                .project_state(&context)?
                .pending_pm_wakes
                .contains_key(&window_id)
        {
            return None;
        }
        let mut prompt = String::new();
        let mut idle_notifications = std::collections::BTreeMap::new();
        for (id, notice) in &self.project_state(&context)?.pm_agent_idle_wakes.pending {
            let entry = format!("{}{}", pm_registry::PM_AGENT_IDLE_WAKE_PREFIX, notice.label);
            if prompt.len() + entry.len() > 640 {
                break;
            }
            if !prompt.is_empty() {
                prompt.push_str(" | ");
            }
            prompt.push_str(&entry);
            idle_notifications.insert(id.clone(), notice.clone());
        }
        if idle_notifications.is_empty() {
            return None;
        }
        let wake_id = pm_registry::with_active_pm_loop(
            &pm_registry::pm_prefs_path_for_repo_path(project_root),
            || -> Option<String> {
                let loop_path = pm_registry::pm_loop_state_path_for_repo_path(project_root);
                let mut current = pm_registry::load_pm_loop_state(&loop_path).ok()?;
                if current.last_wake_id != loop_state.last_wake_id {
                    return None;
                }
                let wake_id = uuid::Uuid::new_v4().to_string();
                current.last_wake_id = Some(wake_id.clone());
                pm_registry::save_pm_loop_state(&loop_path, &current).ok()?;
                Some(wake_id)
            },
        )
        .ok()
        .flatten()
        .flatten()?;
        for id in idle_notifications.keys() {
            self.project_state_mut(&context)?
                .pm_agent_idle_wakes
                .pending
                .remove(id);
        }
        prompt.push_str(if idle_notifications.values().any(|notice| notice.again) {
            pm_registry::PM_AGENT_LEFT_WAKE_SUFFIX
        } else {
            pm_registry::PM_AGENT_IDLE_WAKE_SUFFIX
        });
        prompt.push('\r');
        Some(PmWakeDecision {
            periodic_input: None,
            project_root: project_root.to_path_buf(),
            window_id,
            prompt,
            wake_id: Some(wake_id),
            unconfirmed: false,
            idle_notifications,
        })
    }

    pub(crate) fn pm_agent_idle_wake_events(&mut self, context: &super::ProjectContext) {
        if !self.project_context_is_current(context) {
            return;
        }
        self.project_state_mut(context)
            .unwrap()
            .pm_agent_idle_wakes
            .retry_scheduled = false;
        if self
            .project_state(context)
            .unwrap()
            .pm_agent_idle_wakes
            .delivery_in_flight
            .is_some()
        {
            return;
        }
        let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds();
        if let Some(decision) = self.pm_agent_idle_wake_decision_at(&context.project_root, &now) {
            let wakes = &mut self.project_state_mut(context).unwrap().pm_agent_idle_wakes;
            wakes.reset_retry_delay();
            wakes.delivery_in_flight = Some(PmIdleWakeInFlight {
                window_id: decision.window_id.clone(),
                permit: Arc::new(AtomicBool::new(true)),
                dispatched: Arc::new(AtomicBool::new(false)),
                cancellation: None,
            });
            let result = self.write_pm_wake_prompt(&decision);
            if result == Ok(PmWakeWrite::Queued) {
                return;
            }
            self.project_state_mut(context)
                .unwrap()
                .pm_agent_idle_wakes
                .delivery_in_flight = None;
            match result {
                Ok(PmWakeWrite::Deferred | PmWakeWrite::Unconfirmed | PmWakeWrite::Discarded) => {
                    self.restore_pm_agent_idle_notifications(context, &decision)
                }
                Err(error) => tracing::warn!(%error, "Agent idle wake injection failed"),
                Ok(PmWakeWrite::Injected | PmWakeWrite::Queued) => {}
            }
        }
        self.request_pm_agent_idle_wake(context, true);
    }

    fn restore_pm_agent_idle_notifications(
        &mut self,
        context: &super::ProjectContext,
        decision: &PmWakeDecision,
    ) {
        if let Some(state) = self.project_state_mut(context) {
            for (id, notice) in &decision.idle_notifications {
                state
                    .pm_agent_idle_wakes
                    .pending
                    .entry(id.clone())
                    .or_insert_with(|| notice.clone());
            }
        }
    }

    /// FR-108(b) (T-201, Issue #3505): the periodic wake — re-arm a quiet
    /// resident PM on the scheduled tick even when no new monitor signal
    /// arrived. PM loop pause/quiet/interval settings own this cadence;
    /// Monitor Off and an empty queue do not stop PM reconciliation.
    ///
    /// The same quiet gate as the delta wake keeps the two from double-firing:
    /// an actively-looping or freshly-prompted PM is never interrupted, and a
    /// wake re-arms the loop so the next tick inside the interval is quiet-
    /// gated out. A busy PM pane (Issue #4258) holds the tick without
    /// stamping the wake clock, so the first tick after it is Idle fires.
    #[cfg(test)]
    pub(crate) fn pm_periodic_wake_decision_at(
        &mut self,
        project_root: &Path,
        now: &str,
    ) -> Option<PmWakeDecision> {
        let monitor_prefs_path = gwt::scheduler_prefs_path_for_repo_path(project_root);
        let monitor_prefs = gwt::load_scheduler_prefs(&monitor_prefs_path).ok()?;
        let monitor =
            gwt::SchedulerState::with_prefs(gwt::SchedulerConfig::default(), monitor_prefs);
        self.pm_periodic_wake_decision_for_monitor_at(project_root, &monitor, now)
    }

    #[cfg(test)]
    pub(crate) fn pm_periodic_wake_decision_for_monitor_at(
        &mut self,
        project_root: &Path,
        monitor: &gwt::SchedulerState,
        now: &str,
    ) -> Option<PmWakeDecision> {
        self.pm_periodic_wake_decision_for_monitor_with_tick_at(
            project_root,
            monitor,
            now,
            &Default::default(),
        )
        .ok()
    }

    pub(crate) fn pm_periodic_wake_decision_for_monitor_with_tick_at(
        &mut self,
        project_root: &Path,
        _monitor: &gwt::SchedulerState,
        now: &str,
        tick: &gwt::pm_quiet::Tick,
    ) -> Result<PmWakeDecision, PmPeriodicWakeSkip> {
        use PmPeriodicWakeSkip as Skip;
        let state = self
            .project_state_for_root(project_root)
            .ok_or(Skip::Unavailable)?;
        let tab_id = state.context.tab_id.clone();
        if state.pm_agent_idle_wakes.delivery_in_flight.is_some() {
            return Err(Skip::DeliveryInFlight);
        }
        let prefs_path = pm_registry::pm_prefs_path_for_repo_path(project_root);
        let prefs = pm_registry::load_pm_prefs(&prefs_path).map_err(|_| Skip::Unavailable)?;
        if prefs.settings.paused {
            return Err(Skip::NotOwed);
        }
        if self.retry_held_pm_wake(project_root) {
            return Err(Skip::HeldWake);
        }
        let registration = prefs.registration.ok_or(Skip::NotOwed)?;
        let window_id = self
            .live_pm_for_tab(&tab_id, &registration.session_id)
            .ok_or(Skip::NoLivePane)?;
        let interval_secs = prefs.settings.loop_interval_secs_clamped();
        let periodic_input = match self.runtimes.get(&window_id) {
            Some(runtime) => PmPeriodicWakeInput {
                session_id: registration.session_id,
                incarnation: Some(runtime.incarnation),
                revision: Some(
                    runtime
                        .quiet_input_revision(Duration::from_secs(interval_secs))
                        .ok_or_else(|| {
                            if self.pane_has_unsent_user_input(&window_id) {
                                Skip::InputNotQuiet
                            } else {
                                Skip::TypedLately
                            }
                        })?,
                ),
            },
            None => PmPeriodicWakeInput {
                session_id: registration.session_id,
                incarnation: None,
                revision: None,
            },
        };
        let loop_path = pm_registry::pm_loop_state_path_for_repo_path(project_root);
        let loop_state = pm_registry::load_pm_loop_state(&loop_path).unwrap_or_default();
        if !pm_wake_loop_is_quiet(&loop_state, interval_secs, now) {
            // A PM that is working or talking to its user is owed nothing; a
            // tick covered only by the previous wake's stamp proves neither.
            let working = !pm_wake_loop_is_quiet(
                &pm_registry::PmLoopState {
                    last_wake_at: None,
                    ..loop_state
                },
                interval_secs,
                now,
            );
            return Err(if working {
                Skip::NotOwed
            } else {
                Skip::WithinInterval
            });
        }
        if self.pm_wake_pane_is_busy(&window_id, &loop_state, interval_secs, now) {
            return Err(Skip::PaneBusy);
        }
        let reason = tick.reason(project_root, now).ok_or(Skip::NotOwed)?;
        if let Err(error) = tick.woken(project_root, &reason, now) {
            tracing::warn!(%error, "what the PM was woken for could not be recorded");
            return Err(Skip::LoopStateUnwritable);
        }
        let instruction = reason.instruction();
        let wake_id = Some(uuid::Uuid::new_v4().to_string());
        if let Err(error) = pm_registry::save_pm_loop_state(
            &loop_path,
            &pm_registry::PmLoopState {
                last_wake_at: Some(now.to_string()),
                last_wake_id: wake_id.clone(),
                in_round: !matches!(reason, gwt::pm_quiet::Reason::Due(_)),
                ..pm_registry::PmLoopState::default()
            },
        ) {
            tracing::warn!(%error, "PM periodic wake could not be recorded");
            return Err(Skip::LoopStateUnwritable);
        }
        Ok(PmWakeDecision {
            periodic_input: Some(periodic_input),
            project_root: project_root.to_path_buf(),
            wake_id,
            window_id,
            unconfirmed: false,
            idle_notifications: Default::default(),
            prompt: supervision_prompt(&instruction),
        })
    }

    #[cfg(test)]
    pub(crate) fn pm_periodic_wake_events_for_monitor_at(
        &mut self,
        project_root: &Path,
        monitor: &gwt::SchedulerState,
        now: &str,
    ) -> Vec<OutboundEvent> {
        self.pm_periodic_wake_events_for_monitor_with_tick_at(
            project_root,
            monitor,
            now,
            &Default::default(),
        )
    }

    pub(crate) fn pm_periodic_wake_events_for_prepared_monitor_at(
        &mut self,
        project_root: &Path,
        monitor: &gwt::SchedulerState,
        now: &str,
        tick: &gwt::pm_quiet::Tick,
    ) -> Vec<OutboundEvent> {
        self.pm_periodic_wake_events_for_monitor_with_tick_at(project_root, monitor, now, tick)
    }

    fn pm_periodic_wake_events_for_monitor_with_tick_at(
        &mut self,
        project_root: &Path,
        monitor: &gwt::SchedulerState,
        now: &str,
        tick: &gwt::pm_quiet::Tick,
    ) -> Vec<OutboundEvent> {
        // A PM that its limit stopped cannot take up a round, so it does not
        // wait for one before it moves.
        let stopped = self
            .pm_session_for_root(project_root)
            .and_then(|session| self.live_pm_window_id(session))
            .is_some_and(|window| {
                self.window_quota_wait(&window).is_some() && !self.person_is_typing(&window)
            });
        if let Some(events) = stopped
            .then(|| self.move_pm_off_its_limit(project_root))
            .flatten()
        {
            return events;
        }
        self.remind_pm_of_agents_left(project_root, now, tick);
        let decision = self.pm_periodic_wake_decision_for_monitor_with_tick_at(
            project_root,
            monitor,
            now,
            tick,
        );
        self.give_up_a_wake_held_too_long(
            project_root,
            matches!(
                decision,
                Err(PmPeriodicWakeSkip::HeldWake | PmPeriodicWakeSkip::DeliveryInFlight)
            ),
            now,
        );
        let decision = match decision {
            Ok(decision) => decision,
            Err(PmPeriodicWakeSkip::NotOwed) => {
                return self.clear_pm_periodic_wake_stall(project_root);
            }
            Err(skip) => {
                return skip
                    .stall_reason()
                    .map(|reason| self.note_pm_periodic_wake_stall(project_root, reason, None, now))
                    .unwrap_or_default();
            }
        };
        if let Some(events) = self.move_pm_off_its_limit(project_root) {
            gwt::pm_quiet::missed(project_root);
            return events;
        }
        match self.write_pm_wake_prompt(&decision) {
            Ok(PmWakeWrite::Queued) => Vec::new(),
            Ok(PmWakeWrite::Discarded) => {
                gwt::pm_quiet::missed(project_root);
                let reason = if self.pane_has_unsent_user_input(&decision.window_id) {
                    pm_registry::PM_WAKE_STALL_INPUT
                } else {
                    "delivery_discarded"
                };
                self.note_pm_periodic_wake_stall(project_root, reason, None, now)
            }
            Ok(PmWakeWrite::Injected) => {
                tracing::info!(
                    window_id = %decision.window_id,
                    "periodic wake re-armed the resident PM from the scheduled snapshot"
                );
                self.clear_pm_periodic_wake_stall(project_root)
            }
            Ok(PmWakeWrite::Deferred | PmWakeWrite::Unconfirmed) => {
                tracing::info!(
                    window_id = %decision.window_id,
                    "periodic wake deferred until the PM composer is empty"
                );
                self.note_pm_periodic_wake_stall(project_root, "delivery_deferred", None, now)
            }
            Err(error) => {
                tracing::warn!(
                    %error,
                    window_id = %decision.window_id,
                    "PM periodic wake prompt injection failed"
                );
                gwt::pm_quiet::missed(project_root);
                self.note_pm_periodic_wake_stall(project_root, "delivery_failed", None, now)
            }
        }
    }

    /// Whatever keeps a wake from its end, it does not keep the later ones
    /// back for good: after several loop intervals it is given up. The next
    /// one has as long, so that a wake that never ends is no stream of them.
    fn give_up_a_wake_held_too_long(&mut self, project_root: &Path, held: bool, now: &str) {
        let interval_secs =
            pm_registry::load_pm_prefs(&pm_registry::pm_prefs_path_for_repo_path(project_root))
                .map(|prefs| prefs.settings.loop_interval_secs_clamped())
                .unwrap_or(pm_registry::PM_LOOP_INTERVAL_DEFAULT_SECS);
        let Some(state) = self.project_state_for_root_mut(project_root) else {
            return;
        };
        let wakes = &mut state.pm_agent_idle_wakes;
        if !held {
            wakes.held_since = None;
            return;
        }
        let since = wakes.held_since.get_or_insert_with(|| now.to_string());
        if !pm_registry::pm_wake_stall_is_reportable(since, now, interval_secs) {
            return;
        }
        let since = wakes.held_since.take();
        let failed = wakes.failed_delivery.take();
        wakes.delivery_in_flight = None;
        for (window_id, wake) in std::mem::take(&mut state.pending_pm_wakes) {
            tracing::warn!(
                window_id,
                wake_id = ?wake.wake_id,
                ?since,
                unconfirmed = wake.unconfirmed,
                error = ?failed.as_ref().and_then(|(failed, _)| failed.result.as_ref().err()),
                "gave up a PM wake that kept the later ones back"
            );
            wake.was_dropped();
        }
    }

    /// Issue #7694 AC-3/AC-4: one more tick did not reach the live PM. The
    /// first tick of a run starts the clock; once the run has lasted several
    /// loop intervals it is logged and recorded exactly once, with its reason.
    fn note_pm_periodic_wake_stall(
        &mut self,
        project_root: &Path,
        reason: &'static str,
        detail: Option<&str>,
        now: &str,
    ) -> Vec<OutboundEvent> {
        let Some(state) = self.project_state_for_root_mut(project_root) else {
            return Vec::new();
        };
        let stall = state
            .pm_agent_idle_wakes
            .periodic_stall
            .get_or_insert_with(|| PmPeriodicWakeStall {
                since: now.to_string(),
                reason,
                detail: None,
                reported: false,
            });
        // The PM title tells of this one reason, so it is recorded as it comes and
        // goes.
        let tells_of = |reason: &str| reason == pm_registry::PM_WAKE_STALL_INPUT;
        let is_known = stall.reported && tells_of(stall.reason) == tells_of(reason);
        stall.reason = reason;
        if let Some(detail) = detail {
            stall.detail = Some(detail.to_string());
        }
        if is_known {
            return Vec::new();
        }
        let interval_secs =
            pm_registry::load_pm_prefs(&pm_registry::pm_prefs_path_for_repo_path(project_root))
                .map(|prefs| prefs.settings.loop_interval_secs_clamped())
                .unwrap_or(pm_registry::PM_LOOP_INTERVAL_DEFAULT_SECS);
        if !pm_registry::pm_wake_stall_is_reportable(&stall.since, now, interval_secs) {
            return Vec::new();
        }
        stall.reported = true;
        let record = pm_registry::PmWakeStall {
            since: stall.since.clone(),
            reason: reason.to_string(),
            detail: stall.detail.clone(),
            interval_secs,
            recorded_at: now.to_string(),
        };
        tracing::warn!(
            reason,
            detail = ?record.detail,
            since = %record.since,
            interval_secs,
            project_root = %project_root.display(),
            "PM periodic wake has not reached the live PM for several loop intervals"
        );
        if let Err(error) = pm_registry::save_pm_wake_stall(
            &pm_registry::pm_wake_stall_path_for_repo_path(project_root),
            &record,
        ) {
            tracing::warn!(%error, "PM periodic wake stall record could not be saved");
        }
        // Issue #7922 AC-4: the PM title reads this record; re-project it now.
        self.pm_title_refresh_events(project_root)
    }

    /// Issue #7922 AC-4: re-project the workspace so the PM title follows a
    /// wake stall being recorded or cleared.
    fn pm_title_refresh_events(&self, project_root: &Path) -> Vec<OutboundEvent> {
        self.project_context_for_root(project_root)
            .map(|context| vec![self.workspace_state_broadcast(&context)])
            .unwrap_or_default()
    }

    /// A wake reached the PM, or none is owed: the run of missed ticks is over.
    fn clear_pm_periodic_wake_stall(&mut self, project_root: &Path) -> Vec<OutboundEvent> {
        // Unconditional: a record left by an earlier process has no in-memory
        // counterpart here and would otherwise outlive the stall it describes.
        let stall_path = pm_registry::pm_wake_stall_path_for_repo_path(project_root);
        let recorded = pm_registry::load_pm_wake_stall(&stall_path).is_some();
        pm_registry::clear_pm_wake_stall(&stall_path);
        // Issue #7922 AC-4: a cleared record changes the PM title.
        let refresh = if recorded {
            self.pm_title_refresh_events(project_root)
        } else {
            Vec::new()
        };
        let Some(stall) = self
            .project_state_for_root_mut(project_root)
            .and_then(|state| state.pm_agent_idle_wakes.periodic_stall.take())
        else {
            return refresh;
        };
        if stall.reported {
            tracing::info!(
                since = %stall.since,
                reason = stall.reason,
                project_root = %project_root.display(),
                "PM periodic wake stall ended"
            );
        }
        refresh
    }

    #[cfg(test)]
    pub(crate) fn pm_periodic_wake_events_at(
        &mut self,
        project_root: &Path,
        now: &str,
    ) -> Vec<OutboundEvent> {
        let prefs_path = gwt::scheduler_prefs_path_for_repo_path(project_root);
        let Ok(prefs) = gwt::load_scheduler_prefs(&prefs_path) else {
            return Vec::new();
        };
        let monitor = gwt::SchedulerState::with_prefs(gwt::SchedulerConfig::default(), prefs);
        self.pm_periodic_wake_events_for_monitor_at(project_root, &monitor, now)
    }

    /// Execute the wake: inject the prompt into the registered PM's pane. A
    /// failed write retains the same operation for one external-event retry.
    /// The crash/resume paths own a dead pane.
    pub(crate) fn pm_wake_events(
        &mut self,
        project_root: &Path,
        inbox: &[gwt::SchedulerInboxItem],
    ) -> Vec<OutboundEvent> {
        let events = self.sign_in_waits_over_events(project_root, inbox);
        // While the overall PM is in use, the scheduled tick notices changes.
        if gwt::overall_pm::enabled() {
            return events;
        }
        let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds();
        let Some(decision) = self.pm_wake_decision_at(project_root, inbox, &now) else {
            return events;
        };
        match self.write_pm_wake_prompt(&decision) {
            Ok(PmWakeWrite::Queued | PmWakeWrite::Discarded) => {}
            Ok(PmWakeWrite::Injected) => {
                tracing::info!(
                    window_id = %decision.window_id,
                    "woke the resident PM for new Issues activity"
                );
            }
            Ok(PmWakeWrite::Deferred | PmWakeWrite::Unconfirmed) => {
                tracing::info!(
                    window_id = %decision.window_id,
                    "Issues wake deferred until the PM composer is empty"
                );
            }
            Err(error) => {
                tracing::warn!(
                    %error,
                    window_id = %decision.window_id,
                    "PM wake prompt injection failed"
                );
            }
        }
        events
    }

    /// The one PTY write the wake path performs, against the window id the
    /// decision resolved from the PM registration — mirrors
    /// `pane_send_input_to_window_events` without a client reply.
    ///
    /// Issue #3702: if the PM TUI composer already has unsent keystrokes,
    /// hold one coalesced prompt instead of splicing `[gwt]` into the line.
    fn retry_held_pm_wake(&mut self, project_root: &Path) -> bool {
        let pending = self
            .project_state_for_root(project_root)
            .and_then(|state| state.pending_pm_wakes.keys().next().cloned());
        if let Some(window_id) = pending {
            self.flush_pending_pm_wake(&window_id);
        }
        self.project_state_for_root(project_root)
            .is_some_and(|state| {
                !state.pending_pm_wakes.is_empty()
                    || state.pm_agent_idle_wakes.delivery_in_flight.is_some()
            })
    }

    fn write_pm_wake_prompt(&mut self, decision: &PmWakeDecision) -> Result<PmWakeWrite, String> {
        let exhausted = decision.idle_notifications.is_empty()
            && self
                .project_state_for_root(&decision.project_root)
                .and_then(|state| state.pm_agent_idle_wakes.failed_delivery.as_ref())
                .zip(self.runtimes.get(&decision.window_id))
                .is_some_and(|((failed, attempts), runtime)| {
                    *attempts >= 2
                        && failed.decision.wake_id == decision.wake_id
                        && failed.owner_pane_id == runtime.owner_pane_id
                        && failed.incarnation == runtime.incarnation
                        && failed.owner_identity == runtime.owner_identity
                });
        // Do not reacquire a failing prefs lock after exhaustion. A new loop
        // identity (including Pause/Resume) still passes through stale checks.
        if exhausted
            && (decision.unconfirmed
                || pm_registry::load_pm_loop_state(&pm_registry::pm_loop_state_path_for_repo_path(
                    &decision.project_root,
                ))
                .map_or(true, |state| state.last_wake_id == decision.wake_id))
        {
            return Ok(PmWakeWrite::Deferred);
        }
        let result = self.queue_pm_wake_prompt(decision);
        if let Err(error) = &result {
            if decision.idle_notifications.is_empty() {
                if let Some((context, runtime)) = self
                    .project_state_for_root(&decision.project_root)
                    .map(|state| state.context.clone())
                    .zip(self.runtimes.get(&decision.window_id))
                {
                    self.hold_failed_pm_wake(PmWakeDelivery {
                        context,
                        decision: decision.clone(),
                        owner_pane_id: runtime.owner_pane_id.clone(),
                        incarnation: runtime.incarnation,
                        owner_identity: runtime.owner_identity.clone(),
                        result: Err(error.clone()),
                        detail: None,
                    });
                    return Ok(PmWakeWrite::Deferred);
                }
            }
        }
        result
    }

    fn queue_pm_wake_prompt(&mut self, decision: &PmWakeDecision) -> Result<PmWakeWrite, String> {
        let prefs = pm_registry::load_pm_prefs(&pm_registry::pm_prefs_path_for_repo_path(
            &decision.project_root,
        ))
        .map_err(|error| error.to_string())?;
        if !decision.unconfirmed
            && !decision.periodic_input_matches(
                self.runtimes.get(&decision.window_id),
                prefs
                    .registration
                    .as_ref()
                    .map(|registration| registration.session_id.as_str()),
                prefs.settings.loop_interval_secs_clamped(),
            )
        {
            if let Some(state) = self.project_state_for_root_mut(&decision.project_root) {
                state.pending_pm_wakes.retain(|window, held| {
                    window != &decision.window_id || held.wake_id != decision.wake_id
                });
            }
            return Ok(PmWakeWrite::Discarded);
        }
        if prefs.settings.paused && !decision.unconfirmed {
            if let Some(state) = self
                .project_state_for_root_mut(&decision.project_root)
                .filter(|_| decision.idle_notifications.is_empty())
            {
                state
                    .pending_pm_wakes
                    .insert(decision.window_id.clone(), decision.clone());
            }
            return Ok(PmWakeWrite::Deferred);
        }
        let loop_state = pm_registry::load_pm_loop_state(
            &pm_registry::pm_loop_state_path_for_repo_path(&decision.project_root),
        )
        .map_err(|error| error.to_string())?;
        if loop_state.last_wake_id != decision.wake_id && !decision.unconfirmed {
            if let Some(state) = self
                .project_state_for_root_mut(&decision.project_root)
                .filter(|_| decision.idle_notifications.is_empty())
            {
                state.pending_pm_wakes.remove(&decision.window_id);
            }
            return Ok(PmWakeWrite::Discarded);
        }
        let runtime = self
            .runtimes
            .get(&decision.window_id)
            .ok_or_else(|| format!("no live runtime for pane {}", decision.window_id))?;
        let client = runtime.client.clone();
        let owner_pane_id = runtime.owner_pane_id.clone();
        let incarnation = runtime.incarnation;
        let owner_identity = runtime.owner_identity.clone();
        let composer_hint = runtime.has_unsent_user_input.clone();
        if composer_hint.load(Ordering::Acquire) && !decision.unconfirmed {
            if decision.periodic_input.is_some() {
                if let Some(state) = self.project_state_for_root_mut(&decision.project_root) {
                    state.pending_pm_wakes.retain(|window, held| {
                        window != &decision.window_id || held.wake_id != decision.wake_id
                    });
                }
                return Ok(PmWakeWrite::Discarded);
            }
            if !decision.idle_notifications.is_empty() {
                return Ok(PmWakeWrite::Deferred);
            }
            let state = self
                .project_state_for_root_mut(&decision.project_root)
                .ok_or_else(|| "PM wake project is closed".to_string())?;
            state
                .pending_pm_wakes
                .insert(decision.window_id.clone(), decision.clone());
            return Ok(PmWakeWrite::Deferred);
        }
        let context = self
            .project_state_for_root(&decision.project_root)
            .map(|state| state.context.clone())
            .ok_or_else(|| "PM wake project is closed".to_string())?;
        let proxy = self.proxy.for_project(context.clone());
        let operation_id = if decision.idle_notifications.is_empty() {
            decision
                .wake_id
                .clone()
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string())
        } else {
            uuid::Uuid::new_v4().to_string()
        };
        let idle_permit = if decision.idle_notifications.is_empty() {
            let state = self.project_state_mut(&context).unwrap();
            if state.pm_agent_idle_wakes.delivery_in_flight.is_some() {
                state
                    .pending_pm_wakes
                    .insert(decision.window_id.clone(), decision.clone());
                return Ok(PmWakeWrite::Deferred);
            }
            state.pm_agent_idle_wakes.delivery_in_flight = Some(PmIdleWakeInFlight {
                window_id: decision.window_id.clone(),
                permit: Arc::new(AtomicBool::new(true)),
                dispatched: Arc::new(AtomicBool::new(false)),
                cancellation: None,
            });
            None
        } else {
            self.project_state_mut(&context)
                .and_then(|state| state.pm_agent_idle_wakes.delivery_in_flight.as_mut())
                .map(|flight| {
                    flight.cancellation = Some(PmWakeCancellation {
                        client: client.clone(),
                        owner_pane_id: owner_pane_id.clone(),
                        incarnation,
                        host_instance_id: owner_identity.host_instance_id.clone(),
                        operation_id: operation_id.clone(),
                    });
                    (flight.permit.clone(), flight.dispatched.clone())
                })
        };
        let worker_decision = decision.clone();
        let worker_context = context.clone();
        let spawn = self.blocking_tasks.try_spawn(move || {
            let mut detail = None;
            let result = (|| {
                if let Some((permit, dispatched)) = &idle_permit {
                    dispatched.store(true, Ordering::Release);
                    if !permit.load(Ordering::Acquire) {
                        return Ok(PmWakeWrite::Deferred);
                    }
                }
                if composer_hint.load(Ordering::Acquire) && !worker_decision.unconfirmed {
                    return Ok(if worker_decision.periodic_input.is_some() {
                        PmWakeWrite::Discarded
                    } else {
                        PmWakeWrite::Deferred
                    });
                }
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|error| error.to_string())?;
                let value = runtime.block_on(client.command(
                    gwt::project_runtime::events::OwnerCommand::PmWakeInput {
                        id: owner_pane_id.clone(),
                        incarnation,
                        host_instance_id: owner_identity.host_instance_id.clone(),
                        delivery: PmWakeInput {
                            operation_id,
                            wake_id: worker_decision.wake_id.clone(),
                            prompt: worker_decision.prompt.clone(),
                            idle: !worker_decision.idle_notifications.is_empty(),
                            periodic_input: worker_decision.periodic_input.clone(),
                        },
                    },
                ))?;
                detail = value.get("facts").map(|facts| {
                    format!(
                        "owner_runtime_busy={} owner_input={} sent_revision={:?}",
                        facts["runtime_busy"],
                        facts["input_observation"],
                        worker_decision
                            .periodic_input
                            .as_ref()
                            .and_then(|input| input.revision),
                    )
                });
                serde_json::from_value(
                    value
                        .get("status")
                        .cloned()
                        .ok_or("PM wake owner returned no outcome")?,
                )
                .map_err(|error| error.to_string())
            })();
            proxy.send(UserEvent::PmWakeDeliveryComplete(PmWakeDelivery {
                context: worker_context,
                decision: worker_decision,
                owner_pane_id,
                incarnation,
                owner_identity,
                result,
                detail,
            }));
        });
        if spawn.is_err() && decision.idle_notifications.is_empty() {
            self.project_state_mut(&context)
                .unwrap()
                .pm_agent_idle_wakes
                .delivery_in_flight = None;
        }
        spawn?;
        if decision.idle_notifications.is_empty() {
            if let Some(state) = self.project_state_for_root_mut(&decision.project_root) {
                state.pending_pm_wakes.remove(&decision.window_id);
            }
        }
        Ok(PmWakeWrite::Queued)
    }

    /// Returns the PM title refresh a wake stall change needs (Issue #7922 AC-4).
    pub(crate) fn pm_wake_delivery_complete(
        &mut self,
        delivery: PmWakeDelivery,
    ) -> Vec<OutboundEvent> {
        let mut events = Vec::new();
        self.apply_pm_wake_delivery(delivery, &mut events);
        events
    }

    fn apply_pm_wake_delivery(
        &mut self,
        mut delivery: PmWakeDelivery,
        events: &mut Vec<OutboundEvent>,
    ) {
        if !self.project_context_is_current(&delivery.context) {
            return;
        }
        let same_pane = self
            .runtimes
            .get(&delivery.decision.window_id)
            .is_some_and(|runtime| {
                runtime.owner_pane_id == delivery.owner_pane_id
                    && runtime.incarnation == delivery.incarnation
                    && runtime.owner_identity == delivery.owner_identity
            });
        if !delivery.decision.idle_notifications.is_empty() {
            self.project_state_mut(&delivery.context)
                .unwrap()
                .pm_agent_idle_wakes
                .delivery_in_flight = None;
            if !same_pane {
                self.request_pm_agent_idle_wake(&delivery.context, true);
                return;
            }
            match &delivery.result {
                Ok(PmWakeWrite::Deferred | PmWakeWrite::Unconfirmed | PmWakeWrite::Discarded) => {
                    self.restore_pm_agent_idle_notifications(&delivery.context, &delivery.decision)
                }
                Ok(PmWakeWrite::Injected) => {
                    tracing::info!(window_id = %delivery.decision.window_id, "Agent idle wake committed by its project owner");
                }
                Err(error) => tracing::warn!(%error, "Agent idle wake delivery failed"),
                _ => {}
            }
            self.request_pm_agent_idle_wake(&delivery.context, true);
            return;
        }
        self.project_state_mut(&delivery.context)
            .unwrap()
            .pm_agent_idle_wakes
            .delivery_in_flight = None;
        if !same_pane {
            // The PM of the new pane was not told.
            delivery.decision.was_dropped();
            return;
        }
        // Issue #7694: the owner's verdict is the other half of a missed tick.
        let project_root = delivery.decision.project_root.clone();
        match &delivery.result {
            Ok(PmWakeWrite::Injected) => {
                events.extend(self.clear_pm_periodic_wake_stall(&project_root));
            }
            Ok(PmWakeWrite::Queued) => {}
            outcome => {
                if matches!(outcome, Ok(PmWakeWrite::Discarded) | Err(_)) {
                    gwt::pm_quiet::missed(&project_root);
                }
                let reason = match outcome {
                    Ok(PmWakeWrite::Discarded) => "delivery_discarded",
                    Ok(PmWakeWrite::Deferred) => "delivery_deferred",
                    Ok(PmWakeWrite::Unconfirmed) => "delivery_unconfirmed",
                    _ => "delivery_failed",
                };
                let detail = match outcome {
                    Err(error) => Some(error.clone()),
                    _ => delivery.detail.clone(),
                };
                events.extend(self.note_pm_periodic_wake_stall(
                    &project_root,
                    reason,
                    detail.as_deref(),
                    &gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds(),
                ));
            }
        }
        if matches!(
            delivery.result,
            Ok(PmWakeWrite::Injected | PmWakeWrite::Discarded)
        ) {
            self.project_state_mut(&delivery.context)
                .unwrap()
                .pm_agent_idle_wakes
                .failed_delivery = None;
        }
        match delivery.result {
            Ok(PmWakeWrite::Unconfirmed) => {
                delivery.decision.unconfirmed = true;
                self.project_state_mut(&delivery.context)
                    .unwrap()
                    .pending_pm_wakes
                    .entry(delivery.decision.window_id.clone())
                    .or_insert(delivery.decision);
            }
            Ok(PmWakeWrite::Deferred) => {
                let window_id = delivery.decision.window_id.clone();
                let Some(state) = self.project_state_mut(&delivery.context) else {
                    return;
                };
                // A newer wake held during preparation owns the coalesced slot.
                state
                    .pending_pm_wakes
                    .entry(window_id.clone())
                    .or_insert(delivery.decision);
                // The owner's Deferred result outranks the GUI's possibly stale
                // busy projection. Resubmitting from this completion creates a
                // tight completion -> worker -> Deferred loop (Issue #6678).
                // Retain the wake for the next Monitor snapshot, completed input,
                // runtime hook or Idle edge, which already retry held wakes.
            }
            Ok(PmWakeWrite::Injected) => {
                tracing::info!(
                    window_id = %delivery.decision.window_id,
                    "delivered a PM wake prepared outside the GUI event loop"
                );
            }
            Ok(PmWakeWrite::Queued | PmWakeWrite::Discarded) => {}
            Err(_) => self.hold_failed_pm_wake(delivery),
        }
    }

    fn hold_failed_pm_wake(&mut self, delivery: PmWakeDelivery) {
        let state = self.project_state_mut(&delivery.context).unwrap();
        let previous = state
            .pm_agent_idle_wakes
            .failed_delivery
            .as_ref()
            .filter(|(failed, _)| {
                failed.decision.wake_id == delivery.decision.wake_id
                    && failed.owner_pane_id == delivery.owner_pane_id
                    && failed.incarnation == delivery.incarnation
                    && failed.owner_identity == delivery.owner_identity
            })
            .map_or(0, |(_, attempts)| *attempts);
        state
            .pending_pm_wakes
            .entry(delivery.decision.window_id.clone())
            .or_insert_with(|| delivery.decision.clone());
        if previous >= 2 {
            return;
        }
        let error = delivery.result.as_ref().unwrap_err();
        if previous == 1 {
            tracing::warn!(
                %error,
                window_id = %delivery.decision.window_id,
                wake_id = ?delivery.decision.wake_id,
                "PM wake failed after 2 attempts; held until owner/pane replacement or GUI restart"
            );
        } else {
            tracing::debug!(%error, window_id = %delivery.decision.window_id,
                "PM wake held for one retry at the next external opportunity");
        }
        state.pm_agent_idle_wakes.failed_delivery = Some((delivery, previous + 1));
    }

    /// Issue #3702 AC-2: deliver a held wake once the composer is submitted
    /// or cleared. Missing pending entries are a no-op so every pane submit
    /// can call this cheaply.
    pub(crate) fn flush_pending_pm_wake(&mut self, window_id: &str) {
        let Some(decision) = self
            .project_states
            .values()
            .find_map(|state| state.pending_pm_wakes.get(window_id))
            .cloned()
        else {
            return;
        };
        if self.pane_has_unsent_user_input(window_id) && !decision.unconfirmed {
            return;
        }
        match self.write_pm_wake_prompt(&decision) {
            Ok(PmWakeWrite::Queued) => {}
            Ok(PmWakeWrite::Discarded) => decision.was_dropped(),
            Ok(PmWakeWrite::Injected) => {
                tracing::info!(
                    window_id,
                    "delivered a PM wake held while the composer was busy"
                );
            }
            Ok(PmWakeWrite::Deferred | PmWakeWrite::Unconfirmed) => {}
            Err(error) => {
                tracing::warn!(
                    %error,
                    window_id,
                    "held PM wake prompt injection failed"
                );
            }
        }
    }

    #[cfg(all(test, unix))]
    pub(crate) fn retain_test_pm_wake(&mut self, id: &str, prompt: &str) {
        let address = self.window_lookup[id].clone();
        let context = self.project_context(&address.tab_id).unwrap();
        let project_root = context.project_root.clone();
        let wake_id = Some(uuid::Uuid::new_v4().to_string());
        pm_registry::with_active_pm_loop(
            &pm_registry::pm_prefs_path_for_repo_path(&project_root),
            || {
                let path = pm_registry::pm_loop_state_path_for_repo_path(&project_root);
                let mut state = pm_registry::load_pm_loop_state(&path).unwrap();
                state.last_wake_id = wake_id.clone();
                pm_registry::save_pm_loop_state(&path, &state).unwrap();
            },
        )
        .unwrap()
        .expect("the registered fixture PM loop is active");
        let decision = PmWakeDecision {
            project_root,
            wake_id,
            window_id: id.into(),
            prompt: prompt.into(),
            unconfirmed: false,
            periodic_input: None,
            idle_notifications: Default::default(),
        };
        self.project_state_mut(&context)
            .unwrap()
            .pending_pm_wakes
            .insert(id.into(), decision);
    }

    pub(crate) fn pane_has_unsent_user_input(&self, window_id: &str) -> bool {
        self.runtimes
            .get(window_id)
            .is_some_and(|runtime| runtime.has_unsent_user_input.load(Ordering::Acquire))
    }

    fn live_pm_for_tab(&self, tab_id: &str, session_id: &str) -> Option<String> {
        self.check_pm_window_owner(tab_id, session_id).ok()?;
        self.live_pm_window_id(session_id)
    }

    fn check_pm_window_owner(&self, tab_id: &str, session_id: &str) -> std::io::Result<()> {
        if self.active_agent_sessions.iter().any(|(window, session)| {
            session.session_id == session_id
                && session.tab_id != tab_id
                && self.is_live_pm_window_candidate(window)
        }) {
            return Err(std::io::Error::other(
                "The PM Session is running in another project.",
            ));
        }
        Ok(())
    }

    fn is_live_pm_window_candidate(&self, window_id: &str) -> bool {
        self.window_lookup.contains_key(window_id)
            && !matches!(
                self.window_status(window_id),
                Some(WindowProcessStatus::Stopped | WindowProcessStatus::Error)
            )
    }

    /// Window id of the live pane bound to `session_id`, if any: the session
    /// is in the active registry, its window is still in the catalog, and the
    /// composed window status is not terminal.
    pub(crate) fn live_pm_window_id(&self, session_id: &str) -> Option<String> {
        self.active_agent_sessions
            .iter()
            .find_map(|(window_id, session)| {
                (session.session_id == session_id && self.is_live_pm_window_candidate(window_id))
                    .then(|| window_id.clone())
            })
    }

    /// Issue #4258: whether the live PM pane is mid-turn (Running) or at a
    /// prompt (Waiting), where an injected wake would splice into the turn or
    /// be read as the prompt's answer. Both wake paths hold — never drop —
    /// their wake while this is true. A pane Running past the deferral bound
    /// is treated as stuck and woken; a Waiting one is only reported.
    fn pm_wake_pane_is_busy(
        &self,
        window_id: &str,
        loop_state: &pm_registry::PmLoopState,
        interval_secs: u64,
        now: &str,
    ) -> bool {
        let status = self.window_status(window_id);
        if !matches!(
            status,
            Some(WindowProcessStatus::Running | WindowProcessStatus::Waiting)
        ) {
            return false;
        }
        let past_bound = pm_wake_loop_is_quiet(
            loop_state,
            interval_secs.saturating_mul(PM_WAKE_BUSY_DEFER_MAX_INTERVALS),
            now,
        );
        let recent_output = self.window_last_output_at.get(window_id).is_some_and(|at| {
            gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(now).is_ok_and(|now| {
                now.signed_duration_since(*at).whole_seconds()
                    < interval_secs.saturating_mul(PM_WAKE_BUSY_DEFER_MAX_INTERVALS) as i64
            })
        });
        if !past_bound || recent_output {
            return true;
        }
        if self
            .active_agent_sessions
            .get(window_id)
            .zip(self.runtimes.get(window_id))
            .is_some_and(|(session, runtime)| {
                pm_wake_runtime_is_busy(
                    &gwt_agent::runtime_state_path(&self.sessions_dir, &session.session_id),
                    runtime.incarnation,
                )
            })
        {
            return true;
        }
        if status == Some(WindowProcessStatus::Waiting) {
            tracing::warn!(
                window_id,
                "PM wake still held: the PM pane has waited on a prompt past the deferral bound"
            );
            return true;
        }
        tracing::warn!(
            window_id,
            "PM Running observation passed the wake bound without current busy evidence; attempting protected recovery"
        );
        false
    }

    /// Issue #3607 AC-1: window id of a live PM registered by *another* project
    /// store of the same repository.
    ///
    /// Only a live one blocks. A dead registration in a split store must never
    /// leave the repository without a PM — the gate exists to stop duplicates,
    /// not to stop recovery.
    pub(crate) fn live_pm_window_id_in_another_store(&self, project_root: &Path) -> Option<String> {
        // At startup there may be thousands of project stores but no attached
        // window that could match any registration (#8121).
        if !self
            .active_agent_sessions
            .keys()
            .any(|id| self.is_live_pm_window_candidate(id))
        {
            return None;
        }
        let repository_key = pm_registry::pm_repository_key(project_root)?;
        let own_project_dir = gwt_core::paths::gwt_project_dir_for_repo_path(project_root);
        #[cfg(test)]
        test_gate::PM_STORE_SCANS.with(|count| count.set(count.get() + 1));
        pm_registry::pm_registrations_for_repository(&repository_key)
            .into_iter()
            .filter(|record| record.project_dir != own_project_dir)
            .find_map(|record| {
                let window_id = self.live_pm_window_id(&record.registration.session_id)?;
                tracing::warn!(
                    project_root = %project_root.display(),
                    other_store = %record.project_dir.display(),
                    session_id = %record.registration.session_id,
                    "PM ensure refused: this repository already has a live PM in another project store"
                );
                Some(window_id)
            })
    }

    /// Test fixture adapter for a PM whose launch has already completed.
    /// Production registration runs in the launch preparation worker. Fixtures
    /// keep the same stale-replacement and live-singleton registration rules.
    #[cfg(test)]
    pub(crate) fn register_pm_after_launch(
        &mut self,
        project_root: &Path,
        session_id: &str,
        agent_id: &str,
        worktree_path: &Path,
    ) {
        let prefs_path = pm_registry::pm_prefs_path_for_repo_path(project_root);
        let existing_alive = match pm_registry::load_pm_prefs(&prefs_path) {
            Ok(prefs) => prefs
                .registration
                .as_ref()
                .is_some_and(|existing| self.live_pm_window_id(&existing.session_id).is_some()),
            Err(_) => false,
        };
        let candidate = PmRegistration {
            session_id: session_id.to_string(),
            agent_id: agent_id.to_string(),
            worktree_path: worktree_path.to_string_lossy().into_owned(),
            created_at: Some(gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds()),
            consecutive_crashes: 0,
            next_not_before: None,
        };
        match pm_registry::try_register_pm(&prefs_path, candidate, |_| existing_alive) {
            Ok((_, pm_registry::PmRegisterOutcome::RejectedLive { existing })) => {
                tracing::warn!(
                    existing_session = %existing.session_id,
                    new_session = %session_id,
                    "PM launch completed while another live PM is registered; keeping existing"
                );
            }
            Ok((prefs, outcome)) => {
                // Issue #4394 AC-2: succession ends the replaced Session as a
                // PM even when it died without `pm.stop`, so restore cannot
                // bring it back as a second, unregistered PM.
                if let pm_registry::PmRegisterOutcome::ReplacedStale { previous } = outcome {
                    if previous.session_id != session_id {
                        super::startup::mark_auto_resume_source_completed(
                            &self.sessions_dir,
                            &previous.session_id,
                        );
                    }
                }
                self.sync_pm_session_cache(project_root, prefs.registration.as_ref());
                // Issue #7694: a stall recorded for the previous PM, or by a
                // process that is gone, says nothing about this registration.
                self.clear_pm_periodic_wake_stall(project_root);
            }
            Err(error) => {
                tracing::warn!(%error, "failed to write PM registration after launch");
            }
        }
    }

    /// Whether a window holds the project's Project Manager: the running one,
    /// one that starts or could not start, or the one saved from last time.
    pub(super) fn window_is_pm(
        &self,
        project_root: &Path,
        id: &str,
        window: &gwt::PersistedWindowState,
    ) -> bool {
        let Some(state) = self.project_state_for_root(project_root) else {
            return false;
        };
        state.pending_pm_launches.contains_key(id)
            || state.failed_pm_windows.contains(id)
            || window.session_id.as_ref().is_some_and(|session| {
                state.pm_sessions.get(project_root) == Some(session)
                    || state.saved_pm_session.as_ref() == Some(session)
            })
    }

    pub(super) fn pm_session_for_root(&self, project_root: &Path) -> Option<&String> {
        self.project_state_for_root(project_root)?
            .pm_sessions
            .get(project_root)
    }

    pub(super) fn refresh_pm_session_cache_for_current_owner(
        &mut self,
        context: &super::ProjectContext,
        window_id: &str,
        owner: &gwt::daemon_subscriber::ProjectOwnerIdentity,
    ) -> bool {
        if !self.project_context_is_current(context)
            || self.project_key_for_window(window_id) != Some(&context.project_key)
            || self
                .project_state(context)
                .and_then(|state| state.project_owner_identity.as_ref())
                .is_some_and(|accepted| accepted != owner)
            || self.project_state(context).is_some_and(|state| {
                state.pending_pm_launches.iter().any(|(pending, root)| {
                    root == &context.project_root && pending.as_str() != window_id
                })
            })
        {
            return false;
        }
        let path = pm_registry::pm_prefs_path_for_repo_path(&context.project_root);
        let prefs = match pm_registry::load_pm_prefs(&path) {
            Ok(prefs) => prefs,
            Err(error) => {
                tracing::warn!(project = %context.project_root.display(), %error, "failed to read PM registration");
                return false;
            }
        };
        let changed = self
            .pm_session_for_root(&context.project_root)
            .map(String::as_str)
            != prefs
                .registration
                .as_ref()
                .map(|registration| registration.session_id.as_str());
        self.sync_pm_session_cache(&context.project_root, prefs.registration.as_ref());
        changed
    }

    /// Keep the per-broadcast PM marker in step with the durable record.
    pub(super) fn sync_pm_session_cache(
        &mut self,
        project_root: &Path,
        registration: Option<&PmRegistration>,
    ) {
        let Some(state) = self.project_state_for_root_mut(project_root) else {
            return;
        };
        let changed = match registration {
            Some(registration) => {
                state.pm_fallback_restarts.left_behind = None;
                let changed = state.pm_sessions.get(project_root) != Some(&registration.session_id);
                state
                    .pm_sessions
                    .insert(project_root.to_path_buf(), registration.session_id.clone());
                changed
            }
            None => state.pm_sessions.remove(project_root).is_some(),
        };
        if state.startup_pm_wait_until.is_some() && registration.is_some() {
            self.queue_gui_slice_continue();
        }
        if changed {
            if let Some(context) = self.project_context_for_root(project_root) {
                // Works consumes the observer's role as well as WorkspaceState.
                // Recapture it even when inventory already installed the runtime.
                let _ = self.active_work_projection_broadcast_for_tab(&context.tab_id);
            }
        }
    }

    pub(super) fn owner_pm_lifecycle_events(
        &mut self,
        context: &super::ProjectContext,
        outcome: gwt::project_runtime::pm_delivery::PmLifecycleOutcome,
    ) -> Vec<OutboundEvent> {
        if self
            .pm_session_for_root(&context.project_root)
            .is_some_and(|current| current != &outcome.session_id)
        {
            return Vec::new();
        }
        self.sync_pm_session_cache(&context.project_root, outcome.prefs.registration.as_ref());
        let mut status = pm_status_from_launch_prefs(
            &self.sessions_dir,
            &context.project_root,
            &outcome.prefs,
            None,
        );
        self.project_pm_starting(context, &mut status);
        let mut events = vec![OutboundEvent::project(context.project_key.clone(), status)];
        if outcome.conversation_is_gone {
            events.extend(self.start_pm_after_a_lost_conversation(context, &outcome.session_id));
        } else if outcome.respawn {
            events.extend(self.ensure_pm_agent_for_tab(&context.tab_id, PmEnsureTrigger::Explicit));
        } else if outcome.prefs.registration.is_some() {
            // It waits after a crash, and nobody else brings it back.
            self.retry_pm_later(&context.tab_id);
        }
        events
    }

    /// The tool does not have the conversation any more, so opening it again
    /// would only end the same way. The next one starts a new conversation and
    /// reads what gwt keeps of this one.
    fn start_pm_after_a_lost_conversation(
        &mut self,
        context: &super::ProjectContext,
        session: &str,
    ) -> Vec<OutboundEvent> {
        let window = self.project_window_of_session(&context.project_key, session);
        let Some(state) = self.project_state_mut(context) else {
            return Vec::new();
        };
        state.failed_pm_windows.extend(window);
        let restarts = &mut state.pm_fallback_restarts;
        restarts.left_behind = Some(LeftBehind {
            session: session.to_owned(),
            goes_on: false,
        });
        let starts_now = restarts.admit(Instant::now());
        tracing::warn!(
            project_root = %context.project_root.display(),
            session_id = session,
            starts_now,
            "the tool of the Project Manager does not have its conversation any more; starting a new one"
        );
        if starts_now {
            let trigger = PmEnsureTrigger::RestartFallback(CONVERSATION_GONE.into());
            return self.ensure_pm_agent_for_tab(&context.tab_id, trigger);
        }
        self.retry_pm_later(&context.tab_id);
        Vec::new()
    }

    fn retry_pm_later(&mut self, tab_id: &str) {
        let tabs = &mut self.pending_pm_launch_retry_tabs;
        if !tabs.iter().any(|tab| tab == tab_id) {
            tabs.push(tab_id.to_owned());
        }
    }

    /// The next start takes the place of the ones that failed.
    fn close_failed_pm_windows(&mut self, context: &super::ProjectContext) -> Vec<OutboundEvent> {
        let Some(state) = self.project_state_mut(context) else {
            return Vec::new();
        };
        let failed = std::mem::take(&mut state.failed_pm_windows)
            .into_iter()
            .filter(|id| !state.pending_pm_launches.contains_key(id))
            .collect::<Vec<_>>();
        failed
            .into_iter()
            .flat_map(|id| self.close_window_events(&id))
            .collect()
    }

    fn pm_window_ids(&self, tab_id: &str) -> HashSet<String> {
        self.tab(tab_id)
            .map(|tab| {
                tab.workspace
                    .persisted()
                    .windows
                    .iter()
                    .map(|window| window.id.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Track windows added by a PM spawn so launch completion can write the
    /// registration (keyed by combined window id, mapped to project root).
    fn mark_new_pm_windows(&mut self, tab_id: &str, before: &HashSet<String>, project_root: &Path) {
        let new_ids: Vec<String> = self
            .tab(tab_id)
            .map(|tab| {
                tab.workspace
                    .persisted()
                    .windows
                    .iter()
                    .filter(|window| !before.contains(&window.id))
                    .map(|window| crate::runtime_support::combined_window_id(tab_id, &window.id))
                    .collect()
            })
            .unwrap_or_default();
        if let Some(state) = self.project_state_for_root_mut(project_root) {
            for combined in new_ids {
                // Only the latest accepted PM request may update this root's cache.
                state
                    .pending_pm_launches
                    .retain(|_, root| root != project_root);
                state
                    .pending_pm_launches
                    .insert(combined, project_root.to_path_buf());
            }
        }
    }

    /// A resume can reuse its saved diagnostic row. Track the accepted routing
    /// intent rather than requiring a newly allocated workspace row.
    fn mark_pm_resume_launches(
        &mut self,
        tab_id: &str,
        before: &HashSet<String>,
        source_session_id: &str,
    ) {
        let Some(context) = self.project_context(tab_id) else {
            return;
        };
        let accepted: Vec<_> = self
            .pending_auto_resume_sources
            .iter()
            .filter(|(window, source)| {
                !before.contains(*window)
                    && source.as_str() == source_session_id
                    && self
                        .pending_launch_completions
                        .get(*window)
                        .is_some_and(|pending| {
                            pending.current.load(std::sync::atomic::Ordering::Acquire)
                                && pending.context.as_ref() == Some(&context)
                        })
            })
            .map(|(window, _)| window.clone())
            .collect();
        if let Some(state) = self.project_state_mut(&context) {
            for window in accepted {
                state
                    .pending_pm_launches
                    .retain(|_, root| root != &context.project_root);
                state
                    .pending_pm_launches
                    .insert(window, context.project_root.clone());
            }
        }
    }

    /// Resume the registered PM's own conversation (FR-003), recording the
    /// successor pane so launch completion rewrites `agents.json`.
    ///
    /// Issue #4375: when the Session lives in the canonical PM worktree the
    /// spawn now waits on an off-loop preparation, so the marking travels with
    /// the continuation. Marking here would find no pane and the registration
    /// would keep naming the dead session.
    fn resume_registered_pm_session(
        &mut self,
        tab_id: &str,
        project_root: &Path,
        session: gwt_agent::Session,
    ) -> Vec<OutboundEvent> {
        if pm_registry::is_pm_worktree(&session.worktree_path) {
            return self.spawn_pm_worktree_preparation(PmWorktreeContinuation::ResumeSession {
                tab_id: tab_id.to_string(),
                project_root: project_root.to_path_buf(),
                session: Box::new(session),
                workspace_resume_context: None,
                origin: RestoreOrigin::Automatic,
                register_pm_launch: true,
            });
        }
        let before = self.pending_auto_resume_sources.keys().cloned().collect();
        let source_session_id = session.id.clone();
        let events =
            self.spawn_restored_agent_session(tab_id, session, None, RestoreOrigin::Automatic);
        self.mark_pm_resume_launches(tab_id, &before, &source_session_id);
        events
    }

    fn spawn_pm_agent(
        &mut self,
        tab_id: &str,
        project_root: &Path,
        restart_source: Option<String>,
        left_behind: Option<String>,
    ) -> Vec<OutboundEvent> {
        self.spawn_pm_worktree_preparation(PmWorktreeContinuation::FreshSpawn {
            restart_source,
            left_behind,
            tab_id: tab_id.to_string(),
            project_root: project_root.to_path_buf(),
        })
    }

    /// Issue #4375 AC-1: run one PM worktree preparation off the GUI event
    /// loop, then resume the spawn it gates from the completion event.
    ///
    /// The in-flight gate preserves the singleton property the synchronous path
    /// got for free: while a preparation is running, a second ensure for the
    /// same repository must not start another one and land a second PM pane.
    pub(super) fn spawn_pm_worktree_preparation(
        &mut self,
        continuation: PmWorktreeContinuation,
    ) -> Vec<OutboundEvent> {
        let Some(context) = self.project_context(continuation.tab_id()) else {
            return Vec::new();
        };
        let project_root = continuation.project_root().to_path_buf();
        let Some(state) = self.project_state_mut(&context) else {
            return Vec::new();
        };
        if !state
            .pending_pm_worktree_preparations
            .insert(project_root.clone())
        {
            tracing::info!(
                project_root = %project_root.display(),
                "PM worktree preparation already in flight; not starting a second one"
            );
            return Vec::new();
        }
        let proxy = self.proxy.for_project(context);
        let spawned = self.blocking_tasks.try_spawn(move || {
            let result = continuation.prepare();
            proxy.send(UserEvent::PmWorktreePrepared {
                continuation: Box::new(continuation),
                result,
            });
        });
        if let Err(error) = spawned {
            // Nothing will report back, so release the gate here instead of
            // leaving the repository permanently unpreparable.
            if let Some(state) = self.project_state_for_root_mut(&project_root) {
                state.pending_pm_worktree_preparations.remove(&project_root);
            }
            return self.pm_worktree_preparation_failed_events(&project_root, &error);
        }
        Vec::new()
    }

    /// Issue #4375: resume the spawn that the PM worktree preparation gated.
    pub(crate) fn handle_pm_worktree_prepared(
        &mut self,
        continuation: PmWorktreeContinuation,
        result: Result<PathBuf, String>,
    ) -> Vec<OutboundEvent> {
        let Some(state) = self.project_state_for_root_mut(continuation.project_root()) else {
            return Vec::new();
        };
        state
            .pending_pm_worktree_preparations
            .remove(continuation.project_root());
        if result.is_ok() {
            state.project_attention_notice.take();
        }
        let tab_id = continuation.tab_id().to_string();
        let mut events = match result {
            Err(error) => {
                self.pm_worktree_preparation_failed_events(continuation.project_root(), &error)
            }
            Ok(worktree) => match continuation {
                PmWorktreeContinuation::FreshSpawn {
                    tab_id,
                    project_root,
                    restart_source,
                    left_behind,
                } => self.spawn_prepared_pm_agent(
                    &tab_id,
                    &project_root,
                    &worktree,
                    restart_source.as_deref(),
                    left_behind,
                ),
                PmWorktreeContinuation::ResumeSession {
                    tab_id,
                    project_root: _,
                    session,
                    workspace_resume_context,
                    origin,
                    register_pm_launch,
                } => {
                    let before = register_pm_launch
                        .then(|| self.pending_auto_resume_sources.keys().cloned().collect());
                    let source_session_id = session.id.clone();
                    let spawned = self.spawn_prepared_restored_agent_session(
                        &tab_id,
                        *session,
                        workspace_resume_context,
                        origin,
                    );
                    if let Some(before) = before {
                        self.mark_pm_resume_launches(&tab_id, &before, &source_session_id);
                    }
                    spawned
                }
            },
        };
        // FR-026: the preparation is where the PM's live state actually
        // changes now, so it is also where the settings panel learns about it.
        if let Some(context) = self.project_context(&tab_id) {
            events.extend(self.pm_status_broadcast_events(&context));
        }
        events
    }

    fn pm_restart_notice(
        context: &super::ProjectContext,
        reason: &str,
        registered: bool,
    ) -> OutboundEvent {
        let action = if registered {
            "Resuming the registered conversation."
        } else {
            "Starting a new conversation."
        };
        OutboundEvent::project(
            context.project_key.clone(),
            BackendEvent::SchedulerToast {
                host_notice: false,
                notification_transition: None,
                notification_transition_id: None,
                level: "warn".into(),
                message: format!("The Project Manager could not resume the previous conversation. {reason} {action}"),
                issue_number: None,
            },
        )
    }

    fn spawn_prepared_pm_agent(
        &mut self,
        tab_id: &str,
        project_root: &Path,
        worktree: &Path,
        restart_source: Option<&str>,
        left_behind: Option<String>,
    ) -> Vec<OutboundEvent> {
        let taken_over = self
            .project_state_for_root(project_root)
            .and_then(|state| state.pm_fallback_restarts.left_behind())
            .map(str::to_string);
        let session = |id| (self.sessions_dir.as_path(), id);
        let (config, fallback, carried_on) = match Self::pm_launch_draft(
            project_root,
            worktree,
            restart_source.map(session),
            taken_over.as_deref().map(session),
        ) {
            Ok(config) => config,
            Err(error) => {
                if error.contains(gwt::execution_environments::WAITS_FOR_A_YES) {
                    Self::record_pm_start_block(
                        project_root,
                        pm_registry::PmStartBlockKind::LaunchFailed,
                        error.clone(),
                    );
                }
                if gwt::bypass_notice::waits_for_the_answer(&error) {
                    // The conversation goes on after the answer.
                    if let Some(state) = self.project_state_for_root_mut(project_root) {
                        state.pm_fallback_restarts.deferred_source =
                            restart_source.map(str::to_string);
                    }
                    self.hold_pm_until_the_notice_is_answered(tab_id);
                }
                return self.pm_worktree_preparation_failed_events(project_root, &error);
            }
        };
        let Some(context) = self.project_context(tab_id) else {
            return Vec::new();
        };
        if self.start_waits_for_agent_update(Some(config.agent_id.command())) {
            if let (Some(source), Some(state)) = (
                restart_source,
                self.project_state_for_root_mut(project_root),
            ) {
                let restarts = &mut state.pm_fallback_restarts;
                restarts.deferred_source = restarts.asked_for.then(|| source.to_string());
            }
            self.hold_pm_for_agent_update(tab_id);
            return Vec::new();
        }
        let mut events = Vec::new();
        if let Some(reason) = &fallback {
            events.push(Self::pm_restart_notice(&context, reason, false));
        }
        let resuming = config.session_mode == gwt_agent::SessionMode::Resume;
        let before = self.pm_window_ids(tab_id);
        match self.spawn_agent_window_with_identity(tab_id, config, None, None) {
            Ok(spawned) => {
                self.mark_new_pm_windows(tab_id, &before, project_root);
                events.extend(spawned);
                events.extend(self.close_failed_pm_windows(&context));
                if !carried_on {
                    self.give_up_the_left_conversation(project_root);
                    Self::record_new_conversation(project_root, fallback.or(left_behind));
                }
            }
            Err(error) if resuming => {
                let reason = Self::user_facing_launch_error_detail(&error);
                events.push(Self::pm_restart_notice(&context, &reason, false));
                events.extend(self.spawn_prepared_pm_agent(
                    tab_id,
                    project_root,
                    worktree,
                    None,
                    Some(reason),
                ));
            }
            Err(error) => {
                tracing::warn!(error, "PM silent spawn failed");
            }
        }
        events
    }

    #[cfg(test)]
    pub(crate) fn pm_new_launch_config(
        project_root: &Path,
        worktree: &Path,
    ) -> Result<gwt_agent::LaunchConfig, String> {
        Self::pm_launch_draft(project_root, worktree, None, None).map(|(config, ..)| config)
    }

    #[cfg(test)]
    pub(super) fn pm_launch_config_after(
        project_root: &Path,
        worktree: &Path,
        left_behind: (&Path, &str),
    ) -> gwt_agent::LaunchConfig {
        Self::pm_launch_draft(project_root, worktree, None, Some(left_behind))
            .expect("launch draft")
            .0
    }

    /// Whether the earlier conversation goes on is the last part.
    /// Reservation stays owner-local even for Restart with a native conversation.
    /// `restart` is opened again where it can be. `left_behind` could not be
    /// started before, so it is only handed over.
    fn pm_launch_draft(
        project_root: &Path,
        worktree: &Path,
        restart: Option<(&Path, &str)>,
        left_behind: Option<(&Path, &str)>,
    ) -> Result<(gwt_agent::LaunchConfig, Option<String>, bool), String> {
        gwt::agent_registry::ensure_pm_for_launch()
            .map_err(|error| format!("PM setup is unavailable: {error}"))?;
        let prefs =
            pm_registry::load_pm_prefs(&pm_registry::pm_prefs_path_for_repo_path(project_root))
                .map_err(|error| format!("PM launch profile is unavailable: {error}"))?;
        let key = gwt_core::paths::project_scope_hash(project_root);
        let snapshot = gwt::agent_registry::SessionMemberSnapshot::load()
            .map_err(|error| format!("PM selection is unavailable: {error}"))?;
        let member = snapshot
            .configured_pm_member(&key)
            .map_err(|error| format!("PM selection is unavailable: {error}"))?;
        let profile = prefs
            .settings
            .launch_profile_with_agent_defaults(project_root);
        // Issue #9052: the first place in the machine's order that has Level 3
        // left. A restarted conversation stays where it is until then.
        let running = restart.and_then(|(sessions, id)| Self::pm_runs_on(sessions, id));
        let ran_on = restart
            .or(left_behind)
            .and_then(|(sessions, id)| Self::pm_runs_on(sessions, id));
        let place =
            pm_registry::project_manager_place(project_root, &profile.agent_id, running.as_ref());
        let tool = place.tool;
        if let (None, Some(reason)) = (
            &place.account,
            pm_registry::project_manager_waits_for_a_yes(project_root, &profile.agent_id),
        ) {
            return Err(reason);
        }
        let profile =
            profile.for_project_manager(&tool, member.as_ref().map(|member| &member.traits));
        let source = restart
            .or(left_behind)
            .and_then(|(sessions, id)| Self::saved_session(sessions, id));
        // Without a conversation on record there is nothing to move, and the
        // restart says why none is opened again.
        let conversation = source
            .as_ref()
            .filter(|_| restart.is_some())
            .filter(|source| gwt::conversation_move::conversation_to_hand_over(source).is_some())
            .map(|source| conversation_move(source, &tool, place.account.as_deref(), place.left));
        let copy = match &conversation {
            Some(ConversationMove::Copy(transcript)) => Some(transcript.clone()),
            _ => None,
        };
        // T-052: the `$gwt-pm` bootstrap prompt resolves against the guidance
        // skill that managed-asset materialization writes into this worktree.
        // Writing it here instead would be futile — the launch's own asset
        // refresh prunes unbundled `gwt-*` skills right after.
        let (mut config, mut fallback) = Self::pm_launch_config_with_restart(
            worktree,
            &profile,
            restart.filter(|_| {
                conversation
                    .as_ref()
                    .is_none_or(|conversation| *conversation == ConversationMove::Resume)
            }),
            copy.clone(),
        );
        config.execution_account_id = place.account;
        gwt::pm_skills::leave_out_other_skills(&mut config);
        // Whatever is not opened again is handed over, also when it was meant
        // to be opened and cannot.
        let left_behind = source
            .as_ref()
            .filter(|_| config.predecessor_session_id.is_none())
            .and_then(gwt::conversation_move::conversation_to_hand_over);
        if let Some(from) = left_behind {
            config.env_vars.insert(
                gwt::conversation_move::TOOK_OVER_FROM_ENV.into(),
                from.into(),
            );
        }
        if let (Some(session_id), None, Some(running)) = (left_behind, &copy, &ran_on) {
            let name = |tool: &str| {
                gwt_agent::resolve_agent_id(tool)
                    .map_or(tool.to_string(), |agent| agent.display_name().to_string())
            };
            let before = &running.tool;
            if *before != tool {
                fallback = Some(format!(
                    "It moves from {} to {}.",
                    name(before),
                    name(&tool)
                ));
            } else if fallback.is_none() && restart.is_some() {
                fallback = Some(format!("It moves to another account of {}.", name(&tool)));
            }
            let start = pm_registry::pm_bootstrap_prompt(&config.agent_id);
            let prompt = pm_registry::pm_handover_prompt(
                &config.agent_id,
                &name(before),
                session_id,
                gwt::overall_pm::is_home(project_root),
            );
            for text in &mut config.args {
                if text == start {
                    text.clone_from(&prompt);
                }
            }
        }
        let member = if config.predecessor_session_id.is_some() {
            snapshot
                .pm_launch_member(&key, restart)
                .map_err(|error| format!("PM predecessor is unavailable: {error}"))?
        } else {
            member
        };
        config.env_vars.insert(
            "GWT_PM_EXPECTED_MEMBER_ID".into(),
            member
                .map(|member| member.agent_member_id)
                .unwrap_or_default(),
        );
        config.env_vars.insert(
            "GWT_PM_PROFILE_REVISION".into(),
            pm_registry::pm_profile_revision(&prefs),
        );
        let carried_on = copy.is_some() || config.session_mode == gwt_agent::SessionMode::Resume;
        Ok((config, fallback, carried_on))
    }

    /// Issue #4375 AC-3: a PM worktree preparation that failed stays visible.
    ///
    /// The synchronous path only logged, so a PM pane that never appeared — a
    /// Git error, a full disk — was indistinguishable from one the project had
    /// deliberately opted out of.
    fn pm_worktree_preparation_failed_events(
        &self,
        project_root: &Path,
        error: &str,
    ) -> Vec<OutboundEvent> {
        if error.contains("Git needs attention") {
            return self.project_attention_events(project_root, Some(error), None);
        }
        let Some(context) = self.project_context_for_root(project_root) else {
            return Vec::new();
        };
        tracing::warn!(
            project_root = %project_root.display(),
            error,
            "failed to prepare the PM worktree; PM not started"
        );
        vec![OutboundEvent::project(
            context.project_key.clone(),
            BackendEvent::SchedulerToast {
                host_notice: false,
                notification_transition: None,
                notification_transition_id: None,
                level: if gwt::bypass_notice::waits_for_the_answer(error) {
                    "info".to_string()
                } else {
                    "error".to_string()
                },
                message: if error.contains(gwt::execution_environments::WAITS_FOR_A_YES) {
                    format!("The Project Manager waits. {error}")
                } else {
                    format!(
                        "PM worktree preparation failed for {}: {error}",
                        project_root.display()
                    )
                },
                issue_number: None,
            },
        )
        .with_error_project_root(&context.project_root)]
    }

    #[cfg(test)]
    pub(crate) fn pm_launch_config(
        worktree: &Path,
        profile: &pm_registry::PmLaunchProfile,
    ) -> gwt_agent::LaunchConfig {
        Self::pm_launch_config_with_restart(worktree, profile, None, None).0
    }

    /// SPEC-3431 FR-026: the launch config for a new PM reservation.
    ///
    /// Pure so the resolved agent/model can be asserted without spawning.
    /// The canonical worktree remains the config and Session identity; the
    /// launch worker selects the separate PM runtime as the provider's cwd.
    /// `suppress_execution_control` is set because the PM is a conversational
    /// role, not an execution-controlled implementation session.
    ///
    /// Permissions are always skipped (FR-012, user ruling 2026-08-06). The PM
    /// subscribes, reconciles, registers Issues, and instructs launches with no
    /// user present, so a permission prompt in that loop is a deadlock nobody
    /// is watching. Same reasoning as Issues'
    /// `force_skip_permissions_for_autonomous`, and likewise not a per-project
    /// choice — a PM that can be configured into a hang will eventually hang.
    pub(super) fn pm_launch_config_with_restart(
        worktree: &Path,
        profile: &pm_registry::PmLaunchProfile,
        restart: Option<(&Path, &str)>,
        copy: Option<PathBuf>,
    ) -> (gwt_agent::LaunchConfig, Option<String>) {
        let profile = profile.clone().normalized();
        let agent_id = gwt_agent::resolve_agent_id(&profile.agent_id)
            .unwrap_or(gwt_agent::AgentId::ClaudeCode);
        let conversation = restart
            .map(|(sessions, source)| {
                pm_registry::pm_restart_handle(&agent_id, worktree, sessions, source)
                    .map(|handle| (source, handle))
            })
            .transpose();
        let bootstrap = pm_registry::pm_bootstrap_prompt(&agent_id);
        let mut builder = gwt_agent::AgentLaunchBuilder::new(agent_id)
            .working_dir(worktree.to_path_buf())
            .skip_permissions(true)
            .codex_speed(profile.codex_speed.unwrap_or_default())
            .fast_mode(profile.fast_mode.unwrap_or(false));
        if pm_registry::pm_autonomous_bootstrap_allowed(worktree) {
            builder = builder.initial_prompt(bootstrap);
        }
        if let Some(transcript) = copy {
            builder = builder.copied_conversation(transcript);
        }
        if let Some(model) = profile.model.as_deref() {
            builder = builder.model(model);
        }
        if let Some(reasoning) = profile.reasoning.as_deref() {
            builder = builder.reasoning_level(reasoning);
        }
        // The builder materializes provider-specific argv, so set the exact
        // conversation before building, including Codex's resume subcommand.
        let fallback = match conversation {
            Ok(Some((source, handle))) => {
                builder = builder
                    .session_mode(gwt_agent::SessionMode::Resume)
                    .resume_session_id(handle)
                    .predecessor_session_id(source.to_owned());
                None
            }
            Ok(None) => None,
            Err(reason) => Some(reason),
        };
        let mut config = builder.build();
        config.suppress_execution_control = true;
        config.keep_waits_short();
        if let Some(scratch) = pm_registry::pm_scratch_dir_for_pm_worktree(worktree) {
            config.env_vars.insert(
                pm_registry::GWT_PM_SCRATCH_DIR_ENV.to_string(),
                scratch.to_string_lossy().into_owned(),
            );
        }
        (config, fallback)
    }
}

/// Test-only gate: the PM ensure is opt-in per test thread. Without it every
/// pre-existing startup/restore test that drives bootstrap or project-open
/// would spawn a PM pane — and its async launch thread — polluting session
/// and window counts across the suite. Production builds compile this out.
#[cfg(test)]
pub(crate) mod test_gate {
    use std::cell::Cell;

    thread_local! {
        pub(crate) static PM_ENSURE_ENABLED: Cell<bool> = const { Cell::new(false) };
        pub(crate) static PM_STORE_SCANS: Cell<usize> = const { Cell::new(0) };
    }

    /// RAII enable for PM ensure in a test; resets on drop.
    pub(crate) struct PmEnsureTestGuard;

    impl PmEnsureTestGuard {
        pub(crate) fn enable() -> Self {
            PM_ENSURE_ENABLED.with(|cell| cell.set(true));
            PmEnsureTestGuard
        }
    }

    impl Drop for PmEnsureTestGuard {
        fn drop(&mut self) {
            PM_ENSURE_ENABLED.with(|cell| cell.set(false));
        }
    }
}

#[cfg(test)]
mod agent_idle_wake_retry_tests {
    use super::AgentIdleWakes;

    #[test]
    fn undelivered_agent_idle_wake_retries_back_off_until_a_new_edge() {
        // A PM that stays busy cannot take the notification; retrying every
        // second for that whole time re-read the PM and Issues state on the
        // UI thread each time (#8121).
        let mut wakes = AgentIdleWakes::default();
        let delays: Vec<u64> = (0..6).map(|_| wakes.next_retry_delay().as_secs()).collect();
        assert_eq!(delays, [1, 2, 4, 8, 8, 8]);
        wakes.reset_retry_delay();
        assert_eq!(wakes.next_retry_delay().as_secs(), 1);
    }
}

#[cfg(test)]
mod delivery_tests {
    use gwt_core::test_support::{env_lock, ScopedGwtHome};

    use super::*;
    use crate::app_runtime::tests::{
        attach_live_pm_pane, pm_wake_fixture, replace_live_pm_pane, seed_pm_session_escalation,
    };
    use crate::app_runtime::{AppEventProxy, BlockingTaskSpawner, BlockingTestTaskQueue};

    fn finish_input_task(runtime: &mut AppRuntime, tasks: &BlockingTestTaskQueue, index: usize) {
        let task = tasks.lock().unwrap().remove(index);
        task();
        let AppEventProxy::Stub(recorded) = &runtime.proxy else {
            panic!("input fixture proxy");
        };
        let recorded = recorded.clone();
        let events = std::mem::take(&mut *recorded.lock().unwrap());
        for event in events {
            let Some(event) = runtime.accept_project_completion(event) else {
                continue;
            };
            match event {
                UserEvent::RemoteRuntimeCommandComplete(completion) => {
                    runtime.handle_remote_runtime_command_complete(*completion);
                }
                event => recorded.lock().unwrap().push(event),
            }
        }
    }

    fn worker_idle() -> super::IdleNotice {
        super::IdleNotice {
            label: "worker".into(),
            again: false,
        }
    }

    #[test]
    fn pm_wake_idle_delivery_preserves_the_existing_composer_slot() {
        let _env_lock = env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let (repo, mut runtime, window_id) = pm_wake_fixture(&temp);
        let _pane = attach_live_pm_pane(&mut runtime, &window_id);
        let held = PmWakeDecision {
            periodic_input: None,
            project_root: repo.clone(),
            window_id: window_id.clone(),
            prompt: "HELD-WAKE\r".into(),
            wake_id: None,
            unconfirmed: false,
            idle_notifications: Default::default(),
        };
        runtime
            .project_state_for_root_mut(&repo)
            .unwrap()
            .pending_pm_wakes
            .insert(window_id.clone(), held.clone());
        let idle = PmWakeDecision {
            periodic_input: None,
            prompt: "[gwt] Agent idle: worker\r".into(),
            idle_notifications: [("worker".into(), worker_idle())].into(),
            ..held.clone()
        };
        pm_registry::set_pm_paused(&repo, true).unwrap();
        assert_eq!(
            runtime.write_pm_wake_prompt(&idle).unwrap(),
            PmWakeWrite::Deferred
        );
        assert_eq!(
            runtime
                .project_state_for_root(&repo)
                .unwrap()
                .pending_pm_wakes
                .get(&window_id),
            Some(&held),
            "paused idle delivery must preserve the regular slot"
        );
        pm_registry::set_pm_paused(&repo, false).unwrap();
        assert_eq!(
            runtime.write_pm_wake_prompt(&idle).unwrap(),
            PmWakeWrite::Discarded
        );
        assert_eq!(
            runtime
                .project_state_for_root(&repo)
                .unwrap()
                .pending_pm_wakes
                .get(&window_id),
            Some(&held),
            "stale idle delivery must preserve the regular slot"
        );
        let idle = PmWakeDecision {
            periodic_input: None,
            wake_id: pm_registry::load_pm_loop_state(
                &pm_registry::pm_loop_state_path_for_repo_path(&repo),
            )
            .unwrap()
            .last_wake_id,
            ..idle
        };
        assert_eq!(
            runtime.write_pm_wake_prompt(&idle).unwrap(),
            PmWakeWrite::Queued
        );
        assert_eq!(
            runtime
                .project_state_for_root(&repo)
                .unwrap()
                .pending_pm_wakes
                .get(&window_id),
            Some(&held)
        );
    }

    #[test]
    fn stale_idle_completion_preserves_paused_and_resumed_loop_state() {
        let _env_lock = env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for resume in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let _home = ScopedGwtHome::set(temp.path());
            let (repo, mut runtime, window_id) = pm_wake_fixture(&temp);
            let _pane = attach_live_pm_pane(&mut runtime, &window_id);
            let target = &runtime.runtimes[&window_id];
            let owner_pane_id = target.owner_pane_id.clone();
            let incarnation = target.incarnation;
            let owner_identity = target.owner_identity.clone();
            let loop_path = pm_registry::pm_loop_state_path_for_repo_path(&repo);
            let state = pm_registry::PmLoopState {
                last_wake_id: Some("old-idle".into()),
                last_user_prompt_at: Some("2026-10-10T00:01:00Z".into()),
                ..Default::default()
            };
            pm_registry::save_pm_loop_state(&loop_path, &state).unwrap();
            let decision = PmWakeDecision {
                periodic_input: None,
                project_root: repo.clone(),
                window_id,
                prompt: "[gwt] Agent idle: worker\r".into(),
                wake_id: state.last_wake_id,
                unconfirmed: false,
                idle_notifications: [("worker".into(), worker_idle())].into(),
            };
            pm_registry::set_pm_paused(&repo, true).unwrap();
            if resume {
                pm_registry::set_pm_paused(&repo, false).unwrap();
            }
            let latest = pm_registry::load_pm_loop_state(&loop_path).unwrap();
            let context = runtime.project_context_for_root(&repo).unwrap();
            runtime.pm_wake_delivery_complete(PmWakeDelivery {
                context,
                decision,
                owner_pane_id,
                incarnation,
                owner_identity,
                result: Ok(PmWakeWrite::Injected),
                detail: None,
            });
            assert_eq!(
                pm_registry::load_pm_loop_state(&loop_path).unwrap(),
                latest,
                "old idle completion must preserve the current activation and conversation"
            );
        }
    }

    use gwt::project_runtime::pm_delivery::PmWakePromptCapture as PromptCapture;

    fn normal_wake(project_root: PathBuf, window_id: String) -> PmWakeDecision {
        let wake_id = Some(uuid::Uuid::new_v4().to_string());
        pm_registry::save_pm_loop_state(
            &pm_registry::pm_loop_state_path_for_repo_path(&project_root),
            &pm_registry::PmLoopState {
                last_wake_id: wake_id.clone(),
                ..Default::default()
            },
        )
        .unwrap();
        PmWakeDecision {
            periodic_input: None,
            project_root,
            window_id,
            wake_id,
            prompt: "WORKER-WAKE\r".into(),
            idle_notifications: Default::default(),
            unconfirmed: false,
        }
    }

    #[test]
    fn issue_6691_preparation_failure_is_retained_and_warned_once() {
        let _env_lock = env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let (repo, mut runtime, window_id) = pm_wake_fixture(&temp);
        let _pane = attach_live_pm_pane(&mut runtime, &window_id);
        // Restore the injected fault before the real PM owner drains, including
        // on assertion panic: exact member cleanup requires readable PM prefs.
        struct RestorePrefs(PathBuf, Vec<u8>);
        impl Drop for RestorePrefs {
            fn drop(&mut self) {
                std::fs::write(&self.0, &self.1).expect("restore PM prefs before owner teardown");
            }
        }
        let prefs_path = pm_registry::pm_prefs_path_for_repo_path(&repo);
        let _restore_prefs = RestorePrefs(prefs_path.clone(), std::fs::read(&prefs_path).unwrap());
        let (spawner, tasks) = BlockingTaskSpawner::queued();
        runtime.blocking_tasks = spawner;
        let trace_path = temp.path().join("wake-preparation-failure.jsonl");
        let _subscriber = tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .json()
                .with_max_level(tracing::Level::WARN)
                .with_writer(std::sync::Mutex::new(
                    std::fs::File::create(&trace_path).unwrap(),
                ))
                .finish(),
        );
        let decision = normal_wake(repo.clone(), window_id.clone());
        std::fs::write(&prefs_path, "invalid").unwrap();
        assert_eq!(
            runtime.write_pm_wake_prompt(&decision),
            Ok(PmWakeWrite::Deferred)
        );
        for _ in 0..4 {
            assert!(runtime.retry_held_pm_wake(&repo));
        }
        assert!(tasks.lock().unwrap().is_empty());
        assert_eq!(
            runtime
                .project_state_for_root(&repo)
                .unwrap()
                .pending_pm_wakes[&window_id],
            decision
        );
        let warnings = std::fs::read_to_string(&trace_path).unwrap();
        let failures_logged = warnings
            .lines()
            .filter(|row| row.contains("PM wake failed after 2 attempts"))
            .count();
        assert_eq!(
            failures_logged, 1,
            "preparation failures use the same finite diagnostic budget"
        );
    }

    #[test]
    fn issue_6691_host_failure_retries_once_and_recovers_without_duplicate_wakes() {
        use axum::{extract::State, http::StatusCode, routing::post, Json, Router};
        use gwt_core::daemon::{DaemonEndpoint, RuntimeScope, RuntimeTarget};
        use gwt_core::test_support::ScopedEnvOverride;
        use std::sync::atomic::AtomicUsize;

        let _env_lock = env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Recovery asserts the real ACK, not delivery or readiness latency.
        let _budgets = [
            "GWT_TEST_BUDGET_PM_WAKE_DELIVERY_MS",
            "GWT_TEST_BUDGET_HOOK_LIVE_ATTEMPT_MS",
            "GWT_TEST_BUDGET_HOOK_LIVE_READINESS_MS",
        ]
        .map(|key| {
            ScopedEnvOverride::set(
                key,
                gwt_core::deadline_budget::HANG_GUARD
                    .as_millis()
                    .to_string(),
            )
        });
        for failures in [1, 2] {
            let temp = tempfile::tempdir().unwrap();
            let home = gwt_core::paths::normalize_windows_child_process_path(
                &temp.path().canonicalize().unwrap(),
            );
            let _home = ScopedGwtHome::set(&home);
            let _native_userprofile = ScopedEnvOverride::set("USERPROFILE", &home);
            let _runner = ScopedEnvOverride::set(
                "GWT_TEST_PM_HOOK_RUNNER",
                gwt_core::paths::normalize_windows_child_process_path(
                    &std::env::current_exe().unwrap(),
                ),
            );
            let _result = ScopedEnvOverride::set(
                "GWT_TEST_PM_HOOK_RESULT",
                temp.path().join("pm-hook-result.json"),
            );
            let (repo, mut runtime, window_id) = pm_wake_fixture(&temp);
            let _pane = attach_live_pm_pane(&mut runtime, &window_id);
            let (proxy, recorded) = AppEventProxy::stub();
            runtime.proxy = proxy;
            let (spawner, tasks) = BlockingTaskSpawner::queued();
            runtime.blocking_tasks = spawner;
            let trace_path = temp.path().join("wake-failures.jsonl");
            let _subscriber = tracing::subscriber::set_default(
                tracing_subscriber::fmt()
                    .json()
                    .with_max_level(tracing::Level::WARN)
                    .with_writer(std::sync::Mutex::new(
                        std::fs::File::create(&trace_path).unwrap(),
                    ))
                    .finish(),
            );
            let server = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
                .unwrap();
            let requests = Arc::new(AtomicUsize::new(0));
            let state = requests.clone();
            let address = server.block_on(async {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let address = listener.local_addr().unwrap();
                let router = Router::new()
                    .route(
                        "/private/project/command",
                        post(|State(count): State<Arc<AtomicUsize>>| async move {
                            if count.fetch_add(1, Ordering::SeqCst) == 1 {
                                return (
                                    StatusCode::OK,
                                    Json(serde_json::json!({ "status": "deferred" })),
                                );
                            }
                            (
                                StatusCode::SERVICE_UNAVAILABLE,
                                Json(serde_json::json!({
                                    "error": "fixture host command unavailable"
                                })),
                            )
                        }),
                    )
                    .with_state(state);
                tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
                address
            });
            let scope =
                RuntimeScope::new("fixture", "fixture", repo.clone(), RuntimeTarget::Host).unwrap();
            let mut endpoint = DaemonEndpoint::new(
                scope,
                std::process::id(),
                "fixture".into(),
                "inert-fixture".into(),
                "fixture".into(),
            );
            endpoint.project_transport_url = Some(format!("http://{address}"));
            let target = runtime.runtimes.get_mut(&window_id).unwrap();
            let original_client = target.client.clone();
            let original_identity = target.owner_identity.clone();
            target.client =
                gwt::project_runtime::client::ProjectRuntimeClient::new(&endpoint).unwrap();
            if failures == 2 {
                target.owner_identity.host_instance_id = "failed-owner-generation".into();
            }
            let decision = normal_wake(repo.clone(), window_id.clone());
            runtime.write_pm_wake_prompt(&decision).unwrap();
            for attempt in 1..=failures {
                tasks.lock().unwrap().remove(0)();
                let UserEvent::ProjectCompletion { event, .. } =
                    recorded.lock().unwrap().pop().unwrap()
                else {
                    panic!("project completion");
                };
                let UserEvent::PmWakeDeliveryComplete(delivery) = *event else {
                    panic!("wake completion");
                };
                assert_eq!(
                    delivery.result,
                    Err("fixture host command unavailable".into())
                );
                runtime.pm_wake_delivery_complete(delivery);
                assert!(
                    tasks.lock().unwrap().is_empty(),
                    "completion must not retry itself"
                );
                assert_eq!(
                    runtime
                        .project_state_for_root(&repo)
                        .unwrap()
                        .pending_pm_wakes[&window_id],
                    decision
                );
                if attempt < failures {
                    assert!(runtime.retry_held_pm_wake(&repo));
                    runtime.flush_pending_pm_wake(&window_id);
                    assert_eq!(
                        tasks.lock().unwrap().len(),
                        1,
                        "one external retry in flight"
                    );
                    tasks.lock().unwrap().remove(0)();
                    let UserEvent::ProjectCompletion { event, .. } =
                        recorded.lock().unwrap().pop().unwrap()
                    else {
                        panic!("project completion");
                    };
                    let UserEvent::PmWakeDeliveryComplete(delivery) = *event else {
                        panic!("wake completion");
                    };
                    assert_eq!(delivery.result, Ok(PmWakeWrite::Deferred));
                    runtime.pm_wake_delivery_complete(delivery);
                    assert!(tasks.lock().unwrap().is_empty());
                    assert!(runtime.retry_held_pm_wake(&repo));
                    assert_eq!(tasks.lock().unwrap().len(), 1);
                }
            }
            if failures == 2 {
                for _ in 0..3 {
                    assert!(runtime.retry_held_pm_wake(&repo));
                    assert!(
                        tasks.lock().unwrap().is_empty(),
                        "exhausted host must not be resubmitted"
                    );
                }
                // An unconfirmed wake owns an exact transaction even after
                // Pause/Resume changes the loop. It must keep the same budget.
                runtime
                    .project_state_for_root_mut(&repo)
                    .unwrap()
                    .pending_pm_wakes
                    .get_mut(&window_id)
                    .unwrap()
                    .unconfirmed = true;
                let loop_path = pm_registry::pm_loop_state_path_for_repo_path(&repo);
                let original_loop = pm_registry::load_pm_loop_state(&loop_path).unwrap();
                pm_registry::save_pm_loop_state(&loop_path, &Default::default()).unwrap();
                assert!(runtime.retry_held_pm_wake(&repo));
                assert!(tasks.lock().unwrap().is_empty());
                pm_registry::save_pm_loop_state(&loop_path, &original_loop).unwrap();
            }
            let warnings = std::fs::read_to_string(&trace_path).unwrap();
            let failures_logged = warnings
                .lines()
                .filter(|row| row.contains("fixture host command unavailable"))
                .count();
            assert_eq!(
                failures_logged,
                usize::from(failures == 2),
                "warn once only after the retry budget is exhausted"
            );
            assert_eq!(
                requests.load(Ordering::SeqCst),
                failures + usize::from(failures == 2)
            );
            let target = runtime.runtimes.get_mut(&window_id).unwrap();
            target.client = original_client;
            target.owner_identity = original_identity;
            runtime.flush_pending_pm_wake(&window_id);
            assert_eq!(tasks.lock().unwrap().len(), 1);
            // The existing native provider acknowledges the exact issued body;
            // recovery must complete without waiting for deadline expiry.
            crate::app_runtime::tests::drain_pm_wake_delivery_tasks(&mut runtime);
            let receipt = pm_registry::pm_delivery_receipt_for_operation(
                &pm_registry::pm_delivery_receipts_path_for_repo_path(&repo),
                decision.wake_id.as_deref().unwrap(),
            )
            .unwrap()
            .unwrap();
            assert_eq!(
                receipt.status,
                pm_registry::PmDeliveryReceiptStatus::Verified
            );
            runtime.flush_pending_pm_wake(&window_id);
            assert!(tasks.lock().unwrap().is_empty());
            assert!(runtime
                .project_state_for_root(&repo)
                .unwrap()
                .pending_pm_wakes
                .is_empty());
        }
    }

    #[test]
    fn pm_wake_worker_defers_a_turn_started_after_enqueue() {
        let _env_lock = env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let trace_path = temp.path().join("pm-lock-stages.jsonl");
        let subscriber = tracing_subscriber::fmt()
            .json()
            .with_env_filter("gwt.pm.refresh=debug")
            .with_writer(std::sync::Mutex::new(
                std::fs::File::create(&trace_path).unwrap(),
            ))
            .finish();
        let _subscriber = tracing::subscriber::set_default(subscriber);
        let (repo, mut runtime, window_id) = pm_wake_fixture(&temp);
        let _pane = attach_live_pm_pane(&mut runtime, &window_id);
        let (spawner, tasks) = BlockingTaskSpawner::queued();
        runtime.blocking_tasks = spawner;
        let (proxy, recorded) = AppEventProxy::stub();
        runtime.proxy = proxy;
        let capture = PromptCapture::begin(&repo);
        let decision = normal_wake(repo, window_id.clone());
        runtime.write_pm_wake_prompt(&decision).unwrap();
        let session_id = runtime.active_agent_sessions[&window_id].session_id.clone();
        let path = gwt_agent::runtime_state_path(&runtime.sessions_dir, &session_id);
        let physical = gwt_agent::SessionRuntimeState::load(&path)
            .expect("the actual native PM launch owns this runtime proof");
        assert_eq!(
            physical.runtime_incarnation,
            Some(runtime.runtimes[&window_id].incarnation)
        );
        let mut state = physical.clone();
        state.status = gwt_agent::AgentStatus::Running;
        state.updated_at = gwt_core::timestamp::UtcTimestamp::now();
        state.active_tool_calls = Some(Default::default());
        state.source_event = Some("Stop".into());
        state.last_activity_at =
            gwt_core::timestamp::UtcTimestamp::now() - time::Duration::hours(1);
        state.save(&path).unwrap();
        let lock_count = || {
            std::fs::read_to_string(&trace_path)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
                .filter(|row| row["fields"]["stage"] == "pm_prefs.lock")
                .count()
        };
        let locks_before = lock_count();
        tasks.lock().unwrap().remove(0)();
        assert!(
            capture.prompts().is_empty(),
            "a busy PM retains the wake outside its composer"
        );
        let event = recorded.lock().unwrap().pop().unwrap();
        let UserEvent::ProjectCompletion { event, .. } = event else {
            panic!("project completion")
        };
        let UserEvent::PmWakeDeliveryComplete(delivery) = *event else {
            panic!("wake completion")
        };
        assert_eq!(delivery.result, Ok(PmWakeWrite::Deferred));
        // Native owner truth can arrive before its GUI Session projection.
        // A missing GUI row used to mean "not busy" and immediately requeue
        // this same Deferred operation, taking its three locks on every lap.
        let projection = runtime.active_agent_sessions.remove(&window_id).unwrap();
        runtime.pm_wake_delivery_complete(delivery);
        assert!(
            tasks.lock().unwrap().is_empty(),
            "a silent turn must not cause a retry task storm"
        );
        let acquisitions = lock_count() - locks_before;
        assert!(
            (1..=4).contains(&acquisitions),
            "one wake acquired {acquisitions} PM locks; limit is 4"
        );
        println!("Issue #6678: one deferred PM wake acquired {acquisitions} locks (limit 4)");
        runtime
            .active_agent_sessions
            .insert(window_id.clone(), projection);
        state.status = gwt_agent::AgentStatus::Idle;
        state.last_completed_hook_event_at = Some(state.updated_at);
        state.save(&path).unwrap();
        let ready = gwt_agent::SessionRuntimeState::load(&path).unwrap();
        assert_eq!(ready.execution_identity, physical.execution_identity);
        assert_eq!(ready.runtime_incarnation, physical.runtime_incarnation);
        assert_eq!(ready.host_started_at, physical.host_started_at);
        assert_eq!(ready.child_pid, physical.child_pid);
        assert_eq!(ready.child_started_at, physical.child_started_at);
        runtime.flush_pending_pm_wake(&window_id);
        assert_eq!(
            tasks.lock().unwrap().len(),
            1,
            "idle resumes the same held wake"
        );
    }

    #[test]
    fn pm_wake_delivery_prepares_subjects_only_on_worker() {
        let _env_lock = env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let (repo, mut runtime, window_id) = pm_wake_fixture(&temp);
        let _pane = attach_live_pm_pane(&mut runtime, &window_id);
        let (spawner, tasks) = BlockingTaskSpawner::queued();
        runtime.blocking_tasks = spawner;
        let (proxy, recorded) = AppEventProxy::stub();
        runtime.proxy = proxy;
        let capture = PromptCapture::begin(&repo);
        let decision = normal_wake(repo, window_id.clone());

        runtime.write_pm_wake_prompt(&decision).unwrap();

        assert!(
            capture.prompts().is_empty(),
            "GUI enqueue must not read escalation subjects or prepare a prompt"
        );
        assert_eq!(tasks.lock().unwrap().len(), 1);
        let reservation = crate::app_runtime::tests::owner_runtime_probe(&runtime, &window_id)
            .pty
            .reserve_input_transaction()
            .expect("enqueue must not begin physical prompt delivery");
        drop(reservation);
        let task = tasks.lock().unwrap().remove(0);
        task();
        let event = recorded.lock().unwrap().pop().unwrap();
        let UserEvent::ProjectCompletion { event, .. } = event else {
            panic!("project completion")
        };
        let UserEvent::PmWakeDeliveryComplete(delivery) = *event else {
            panic!("wake completion")
        };
        assert_eq!(
            capture.prompts(),
            vec!["WORKER-WAKE\r"],
            "actual owner outcome: {:?}",
            delivery.result
        );
        assert_eq!(
            delivery.result,
            Ok(PmWakeWrite::Unconfirmed),
            "physical CR is not a turn ACK"
        );
        runtime.pm_wake_delivery_complete(delivery);
        let probe = crate::app_runtime::tests::owner_runtime_probe(&runtime, &window_id);
        runtime.terminal_input_events(&window_id, "separate user input");
        assert!(
            probe.pty.reserve_input_transaction().is_err(),
            "ordinary input stays behind the unconfirmed wake transaction"
        );
        pm_registry::set_pm_paused(&decision.project_root, true).unwrap();
        let operation_id = decision.wake_id.as_deref().unwrap();
        let body = decision.prompt.trim_end_matches('\r');
        let session = probe.session.as_ref().unwrap();
        {
            let _session =
                gwt_core::test_support::ScopedEnvOverride::set("GWT_SESSION_ID", &session.id);
            let input = serde_json::json!({"prompt": format!(
                "{body} [gwt-delivery:{operation_id}:{}]", pm_registry::pm_delivery_prompt_sha256(body),
            )}).to_string();
            gwt::cli::hook::pm_loop_stop_check::handle_delivery_acknowledgement(
                &decision.project_root,
                &input,
            );
        }
        let mut ack = crate::app_runtime::tests::runtime_hook_state_for_event(
            "running",
            "UserPromptSubmit",
            &session.id,
        );
        ack.project_root = Some(decision.project_root.to_string_lossy().into_owned());
        ack.branch = Some(session.branch.clone());
        assert!(
            crate::app_runtime::tests::owner_fixture_block_on(probe.runtime_hook(&ack))
                .unwrap()
                .is_success()
        );
        // The authenticated owner releases the captured transaction even if
        // its effective Running status does not change while Pause is active.
        runtime.handle_runtime_hook_event(ack);
        for task in std::mem::take(&mut *tasks.lock().unwrap()) {
            task();
        }
        let completions = std::mem::take(&mut *recorded.lock().unwrap());
        let mut wake_results = completions.into_iter().filter_map(|event| {
            if let Some(UserEvent::PmWakeDeliveryComplete(delivery)) =
                runtime.accept_project_completion(event)
            {
                Some(delivery)
            } else {
                None
            }
        });
        let delivery = wake_results
            .next()
            .expect("unchanged Running hook recovers the late ACK while paused");
        assert!(
            wake_results.next().is_none(),
            "only one recovery is scheduled"
        );
        assert_eq!(delivery.result, Ok(PmWakeWrite::Injected));
        runtime.pm_wake_delivery_complete(delivery);
        probe
            .pty
            .reserve_input_transaction()
            .expect("exact ACK releases ordinary input");
        assert_eq!(capture.prompts(), vec!["WORKER-WAKE\r"]);
    }

    #[test]
    fn pm_wake_delivery_rechecks_subject_after_pending_composer_is_cleared() {
        let _env_lock = env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let (repo, mut runtime, window_id) = pm_wake_fixture(&temp);
        let _pane = attach_live_pm_pane(&mut runtime, &window_id);
        let mut subject = gwt_agent::Session::new(&repo, "work/subject", gwt_agent::AgentId::Codex);
        subject.status = gwt_agent::AgentStatus::Running;
        seed_pm_session_escalation(&repo, &subject, "PENDING-SUBJECT");
        let (spawner, tasks) = BlockingTaskSpawner::queued();
        runtime.blocking_tasks = spawner;
        let capture = PromptCapture::begin(&repo);
        let decision = normal_wake(repo, window_id.clone());
        runtime.terminal_input_events(&window_id, "draft");
        finish_input_task(&mut runtime, &tasks, 0);
        assert_eq!(
            runtime.write_pm_wake_prompt(&decision).unwrap(),
            PmWakeWrite::Deferred
        );
        assert!(tasks.lock().unwrap().is_empty());
        assert_eq!(
            runtime
                .project_state(&runtime.test_context())
                .unwrap()
                .pending_pm_wakes[&window_id],
            decision
        );
        runtime.terminal_input_events(&window_id, "\u{0003}");
        finish_input_task(&mut runtime, &tasks, 0);
        assert!(capture.prompts().is_empty());
        subject.status = gwt_agent::AgentStatus::Stopped;
        subject.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();

        let task = tasks.lock().unwrap().remove(0);
        task();

        assert_eq!(capture.prompts(), vec!["WORKER-WAKE\r"]);
    }

    /// A wake was typed and the PM never said that it read it: the person wrote
    /// right after it, or the PM went on with another account. It is given up,
    /// and the next one comes.
    #[test]
    fn a_wake_that_nobody_read_does_not_keep_the_next_one_back() {
        let _env_lock = env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for moved in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let _home = ScopedGwtHome::set(temp.path());
            let (repo, mut runtime, window_id) = pm_wake_fixture(&temp);
            let pane = attach_live_pm_pane(&mut runtime, &window_id);
            let (proxy, recorded) = AppEventProxy::stub();
            runtime.proxy = proxy;
            let (spawner, tasks) = BlockingTaskSpawner::queued();
            runtime.blocking_tasks = spawner;
            let held = |runtime: &AppRuntime| {
                let state = runtime.project_state_for_root(&repo).unwrap();
                state.pending_pm_wakes.contains_key(&window_id)
            };
            let decision = normal_wake(repo.clone(), window_id.clone());
            runtime.write_pm_wake_prompt(&decision).unwrap();
            let results = drain_wake_deliveries(&mut runtime, &tasks, &recorded);
            assert_eq!(results, vec![Ok(PmWakeWrite::Unconfirmed)]);
            assert!(held(&runtime));

            let _pane = if moved {
                replace_live_pm_pane(&mut runtime, &window_id, pane)
            } else {
                // Read again before anything else happened, it is still waited for.
                runtime.flush_pending_pm_wake(&window_id);
                let results = drain_wake_deliveries(&mut runtime, &tasks, &recorded);
                assert_eq!(results, vec![Ok(PmWakeWrite::Unconfirmed)]);
                runtime.terminal_input_events(&window_id, "How is it going?\r");
                finish_input_task(&mut runtime, &tasks, 0);
                runtime.flush_pending_pm_wake(&window_id);
                let results = drain_wake_deliveries(&mut runtime, &tasks, &recorded);
                assert_eq!(results, vec![Ok(PmWakeWrite::Unconfirmed)]);
                // The turn of the person's words ends, and none was the wake's.
                let path = gwt_agent::runtime_state_path(
                    &runtime.sessions_dir,
                    &runtime.active_agent_sessions[&window_id].session_id,
                );
                let mut state = gwt_agent::SessionRuntimeState::load(&path).unwrap();
                state.updated_at = gwt_core::timestamp::UtcTimestamp::now();
                state.last_completed_hook_event_at = Some(state.updated_at);
                state.save(&path).unwrap();
                pane
            };
            runtime.retry_held_pm_wake(&repo);
            let results = drain_wake_deliveries(&mut runtime, &tasks, &recorded);
            assert_eq!(results, vec![Ok(PmWakeWrite::Discarded)], "moved: {moved}");
            assert!(!held(&runtime), "moved: {moved}");

            let capture = PromptCapture::begin(&repo);
            let next = normal_wake(repo.clone(), window_id.clone());
            runtime.write_pm_wake_prompt(&next).unwrap();
            drain_wake_deliveries(&mut runtime, &tasks, &recorded);
            assert_eq!(capture.prompts(), vec!["WORKER-WAKE\r"], "moved: {moved}");
        }
    }

    #[test]
    fn issue_6678_deferred_pm_wake_waits_for_next_event_after_composer_clears() {
        let _env_lock = env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let (repo, mut runtime, window_id) = pm_wake_fixture(&temp);
        let _pane = attach_live_pm_pane(&mut runtime, &window_id);
        let (proxy, recorded) = AppEventProxy::stub();
        runtime.proxy = proxy;
        let (spawner, tasks) = BlockingTaskSpawner::queued();
        runtime.blocking_tasks = spawner;
        let capture = PromptCapture::begin(&repo);
        let decision = normal_wake(repo, window_id.clone());
        runtime.write_pm_wake_prompt(&decision).unwrap();
        runtime.terminal_input_events(&window_id, "draft");
        // The ordinary input arrived after wake booking but before its worker.
        // Commit that same real owner input, retaining the queued wake task.
        finish_input_task(&mut runtime, &tasks, 1);
        let task = tasks.lock().unwrap().remove(0);
        task();
        let event = recorded.lock().unwrap().pop().unwrap();
        let UserEvent::ProjectCompletion { event, .. } = event else {
            panic!("wake completion must keep its project generation");
        };
        let UserEvent::PmWakeDeliveryComplete(delivery) = *event else {
            panic!("expected wake delivery completion");
        };
        assert_eq!(delivery.result, Ok(PmWakeWrite::Deferred));

        runtime.terminal_input_events(&window_id, "\u{0003}");
        finish_input_task(&mut runtime, &tasks, 0);
        runtime.pm_wake_delivery_complete(delivery);

        assert!(
            tasks.lock().unwrap().is_empty(),
            "a Deferred completion must not resubmit itself against stale GUI state"
        );
        assert_eq!(
            runtime
                .project_state(&runtime.test_context())
                .unwrap()
                .pending_pm_wakes
                .get(&window_id),
            Some(&decision),
            "the wake remains available to the next external event"
        );
        runtime.flush_pending_pm_wake(&window_id);
        assert_eq!(tasks.lock().unwrap().len(), 1);
        assert!(runtime
            .project_state(&runtime.test_context())
            .unwrap()
            .pending_pm_wakes
            .is_empty());
        let task = tasks.lock().unwrap().remove(0);
        task();
        let retry = recorded.lock().unwrap().pop().unwrap();
        let UserEvent::ProjectCompletion { event, .. } = retry else {
            panic!("retry completion must keep its project generation")
        };
        let UserEvent::PmWakeDeliveryComplete(retry) = *event else {
            panic!("expected actual wake retry completion")
        };
        assert_eq!(
            capture.prompts(),
            vec!["WORKER-WAKE\r"],
            "actual retry outcome: {:?}",
            retry.result
        );
    }

    #[test]
    fn periodic_pm_wake_discards_input_after_decision_even_after_full_quiet() {
        let _env_lock = env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for clear in ["\r", "\u{0003}"] {
            let temp = tempfile::tempdir().unwrap();
            let _home = ScopedGwtHome::set(temp.path());
            let (repo, mut runtime, window_id) = pm_wake_fixture(&temp);
            let _pane = attach_live_pm_pane(&mut runtime, &window_id);
            let (spawner, tasks) = BlockingTaskSpawner::queued();
            runtime.blocking_tasks = spawner;
            let (proxy, recorded) = AppEventProxy::stub();
            runtime.proxy = proxy;
            let capture = PromptCapture::begin(&repo);
            let monitor = gwt::SchedulerState::with_prefs(
                gwt::SchedulerConfig::default(),
                gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&repo)).unwrap(),
            );
            // test-hygiene: allow-wall-clock-deadline Epoch for the injected ScopedOperationClock only; no real-time ordering assertion, kept behind the production operation budget.
            let start = std::time::Instant::now() - Duration::from_secs(1000);
            let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(start);
            let owner = runtime.test_project_owners[&repo].clone();
            crate::app_runtime::tests::owner_fixture_block_on(
                owner.set_operation_clock(Some(start)),
            )
            .unwrap();
            runtime.pm_periodic_wake_events_for_prepared_monitor_at(
                &repo,
                &monitor,
                "2026-10-10T01:00:00Z",
                &Default::default(),
            );
            let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(
                start + Duration::from_secs(1),
            );
            crate::app_runtime::tests::owner_fixture_block_on(
                owner.set_operation_clock(Some(start + Duration::from_secs(1))),
            )
            .unwrap();
            runtime.terminal_input_events(&window_id, "new human input");
            runtime.terminal_input_events(&window_id, clear);
            // Commit the real human input while retaining the old queued wake.
            finish_input_task(&mut runtime, &tasks, 1);
            finish_input_task(&mut runtime, &tasks, 1);
            let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(
                start + Duration::from_secs(120),
            );
            crate::app_runtime::tests::owner_fixture_block_on(
                owner.set_operation_clock(Some(start + Duration::from_secs(120))),
            )
            .unwrap();
            tasks.lock().unwrap().remove(0)();
            let event = recorded.lock().unwrap().pop().unwrap();
            let UserEvent::ProjectCompletion { event, .. } = event else {
                panic!("project completion");
            };
            let UserEvent::PmWakeDeliveryComplete(delivery) = *event else {
                panic!("wake completion");
            };
            assert_eq!(delivery.result, Ok(PmWakeWrite::Discarded));
            runtime.pm_wake_delivery_complete(delivery);
            assert!(
                capture.prompts().is_empty(),
                "the old tick must never be staged"
            );
            assert!(runtime
                .project_state(&runtime.test_context())
                .unwrap()
                .pending_pm_wakes
                .is_empty());

            let decision = runtime
                .pm_periodic_wake_decision_for_monitor_with_tick_at(
                    &repo,
                    &monitor,
                    "2026-10-10T01:10:00Z",
                    &Default::default(),
                )
                .expect("a fresh tick after the full quiet interval");
            runtime.runtimes.get_mut(&window_id).unwrap().incarnation += 1;
            assert_eq!(
                runtime.write_pm_wake_prompt(&decision).unwrap(),
                PmWakeWrite::Discarded
            );
            assert!(
                tasks.lock().unwrap().is_empty(),
                "the old incarnation cannot be queued"
            );
        }
    }

    #[test]
    fn resumed_pm_drops_a_pre_pause_wake_before_a_same_timestamp_fresh_tick() {
        let _env_lock = env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let (repo, mut runtime, window_id) = pm_wake_fixture(&temp);
        let _pane = attach_live_pm_pane(&mut runtime, &window_id);
        let (proxy, recorded) = AppEventProxy::stub();
        runtime.proxy = proxy;
        let (spawner, tasks) = BlockingTaskSpawner::queued();
        runtime.blocking_tasks = spawner;
        let capture = PromptCapture::begin(&repo);
        let monitor = gwt::SchedulerState::with_prefs(
            gwt::SchedulerConfig::default(),
            gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&repo)).unwrap(),
        );
        let now = "2026-10-10T01:00:00Z";
        runtime.pm_periodic_wake_events_for_prepared_monitor_at(
            &repo,
            &monitor,
            now,
            &Default::default(),
        );
        pm_registry::set_pm_paused(&repo, true).unwrap();
        let task = tasks.lock().unwrap().remove(0);
        task();
        let event = recorded.lock().unwrap().pop().unwrap();
        let UserEvent::ProjectCompletion { event, .. } = event else {
            panic!("wake completion must keep its project generation");
        };
        let UserEvent::PmWakeDeliveryComplete(delivery) = *event else {
            panic!("expected wake delivery completion");
        };
        assert_eq!(delivery.result, Ok(PmWakeWrite::Deferred));
        let before_resume = capture.prompts().len();

        pm_registry::set_pm_paused(&repo, false).unwrap();
        runtime.pm_wake_delivery_complete(delivery);
        // A same-second fresh scan must replace, rather than revive, the old wake.
        runtime.pm_periodic_wake_events_for_prepared_monitor_at(
            &repo,
            &monitor,
            now,
            &Default::default(),
        );
        for task in std::mem::take(&mut *tasks.lock().unwrap()) {
            task();
        }

        assert_eq!(
            capture.prompts().len() - before_resume,
            1,
            "Resume must deliver one fresh reconciliation instead of both old and new wakes"
        );
    }

    /// Run queued workers and apply their wake completions until both settle.
    fn drain_wake_deliveries(
        runtime: &mut AppRuntime,
        tasks: &BlockingTestTaskQueue,
        recorded: &std::sync::Arc<std::sync::Mutex<Vec<UserEvent>>>,
    ) -> Vec<Result<PmWakeWrite, String>> {
        let mut results = Vec::new();
        loop {
            let queued = std::mem::take(&mut *tasks.lock().unwrap());
            if queued.is_empty() {
                return results;
            }
            for task in queued {
                task();
            }
            for event in std::mem::take(&mut *recorded.lock().unwrap()) {
                if let Some(UserEvent::PmWakeDeliveryComplete(delivery)) =
                    runtime.accept_project_completion(event)
                {
                    results.push(delivery.result.clone());
                    runtime.pm_wake_delivery_complete(delivery);
                }
            }
        }
    }

    /// Issue #7694 AC-1: a PM pane adopted after an update restart starts from
    /// empty in-memory wake state, inherits the loop stamp of the wake that
    /// failed before the restart, and is written to by producers other than
    /// this GUI (an Agent's `pane.send`). The next quiet tick must reach it.
    #[test]
    fn issue_7694_restored_pm_receives_its_periodic_wake_without_a_human() {
        let _env_lock = env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let (repo, mut runtime, window_id) = pm_wake_fixture(&temp);
        // The durable residue of the wake held before the restart.
        pm_registry::save_pm_loop_state(
            &pm_registry::pm_loop_state_path_for_repo_path(&repo),
            &pm_registry::PmLoopState {
                last_wake_at: Some("2026-10-10T00:00:00Z".into()),
                last_wake_id: Some("held-before-restart".into()),
                ..Default::default()
            },
        )
        .unwrap();
        let _pane = attach_live_pm_pane(&mut runtime, &window_id);
        let (spawner, tasks) = BlockingTaskSpawner::queued();
        runtime.blocking_tasks = spawner;
        let (proxy, recorded) = AppEventProxy::stub();
        runtime.proxy = proxy;
        let capture = PromptCapture::begin(&repo);
        let monitor = gwt::SchedulerState::with_prefs(
            gwt::SchedulerConfig::default(),
            gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&repo)).unwrap(),
        );
        // test-hygiene: allow-wall-clock-deadline Epoch for the injected ScopedOperationClock only; no real-time ordering assertion.
        let start = std::time::Instant::now() - Duration::from_secs(10_000);
        let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(start);
        let owner = runtime.test_project_owners[&repo].clone();
        crate::app_runtime::tests::owner_fixture_block_on(owner.set_operation_clock(Some(start)))
            .unwrap();
        let (owner_pane_id, incarnation) = {
            let pane = &runtime.runtimes[&window_id];
            (pane.owner_pane_id.clone(), pane.incarnation)
        };
        crate::app_runtime::tests::owner_fixture_block_on(owner.command(
            gwt::project_runtime::events::OwnerCommand::SendInput {
                id: owner_pane_id,
                incarnation,
                text: "report from an agent\r".into(),
            },
        ))
        .expect("the owner accepts input from a producer other than this GUI");
        let later = start + Duration::from_secs(3600);
        let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(later);
        crate::app_runtime::tests::owner_fixture_block_on(owner.set_operation_clock(Some(later)))
            .unwrap();

        runtime.pm_periodic_wake_events_for_prepared_monitor_at(
            &repo,
            &monitor,
            "2026-10-10T01:00:00Z",
            &Default::default(),
        );
        let results = drain_wake_deliveries(&mut runtime, &tasks, &recorded);

        assert_eq!(
            capture.prompts().len(),
            1,
            "the tick after the restart must reach the PM without a human touching the pane: {results:?}"
        );
    }

    /// Issue #7696 AC-4/AC-5: the 9.175.1 update restart. The new process
    /// starts with empty in-memory wake state and only the durable residue of
    /// the wake held before the restart. Its automatic restore of the PM is
    /// refused for a transient capacity reason; the scheduled retry must bring
    /// the PM back and the next tick must reach it, with no human input.
    #[test]
    fn issue_7696_restart_with_a_transient_restore_refusal_resumes_the_periodic_wake() {
        let _env_lock = env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let (repo, mut runtime, window_id) = pm_wake_fixture(&temp);
        pm_registry::save_pm_loop_state(
            &pm_registry::pm_loop_state_path_for_repo_path(&repo),
            &pm_registry::PmLoopState {
                last_wake_at: Some("2026-10-10T00:00:00Z".into()),
                last_wake_id: Some("held-before-restart".into()),
                ..Default::default()
            },
        )
        .unwrap();
        let context = runtime.test_context();
        // The restore launch is tracked as a PM launch, then refused: the
        // window stays without a live PM Session.
        runtime.active_agent_sessions.remove(&window_id);
        runtime
            .project_state_mut(&context)
            .unwrap()
            .pending_pm_launches
            .insert(window_id.clone(), repo.clone());
        assert!(runtime.record_pm_launch_failure(
            &context,
            &window_id,
            "Machine Agent capacity observation is unavailable; wait for the next fresh measurement",
        ));

        runtime.retry_transient_pm_launch_failures();
        assert_eq!(
            runtime.pending_startup_pm_tabs,
            vec![context.tab_id.to_string()],
            "the scheduled tick must retry the refused restore without a human"
        );

        // The retried launch brings the PM back.
        let _pane = attach_live_pm_pane(&mut runtime, &window_id);
        let (spawner, tasks) = BlockingTaskSpawner::queued();
        runtime.blocking_tasks = spawner;
        let (proxy, recorded) = AppEventProxy::stub();
        runtime.proxy = proxy;
        let capture = PromptCapture::begin(&repo);
        let monitor = gwt::SchedulerState::with_prefs(
            gwt::SchedulerConfig::default(),
            gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&repo)).unwrap(),
        );
        runtime.pm_periodic_wake_events_for_prepared_monitor_at(
            &repo,
            &monitor,
            "2026-10-10T01:00:00Z",
            &Default::default(),
        );
        let results = drain_wake_deliveries(&mut runtime, &tasks, &recorded);

        assert_eq!(
            capture.prompts().len(),
            1,
            "the PM restored after the refusal must receive its periodic wake: {results:?}"
        );
    }

    /// Issue #7785 AC-2: a tick without an exact turn acknowledgement stays
    /// one operation. No further tick is decided while it is held, and the
    /// turn boundary that releases it starts a full interval of its own.
    #[test]
    fn issue_7785_unconfirmed_tick_is_not_repeated_inside_the_interval() {
        let _env_lock = env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let (repo, mut runtime, window_id) = pm_wake_fixture(&temp);
        let first = runtime
            .pm_periodic_wake_decision_at(&repo, "2026-10-10T01:00:00Z")
            .expect("a quiet PM is owed the tick");
        runtime
            .project_state_for_root_mut(&repo)
            .unwrap()
            .pending_pm_wakes
            .insert(
                window_id.clone(),
                PmWakeDecision {
                    unconfirmed: true,
                    ..first.clone()
                },
            );
        for now in [
            "2026-10-10T01:00:30Z",
            "2026-10-10T01:01:00Z",
            "2026-10-10T01:05:00Z",
        ] {
            assert_eq!(
                runtime.pm_periodic_wake_decision_at(&repo, now),
                None,
                "no second tick while the first is unconfirmed ({now})"
            );
        }
        let state = runtime.project_state_for_root_mut(&repo).unwrap();
        assert_eq!(
            state.pending_pm_wakes.remove(&window_id).unwrap().wake_id,
            first.wake_id,
            "the held operation is retried, never replaced"
        );
        // The PM's UserPromptSubmit released the wake and stamped its clock.
        pm_registry::save_pm_loop_state(
            &pm_registry::pm_loop_state_path_for_repo_path(&repo),
            &pm_registry::PmLoopState {
                last_user_prompt_at: Some("2026-10-10T01:05:10Z".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            runtime.pm_periodic_wake_decision_at(&repo, "2026-10-10T01:06:09Z"),
            None
        );
        let next = runtime
            .pm_periodic_wake_decision_at(&repo, "2026-10-10T01:06:10Z")
            .expect("the next tick is owed one full interval later");
        assert_ne!(next.wake_id, first.wake_id);
    }

    /// Issue #7694 AC-2: a wake that failed twice is held "until owner/pane
    /// replacement or GUI restart". The restored PM is that replacement, so
    /// the held wake must be delivered instead of blocking every later tick.
    #[test]
    fn issue_7694_wake_held_before_the_restart_reaches_the_replacement_pane() {
        let _env_lock = env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let (repo, mut runtime, window_id) = pm_wake_fixture(&temp);
        let _pane = attach_live_pm_pane(&mut runtime, &window_id);
        let (spawner, tasks) = BlockingTaskSpawner::queued();
        runtime.blocking_tasks = spawner;
        let (proxy, recorded) = AppEventProxy::stub();
        runtime.proxy = proxy;
        let capture = PromptCapture::begin(&repo);
        let held = normal_wake(repo.clone(), window_id.clone());
        let context = runtime.test_context();
        let (owner_pane_id, incarnation, owner_identity) = {
            let pane = &runtime.runtimes[&window_id];
            (
                pane.owner_pane_id.clone(),
                pane.incarnation,
                pane.owner_identity.clone(),
            )
        };
        // Two failures against the pane that existed before the restart.
        for _ in 0..2 {
            runtime.hold_failed_pm_wake(PmWakeDelivery {
                context: context.clone(),
                decision: held.clone(),
                owner_pane_id: owner_pane_id.clone(),
                incarnation: incarnation - 1,
                owner_identity: owner_identity.clone(),
                result: Err("Project execution owner identity changed".into()),
                detail: None,
            });
        }
        let monitor = gwt::SchedulerState::with_prefs(
            gwt::SchedulerConfig::default(),
            gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&repo)).unwrap(),
        );

        runtime.pm_periodic_wake_events_for_prepared_monitor_at(
            &repo,
            &monitor,
            "2026-10-10T01:00:00Z",
            &Default::default(),
        );
        let results = drain_wake_deliveries(&mut runtime, &tasks, &recorded);

        assert_eq!(
            capture.prompts(),
            vec!["WORKER-WAKE\r"],
            "the held wake must reach the replacement pane: {results:?}"
        );
    }

    /// Whatever holds a wake, the later ones come through in the end, each
    /// with the same time to be read.
    #[test]
    fn a_wake_held_for_several_intervals_is_given_up() {
        let _env_lock = env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let (repo, mut runtime, window_id) = pm_wake_fixture(&temp);
        let monitor = gwt::SchedulerState::with_prefs(
            gwt::SchedulerConfig::default(),
            gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&repo)).unwrap(),
        );
        // No pane takes it, and nothing tells why.
        let stuck = normal_wake(repo.clone(), window_id.clone());
        let hold = |runtime: &mut AppRuntime| {
            let state = runtime.project_state_for_root_mut(&repo).unwrap();
            state
                .pending_pm_wakes
                .insert(window_id.clone(), stuck.clone());
        };
        let holds = |runtime: &mut AppRuntime, at: &str| {
            runtime.pm_periodic_wake_events_for_prepared_monitor_at(
                &repo,
                &monitor,
                at,
                &Default::default(),
            );
            let state = runtime.project_state_for_root(&repo).unwrap();
            !state.pending_pm_wakes.is_empty()
        };
        for hour in ["01", "02"] {
            hold(&mut runtime);
            for minute in ["00", "01", "04"] {
                let at = format!("2026-10-10T{hour}:{minute}:00Z");
                assert!(holds(&mut runtime, &at), "{at}");
            }
            let at = format!("2026-10-10T{hour}:05:00Z");
            assert!(!holds(&mut runtime, &at), "{at}");
        }
    }

    /// Issue #7694 AC-3/AC-4: ticks that keep missing a live PM are recorded
    /// once, with the reason, after several loop intervals — and the record
    /// goes away when no wake is owed any more.
    #[test]
    fn issue_7694_missed_periodic_ticks_are_recorded_once_with_their_reason() {
        let _env_lock = env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let (repo, mut runtime, window_id) = pm_wake_fixture(&temp);
        let monitor = gwt::SchedulerState::with_prefs(
            gwt::SchedulerConfig::default(),
            gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&repo)).unwrap(),
        );
        let stall_path = pm_registry::pm_wake_stall_path_for_repo_path(&repo);
        // A delivery that never completes: the residue the Issue could not see.
        runtime
            .project_state_for_root_mut(&repo)
            .unwrap()
            .pm_agent_idle_wakes
            .delivery_in_flight = Some(PmIdleWakeInFlight {
            window_id: window_id.clone(),
            permit: Arc::new(AtomicBool::new(true)),
            dispatched: Arc::new(AtomicBool::new(false)),
            cancellation: None,
        });
        let tick = |runtime: &mut AppRuntime, now: &str| {
            runtime.pm_periodic_wake_events_for_prepared_monitor_at(
                &repo,
                &monitor,
                now,
                &Default::default(),
            );
        };

        tick(&mut runtime, "2026-10-10T01:00:00Z");
        tick(&mut runtime, "2026-10-10T01:04:59Z");
        assert_eq!(
            pm_registry::load_pm_wake_stall(&stall_path),
            None,
            "a few missed ticks are not yet a stall"
        );
        tick(&mut runtime, "2026-10-10T01:05:00Z");
        let recorded = pm_registry::load_pm_wake_stall(&stall_path).expect("the stall is recorded");
        assert_eq!(recorded.reason, "delivery_in_flight");
        assert_eq!(recorded.since, "2026-10-10T01:00:00Z");
        assert_eq!(recorded.interval_secs, 60);
        tick(&mut runtime, "2026-10-10T02:00:00Z");
        assert_eq!(
            pm_registry::load_pm_wake_stall(&stall_path),
            Some(recorded.clone()),
            "one stall is recorded once"
        );
        // pm-agent FR-222: but the PM title follows the words that wait.
        for (reason, now) in [
            (pm_registry::PM_WAKE_STALL_INPUT, "2026-10-10T02:00:10Z"),
            ("held_wake", "2026-10-10T02:00:20Z"),
        ] {
            runtime.note_pm_periodic_wake_stall(&repo, reason, None, now);
            let again = pm_registry::load_pm_wake_stall(&stall_path).unwrap();
            assert_eq!(
                (again.reason, again.since),
                (reason.into(), recorded.since.clone())
            );
        }

        pm_registry::set_pm_paused(&repo, true).unwrap();
        runtime
            .project_state_for_root_mut(&repo)
            .unwrap()
            .pm_agent_idle_wakes
            .delivery_in_flight = None;
        tick(&mut runtime, "2026-10-10T02:01:00Z");
        assert_eq!(
            pm_registry::load_pm_wake_stall(&stall_path),
            None,
            "a paused PM is owed no wake"
        );
    }

    fn issue_7694_after(instant: &str, secs: i64) -> String {
        (gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(instant).unwrap()
            + time::Duration::seconds(secs))
        .to_rfc3339_seconds()
    }

    /// Issue #7694 AC-4: the stall is measured from the last delivery to the
    /// live PM, so it shows when the scheduled completion returns before the
    /// decision, and when the decision cannot resolve the project at all.
    #[test]
    fn issue_7694_stall_is_observed_without_a_periodic_decision() {
        let _env_lock = env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let (repo, mut runtime, window_id) = pm_wake_fixture(&temp);
        let _pane = attach_live_pm_pane(&mut runtime, &window_id);
        runtime.blocking_tasks = BlockingTaskSpawner::queued().0;
        runtime.proxy = AppEventProxy::stub().0;
        let _capture = PromptCapture::begin(&repo);
        let monitor = gwt::SchedulerState::with_prefs(
            gwt::SchedulerConfig::default(),
            gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&repo)).unwrap(),
        );
        assert_eq!(pm_registry::load_pm_wake_delivered_at(&repo), None);

        runtime
            .write_pm_wake_prompt(&normal_wake(repo.clone(), window_id.clone()))
            .unwrap();
        crate::app_runtime::tests::drain_pm_wake_delivery_tasks(&mut runtime);
        let delivered = pm_registry::load_pm_wake_delivered_at(&repo)
            .expect("the owner stamps the delivery it committed");

        // The scheduled completion returns before the decision: this scan is
        // not the one in flight. Nothing in the GUI records a reason.
        let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&repo);
        let events = runtime.scheduler_scheduled_scan_prepared_events(
            crate::app_runtime::PreparedScheduledSchedulerScan {
                project_root: repo.clone(),
                prefs_stamp: crate::app_runtime::scheduler_prefs_metadata_stamp(&prefs_path),
                prefs_path,
                now: issue_7694_after(&delivered, 300),
                source: Err("not the scan in flight".into()),
                local_stop_revision: None,
                monitor: None,
                status: None,
                error: None,
                pm_tick: Default::default(),
                question_premises: Default::default(),
            },
        );
        assert!(events.is_empty());
        // The decision itself cannot resolve the project (`Skip::Unavailable`).
        runtime.pm_periodic_wake_events_for_prepared_monitor_at(
            &temp.path().join("closed-project"),
            &monitor,
            &issue_7694_after(&delivered, 300),
            &Default::default(),
        );
        assert_eq!(
            pm_registry::load_pm_wake_stall(&pm_registry::pm_wake_stall_path_for_repo_path(&repo)),
            None,
            "neither path leaves a record of its own"
        );

        assert_eq!(
            pm_registry::observed_pm_wake_stall(&repo, true, &issue_7694_after(&delivered, 299)),
            None
        );
        let stall =
            pm_registry::observed_pm_wake_stall(&repo, true, &issue_7694_after(&delivered, 300))
                .expect("five intervals without a wake is a stall, whoever failed to tick");
        assert_eq!(stall.since, delivered);
        assert_eq!(stall.reason, pm_registry::PM_WAKE_STALL_NOT_EVALUATED);
        assert_eq!(stall.interval_secs, 60);
        assert_eq!(
            pm_registry::observed_pm_wake_stall(&repo, false, &issue_7694_after(&delivered, 300)),
            None,
            "a PM that is not alive is owed no wake"
        );
    }

    /// Issue #7694 AC-4: a record written before a restart is carried over as
    /// the reason while the stall lasts, and is gone once a wake is delivered
    /// by a process that never reported it.
    #[test]
    fn issue_7694_stall_record_of_a_previous_process_ends_with_the_next_delivery() {
        let _env_lock = env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let (repo, mut runtime, window_id) = pm_wake_fixture(&temp);
        let _pane = attach_live_pm_pane(&mut runtime, &window_id);
        runtime.blocking_tasks = BlockingTaskSpawner::queued().0;
        runtime.proxy = AppEventProxy::stub().0;
        let _capture = PromptCapture::begin(&repo);
        let monitor = gwt::SchedulerState::with_prefs(
            gwt::SchedulerConfig::default(),
            gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&repo)).unwrap(),
        );
        let stall_path = pm_registry::pm_wake_stall_path_for_repo_path(&repo);
        let start = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds();
        // The previous process: its ticks keep missing the PM until it records.
        runtime
            .project_state_for_root_mut(&repo)
            .unwrap()
            .pm_agent_idle_wakes
            .delivery_in_flight = Some(PmIdleWakeInFlight {
            window_id: window_id.clone(),
            permit: Arc::new(AtomicBool::new(true)),
            dispatched: Arc::new(AtomicBool::new(false)),
            cancellation: None,
        });
        for secs in [0, 300] {
            runtime.pm_periodic_wake_events_for_prepared_monitor_at(
                &repo,
                &monitor,
                &issue_7694_after(&start, secs),
                &Default::default(),
            );
        }
        assert!(pm_registry::load_pm_wake_stall(&stall_path).is_some());
        // The restart: every in-memory trace of that stall is gone.
        runtime
            .project_state_for_root_mut(&repo)
            .unwrap()
            .pm_agent_idle_wakes = Default::default();
        assert_eq!(
            pm_registry::observed_pm_wake_stall(&repo, true, &issue_7694_after(&start, 300))
                .expect("the stall outlives the restart")
                .reason,
            "delivery_in_flight"
        );

        runtime
            .write_pm_wake_prompt(&normal_wake(repo.clone(), window_id.clone()))
            .unwrap();
        crate::app_runtime::tests::drain_pm_wake_delivery_tasks(&mut runtime);

        assert_eq!(
            pm_registry::load_pm_wake_stall(&stall_path),
            None,
            "a delivered wake removes a record this process never reported"
        );
        let delivered = pm_registry::load_pm_wake_delivered_at(&repo).unwrap();
        assert_eq!(
            pm_registry::observed_pm_wake_stall(&repo, true, &issue_7694_after(&delivered, 299)),
            None
        );
    }
}
