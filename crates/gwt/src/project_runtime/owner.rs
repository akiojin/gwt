//! The existing daemon's single physical pane store and enqueue-only mailbox.
#[path = "owner_accounts.rs"]
mod accounts;

use super::events::{OwnerCommand, OwnerEvent, OwnerReply, OwnerRequest};
use super::presence::{GuiPresence, ResidencySnapshot};
use super::{
    installation::{InstallAgentLaunchInput, PreparedAgentLaunchSuccess},
    launch_payload::{ActiveAgentSession, AgentLaunchError},
};
use crate::{
    agent_capability::AgentCapabilityIssuer,
    pane_runtime::{self, PaneRuntimeEvent},
    project_transport::{ClientHub, TransportEvent},
    WindowProcessStatus,
};
use gwt_terminal::{pty::SpawnConfig, Pane, PtyHandle};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    thread,
};
use tokio::sync::{broadcast, oneshot};

/// How long the words of a person wait for what gwt itself types into the pane.
const SEND_WAITS: std::time::Duration = std::time::Duration::from_secs(5);
const SEND_AGAIN: std::time::Duration = std::time::Duration::from_millis(50);
/// Budget for cleaning up and reporting a failed launch (Issue #7670).
const FAILED_LAUNCH_SETTLEMENT_BUDGET: std::time::Duration = std::time::Duration::from_secs(30);

/// Write the words of a person right after what gwt itself types, and tell when
/// the last try began. `asks` looks at the screen again before every new try.
fn write_words(
    write: impl Fn() -> Result<(), String>,
    asks: impl Fn() -> bool,
    began: impl Fn() -> bool,
) -> (Result<(), String>, std::time::Instant) {
    let first = std::time::Instant::now();
    let mut started = first;
    loop {
        let result = write();
        let taken = result
            .as_ref()
            .is_err_and(|error| error.contains(gwt_terminal::pty::INPUT_IS_TAKEN));
        if !taken || began() || first.elapsed() >= SEND_WAITS {
            return (result, started);
        }
        thread::sleep(SEND_AGAIN);
        if asks() {
            return (Err(super::events::QUESTION_CAME_UP.into()), started);
        }
        started = std::time::Instant::now();
    }
}

/// Whether both Sessions continue one native conversation.
fn same_conversation(left: &gwt_agent::Session, right: &gwt_agent::Session) -> bool {
    left.id == right.id
        || (left.agent_id == right.agent_id
            && left.exact_resume_session_id().is_some()
            && left.exact_resume_session_id() == right.exact_resume_session_id())
}

/// End the launch deadline and give the failure settlement its own budget.
///
/// A launch that fails *because* its deadline ran out used to settle under the
/// same, already expired deadline: the Monitor readback timed out at once, the
/// failure was never recorded, and the row stayed `launching` until someone
/// requeued it by hand. Nested deadlines only ever shorten, so the launch
/// deadline has to be released before the settlement one is entered.
fn enter_failed_launch_settlement_deadline(
    launch_deadline: &mut Option<gwt_core::operation_deadline::ScopedOperationDeadline>,
) -> gwt_core::operation_deadline::ScopedOperationDeadline {
    drop(launch_deadline.take());
    gwt_core::operation_deadline::ScopedOperationDeadline::enter(
        gwt_core::operation_deadline::now() + FAILED_LAUNCH_SETTLEMENT_BUDGET,
    )
}

/// How soon the owner tries again to follow an agent into its next execution
/// generation. Each failure in a row waits longer, up to the cap. The tries go
/// on while the agent lives: until one works, nobody can reach that agent.
const BINDING_RETRY_DELAY: std::time::Duration = std::time::Duration::from_secs(5);
const BINDING_RETRY_DELAY_CAP: std::time::Duration = std::time::Duration::from_secs(30);
/// How soon a refused launch tries again to take back what it had prepared.
/// Each try waits longer, up to the cap, while another gwt operation still
/// holds the same records.
const REFUSED_LAUNCH_SETTLEMENT_RETRY: std::time::Duration = std::time::Duration::from_secs(1);
const REFUSED_LAUNCH_SETTLEMENT_RETRY_CAP: std::time::Duration = std::time::Duration::from_secs(10);
const REFUSED_LAUNCH_EXIT_CHECK: std::time::Duration = std::time::Duration::from_millis(250);

/// What the queue reads for a launch that failed. A record that another gwt
/// operation held for the moment says nothing about the Issue, so its launch
/// goes back to the queue instead of waiting for a person.
fn monitor_launch_failure_detail(detail: &str) -> String {
    let held = detail.contains(gwt_agent::session::SESSION_LEASE_HELD)
        || detail.contains(crate::cli::trusted_store::OWNER_WRITE_LEASE_HELD);
    if held && !gwt_agent::is_transient_launch_failure(detail) {
        // Who held it and since when differ every time, and only a repeated text
        // makes the queue wait longer before the next try. The log keeps them.
        tracing::warn!(target: "gwt.launch.timing", reason = %detail, "launch refused by held records");
        format!(
            "{}. {}",
            gwt_agent::session::SESSION_LEASE_HELD,
            gwt_agent::prepare::TRANSIENT_LAUNCH_RETRY_HINT
        )
    } else {
        detail.to_string()
    }
}

pub(super) fn spawn_owner_worker<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> thread::JoinHandle<T> {
    #[cfg(any(test, feature = "test-gh-guard"))]
    let home = gwt_core::test_support::gwt_home_override();
    #[cfg(any(test, feature = "test-gh-guard"))]
    let clock = gwt_core::operation_deadline::ScopedOperationClock::current();
    #[cfg(any(test, feature = "test-gh-guard"))]
    let control_budget = crate::daemon_publisher::DURABLE_SCHEDULER_CONTROL_BUDGET.resolve();
    #[cfg(any(test, feature = "test-gh-guard"))]
    let wake_budget = super::pm_delivery::PM_WAKE_DELIVERY_BUDGET.resolve();
    #[cfg(any(test, feature = "test-gh-guard"))]
    let fixture_env = super::test_support::capture_owner_fixture_env();
    let dispatch = tracing::dispatcher::get_default(Clone::clone);
    gwt_core::named_thread::spawn("gwt-owner-work", move || {
        let _dispatch = tracing::dispatcher::set_default(&dispatch);
        #[cfg(any(test, feature = "test-gh-guard"))]
        let _home = home
            .as_ref()
            .map(gwt_core::test_support::ScopedGwtHome::set);
        #[cfg(any(test, feature = "test-gh-guard"))]
        let _clock = clock.map(gwt_core::operation_deadline::ScopedOperationClock::set);
        #[cfg(any(test, feature = "test-gh-guard"))]
        let _control_budget = gwt_core::deadline_budget::ScopedDeadlineBudget::pin(
            &crate::daemon_publisher::DURABLE_SCHEDULER_CONTROL_BUDGET,
            control_budget,
        );
        #[cfg(any(test, feature = "test-gh-guard"))]
        let _wake_budget = gwt_core::deadline_budget::ScopedDeadlineBudget::pin(
            &super::pm_delivery::PM_WAKE_DELIVERY_BUDGET,
            wake_budget,
        );
        #[cfg(any(test, feature = "test-gh-guard"))]
        let _fixture_env = super::test_support::pin_owner_fixture_env(&fixture_env);
        work()
    })
}

pub(crate) struct WindowRuntime {
    project_root: PathBuf,
    pub(crate) policy: super::runtime_events::RuntimePolicyState,
    pub(crate) _initial_prompt_file: Option<Arc<tempfile::TempPath>>,
    pub(crate) started_at_ms: u64,
    child_started_at: Option<u64>,
    pub(crate) current: Arc<AtomicBool>,
    pub(crate) registry_cleanup: Option<super::agent_dispatch::OwnedWindowRecordCleanup>,
    close_handoff: Option<crate::session_finalizer::CloseHandoffReservation>,
    /// The agent closes itself: this holds its capability instead of the token.
    self_close: Option<crate::agent_capability::AgentSelfCloseCapabilityTicket>,
    close_monitor_snapshot: Option<crate::SchedulerWindowSnapshot>,
    pm_lifecycle: Option<super::pm_delivery::PmLifecycleCommit>,
    rollback_monitor_failure: Option<(super::monitor::MonitorLaunch, String)>,
    member_cleanup: Option<(gwt_agent::Session, String)>,
    detail: Option<String>,
    /// What the window says now. `detail` keeps the last words it had.
    told: Option<String>,
    ordinary_error_detail: Option<super::runtime_events::OrdinaryAgentErrorDetail>,
    last_output_at: Option<String>,
    last_published_output_seq: u64,
    /// Whether the GUI heard that the screen shows no draft any more.
    told_deleted: bool,
    pub(crate) pty: Arc<PtyHandle>,
    pub(crate) incarnation: u64,
    pub(crate) pane: Arc<Mutex<Pane>>,
    pub(crate) output_thread: Option<thread::JoinHandle<()>>,
    pub(crate) status_thread: Option<thread::JoinHandle<()>>,
    pending_exit: Option<PendingExit>,
    exit_drained: bool,
    worker_error: Option<String>,
    pty_status: crate::WindowProcessStatus,
    hook_status: Option<crate::WindowProcessStatus>,
    output_bytes: u64,
    /// The process whose runtime namespace is in the agent's environment.
    launched_by: u32,
    /// What the seat host holds for the next owner.
    seat_note: Option<String>,
    pub(crate) agent: Option<AgentRuntimeRecord>,
}

struct PendingExit {
    status: WindowProcessStatus,
    detail: Option<String>,
    pm_crash_candidate: bool,
}

impl Drop for WindowRuntime {
    fn drop(&mut self) {
        self.current.store(false, Ordering::Release);
        self.pty.revoke_input_generation();
        if let Some(agent) = &self.agent {
            agent.current.store(false, Ordering::Release);
        }
        if self.pty.termination_disarmed() {
            return;
        }
        if self.pty.tree_exit_confirmed()
            && self.output_thread.is_none()
            && self.status_thread.is_none()
        {
            return;
        }
        // Reader/status workers retain the PTY. Dispose of the captured
        // physical resources off the actor, without locking the Pane.
        let pty = self.pty.clone();
        let output_thread = self.output_thread.take();
        let status_thread = self.status_thread.take();
        let prompt_file = self._initial_prompt_file.take();
        spawn_owner_worker(move || {
            let _prompt_file = prompt_file;
            if !pty.tree_exit_confirmed() {
                match crate::session_finalizer::kill_and_reap(&pty, "dropped-owner-runtime") {
                    Ok(true) => {}
                    result => {
                        tracing::error!(?result, "dropped owner runtime tree exit is unconfirmed")
                    }
                }
            }
            pty.release_descriptors();
            for worker in [output_thread, status_thread].into_iter().flatten() {
                if worker.join().is_err() {
                    tracing::error!("dropped owner runtime worker panicked");
                }
            }
        });
    }
}

pub(crate) struct AgentRuntimeRecord {
    pub(crate) feedback: Option<super::launch_payload::LaunchFeedbackContext>,
    monitor_owner: Option<(PathBuf, String)>,
    monitor_terminal_failure: Option<(String, Option<crate::SchedulerFailure>)>,
    monitor_answer_inflight: bool,
    binding_repair_inflight: bool,
    monitor_source: Option<crate::runtime_daemon_events::SchedulerAgentFailureSource>,
    monitor_commit_inflight: bool,
    monitor_ready: bool,
    monitor_retry_at: Option<std::time::Instant>,
    monitor_startup_at: Option<std::time::Instant>,
    monitor_startup_reported: bool,
    monitor_adopt_claim: bool,
    monitor_ack_replies: Vec<oneshot::Sender<OwnerReply>>,
    pub(crate) current: Arc<AtomicBool>,
    pub(crate) active: ActiveAgentSession,
    pub(crate) snapshot: gwt_agent::Session,
    pub(crate) capability_token: Option<String>,
    pub(crate) issuer: AgentCapabilityIssuer,
    pub(crate) pending_fresh: Option<super::launch_payload::PendingFreshExecutionLaunch>,
    pending_fresh_activation_poll_at: Option<std::time::Instant>,
    pub(crate) pending_continue: Option<super::launch_payload::PendingContinueWork>,
    purpose_title: Option<String>,
    readiness_deadline: Option<ReadinessDeadline>,
}

struct AgentOperation {
    pane_create_timer: Option<crate::perf::RouteTimer>,
    session_id: Option<String>,
    early_events: VecDeque<TransportEvent>,
    request: serde_json::Value,
    id: String,
    incarnation: u64,
    current: Arc<AtomicBool>,
    replies: Vec<oneshot::Sender<OwnerReply>>,
    cancel_replies: Vec<oneshot::Sender<OwnerReply>>,
    cancellation_cleaned: bool,
    stale_monitor_cleanup: Option<StaleMonitorLaunchCleanup>,
    manual_predecessor_stopped: Option<gwt_agent::SessionExecutionIdentity>,
    retained_manual_failure: Option<super::events::OwnerRetainedManualLaunchFailure>,
    pending_continue: Option<super::launch_payload::PendingContinueWork>,
    failed_session: Option<gwt_agent::Session>,
    result: Option<OwnerReply>,
}

#[derive(Clone)]
struct StaleMonitorLaunchCleanup {
    row: super::agent_dispatch::OwnedWindowRecordCleanup,
    feedback: super::launch_payload::LaunchFeedbackContext,
}

impl StaleMonitorLaunchCleanup {
    fn finish(&self, current: &AtomicBool) -> Result<bool, String> {
        self.row.finish()?;
        retry_unclaimed_monitor_capacity(
            &self.row.root,
            Some(&self.feedback),
            current,
            super::installation::SCHEDULER_SPAWN_ADMISSION_STALE,
        )
    }
}

impl AgentOperation {
    fn pending_monitor_rejection_issue(&self) -> Option<u64> {
        if self.result.is_some() || self.request["type"] != "reject_monitor_launch" {
            return None;
        }
        // Cancellation does not finish the worker's exact canonical commit.
        self.request
            .pointer("/rejection/expected_delivery/issue_number")
            .and_then(serde_json::Value::as_u64)
            .or_else(|| {
                self.request
                    .pointer("/rejection/expected_handoff/issue_number")
                    .and_then(serde_json::Value::as_u64)
            })
    }

    fn pending_monitor_rejection_matches_source(
        &self,
        owner: crate::cli::execution_state::ExecutionOwnerKey,
        worktree_path: &Path,
        branch: Option<&str>,
        source_session_id: Option<&str>,
    ) -> bool {
        if self.pending_monitor_rejection_issue() != Some(owner.number) {
            return false;
        }
        let Some(rejection) = self.request.get("rejection").and_then(|value| {
            serde_json::from_value::<super::events::OwnerMonitorLaunchRejection>(value.clone()).ok()
        }) else {
            return false;
        };
        let (source, handoff) = match (
            rejection.expected_session.as_deref(),
            rejection.expected_handoff.as_deref(),
        ) {
            (Some(source), Some(handoff)) => (source, handoff),
            (None, None) => {
                // An initial auth refusal captures a delivery, not an asking
                // Session. Strict target resolution has already verified this
                // path's project membership and its actual Git branch/owner.
                return rejection
                    .expected_delivery
                    .as_deref()
                    .is_some_and(|delivery| {
                        delivery.issue_number == owner.number
                            && delivery.linked_issue_kind
                                == match owner.kind {
                                    crate::cli::execution_state::ExecutionOwnerKind::Spec => {
                                        crate::LinkedIssueKind::Spec
                                    }
                                    crate::cli::execution_state::ExecutionOwnerKind::Issue => {
                                        crate::LinkedIssueKind::Issue
                                    }
                                }
                            && branch.is_some_and(|branch| {
                                !delivery.branch_name.trim().is_empty()
                                    && crate::launch_runtime::normalize_branch_name(branch)
                                        == crate::launch_runtime::normalize_branch_name(
                                            delivery.branch_name.trim(),
                                        )
                            })
                    });
            }
            _ => return false,
        };
        let Ok(Some(identity)) = gwt_agent::SessionExecutionIdentity::from_session(source) else {
            return false;
        };
        handoff.session_id == identity.session_id
            && handoff.issue_number == owner.number
            && identity.linked_issue_number == Some(owner.number)
            && identity.execution_binding.owner_number == owner.number
            && identity.execution_binding.owner_kind == owner.kind.as_str()
            && source_session_id == Some(identity.session_id.as_str())
            && branch.is_some_and(|branch| {
                crate::launch_runtime::normalize_branch_name(branch)
                    == crate::launch_runtime::normalize_branch_name(&identity.branch)
            })
            && super::launch_finalization::path_matches(&identity.worktree_path, worktree_path)
    }
}

type FreshReadinessResult =
    Result<Option<crate::AgentExecutionContinuationReceipt>, crate::AgentWorkspaceUpdateError>;
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ReadinessFence {
    id: String,
    incarnation: u64,
    operation_id: String,
    binding: gwt_agent::SessionExecutionBinding,
    token: Option<String>,
}
#[derive(Clone)]
enum ReadinessPending {
    Fresh(Box<super::launch_payload::PendingFreshExecutionLaunch>),
    Continue(Box<super::launch_payload::PendingContinueWork>),
}
impl ReadinessPending {
    fn binding(&self) -> &gwt_agent::SessionExecutionBinding {
        match self {
            Self::Fresh(pending) => &pending.binding,
            Self::Continue(pending) => &pending.binding,
        }
    }
    fn operation_id(&self) -> &str {
        match self {
            Self::Fresh(pending) => &pending.operation_id,
            Self::Continue(pending) => &pending.operation_id,
        }
    }
    fn identity(&self) -> Option<gwt_agent::SessionExecutionIdentity> {
        match self {
            Self::Fresh(pending) => Some(pending.session_identity.clone()),
            Self::Continue(pending) => {
                super::launch_finalization::pending_continue_work_session_identity(pending).ok()
            }
        }
    }
    fn matches_agent(&self, agent: &AgentRuntimeRecord) -> bool {
        match self {
            Self::Fresh(expected) => agent.pending_fresh.as_ref().is_some_and(|pending| {
                pending.binding == expected.binding && pending.operation_id == expected.operation_id
            }),
            Self::Continue(expected) => agent.pending_continue.as_ref().is_some_and(|pending| {
                pending.binding == expected.binding && pending.operation_id == expected.operation_id
            }),
        }
    }
}
pub(crate) enum ReadinessOutcome {
    Fresh(super::continuation::FreshExecutionFinalizationOutcome),
    Continue(super::continuation::ContinueWorkFinalizationOutcome),
}
impl ReadinessOutcome {
    fn committed(&self) -> bool {
        matches!(
            self,
            Self::Fresh(super::continuation::FreshExecutionFinalizationOutcome::Committed)
                | Self::Continue(super::continuation::ContinueWorkFinalizationOutcome::Committed)
        )
    }
    fn rolled_back_detail(&self) -> Option<&str> {
        match self {
            Self::Fresh(super::continuation::FreshExecutionFinalizationOutcome::RolledBack(
                detail,
            ))
            | Self::Continue(super::continuation::ContinueWorkFinalizationOutcome::RolledBack {
                detail,
            }) => Some(detail),
            _ => None,
        }
    }
}
struct ReadinessJob {
    fence: ReadinessFence,
    pending: ReadinessPending,
    current: Arc<AtomicBool>,
    replies: Vec<(String, mpsc::Sender<FreshReadinessResult>)>,
    teardown_after_rollback: bool,
}
struct ReadinessDeadline {
    watch: super::launch_readiness::ContinueWorkReadinessWatch,
    at: std::time::Instant,
}
struct DeferredReadinessClose {
    incarnation: u64,
    cause: CloseCause,
}

pub(crate) struct AgentPrepared {
    monitor_failure_committed: bool,
    launch_withdrawn: bool,
    launch_failure: Option<super::events::OwnerLaunchFailure>,
    restore: Option<super::installation::OwnerSavedSessionRestore>,
    retirement_reason: Option<String>,
    registry_cleanup: Option<super::agent_dispatch::OwnedWindowRecordCleanup>,
    cancelled_cleanup: bool,
    stale_monitor_cleanup: Option<StaleMonitorLaunchCleanup>,
    durable_candidate_removed: bool,
    purpose_title: Option<String>,
    operation_id: String,
    input: InstallAgentLaunchInput,
    result: Result<PreparedAgentLaunchSuccess, AgentLaunchError>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum CloseCause {
    ExplicitClose,
    ExplicitStop,
    /// The seat had no work: end the process and keep everything else.
    SeatRelease,
    NaturalExit,
    DiagnosticExit,
    PmGenericCrash,
    GuiLifetime,
    AccountSwitch,
}
impl CloseCause {
    fn restore_policy(self) -> Option<bool> {
        match self {
            Self::ExplicitClose
            | Self::ExplicitStop
            | Self::SeatRelease
            | Self::NaturalExit
            | Self::DiagnosticExit => Some(false),
            Self::PmGenericCrash | Self::GuiLifetime | Self::AccountSwitch => None,
        }
    }

    fn is_diagnostic(self) -> bool {
        matches!(self, Self::DiagnosticExit | Self::PmGenericCrash)
    }

    fn permits_retained_row_close(self, runtime: &WindowRuntime) -> bool {
        matches!(
            self,
            Self::ExplicitStop | Self::SeatRelease | Self::AccountSwitch
        ) || (matches!(self, Self::DiagnosticExit)
            && runtime.agent.is_some()
            && !runtime_uses_pm_worktree(runtime))
    }
}

/// Exact cleanup evidence stays in the existing owner until teardown commits.
pub(crate) struct ClosingRuntime {
    incarnation: u64,
    pm_worktree: bool,
    /// Exit lifecycle messages for this incarnation that arrived while the
    /// close held the runtime. A rejected close replays them; without that
    /// the returned pane stays in `pending_exit` forever.
    held_exit: Vec<OwnerMessage>,
    /// A peer close may still hand the runtime back, so results addressed to
    /// that runtime wait here until the close is decided.
    may_return: bool,
    held_results: Vec<OwnerMessage>,
}

fn escalate_pm_account_dialog(
    root: &std::path::Path,
    session: &str,
    is_current: impl Fn() -> bool,
) -> Result<(), String> {
    use gwt_core::coordination::{self, AuthorKind, BoardEntry, BoardEntryKind};
    use gwt_core::operation_deadline::{self, ScopedOperationDeadline};
    let budget = std::time::Duration::from_secs(5);
    let deadline = ScopedOperationDeadline::enter(operation_deadline::now() + budget);
    let path = crate::pm_registry::pm_prefs_path_for_repo_path(root);
    let prefs = crate::pm_registry::load_pm_prefs(&path).map_err(|error| error.to_string())?;
    if prefs.registration.is_none_or(|pm| pm.session_id != session) {
        return Ok(());
    }
    let entry = BoardEntry::new(
        AuthorKind::Agent, "Claude Code", BoardEntryKind::Blocked,
        "Symptom: PM is waiting for Claude account confirmation.\nCause: The conversation belongs to another account.\nRequest: Sign in with the original account or start a fresh PM conversation.\nResume condition: Claude accepts input without the account dialog.\nWaiting for: decision",
        None, None, vec![], vec![],
    ).with_origin_session_id(session);
    let entry_id = entry.id.clone();
    // A committed entry survives a failed snapshot refresh. Never repost it.
    let posted = coordination::post_entry_if_current(root, entry, &is_current)
        .map_err(|error| error.to_string())?;
    if posted.is_none() || is_current() {
        return Ok(());
    }

    // The episode ended between the locked check and the durable append.
    // Give the resolution its own I/O budget on this same worker.
    drop(deadline);
    let _deadline = ScopedOperationDeadline::enter(operation_deadline::now() + budget);
    let mut resolution = BoardEntry::new(
        AuthorKind::Agent,
        "Claude Code",
        BoardEntryKind::Status,
        "The PM account confirmation is no longer waiting for input.",
        None,
        None,
        vec![],
        vec![],
    )
    .with_origin_session_id(session);
    resolution.resolves_entry_ids.push(entry_id);
    coordination::post_entry_outcome(root, resolution)
        .map(|_| ())
        .map_err(|error| format!("Could not resolve the stale PM account escalation: {error}"))
}

fn runtime_uses_pm_worktree(runtime: &WindowRuntime) -> bool {
    runtime.agent.as_ref().is_some_and(|agent| {
        crate::pm_registry::is_canonical_pm_worktree(&agent.snapshot.worktree_path)
    })
}

pub(crate) enum Retirement {
    StoppedWindow(Box<super::agent_dispatch::StoppedWindowRetirement>),
    SwitchStoppedWindow {
        proof: Box<crate::scheduler::SchedulerRuntimeStopRequest>,
        exit: StoppedOwnerWindowExit,
        cleanup: Box<super::agent_dispatch::OwnedWindowRecordCleanup>,
    },
    Runtime {
        runtime: Box<WindowRuntime>,
        cause: CloseCause,
    },
    Pane {
        pane: Box<Pane>,
        operation_id: Option<String>,
        _initial_prompt_file: Option<Arc<tempfile::TempPath>>,
    },
    Agent {
        success: Box<PreparedAgentLaunchSuccess>,
        sessions_dir: PathBuf,
        operation_id: String,
        durable_candidate_removed: bool,
        registry_cleanup: Option<super::agent_dispatch::OwnedWindowRecordCleanup>,
        restore: Option<Box<super::installation::OwnerSavedSessionRestore>>,
    },
}

pub(crate) enum StoppedOwnerWindowExit {
    CapturedPty(Arc<PtyHandle>),
    DiagnosticClosed(Box<gwt_agent::Session>),
}

#[derive(Deserialize, Serialize)]
struct ShutdownRetirement {
    id: String,
    incarnation: u64,
    kind: String,
    session_id: Option<String>,
    operation_id: Option<String>,
    child_pid: Option<u32>,
    child_started_at: Option<u64>,
    tree_exit_confirmed: bool,
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    observation: Option<&'static str>,
}

impl Retirement {
    fn pty(&self) -> Option<&PtyHandle> {
        match self {
            Self::Runtime { runtime, .. } => Some(&runtime.pty),
            Self::Pane { pane, .. } => Some(pane.pty()),
            Self::Agent { success, .. } => Some(success.pane.pty()),
            Self::SwitchStoppedWindow {
                exit: StoppedOwnerWindowExit::CapturedPty(pty),
                ..
            } => Some(pty),
            Self::StoppedWindow(_) | Self::SwitchStoppedWindow { .. } => None,
        }
    }

    fn shutdown_record(&self, id: &str, incarnation: u64) -> ShutdownRetirement {
        let (kind, session_id, operation_id, child_started_at) = match self {
            Self::Runtime { runtime, cause } => (
                format!("runtime_{cause:?}"),
                runtime
                    .agent
                    .as_ref()
                    .map(|agent| agent.snapshot.id.clone()),
                None,
                runtime.child_started_at,
            ),
            Self::StoppedWindow(capture) => (
                "stopped_window".into(),
                capture.cleanup.expected_session_id.clone(),
                None,
                None,
            ),
            Self::SwitchStoppedWindow { proof, .. } => (
                "switch_source".into(),
                Some(proof.session_id.clone()),
                None,
                Some(proof.child_started_at),
            ),
            Self::Pane { operation_id, .. } => ("pane".into(), None, operation_id.clone(), None),
            Self::Agent {
                success,
                operation_id,
                ..
            } => (
                "agent_launch".into(),
                Some(success.active_session.session_id.clone()),
                Some(operation_id.clone()),
                None,
            ),
        };
        let pty = self.pty();
        ShutdownRetirement {
            id: id.into(),
            incarnation,
            kind,
            session_id,
            operation_id,
            child_pid: match self {
                Self::SwitchStoppedWindow { proof, .. } => Some(proof.child_pid),
                _ => pty.and_then(PtyHandle::process_id),
            },
            child_started_at,
            tree_exit_confirmed: pty.is_some_and(PtyHandle::tree_exit_confirmed),
            observation: None,
        }
    }
}

impl ShutdownRetirement {
    fn observe(&self) -> &'static str {
        if self.tree_exit_confirmed {
            return "tree_exit_confirmed";
        }
        let (Some(pid), Some(birth)) = (self.child_pid, self.child_started_at) else {
            return "unconfirmed";
        };
        if pid == 0 || birth == 0 {
            return "unconfirmed";
        }
        // Only the leader is observed here. Keep the durable record and
        // never infer process-tree exit or recreate stop authority from it.
        match crate::process::host_process_start_time(pid) {
            Some(current) if current == birth => "matching_child",
            Some(_) => "child_identity_changed",
            None if crate::process::host_process_liveness(pid) == Some(false) => "child_exited",
            None => "unconfirmed",
        }
    }
}

#[derive(Deserialize, Serialize)]
struct OwnerShutdownRetirements {
    host_instance_id: String,
    host_pid: u32,
    host_started_at: Option<u64>,
    retirements: Vec<ShutdownRetirement>,
}

fn read_shutdown_retirements(path: &Path) -> std::io::Result<Vec<OwnerShutdownRetirements>> {
    match std::fs::File::open(path) {
        Ok(file) => Ok(serde_json::from_reader(std::io::BufReader::new(file))?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

struct ShellWorkRegistration {
    worktree: Option<PathBuf>,
    branch: Option<String>,
}

#[derive(Default)]
pub(crate) struct PreparedShell {
    initial_prompt_file: Option<Arc<tempfile::TempPath>>,
    work: Option<ShellWorkRegistration>,
}

pub(crate) struct ShellRegistryPublication {
    work: Option<ShellWorkRegistration>,
    id: String,
    incarnation: u64,
    cleanup: Option<super::agent_dispatch::OwnedWindowRecordCleanup>,
    result: Result<(), String>,
    receipt: serde_json::Value,
    reply: Option<oneshot::Sender<OwnerReply>>,
    operation_id: Option<String>,
}

pub(crate) struct BindingPublication {
    id: String,
    incarnation: u64,
    current: Arc<AtomicBool>,
    token: String,
    source: gwt_agent::Session,
    result: Result<PublishedBinding, String>,
    follow_up: BindingFollowUp,
}

/// The runtime's record names the execution that `session` holds.
struct PublishedBinding {
    session: gwt_agent::Session,
    /// The record named another one until now.
    changed: bool,
    /// Whether the stops that wait for this process follow it.
    stops: Result<(), String>,
}

struct BindingRetry {
    at: std::time::Instant,
    pause: gwt_lanes::Backoff,
    /// The log already says that a try failed.
    told: bool,
}

impl BindingRetry {
    fn due(at: std::time::Instant) -> Self {
        Self {
            at,
            pause: gwt_lanes::Backoff::new(BINDING_RETRY_DELAY, BINDING_RETRY_DELAY_CAP),
            told: false,
        }
    }

    fn after_a_try(&mut self, worked: bool, now: std::time::Instant) {
        if worked {
            self.pause.worked();
        }
        self.at = now + self.pause.failed();
    }
}

/// What waits for a live runtime to carry its Session's current binding.
enum BindingFollowUp {
    Focus {
        client_id: String,
        operation_id: String,
        outcome: super::continuation::CachedContinueWorkOutcome,
        reply: oneshot::Sender<OwnerReply>,
    },
    /// The agent itself went on in another generation. Nobody waits when the
    /// owner noticed it by itself.
    Moved(Option<mpsc::Sender<Result<(), String>>>),
}

impl BindingFollowUp {
    fn refuse(self, error: String) {
        match self {
            Self::Focus { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::Moved(reply) => {
                if let Some(reply) = reply {
                    let _ = reply.send(Err(error));
                }
            }
        }
    }
}

pub(crate) enum OwnerMessage {
    /// The registry was busy at a projection refresh and is free again.
    RegistryReleased,
    ExitReaped {
        id: String,
        incarnation: u64,
        result: Result<(), String>,
    },
    ExitDrained {
        id: String,
        incarnation: u64,
        result: Result<(), String>,
    },
    #[cfg(any(test, feature = "test-gh-guard"))]
    SetOperationClock(Option<std::time::Instant>, oneshot::Sender<()>),
    #[cfg(any(test, feature = "test-gh-guard"))]
    SuppressMobileCommitReply {
        ready: super::events::OwnerMobileInputReady,
        reply: oneshot::Sender<Result<Arc<AtomicBool>, String>>,
    },
    AgentSwitchFinished {
        drove: bool,
        recheck_after: Option<std::time::Duration>,
        result: OwnerReply,
        reply: oneshot::Sender<OwnerReply>,
    },
    AgentSwitchSourceExited(Box<super::agent_switch::AgentSwitchSourceExited>),
    BindingPublished(Box<BindingPublication>),
    BoardNotificationFinished {
        /// Why the Session did not get the notification, if it did not.
        result: Result<Option<String>, String>,
        reply: oneshot::Sender<OwnerReply>,
    },
    NamedAssignmentFinished(Result<(), String>),
    MonitorRejectionFinished {
        operation_id: String,
        result: OwnerReply,
    },
    PermissionCheckFinished {
        operation_id: String,
        result: OwnerReply,
    },
    #[cfg(any(test, feature = "test-gh-guard"))]
    SetIssueClientFactory {
        factory: super::launch::RuntimeIssueClientFactory,
        reply: oneshot::Sender<()>,
    },
    #[cfg(any(test, feature = "test-gh-guard"))]
    RegisterTestAgentClient {
        id: String,
        reply: oneshot::Sender<Arc<crate::project_transport::ClientQueue>>,
    },
    #[cfg(any(test, feature = "test-gh-guard"))]
    AgentDispatchTestBarrier {
        wait_for_self_closes: bool,
        reply: oneshot::Sender<()>,
    },
    AutonomousAnswerFinished {
        id: String,
        incarnation: u64,
        outcome: Result<super::monitor::OwnerAnswerDelivery, String>,
        reply: oneshot::Sender<OwnerReply>,
    },
    MonitorStartupFailed {
        id: String,
        incarnation: u64,
        watch_at: std::time::Instant,
        result: Result<bool, String>,
    },
    AccountEscalationFinished {
        id: String,
        incarnation: u64,
        episode: std::time::Instant,
        result: Result<(), String>,
    },
    MonitorNotificationFinished {
        result: Result<(), String>,
    },
    MonitorFailureFinished {
        id: String,
        incarnation: u64,
        result: Result<Option<u64>, String>,
    },
    MonitorCommitted {
        id: String,
        incarnation: u64,
        ready: bool,
        stale_runtime: Option<(String, u64, u64)>,
        expired: bool,
        result: Result<Option<crate::runtime_daemon_events::SchedulerAgentFailureSource>, String>,
    },
    #[cfg(any(test, feature = "test-gh-guard"))]
    DisconnectPreparingMailbox {
        reply: oneshot::Sender<Result<(), String>>,
    },
    #[cfg(any(test, feature = "test-gh-guard"))]
    PauseRuntimeReconciliation {
        reply: oneshot::Sender<
            Result<crate::monitor_duplicate_runtime::RuntimeReconciliationPause, String>,
        >,
    },
    #[cfg(any(test, feature = "test-gh-guard"))]
    PauseCapacityRetry {
        id: String,
        incarnation: u64,
        checkpoint: Arc<super::test_support::OwnerPolicyRetryCheckpoint>,
        reply: oneshot::Sender<Result<(), String>>,
    },
    #[cfg(any(test, feature = "test-gh-guard"))]
    PauseNextAgentLaunch {
        checkpoint: Arc<super::test_support::OwnerLaunchCheckpoint>,
        reply: oneshot::Sender<()>,
    },
    #[cfg(any(test, feature = "test-gh-guard"))]
    LaunchPreparedContinuation {
        config: Box<gwt_agent::LaunchConfig>,
        pending: Box<super::launch_payload::PendingContinueWork>,
        reply: oneshot::Sender<OwnerReply>,
    },
    #[cfg(any(test, feature = "test-gh-guard"))]
    SetPtyStartGate {
        gate: super::test_support::OwnerTestGate,
        reply: oneshot::Sender<()>,
    },
    #[cfg(any(test, feature = "test-gh-guard"))]
    ProbeRuntime {
        id: String,
        incarnation: u64,
        reply: oneshot::Sender<Result<super::test_support::OwnerRuntimeProbe, String>>,
    },
    #[cfg(any(test, feature = "test-gh-guard"))]
    ObserveRuntimePolicy {
        id: String,
        incarnation: u64,
        wall: gwt_core::timestamp::UtcTimestamp,
        now: std::time::Instant,
        reply: oneshot::Sender<Result<(), String>>,
    },
    #[cfg(any(test, feature = "test-gh-guard"))]
    TickRuntimePolicy {
        now: std::time::Instant,
        reply: oneshot::Sender<()>,
    },
    #[cfg(test)]
    RetainFailedRetirement {
        id: String,
        incarnation: u64,
        captured: Retirement,
        reply: oneshot::Sender<()>,
    },
    #[cfg(all(test, unix))]
    RetainExhaustedRetirement(oneshot::Sender<()>),
    #[cfg(test)]
    TickReconciliation {
        now: std::time::Instant,
        reply: oneshot::Sender<()>,
    },
    #[cfg(any(test, feature = "test-gh-guard"))]
    CheckReadinessDeadline {
        id: String,
        incarnation: u64,
        watch: super::launch_readiness::ContinueWorkReadinessWatch,
        reply: oneshot::Sender<Result<(), String>>,
    },
    #[cfg(any(test, feature = "test-gh-guard"))]
    CheckMonitorDeadlines {
        now: std::time::Instant,
        reply: oneshot::Sender<()>,
    },
    AgentDispatchFinished(Box<super::agent_dispatch::AgentDispatchCompletion>),
    ShellRegistryPublished(Box<ShellRegistryPublication>),
    ShellWorkRegistered {
        id: String,
        operation_id: String,
        receipt: serde_json::Value,
        reply: Option<oneshot::Sender<OwnerReply>>,
    },
    ProcessLaunchFailed {
        operation_id: String,
        detail: String,
        cleanup: OwnerReply,
    },
    CommitAgentSelfClose(crate::agent_capability::AgentSelfCloseCapabilityTicket),
    AgentSelfCloseFinished(crate::agent_capability::AgentSelfCloseCapabilityTicket),
    NativeWorkClosed {
        result: Result<bool, String>,
        reply: oneshot::Sender<OwnerReply>,
    },
    OwnerLayoutCommitted {
        result: Result<crate::persistence::PersistedWindowRegistry, String>,
        reply: oneshot::Sender<OwnerReply>,
    },
    Request(OwnerRequest, oneshot::Sender<OwnerReply>),
    Prepared {
        id: String,
        incarnation: u64,
        pane: Result<Box<Pane>, String>,
        reply: Option<oneshot::Sender<OwnerReply>>,
        operation_id: Option<String>,
        shell: PreparedShell,
    },
    Closed {
        id: String,
        incarnation: u64,
        runtime: Box<WindowRuntime>,
        cause: CloseCause,
        result: Result<(), String>,
    },
    CloseAfterRuntimeExit {
        id: String,
        incarnation: u64,
        result: OwnerReply,
        reply: oneshot::Sender<OwnerReply>,
    },
    Retired {
        id: String,
        incarnation: u64,
        captured: Retirement,
        result: Result<(), String>,
        reply: Option<oneshot::Sender<OwnerReply>>,
        cancellation: Option<String>,
    },
    AgentMaterialized {
        operation_id: String,
        id: String,
        incarnation: u64,
        session_id: String,
        ack: mpsc::Sender<()>,
    },
    ReadinessFinalized {
        fence: ReadinessFence,
        outcome: ReadinessOutcome,
        snapshot: Option<Box<gwt_agent::Session>>,
    },
    AgentPrepared(Box<AgentPrepared>),
    ManualPredecessorStopped {
        operation_id: String,
        launch_incarnation: u64,
        predecessor: gwt_agent::SessionExecutionIdentity,
        id: String,
        incarnation: u64,
        runtime: Box<WindowRuntime>,
        result: Result<(), String>,
        ack: mpsc::Sender<()>,
    },
    AttachmentInputWritten {
        reply: oneshot::Sender<OwnerReply>,
        receipt: super::events::OwnerAttachmentInputReceipt,
    },
    InputWritten {
        reply: oneshot::Sender<OwnerReply>,
        result: Result<Option<super::events::OwnerInputObservation>, String>,
        input: Option<accounts::InputCapture>,
    },
    AccountPoolProbed {
        id: String,
        incarnation: u64,
        pool: std::io::Result<accounts::AccountPoolProbe>,
    },
    MobileInputWritten {
        identity: super::events::OwnerMobileInputIdentity,
        data: Vec<u8>,
        transaction: Arc<super::pm_delivery::MobileInputTransaction>,
        attempted: bool,
        result: Result<(), String>,
        observation: Option<super::events::OwnerInputObservation>,
        started: std::time::Instant,
    },
    PmWakeWritten {
        operation_id: String,
        /// Issue #7694: the physical facts behind a wake that was not committed.
        facts: serde_json::Value,
        reply: oneshot::Sender<OwnerReply>,
        result: Result<super::pm_delivery::PmWakeWrite, String>,
        input: (String, u64, String, std::time::Instant),
    },
    PmWakeAcknowledged {
        result: Result<(), String>,
    },
    Pane(PaneRuntimeEvent),
    /// Counted until the owner has handled it, so that its reader can wait.
    PaneOutput(PaneRuntimeEvent, pane_runtime::WaitingOutput),
    Transport(TransportEvent),
    MonitorWindowSnapshot(mpsc::Sender<Option<crate::SchedulerWindowSnapshot>>),
    DriveAgentSwitch,
    GuiAttached {
        instance: uuid::Uuid,
        reply: oneshot::Sender<Result<u64, String>>,
    },
    GuiDetached {
        id: u64,
        reason: super::presence::GuiDetach,
    },
    Shutdown(oneshot::Sender<()>),
}

#[derive(Clone)]
pub struct OwnerHandle {
    pub(crate) sender: mpsc::Sender<OwnerMessage>,
    events: broadcast::Sender<OwnerEvent>,
    residency: tokio::sync::watch::Receiver<ResidencySnapshot>,
    pub(crate) monitor_runtime_scan:
        Arc<std::sync::OnceLock<crate::monitor_duplicate_runtime::MonitorRuntimeScan>>,
}
impl OwnerHandle {
    /// A handle without an owner behind it, and what is sent to it.
    #[cfg(all(test, unix))]
    pub(crate) fn without_owner() -> (Self, mpsc::Receiver<OwnerMessage>) {
        let (sender, receiver) = mpsc::channel();
        let handle = Self {
            sender,
            events: broadcast::channel(16).0,
            residency: tokio::sync::watch::channel(ResidencySnapshot::default()).1,
            monitor_runtime_scan: Default::default(),
        };
        (handle, receiver)
    }

    /// Look at the save and switch requests now rather than at the next wake.
    pub(crate) fn drive_agent_switch(&self) {
        let _ = self.sender.send(OwnerMessage::DriveAgentSwitch);
    }

    pub(crate) fn monitor_window_snapshot(&self) -> Option<crate::SchedulerWindowSnapshot> {
        let now = gwt_core::operation_deadline::now();
        let timeout = std::time::Duration::from_secs(1);
        let timeout = gwt_core::operation_deadline::current().map_or(timeout, |deadline| {
            timeout.min(deadline.saturating_duration_since(now))
        });
        let (reply, receive) = mpsc::channel();
        self.sender
            .send(OwnerMessage::MonitorWindowSnapshot(reply))
            .ok()?;
        receive.recv_timeout(timeout).ok().flatten()
    }

    #[cfg(any(test, feature = "test-gh-guard"))]
    pub(crate) async fn test_pause_runtime_reconciliation(
        &self,
    ) -> Result<crate::monitor_duplicate_runtime::RuntimeReconciliationPause, String> {
        let (reply, receive) = oneshot::channel();
        self.sender
            .send(OwnerMessage::PauseRuntimeReconciliation { reply })
            .map_err(|_| "project owner unavailable".to_string())?;
        receive
            .await
            .map_err(|_| "project owner stopped before reconciliation pause".to_string())?
    }
    #[cfg(any(test, feature = "test-gh-guard"))]
    pub(crate) async fn test_set_issue_client_factory(
        &self,
        factory: super::launch::RuntimeIssueClientFactory,
    ) -> Result<(), String> {
        let (reply, receive) = oneshot::channel();
        self.sender
            .send(OwnerMessage::SetIssueClientFactory { factory, reply })
            .map_err(|_| "project owner unavailable".to_string())?;
        receive
            .await
            .map_err(|_| "owner stopped before Issue client setup".to_string())
    }
    #[cfg(any(test, feature = "test-gh-guard"))]
    pub(crate) async fn test_register_agent_client(
        &self,
        id: String,
    ) -> Result<Arc<crate::project_transport::ClientQueue>, String> {
        let (reply, receive) = oneshot::channel();
        self.sender
            .send(OwnerMessage::RegisterTestAgentClient { id, reply })
            .map_err(|_| "project owner unavailable".to_string())?;
        receive
            .await
            .map_err(|_| "project owner stopped before client registration".into())
    }
    #[cfg(any(test, feature = "test-gh-guard"))]
    pub(crate) async fn test_agent_dispatch_barrier(
        &self,
        wait_for_self_closes: bool,
    ) -> Result<(), String> {
        let (reply, receive) = oneshot::channel();
        self.sender
            .send(OwnerMessage::AgentDispatchTestBarrier {
                wait_for_self_closes,
                reply,
            })
            .map_err(|_| "project owner unavailable".to_string())?;
        receive
            .await
            .map_err(|_| "project owner stopped before dispatch barrier".into())
    }
    #[cfg(any(test, feature = "test-gh-guard"))]
    pub(crate) fn test_commit_self_close(
        &self,
        ticket: crate::agent_capability::AgentSelfCloseCapabilityTicket,
    ) -> Result<(), String> {
        self.sender
            .send(OwnerMessage::CommitAgentSelfClose(ticket))
            .map_err(|_| "project owner unavailable".into())
    }
    #[cfg(any(test, feature = "test-gh-guard"))]
    pub(crate) fn test_pane_event(&self, event: PaneRuntimeEvent) -> Result<(), String> {
        self.sender
            .send(OwnerMessage::Pane(event))
            .map_err(|_| "project owner unavailable".into())
    }
    pub(crate) fn residency(&self) -> tokio::sync::watch::Receiver<ResidencySnapshot> {
        self.residency.clone()
    }
    pub(crate) async fn attach_gui(&self, instance: uuid::Uuid) -> Result<u64, String> {
        let (send, receive) = oneshot::channel();
        self.sender
            .send(OwnerMessage::GuiAttached {
                instance,
                reply: send,
            })
            .map_err(|_| "project owner unavailable".to_string())?;
        receive
            .await
            .map_err(|_| "project owner stopped before GUI attachment".to_string())?
    }
    pub(crate) fn detach_gui(&self, id: u64, reason: super::presence::GuiDetach) {
        let _ = self.sender.send(OwnerMessage::GuiDetached { id, reason });
    }
    pub async fn request(&self, request: OwnerRequest) -> OwnerReply {
        let (send, receive) = oneshot::channel();
        self.sender
            .send(OwnerMessage::Request(request, send))
            .map_err(|_| "project owner unavailable".to_string())?;
        receive
            .await
            .map_err(|_| "project owner stopped before acknowledgement".to_string())?
    }
    pub fn transport_event(&self, event: TransportEvent) {
        let _ = self.sender.send(OwnerMessage::Transport(event));
    }
    pub fn subscribe(&self) -> broadcast::Receiver<OwnerEvent> {
        self.events.subscribe()
    }
    #[cfg(any(test, feature = "test-gh-guard"))]
    pub async fn test_set_operation_clock(
        &self,
        clock: Option<std::time::Instant>,
    ) -> Result<(), String> {
        let (reply, receive) = oneshot::channel();
        self.sender
            .send(OwnerMessage::SetOperationClock(clock, reply))
            .map_err(|_| "project owner unavailable".to_string())?;
        receive
            .await
            .map_err(|_| "project owner stopped before clock observation".to_string())
    }
    #[cfg(any(test, feature = "test-gh-guard"))]
    pub async fn test_suppress_mobile_commit_reply(
        &self,
        ready: super::events::OwnerMobileInputReady,
    ) -> Result<Arc<AtomicBool>, String> {
        let (reply, receive) = oneshot::channel();
        self.sender
            .send(OwnerMessage::SuppressMobileCommitReply { ready, reply })
            .map_err(|_| "project owner unavailable".to_string())?;
        receive
            .await
            .map_err(|_| "project owner stopped before receipt boundary".to_string())?
    }
    #[cfg(any(test, feature = "test-gh-guard"))]
    #[doc(hidden)]
    pub async fn test_probe_runtime(
        &self,
        id: &str,
        incarnation: u64,
    ) -> Result<super::test_support::OwnerRuntimeProbe, String> {
        let (reply, receive) = oneshot::channel();
        self.sender
            .send(OwnerMessage::ProbeRuntime {
                id: id.into(),
                incarnation,
                reply,
            })
            .map_err(|_| "project owner unavailable".to_string())?;
        receive
            .await
            .map_err(|_| "project owner stopped before exact probe".to_string())?
    }
    #[cfg(any(test, feature = "test-gh-guard"))]
    pub(crate) async fn test_observe_runtime_policy(
        &self,
        id: &str,
        incarnation: u64,
        wall: gwt_core::timestamp::UtcTimestamp,
        now: std::time::Instant,
    ) -> Result<(), String> {
        let (reply, receive) = oneshot::channel();
        self.sender
            .send(OwnerMessage::ObserveRuntimePolicy {
                id: id.into(),
                incarnation,
                wall,
                now,
                reply,
            })
            .map_err(|_| "project owner unavailable".to_string())?;
        receive
            .await
            .map_err(|_| "owner stopped before policy observation".to_string())?
    }
    #[cfg(any(test, feature = "test-gh-guard"))]
    pub(crate) async fn test_tick_runtime_policy(
        &self,
        now: std::time::Instant,
    ) -> Result<(), String> {
        let (reply, receive) = oneshot::channel();
        self.sender
            .send(OwnerMessage::TickRuntimePolicy { now, reply })
            .map_err(|_| "project owner unavailable".to_string())?;
        receive
            .await
            .map_err(|_| "owner stopped before policy tick".to_string())
    }
    #[cfg(test)]
    async fn test_tick_reconciliation(&self, now: std::time::Instant) -> Result<(), String> {
        let (reply, receive) = oneshot::channel();
        self.sender
            .send(OwnerMessage::TickReconciliation { now, reply })
            .map_err(|_| "project owner unavailable".to_string())?;
        receive
            .await
            .map_err(|_| "owner stopped before reconciliation tick".to_string())
    }
    #[cfg(all(test, unix))]
    pub(crate) async fn test_retain_exhausted_retirement(&self) -> Result<(), String> {
        let (reply, received) = oneshot::channel();
        self.sender
            .send(OwnerMessage::RetainExhaustedRetirement(reply))
            .map_err(|_| "project owner unavailable".to_string())?;
        received.await.map_err(|error| error.to_string())
    }
    #[cfg(any(test, feature = "test-gh-guard"))]
    pub(crate) async fn test_check_monitor_deadlines(
        &self,
        now: std::time::Instant,
    ) -> Result<(), String> {
        let (reply, receive) = oneshot::channel();
        self.sender
            .send(OwnerMessage::CheckMonitorDeadlines { now, reply })
            .map_err(|_| "project owner unavailable".to_string())?;
        receive
            .await
            .map_err(|_| "owner stopped before Monitor deadline tick".to_string())
    }
    #[cfg(any(test, feature = "test-gh-guard"))]
    pub(crate) async fn test_check_readiness_deadline(
        &self,
        id: &str,
        incarnation: u64,
        watch: super::launch_readiness::ContinueWorkReadinessWatch,
    ) -> Result<(), String> {
        let (reply, receive) = oneshot::channel();
        self.sender
            .send(OwnerMessage::CheckReadinessDeadline {
                id: id.into(),
                incarnation,
                watch,
                reply,
            })
            .map_err(|_| "project owner unavailable".to_string())?;
        receive
            .await
            .map_err(|_| "owner stopped before readiness deadline check".to_string())?
    }
    #[cfg(any(test, feature = "test-gh-guard"))]
    pub async fn test_pause_capacity_retry(
        &self,
        id: String,
        incarnation: u64,
        checkpoint: Arc<super::test_support::OwnerPolicyRetryCheckpoint>,
    ) -> Result<(), String> {
        let (reply, receive) = oneshot::channel();
        self.sender
            .send(OwnerMessage::PauseCapacityRetry {
                id,
                incarnation,
                checkpoint,
                reply,
            })
            .map_err(|_| "project owner unavailable".to_string())?;
        receive
            .await
            .map_err(|_| "owner stopped before retry checkpoint setup".to_string())?
    }
    #[cfg(any(test, feature = "test-gh-guard"))]
    #[doc(hidden)]
    pub async fn test_pause_next_agent_launch(
        &self,
        checkpoint: Arc<super::test_support::OwnerLaunchCheckpoint>,
    ) -> Result<(), String> {
        let (reply, receive) = oneshot::channel();
        self.sender
            .send(OwnerMessage::PauseNextAgentLaunch { checkpoint, reply })
            .map_err(|_| "project owner unavailable".to_string())?;
        receive
            .await
            .map_err(|_| "project owner stopped before launch checkpoint setup".into())
    }
    #[cfg(any(test, feature = "test-gh-guard"))]
    pub(crate) fn test_agent_switch_source_exited(
        &self,
        proof: crate::scheduler::SchedulerRuntimeStopRequest,
        pty: Arc<PtyHandle>,
    ) -> Result<(), String> {
        self.sender
            .send(OwnerMessage::AgentSwitchSourceExited(Box::new(
                super::agent_switch::AgentSwitchSourceExited {
                    operation_id: "actual-owner-switch-fixture".into(),
                    proof,
                    pty,
                },
            )))
            .map_err(|_| "project owner unavailable".into())
    }
    #[cfg(any(test, feature = "test-gh-guard"))]
    pub(crate) async fn test_launch_prepared_continuation(
        &self,
        config: Box<gwt_agent::LaunchConfig>,
        pending: Box<super::launch_payload::PendingContinueWork>,
    ) -> OwnerReply {
        let (reply, receive) = oneshot::channel();
        self.sender
            .send(OwnerMessage::LaunchPreparedContinuation {
                config,
                pending,
                reply,
            })
            .map_err(|_| "project owner unavailable".to_string())?;
        receive
            .await
            .map_err(|_| "owner stopped before prepared launch".to_string())?
    }
    #[cfg(any(test, feature = "test-gh-guard"))]
    #[doc(hidden)]
    pub async fn test_set_pty_start_gate(
        &self,
        gate: super::test_support::OwnerTestGate,
    ) -> Result<(), String> {
        let (reply, receive) = oneshot::channel();
        self.sender
            .send(OwnerMessage::SetPtyStartGate { gate, reply })
            .map_err(|_| "project owner unavailable".to_string())?;
        receive
            .await
            .map_err(|_| "project owner stopped before PTY gate setup".into())
    }
    #[cfg(any(test, feature = "test-gh-guard"))]
    pub async fn test_disconnect_preparing_mailbox(&self) -> Result<(), String> {
        let (reply, receive) = oneshot::channel();
        self.sender
            .send(OwnerMessage::DisconnectPreparingMailbox { reply })
            .map_err(|_| "project owner unavailable".to_string())?;
        receive
            .await
            .map_err(|_| "project owner stopped before mailbox disconnect".to_string())?
    }
    pub(crate) fn stop(&self) {
        let (send, _) = oneshot::channel();
        let _ = self.sender.send(OwnerMessage::Shutdown(send));
    }
    pub async fn shutdown(&self) {
        let (send, receive) = oneshot::channel();
        if self.sender.send(OwnerMessage::Shutdown(send)).is_ok() {
            let _ = receive.await;
        }
    }
}

type DeferredAgentFrontend = (
    String,
    crate::agent_capability::AgentCapabilityGrant,
    crate::agent_capability::AgentFrontendRequest,
);

#[derive(Debug)]
enum ProjectChoiceError {
    BeforeSave(String),
    Unconfirmed(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum ReconciliationTarget {
    Registry,
    Retirement(String, u64),
}

#[derive(Debug, Clone, Copy)]
enum ReconciliationAttempt {
    Scheduled(std::time::Instant),
    Attempted,
    NeedsHuman,
}

struct ReconciliationRecovery {
    timeout: std::time::Duration,
    retry_at: Option<std::time::Instant>,
    attempts: HashMap<ReconciliationTarget, ReconciliationAttempt>,
    needs_human: bool,
}

impl Default for ReconciliationRecovery {
    fn default() -> Self {
        Self {
            timeout: std::time::Duration::from_secs(30),
            retry_at: None,
            attempts: HashMap::new(),
            needs_human: false,
        }
    }
}

impl ReconciliationRecovery {
    fn advance(
        &mut self,
        now: std::time::Instant,
        retained: &HashSet<ReconciliationTarget>,
        failed: &HashSet<ReconciliationTarget>,
    ) -> (Vec<ReconciliationTarget>, Vec<ReconciliationTarget>) {
        // In-flight cleanup keeps its attempt history, but needs no scheduled timer.
        self.attempts.retain(|target, attempt| {
            retained.contains(target)
                && (failed.contains(target)
                    || !matches!(attempt, ReconciliationAttempt::Scheduled(_)))
        });
        let deadline = now
            .checked_add(self.timeout)
            .unwrap_or(now + std::time::Duration::from_secs(30));
        let mut retry = Vec::new();
        let mut exhausted = Vec::new();
        for target in failed {
            let attempt = self
                .attempts
                .entry(target.clone())
                .or_insert(ReconciliationAttempt::Scheduled(deadline));
            match *attempt {
                ReconciliationAttempt::Scheduled(due) if now >= due => {
                    *attempt = ReconciliationAttempt::Attempted;
                    retry.push(target.clone());
                }
                ReconciliationAttempt::Attempted => {
                    *attempt = ReconciliationAttempt::NeedsHuman;
                    exhausted.push(target.clone());
                }
                _ => {}
            }
        }
        self.retry_at = self
            .attempts
            .values()
            .filter_map(|attempt| match attempt {
                ReconciliationAttempt::Scheduled(due) => Some(*due),
                _ => None,
            })
            .min();
        self.needs_human = self
            .attempts
            .values()
            .any(|attempt| matches!(attempt, ReconciliationAttempt::NeedsHuman));
        (retry, exhausted)
    }
}

impl From<String> for ProjectChoiceError {
    fn from(message: String) -> Self {
        Self::BeforeSave(message)
    }
}
impl From<&str> for ProjectChoiceError {
    fn from(message: &str) -> Self {
        Self::BeforeSave(message.into())
    }
}

/// More than one start or lost connection can miss.
const KEPT_ENDS: usize = 32;

pub(crate) struct OwnerState {
    #[cfg(test)]
    test_continue_before_receive: Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>,
    #[cfg(any(test, feature = "test-gh-guard"))]
    test_operation_clock: Option<std::time::Instant>,
    #[cfg(any(test, feature = "test-gh-guard"))]
    test_reconciler: Option<crate::monitor_duplicate_runtime::TestReconcilerControl>,
    issue_client_factory: super::launch::RuntimeIssueClientFactory,
    #[cfg(any(test, feature = "test-gh-guard"))]
    test_dispatch_barriers: Vec<(bool, oneshot::Sender<()>)>,
    policy_usage_accounts: Vec<gwt_core::usage::ProviderUsage>,
    policy_capacity_resumes: HashMap<String, super::runtime_events::ProviderCapacityResume>,
    account_switches: HashMap<String, accounts::AccountSwitchState>,
    words_at_a_menu: Vec<accounts::WordsAtAMenu>,
    #[cfg(any(test, feature = "test-gh-guard"))]
    next_capacity_checkpoint: Option<(
        String,
        u64,
        Arc<super::test_support::OwnerPolicyRetryCheckpoint>,
    )>,
    #[cfg(any(test, feature = "test-gh-guard"))]
    next_launch_checkpoint: Option<Arc<super::test_support::OwnerLaunchCheckpoint>>,
    #[cfg(any(test, feature = "test-gh-guard"))]
    test_pty_start_gate: Option<super::test_support::OwnerTestGate>,
    agent_registry: Result<super::agent_dispatch::OwnerWindowRegistry, String>,
    shared_registry_initialization: Option<Result<(), String>>,
    registry_projection: crate::persistence::PersistedWindowRegistry,
    /// A worker is waiting for the registry on behalf of `registry_projection`.
    registry_refresh_waiting: bool,
    pty_writers: super::agent_dispatch::PtyWriterRegistry,
    monitor_runtime_scan:
        Arc<std::sync::OnceLock<crate::monitor_duplicate_runtime::MonitorRuntimeScan>>,
    agent_dispatch_jobs: usize,
    deferred_agent_frontend: HashMap<(String, u64), Vec<DeferredAgentFrontend>>,
    pending_agent_self_closes: HashMap<String, super::agent_dispatch::PendingAgentSelfClose>,
    pub(crate) root: PathBuf,
    pub(crate) project_key: String,
    pub(crate) runtimes: HashMap<String, WindowRuntime>,
    project_stop_operation: Option<String>,
    policy_store: std::sync::OnceLock<gwt_core::project_execution_policy::PolicyStore>,
    pub(crate) clients: ClientHub,
    pub(crate) issuer: AgentCapabilityIssuer,
    pub(crate) host_instance_id: String,
    pub(crate) sender: mpsc::Sender<OwnerMessage>,
    pub(crate) pending_transport: VecDeque<TransportEvent>,
    pub(crate) pending: HashMap<String, u64>,
    pub(crate) closing: HashMap<String, ClosingRuntime>,
    pub(crate) next_incarnation: u64,
    pub(crate) events: broadcast::Sender<OwnerEvent>,
    stopping: bool,
    gui_presence: GuiPresence,
    quit_note: super::quit_note::QuitNote,
    next_gui_presence_id: u64,
    residency: tokio::sync::watch::Sender<ResidencySnapshot>,
    shutdown_replies: Vec<oneshot::Sender<()>>,
    retiring: usize,
    input_jobs: usize,
    switch_job_inflight: bool,
    next_switch_drive: Option<std::time::Instant>,
    pm_wake_permits: super::pm_delivery::PmWakePermits,
    agent_operations: HashMap<String, AgentOperation>,
    retirements: HashMap<(String, u64), Option<Retirement>>,
    /// The latest panes that ended, for a GUI that did not hear it.
    ended: VecDeque<super::events::OwnerEndedPane>,
    reconciliation: ReconciliationRecovery,
    previous_shutdown_retirements: Vec<OwnerShutdownRetirements>,
    readiness: HashMap<String, ReadinessJob>,
    close_replies: HashMap<(String, u64), Vec<oneshot::Sender<OwnerReply>>>,
    pub(crate) continue_work_outcomes:
        HashMap<String, super::continuation::CachedContinueWorkOutcome>,
    pub(crate) continue_work_waiters: HashMap<String, HashSet<String>>,
    /// Words for the launch this very command admits; empty between commands.
    first_message: Option<String>,
    deferred_readiness_closes: HashMap<String, DeferredReadinessClose>,
    /// When to publish the execution binding of a pane once more, by pane and
    /// incarnation: after a try that failed, and wherever the owner's Session
    /// may be ahead of the runtime's own record.
    binding_retries: HashMap<(String, u64), BindingRetry>,
}
impl OwnerState {
    pub(crate) fn start(
        root: PathBuf,
        project_key: String,
        clients: ClientHub,
        issuer: AgentCapabilityIssuer,
        host_instance_id: String,
        startup_intent: gwt_core::daemon::DaemonStartIntent,
    ) -> OwnerHandle {
        let (sender, receiver) = mpsc::channel();
        let (events, _) = broadcast::channel(1024);
        let (residency, residency_projection) = tokio::sync::watch::channel(ResidencySnapshot {
            startup_intent,
            exit_started: false,
        });
        let handle = OwnerHandle {
            sender: sender.clone(),
            events: events.clone(),
            residency: residency_projection,
            monitor_runtime_scan: Default::default(),
        };
        let monitor_runtime_scan = handle.monitor_runtime_scan.clone();
        let agent_registry = super::agent_dispatch::load_owner_registry(&root);
        if let Ok(registry) = &agent_registry {
            super::go_on::remember_who_worked(&root, registry);
        }
        let registry_projection = agent_registry
            .as_ref()
            .ok()
            .and_then(|registry| {
                registry
                    .lock()
                    .ok()
                    .map(|registry| registry.persisted().clone())
            })
            .unwrap_or_else(crate::persistence::empty_workspace_state);
        let quit_note = super::quit_note::QuitNote::of(&project_key);
        let state = Self {
            #[cfg(test)]
            test_continue_before_receive: None,
            issue_client_factory: super::launch::default_issue_client_factory(),
            #[cfg(any(test, feature = "test-gh-guard"))]
            test_dispatch_barriers: Vec::new(),
            #[cfg(any(test, feature = "test-gh-guard"))]
            test_operation_clock: None,
            #[cfg(any(test, feature = "test-gh-guard"))]
            test_reconciler: None,
            policy_usage_accounts: Vec::new(),
            policy_capacity_resumes: HashMap::new(),
            account_switches: HashMap::new(),
            words_at_a_menu: Vec::new(),
            agent_registry,
            shared_registry_initialization: None,
            registry_projection,
            registry_refresh_waiting: false,
            pty_writers: Arc::new(std::sync::RwLock::new(HashMap::new())),
            monitor_runtime_scan: Arc::clone(&monitor_runtime_scan),
            agent_dispatch_jobs: 0,
            deferred_agent_frontend: HashMap::new(),
            pending_agent_self_closes: HashMap::new(),
            #[cfg(any(test, feature = "test-gh-guard"))]
            next_capacity_checkpoint: None,
            #[cfg(any(test, feature = "test-gh-guard"))]
            next_launch_checkpoint: None,
            #[cfg(any(test, feature = "test-gh-guard"))]
            test_pty_start_gate: None,
            root,
            project_key,
            runtimes: HashMap::new(),
            project_stop_operation: None,
            policy_store: Default::default(),
            clients,
            issuer,
            host_instance_id,
            sender,
            events,
            pending: HashMap::new(),
            closing: HashMap::new(),
            next_incarnation: 0,
            pending_transport: VecDeque::new(),
            stopping: false,
            gui_presence: GuiPresence::new(startup_intent, std::time::Instant::now()),
            quit_note,
            next_gui_presence_id: 0,
            residency,
            shutdown_replies: Vec::new(),
            retiring: 0,
            input_jobs: 0,
            switch_job_inflight: false,
            // Recover persisted old-Host intents without requiring a GUI action.
            next_switch_drive: Some(std::time::Instant::now()),
            pm_wake_permits: Default::default(),
            agent_operations: HashMap::new(),
            retirements: HashMap::new(),
            ended: VecDeque::new(),
            reconciliation: ReconciliationRecovery {
                timeout: std::time::Duration::from_secs(
                    gwt_config::Settings::load()
                        .unwrap_or_default()
                        .project_owner
                        .reconciliation_timeout_secs
                        .map_or(30, |value| value.get()),
                ),
                ..Default::default()
            },
            previous_shutdown_retirements: Vec::new(),
            readiness: HashMap::new(),
            close_replies: HashMap::new(),
            continue_work_outcomes: HashMap::new(),
            continue_work_waiters: HashMap::new(),
            first_message: None,
            deferred_readiness_closes: HashMap::new(),
            binding_retries: HashMap::new(),
        };
        // Before any reader can take the previous owner's agents for ended.
        let taken_over = super::seat_takeover::take_over(
            &state.root,
            &state.project_key,
            &state.issuer,
            &state.host_instance_id,
            state
                .agent_registry
                .is_ok()
                .then_some(&state.registry_projection),
        );
        spawn_owner_worker(move || {
            #[cfg(windows)]
            let _verification_cap_relief =
                crate::verification_cap_relief::spawn(state.pty_writers.clone());
            let mut state = state;
            for seat in taken_over {
                state.install_taken_over_seat(seat);
            }
            state.hear_quit_note();
            // Whoever quit meanwhile needs nothing that is prepared here.
            if state.gui_presence.quit_requested() {
                tracing::info!(target: "gwt.owner.recovery", project_key = %state.project_key, "gwt quit during the start");
            } else if let Err(error) = state.initialize_shared_registry() {
                tracing::warn!(%error, "owner startup waits for shared Agent registry recovery");
            }
            let writers = state.pty_writers.clone();
            let _monitor_reconciler = crate::monitor_duplicate_runtime::spawn(
                state.root.clone(), gwt_core::paths::gwt_sessions_dir(), move || {
                    let writers = writers.read().ok()?;
                    Some(writers.values().filter_map(|entry| Some(crate::monitor_duplicate_runtime::RegisteredMonitorRuntime {
                        registration: entry.monitor_runtime.clone()?, handle: entry.handle.clone(),
                    })).collect())
                },
            ).map_err(|error| tracing::error!(target: "gwt.monitor.runtime", %error, "failed to start owner Monitor runtime reconciliation")).ok();
            if let Some(reconciler) = &_monitor_reconciler {
                let _ = monitor_runtime_scan.set(reconciler.scan_trigger());
            }
            #[cfg(any(test, feature = "test-gh-guard"))]
            {
                state.test_reconciler = _monitor_reconciler
                    .as_ref()
                    .map(crate::monitor_duplicate_runtime::MonitorRuntimeReconciler::test_control);
            }
            state.start_initial_gui_attach_grace();
            let shutdown_replies = state.run(receiver);
            drop(_monitor_reconciler);
            #[cfg(windows)]
            drop(_verification_cap_relief);
            // Completion includes all producers captured by this owner lifetime.
            for reply in shutdown_replies {
                let _ = reply.send(());
            }
        });
        handle
    }

    /// Initial activation takes Session leases before prefs/registry locks.
    /// Run before any startup or request-specific Session lease, and retain a
    /// failed attempt so Health can diagnose and retry after explicit recovery.
    fn initialize_shared_registry(&mut self) -> Result<(), String> {
        if matches!(self.shared_registry_initialization, Some(Ok(()))) {
            return Ok(());
        }
        let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
            gwt_core::operation_deadline::now() + std::time::Duration::from_secs(5),
        );
        if let Err(error) = crate::agent_registry::ensure_active_for_owner(&self.root) {
            let error = format!("Shared Agent registry initialization failed: {error}");
            self.shared_registry_initialization = Some(Err(error.clone()));
            return Err(error);
        }
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let running = self
            .runtimes
            .values()
            .filter_map(|runtime| Some(runtime.agent.as_ref()?.active.session_id.clone()))
            .collect();
        super::startup::reconcile_durable_launches_except(&self.root, &sessions, &running);
        if let Ok(registry) = &self.agent_registry {
            match super::agent_dispatch::backfill_owner_pane_names(&self.root, &sessions, registry)
            {
                Ok(snapshot) => {
                    if self.registry_projection != snapshot {
                        self.registry_projection = snapshot;
                        let _ = self.events.send(OwnerEvent::Invalidated);
                    }
                }
                Err(error) => tracing::warn!(%error, "owner Agent name backfill failed"),
            }
        }
        self.shared_registry_initialization = Some(Ok(()));
        Ok(())
    }

    /// A GUI that quit before this owner could hear it left a note.
    fn hear_quit_note(&mut self) {
        if !self.runtimes.is_empty() {
            super::quit_note::has_agents();
        }
        if self.gui_presence.waits_for_gui() && self.quit_note.is_for_this_process() {
            self.gui_presence.quit_while_away();
        }
    }
    fn start_initial_gui_attach_grace(&mut self) {
        // Startup recovery and name migration may outlast the attach budget.
        // Begin the unchanged GUI grace only when attachment can be served.
        self.gui_presence = GuiPresence::new(self.gui_presence.intent(), std::time::Instant::now());
    }
    fn run(mut self, receiver: mpsc::Receiver<OwnerMessage>) -> Vec<oneshot::Sender<()>> {
        self.resume_shutdown_reconciliation();
        let mut continue_active = None;
        let mut next_project_policy_check = std::time::Instant::now();
        loop {
            let now = std::time::Instant::now();
            if now >= next_project_policy_check {
                self.hear_quit_note();
                self.reconcile_project_execution_stop();
                self.follow_moved_executions();
                self.leave_notes_with_seat_hosts();
                continue_active = None;
                next_project_policy_check = now + std::time::Duration::from_secs(1);
            }
            if !self.stopping
                && (self.gui_presence.quit_requested()
                    || (self.gui_presence.expired(now)
                        && !*continue_active.get_or_insert_with(|| {
                            self.has_unfinished_project_continue() || self.has_lasting_seat()
                        })))
            {
                self.begin_shutdown(None);
            }
            self.reconcile_failed_retirements(now);
            if self.finish_shutdown_if_drained() {
                break;
            }
            self.check_readiness_deadlines(std::time::Instant::now());
            self.tick_runtime_policies(std::time::Instant::now());
            self.check_monitor_deadlines(std::time::Instant::now());
            self.tick_agent_switch(std::time::Instant::now());
            let deadline = self
                .next_readiness_deadline()
                .into_iter()
                .chain(self.next_policy_deadline())
                .chain(self.next_monitor_deadline())
                .chain(self.next_switch_drive)
                // A Quit note does not wake this owner by itself.
                .chain(
                    self.gui_presence
                        .waits_for_gui()
                        .then_some(next_project_policy_check),
                )
                .chain(self.reconciliation.retry_at)
                .chain(
                    (!self.stopping)
                        .then(|| self.gui_presence.deadline())
                        .flatten()
                        .map(|deadline| {
                            if continue_active == Some(true) {
                                // Queue and execution receipts can finish without a mailbox event.
                                next_project_policy_check
                            } else {
                                deadline
                            }
                        }),
                )
                .min();
            #[cfg(test)]
            if let Some((ready, resume)) = self.test_continue_before_receive.take() {
                let _ = ready.send(());
                let _ = resume.recv();
            }
            let message = if let Some(deadline) = deadline {
                match receiver
                    .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
                {
                    Ok(message) => message,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        next_project_policy_check = std::time::Instant::now();
                        continue;
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            } else {
                match receiver.recv() {
                    Ok(message) => message,
                    Err(_) => break,
                }
            };
            // Output does not change the lifetime authorization frontier. Keep
            // its policy I/O on the existing one-second tick; control and
            // runtime transitions still reconcile on the very next turn.
            if !matches!(
                &message,
                OwnerMessage::Pane(PaneRuntimeEvent::Output { .. })
                    | OwnerMessage::PaneOutput(PaneRuntimeEvent::Output { .. }, _)
            ) {
                next_project_policy_check = std::time::Instant::now();
            }
            #[cfg(any(test, feature = "test-gh-guard"))]
            let _clock = self
                .test_operation_clock
                .map(gwt_core::operation_deadline::ScopedOperationClock::set);
            let Some(message) = self.hold_result_for_close(message) else {
                continue;
            };
            match message {
                #[cfg(any(test, feature = "test-gh-guard"))]
                OwnerMessage::SetOperationClock(clock, reply) => {
                    self.test_operation_clock = clock;
                    let _ = reply.send(());
                }
                #[cfg(any(test, feature = "test-gh-guard"))]
                OwnerMessage::SuppressMobileCommitReply { ready, reply } => {
                    let result = self
                        .pm_wake_permits
                        .mobile(&ready.identity)
                        .and_then(|transaction| transaction.suppress_commit_reply(&ready));
                    let _ = reply.send(result);
                }
                OwnerMessage::AgentSwitchFinished {
                    drove,
                    recheck_after,
                    result,
                    reply,
                } => {
                    self.input_jobs -= 1;
                    if drove {
                        self.switch_job_inflight = false;
                    }
                    self.rearm_agent_switch(recheck_after, std::time::Instant::now());
                    if drove && reply.is_closed() {
                        if let Some(snapshot) = result
                            .as_ref()
                            .ok()
                            .and_then(|value| value.get("snapshot"))
                            .and_then(|value| serde_json::from_value(value.clone()).ok())
                        {
                            let _ = self.events.send(OwnerEvent::AgentSwitch { snapshot });
                        }
                    }
                    let _ = reply.send(result);
                }
                OwnerMessage::AgentSwitchSourceExited(exited) => self.retire_switch_source(exited),
                OwnerMessage::BoardNotificationFinished { result, reply } => {
                    self.input_jobs -= 1;
                    let _ = reply.send(result.map(|undelivered| match undelivered {
                        None => json!({"ok":true}),
                        Some(reason) => json!({"ok":false,"reason":reason}),
                    }));
                }
                OwnerMessage::NamedAssignmentFinished(result) => {
                    self.input_jobs -= 1;
                    if let Err(error) = result {
                        tracing::warn!(%error, "named Issue assignment could not be recorded");
                    }
                }
                OwnerMessage::MonitorRejectionFinished {
                    operation_id,
                    result,
                }
                | OwnerMessage::PermissionCheckFinished {
                    operation_id,
                    result,
                } => {
                    self.input_jobs -= 1;
                    self.finish_agent_operation(&operation_id, result);
                }
                #[cfg(any(test, feature = "test-gh-guard"))]
                OwnerMessage::SetIssueClientFactory { factory, reply } => {
                    self.issue_client_factory = factory;
                    let _ = reply.send(());
                }
                #[cfg(any(test, feature = "test-gh-guard"))]
                OwnerMessage::RegisterTestAgentClient { id, reply } => {
                    let _ = reply.send(self.clients.register_pane_for_test(id));
                }
                #[cfg(any(test, feature = "test-gh-guard"))]
                OwnerMessage::AgentDispatchTestBarrier {
                    wait_for_self_closes,
                    reply,
                } => {
                    self.test_dispatch_barriers
                        .push((wait_for_self_closes, reply));
                }
                OwnerMessage::AutonomousAnswerFinished {
                    id,
                    incarnation,
                    outcome,
                    reply,
                } => {
                    self.input_jobs -= 1;
                    let result = match outcome {
                        Ok(outcome) => {
                            if let Some(agent) = self
                                .runtimes
                                .get_mut(&id)
                                .filter(|runtime| runtime.incarnation == incarnation)
                                .and_then(|runtime| runtime.agent.as_mut())
                            {
                                agent.feedback = Some(outcome.feedback);
                                agent.monitor_owner =
                                    Some((self.root.clone(), self.host_instance_id.clone()));
                                agent.monitor_source = outcome.source;
                                if outcome.submitted && outcome.result.is_err() {
                                    agent.monitor_retry_at = Some(
                                        std::time::Instant::now()
                                            + std::time::Duration::from_secs(1),
                                    );
                                }
                            }
                            outcome.result
                        }
                        Err(error) => Err(error),
                    };
                    if let Some(agent) = self
                        .runtimes
                        .get_mut(&id)
                        .filter(|runtime| runtime.incarnation == incarnation)
                        .and_then(|runtime| runtime.agent.as_mut())
                    {
                        agent.monitor_answer_inflight = false;
                    }
                    let _ = reply.send(result);
                    self.resume_deferred_close(&id, incarnation);
                }

                #[cfg(any(test, feature = "test-gh-guard"))]
                OwnerMessage::PauseRuntimeReconciliation { reply } => {
                    let result = self
                        .test_reconciler
                        .as_ref()
                        .ok_or_else(|| "Monitor runtime reconciler unavailable".to_string())
                        .and_then(|control| control.pause().map_err(|error| error.to_string()));
                    let _ = reply.send(result);
                }
                #[cfg(any(test, feature = "test-gh-guard"))]
                OwnerMessage::DisconnectPreparingMailbox { reply } => {
                    if self.pending.len() != 1
                        || !self.runtimes.is_empty()
                        || !self.closing.is_empty()
                        || !self.readiness.is_empty()
                        || !self.retirements.is_empty()
                        || self.retiring != 0
                    {
                        let _ = reply.send(Err("mailbox disconnect requires one preparing launch and no installed resources".into()));
                        continue;
                    }
                    // Close the actual receiver before acknowledging so the
                    // paused worker must exercise its production SendError path.
                    drop(receiver);
                    let _ = reply.send(Ok(()));
                    return std::mem::take(&mut self.shutdown_replies);
                }
                #[cfg(any(test, feature = "test-gh-guard"))]
                OwnerMessage::PauseCapacityRetry {
                    id,
                    incarnation,
                    checkpoint,
                    reply,
                } => {
                    let result = self.exact(&id, incarnation).map(|_| ());
                    if result.is_ok() {
                        self.next_capacity_checkpoint = Some((id, incarnation, checkpoint));
                    }
                    let _ = reply.send(result);
                }
                #[cfg(any(test, feature = "test-gh-guard"))]
                OwnerMessage::PauseNextAgentLaunch { checkpoint, reply } => {
                    self.next_launch_checkpoint = Some(checkpoint);
                    let _ = reply.send(());
                }
                #[cfg(any(test, feature = "test-gh-guard"))]
                OwnerMessage::LaunchPreparedContinuation {
                    config,
                    pending,
                    reply,
                } => {
                    self.apply_continue_action(
                        pending.client_id.clone(),
                        pending.operation_id.clone(),
                        pending.work_id.clone(),
                        super::continuation::ContinueWorkAction::PreparedLaunch { config, pending },
                        reply,
                    );
                }
                #[cfg(any(test, feature = "test-gh-guard"))]
                OwnerMessage::SetPtyStartGate { gate, reply } => {
                    self.test_pty_start_gate = Some(gate);
                    let _ = reply.send(());
                }
                #[cfg(any(test, feature = "test-gh-guard"))]
                OwnerMessage::ProbeRuntime {
                    id,
                    incarnation,
                    reply,
                } => {
                    let result = self.exact(&id, incarnation).and_then(|runtime| {
                        let writer = self
                            .pty_writers
                            .read()
                            .map_err(|error| error.to_string())?
                            .get(&id)
                            .filter(|entry| {
                                Arc::ptr_eq(&entry.current, &runtime.current)
                                    && Arc::ptr_eq(&entry.handle, &runtime.pty)
                            })
                            .cloned();
                        Ok(super::test_support::OwnerRuntimeProbe {
                            id: id.clone(),
                            incarnation,
                            output_bytes: runtime.output_bytes,
                            pane: runtime.pane.clone(),
                            pty: runtime.pty.clone(),
                            current: runtime.current.clone(),
                            policy: runtime.policy.clone(),
                            status: Self::runtime_status(runtime),
                            detail: runtime.detail.clone(),
                            capacity_resume: runtime
                                .agent
                                .as_ref()
                                .and_then(|agent| {
                                    self.policy_capacity_resumes.get(&agent.active.session_id)
                                })
                                .map(|resume| super::test_support::OwnerCapacityResumeProbe {
                                    due: resume.due,
                                    attempted: resume.attempted,
                                }),
                            monitor_startup_at: runtime
                                .agent
                                .as_ref()
                                .and_then(|agent| agent.monitor_startup_at),
                            readiness_watch: runtime.agent.as_ref().and_then(|agent| {
                                agent
                                    .readiness_deadline
                                    .as_ref()
                                    .map(|deadline| deadline.watch.clone())
                            }),
                            pending_fresh_execution: runtime
                                .agent
                                .as_ref()
                                .and_then(|agent| agent.pending_fresh.clone()),
                            readiness_inflight: self.readiness_inflight(&id, incarnation),
                            readiness_waiters: self
                                .readiness
                                .get(&id)
                                .filter(|job| job.fence.incarnation == incarnation)
                                .map_or(0, |job| job.replies.len()),
                            writer,
                            issuer: self.issuer.clone(),
                            session: runtime.agent.as_ref().map(|agent| agent.snapshot.clone()),
                            active_session: runtime
                                .agent
                                .as_ref()
                                .map(|agent| agent.active.clone()),
                            capability_token: runtime
                                .agent
                                .as_ref()
                                .and_then(|agent| agent.capability_token.clone()),
                            grant: runtime.agent.as_ref().and_then(|agent| {
                                agent
                                    .capability_token
                                    .as_deref()
                                    .and_then(|token| agent.issuer.grant_for_test(token))
                            }),
                        })
                    });
                    let _ = reply.send(result);
                }
                #[cfg(any(test, feature = "test-gh-guard"))]
                OwnerMessage::ObserveRuntimePolicy {
                    id,
                    incarnation,
                    wall,
                    now,
                    reply,
                } => {
                    let result = self.exact(&id, incarnation).map(|_| ());
                    if result.is_ok() {
                        self.observe_owner_screen_policy(&id, wall, now, None);
                    }
                    let _ = reply.send(result);
                }
                #[cfg(any(test, feature = "test-gh-guard"))]
                OwnerMessage::TickRuntimePolicy { now, reply } => {
                    self.tick_runtime_policies(now);
                    let _ = reply.send(());
                }
                #[cfg(test)]
                OwnerMessage::RetainFailedRetirement {
                    id,
                    incarnation,
                    captured,
                    reply,
                } => {
                    self.retirements.insert((id, incarnation), Some(captured));
                    let _ = reply.send(());
                }
                #[cfg(all(test, unix))]
                OwnerMessage::RetainExhaustedRetirement(reply) => {
                    let id = "retired-window".to_string();
                    let cleanup = super::agent_dispatch::OwnedWindowRecordCleanup {
                        registry: self.agent_registry.as_ref().unwrap().clone(),
                        registry_path: crate::persistence::workspace_state_path(&self.root),
                        root: self.root.clone(),
                        project_key: self.project_key.clone(),
                        canonical_id: id.clone(),
                        expected_session_id: None,
                    };
                    self.retirements.insert(
                        (id.clone(), 1),
                        Some(Retirement::StoppedWindow(Box::new(
                            super::agent_dispatch::StoppedWindowRetirement {
                                sessions_dir: gwt_core::paths::gwt_sessions_dir(),
                                expected: None,
                                cleanup,
                            },
                        ))),
                    );
                    self.reconciliation.attempts.insert(
                        ReconciliationTarget::Retirement(id, 1),
                        ReconciliationAttempt::Attempted,
                    );
                    self.reconcile_failed_retirements(std::time::Instant::now());
                    let _ = reply.send(());
                }
                #[cfg(test)]
                OwnerMessage::TickReconciliation { now, reply } => {
                    self.reconcile_failed_retirements(now);
                    let _ = reply.send(());
                }
                #[cfg(any(test, feature = "test-gh-guard"))]
                OwnerMessage::CheckReadinessDeadline {
                    id,
                    incarnation,
                    watch,
                    reply,
                } => {
                    let now = std::time::Instant::now();
                    let result = self
                        .runtimes
                        .get_mut(&id)
                        .filter(|runtime| runtime.incarnation == incarnation)
                        .and_then(|runtime| runtime.agent.as_mut())
                        .and_then(|agent| agent.readiness_deadline.as_mut())
                        .filter(|deadline| deadline.watch.operation_id == watch.operation_id)
                        .ok_or_else(|| "exact readiness deadline is no longer current".to_string())
                        .map(|deadline| {
                            deadline.watch = watch;
                            deadline.at = now;
                        });
                    if result.is_ok() {
                        self.check_readiness_deadlines(now);
                    }
                    let _ = reply.send(result);
                }
                #[cfg(any(test, feature = "test-gh-guard"))]
                OwnerMessage::CheckMonitorDeadlines { now, reply } => {
                    self.check_monitor_deadlines(now);
                    let _ = reply.send(());
                }
                OwnerMessage::AgentDispatchFinished(completion) => {
                    self.agent_dispatch_finished(*completion)
                }
                OwnerMessage::ShellWorkRegistered {
                    id,
                    operation_id,
                    receipt,
                    reply,
                } => {
                    self.agent_dispatch_jobs -= 1;
                    // The owner accepted the installed PTY before queuing this write.
                    // A cancellation arriving during the write closes that accepted pane
                    // after publication, using the same proof as a post-receipt cancel.
                    let waiting_cancels = self
                        .agent_operations
                        .get_mut(&operation_id)
                        .map(|operation| std::mem::take(&mut operation.cancel_replies))
                        .unwrap_or_default();
                    self.finish_process_launch(Some(&operation_id), reply, Ok(receipt), false);
                    for cancel in waiting_cancels {
                        self.cancel_pending(id.clone(), operation_id.clone(), None, cancel);
                    }
                    let _ = self.events.send(OwnerEvent::Invalidated);
                }
                OwnerMessage::ShellRegistryPublished(publication) => {
                    self.shell_registry_published(*publication)
                }
                OwnerMessage::ProcessLaunchFailed {
                    operation_id,
                    detail,
                    cleanup,
                } => {
                    self.agent_dispatch_jobs -= 1;
                    if let Some(operation) = self.agent_operations.get_mut(&operation_id) {
                        operation.cancellation_cleaned = cleanup.is_ok();
                        if cleanup.is_ok() {
                            operation.failed_session = None;
                            operation.stale_monitor_cleanup = None;
                        }
                    }
                    let error = match cleanup {
                        Ok(_) => detail,
                        Err(error) => format!("{detail}; cleanup requires reconciliation: {error}"),
                    };
                    self.finish_agent_operation(&operation_id, Err(error));
                }
                OwnerMessage::CommitAgentSelfClose(ticket) => {
                    self.commit_owner_agent_self_close(ticket)
                }
                OwnerMessage::AgentSelfCloseFinished(ticket) => {
                    self.pending_agent_self_closes.remove(ticket.id());
                    self.issuer.finish_self_close(&ticket);
                }
                OwnerMessage::RegistryReleased => {
                    self.registry_refresh_waiting = false;
                    self.refresh_registry_projection();
                    self.resume_agent_transport();
                }
                OwnerMessage::NativeWorkClosed { result, reply } => {
                    self.agent_dispatch_jobs -= 1;
                    if result.as_ref().is_ok_and(|changed| *changed) {
                        let _ = self.events.send(OwnerEvent::Invalidated);
                    }
                    let _ = reply.send(result.map(|changed| json!({"changed":changed})));
                    self.resume_agent_transport();
                }
                OwnerMessage::OwnerLayoutCommitted { result, reply } => {
                    self.agent_dispatch_jobs -= 1;
                    if let Ok(snapshot) = &result {
                        let names_changed = snapshot.windows.iter().any(|row| {
                            self.registry_projection
                                .windows
                                .iter()
                                .find(|previous| previous.id == row.id)
                                .and_then(|previous| previous.agent_name.as_ref())
                                != row.agent_name.as_ref()
                        });
                        self.registry_projection = snapshot.clone();
                        if names_changed {
                            let _ = self.events.send(OwnerEvent::Invalidated);
                        }
                    }
                    let _ = reply.send(result.map(|_| json!({"updated":true})));
                    self.resume_agent_transport();
                }
                OwnerMessage::GuiAttached { instance, reply } => {
                    if self.stopping {
                        let _ = reply.send(Err("project owner is shutting down".into()));
                    } else {
                        self.next_gui_presence_id += 1;
                        let id = self.next_gui_presence_id;
                        self.gui_presence.attach(id, instance);
                        super::quit_note::served();
                        if reply.send(Ok(id)).is_err() {
                            self.gui_presence.detach(id, std::time::Instant::now());
                        }
                    }
                }
                OwnerMessage::GuiDetached { id, reason } => {
                    use super::presence::GuiDetach;
                    let now = std::time::Instant::now();
                    match reason {
                        GuiDetach::Quit => self.gui_presence.detach_for_quit(id, now),
                        GuiDetach::Update => self.gui_presence.detach_for_update(id, now),
                        GuiDetach::Lost => self.gui_presence.detach(id, now),
                    }
                }
                OwnerMessage::Request(ref request, _)
                    if self.stopping
                        && matches!(
                            request.command,
                            OwnerCommand::Health
                                | OwnerCommand::Close { .. }
                                | OwnerCommand::Stop { .. }
                                | OwnerCommand::PendingCancelExact { .. }
                        ) =>
                {
                    if let OwnerMessage::Request(request, reply) = message {
                        self.request(request, reply);
                    }
                }
                OwnerMessage::Request(_, reply) if self.stopping => {
                    let _ = reply.send(Err("project owner is shutting down".into()));
                }
                OwnerMessage::Request(request, reply) => self.request(request, reply),
                OwnerMessage::BindingPublished(publication) => self.binding_published(*publication),
                OwnerMessage::Prepared {
                    id,
                    incarnation,
                    pane,
                    reply,
                    operation_id,
                    shell,
                } => {
                    self.process_prepared(
                        id,
                        incarnation,
                        pane.map(|pane| *pane),
                        shell,
                        operation_id,
                        reply,
                    );
                }
                OwnerMessage::Retired {
                    id,
                    incarnation,
                    captured,
                    result,
                    reply,
                    cancellation,
                } => {
                    self.retiring -= 1;
                    if self.pending.get(&id) == Some(&incarnation) {
                        self.pending.remove(&id);
                    }
                    let operation_id = match &captured {
                        Retirement::Agent { operation_id, .. } => Some(operation_id.clone()),
                        Retirement::Pane { operation_id, .. } => operation_id.clone(),
                        _ => None,
                    };
                    let detail = cancellation.as_deref().unwrap_or("exact cleanup retry");
                    let restore_outcome = match &captured {
                        Retirement::Agent {
                            restore: Some(restore),
                            ..
                        } => Some(restore.outcome(detail)),
                        _ => None,
                    };
                    let failure = result
                        .as_ref()
                        .err()
                        .map(|error| format!("{detail}; cleanup requires reconciliation: {error}"));
                    if let Retirement::Agent { success, .. } = &captured {
                        if let Some(pending) = success.pending_continue_work.as_ref() {
                            if result.is_ok()
                                && super::launch_finalization::pending_execution_activation_status(
                                    pending,
                                ) == Some(false)
                            {
                                self.continue_work_outcome(pending, super::continuation::CachedContinueWorkOutcome {
                                    work_id: pending.work_id.clone(), outcome: crate::ContinueWorkOutcomeKind::Failed,
                                    message: Some(format!("Continue work launch failed before activation: {detail}")), error_code: Some("launch_failed".into()), retryable: true,
                                }, true);
                            } else if result.is_err() {
                                self.continue_work_outcome(pending, super::continuation::CachedContinueWorkOutcome {
                                    work_id: pending.work_id.clone(), outcome: crate::ContinueWorkOutcomeKind::Failed,
                                    message: Some("The failed continuation could not commit its exact cleanup; retry reconciliation.".into()),
                                    error_code: Some("continuation_reconciliation_required".into()), retryable: true,
                                }, false);
                            }
                        }
                    }
                    if result.is_ok() {
                        let removed_session = match &captured {
                            Retirement::SwitchStoppedWindow { proof, .. } => {
                                Some(proof.session_id.clone())
                            }
                            Retirement::StoppedWindow(capture) if capture.expected.is_none() => {
                                capture.cleanup.expected_session_id.clone()
                            }
                            _ => None,
                        };
                        if let Some(session_id) = removed_session {
                            let _ = self.events.send(OwnerEvent::WindowRemoved {
                                id: id.clone(),
                                incarnation,
                                session_id: Some(session_id),
                            });
                        }
                    }
                    if result.is_err() {
                        tracing::warn!(target: "gwt.owner.recovery", project_key = %self.project_key,
                            window_id = %id, incarnation, error = ?result.as_ref().err(), "exact owner retirement failed");
                        // A failed retirement is kept for reconcile retries,
                        // but an unreaped pane would otherwise hold its master
                        // and writer /dev/ptmx descriptors forever, and the
                        // retry can never succeed while nobody drains its
                        // output (Issue #8121). Release the descriptors now;
                        // the child handle and exit status stay available
                        // for the retry. Agent captures hold their prepared
                        // pane the same way, so they release it too
                        // (Issue #8128).
                        match &captured {
                            Retirement::Pane { pane, .. } => {
                                pane.pty().release_descriptors();
                            }
                            Retirement::Agent { success, .. } => {
                                success.pane.pty().release_descriptors();
                            }
                            _ => {}
                        }
                        self.retirements
                            .insert((id.clone(), incarnation), Some(captured));
                    } else {
                        self.retirements.remove(&(id.clone(), incarnation));
                    }
                    if let Some(operation_id) = operation_id {
                        if let Some(operation) = self.agent_operations.get_mut(&operation_id) {
                            operation.cancellation_cleaned = result.is_ok();
                        }
                        self.finish_agent_operation(
                            &operation_id,
                            restore_outcome.map(Ok).unwrap_or_else(|| {
                                Err(failure.clone().unwrap_or_else(|| {
                                    cancellation.clone().unwrap_or_else(|| {
                                        "agent launch cancelled before installation".into()
                                    })
                                }))
                            }),
                        );
                    }
                    if let Some(reply) = reply {
                        let result = match (result, cancellation) {
                            (Err(_), _) => Err(failure.expect("failed cleanup detail")),
                            (Ok(()), Some(reason)) => Err(reason),
                            (Ok(()), None) => {
                                Ok(json!({"closed":true,"id":id,"incarnation":incarnation}))
                            }
                        };
                        let _ = reply.send(result);
                    }
                    self.refresh_registry_projection();
                    self.resume_agent_transport();
                }
                OwnerMessage::Closed {
                    id,
                    incarnation,
                    runtime,
                    cause,
                    result,
                } => self.closed(id, incarnation, runtime, cause, result),
                OwnerMessage::CloseAfterRuntimeExit {
                    id,
                    incarnation,
                    result,
                    reply,
                } => {
                    self.input_jobs = self.input_jobs.saturating_sub(1);
                    if result
                        .as_ref()
                        .is_ok_and(|receipt| receipt["retained_window"] == true)
                    {
                        self.request(
                            OwnerRequest {
                                project_key: self.project_key.clone(),
                                command: OwnerCommand::Close { id, incarnation },
                            },
                            reply,
                        );
                    } else {
                        let _ = reply.send(result);
                    }
                }
                OwnerMessage::ExitDrained {
                    id,
                    incarnation,
                    result,
                } => {
                    self.exit_drained(id, incarnation, result);
                }
                OwnerMessage::ExitReaped {
                    id,
                    incarnation,
                    result,
                } => {
                    self.exit_reaped(id, incarnation, result);
                }
                OwnerMessage::AgentMaterialized {
                    operation_id,
                    id,
                    incarnation,
                    session_id,
                    ack,
                } => {
                    if let Some(operation) =
                        self.agent_operations
                            .get_mut(&operation_id)
                            .filter(|operation| {
                                operation.id == id && operation.incarnation == incarnation
                            })
                    {
                        operation.session_id = Some(session_id);
                    }
                    let _ = ack.send(());
                }
                OwnerMessage::ReadinessFinalized {
                    fence,
                    outcome,
                    snapshot,
                } => self.readiness_finalized(fence, outcome, snapshot.map(|snapshot| *snapshot)),
                OwnerMessage::ManualPredecessorStopped {
                    operation_id,
                    launch_incarnation,
                    predecessor,
                    id,
                    incarnation,
                    runtime,
                    result,
                    ack,
                } => {
                    self.retiring -= 1;
                    if result.is_ok() {
                        if let Some(operation) = self
                            .agent_operations
                            .get_mut(&operation_id)
                            .filter(|operation| {
                                operation.incarnation == launch_incarnation
                                    && operation.result.is_none()
                                    && operation.current.load(Ordering::Acquire)
                                    && operation
                                        .request
                                        .get("metadata")
                                        .and_then(|metadata| metadata.get("manual_successor"))
                                        .and_then(|choice| choice.get("expected_predecessor"))
                                        == serde_json::to_value(&predecessor).ok().as_ref()
                            })
                        {
                            operation.manual_predecessor_stopped = Some(predecessor);
                        }
                        self.retirements.remove(&(id.clone(), incarnation));
                        self.publish_status(
                            id,
                            incarnation,
                            crate::WindowProcessStatus::Stopped,
                            None,
                            true,
                        );
                        let _ = self.events.send(OwnerEvent::Invalidated);
                    } else {
                        self.retirements.insert(
                            (id, incarnation),
                            Some(Retirement::Runtime {
                                runtime,
                                cause: CloseCause::ExplicitClose,
                            }),
                        );
                    }
                    let _ = ack.send(());
                }
                OwnerMessage::AgentPrepared(prepared) => self.agent_prepared(*prepared),
                OwnerMessage::MonitorStartupFailed {
                    id,
                    incarnation,
                    watch_at,
                    result,
                } => {
                    self.input_jobs -= 1;
                    let current = self.runtimes.get(&id).is_some_and(|runtime| {
                        runtime.incarnation == incarnation
                            && runtime
                                .agent
                                .as_ref()
                                .is_some_and(|agent| agent.monitor_startup_at == Some(watch_at))
                    });
                    if current {
                        match result {
                            Ok(true) => {
                                let runtime = self.runtimes.remove(&id).unwrap();
                                let (reply, _) = oneshot::channel();
                                self.start_close(id, runtime, CloseCause::ExplicitClose, reply);
                            }
                            Ok(false) => {
                                self.runtimes
                                    .get_mut(&id)
                                    .unwrap()
                                    .agent
                                    .as_mut()
                                    .unwrap()
                                    .monitor_startup_at = None
                            }
                            Err(error) => {
                                tracing::warn!(%error, window_id = %id, "Monitor startup failure awaits exact durable confirmation")
                            }
                        }
                    }
                }
                OwnerMessage::AccountEscalationFinished {
                    id,
                    incarnation,
                    episode,
                    result,
                } => {
                    self.input_jobs -= 1;
                    if let Err(error) = result {
                        tracing::warn!(%error, "PM account escalation worker failed");
                        if let Some(runtime) = self
                            .runtimes
                            .get_mut(&id)
                            .filter(|r| r.incarnation == incarnation)
                        {
                            runtime
                                .policy
                                .retry_account_escalation(episode, std::time::Instant::now());
                        }
                    }
                }
                OwnerMessage::MonitorNotificationFinished { result } => {
                    self.input_jobs -= 1;
                    if let Err(error) = result {
                        tracing::warn!(%error, "owner Monitor notification is unconfirmed");
                    }
                }
                OwnerMessage::MonitorFailureFinished {
                    id,
                    incarnation,
                    result,
                } => {
                    self.input_jobs -= 1;
                    match result {
                        Ok(Some(issue)) => {
                            self.retire_retried_monitor_runtime(&id, incarnation, issue);
                        }
                        Ok(None) => {}
                        Err(error) => {
                            tracing::warn!(%error, window_id = %id, "owner Monitor notification is unconfirmed");
                        }
                    }
                }
                OwnerMessage::MonitorCommitted {
                    id,
                    incarnation,
                    ready,
                    stale_runtime,
                    expired,
                    result,
                } => {
                    self.input_jobs -= 1;
                    let mut commit_again = false;
                    let mut cleanup_stale = None;
                    let mut cleanup_expired = false;
                    if let Some(agent) = self
                        .runtimes
                        .get_mut(&id)
                        .filter(|runtime| runtime.incarnation == incarnation)
                        .and_then(|runtime| runtime.agent.as_mut())
                    {
                        agent.monitor_commit_inflight = false;
                        let receipt = match result {
                            Ok(source) => {
                                let acknowledged = source.is_some();
                                agent.monitor_source = source;
                                agent.monitor_adopt_claim = false;
                                agent.monitor_retry_at = None;
                                commit_again = agent.monitor_ready
                                    && !ready
                                    && agent.current.load(Ordering::Acquire);
                                if acknowledged {
                                    cleanup_stale = stale_runtime;
                                }
                                Ok(
                                    json!({"acknowledged":acknowledged,"id":id,"incarnation":incarnation}),
                                )
                            }
                            Err(error) => {
                                tracing::warn!(%error, window_id = %id, "owner Monitor commit awaits reconciliation");
                                agent.monitor_retry_at = (!expired).then(|| {
                                    std::time::Instant::now() + std::time::Duration::from_secs(1)
                                });
                                cleanup_expired = expired;
                                Err(error)
                            }
                        };
                        for reply in agent.monitor_ack_replies.drain(..) {
                            let _ = reply.send(receipt.clone());
                        }
                    }
                    if cleanup_expired
                        && self
                            .runtimes
                            .get(&id)
                            .is_some_and(|runtime| runtime.incarnation == incarnation)
                    {
                        let runtime = self.runtimes.remove(&id).unwrap();
                        let (reply, _) = oneshot::channel();
                        self.start_close(id.clone(), runtime, CloseCause::ExplicitClose, reply);
                    }
                    if commit_again {
                        self.commit_monitor_launch(&id);
                    }
                    self.resume_deferred_close(&id, incarnation);
                    if let Some((stale_id, stale_incarnation, issue_number)) = cleanup_stale {
                        if self.runtimes.get(&stale_id).is_some_and(|runtime| {
                            runtime.incarnation == stale_incarnation
                                && Self::is_failed_monitor_runtime(runtime, issue_number)
                        }) && !self.pending.contains_key(&stale_id)
                            && !self.closing.contains_key(&stale_id)
                        {
                            let runtime = self
                                .runtimes
                                .remove(&stale_id)
                                .expect("captured stale owner pane");
                            let (reply, _) = oneshot::channel();
                            self.start_close(stale_id, runtime, CloseCause::ExplicitClose, reply);
                        }
                    }
                }
                OwnerMessage::AttachmentInputWritten { reply, receipt } => {
                    self.input_jobs -= 1;
                    let _ = reply
                        .send(serde_json::to_value(receipt).map_err(|error| error.to_string()));
                }
                OwnerMessage::InputWritten {
                    reply,
                    result,
                    input,
                } => {
                    self.input_jobs -= 1;
                    self.finish_input(reply, result, input);
                }
                OwnerMessage::AccountPoolProbed {
                    id,
                    incarnation,
                    pool,
                } => {
                    self.account_pool_probed(&id, incarnation, pool);
                }
                OwnerMessage::MobileInputWritten {
                    identity,
                    data,
                    transaction,
                    attempted,
                    result,
                    observation,
                    started,
                } => {
                    self.input_jobs -= 1;
                    if attempted && self.exact(&identity.id, identity.incarnation).is_ok() {
                        self.begin_policy_input(&identity.id, &data);
                        if result.is_ok() {
                            self.remember_account_input(
                                &identity.id,
                                identity.incarnation,
                                &data,
                                accounts::InputBy::Keys,
                                started,
                            );
                        }
                    }
                    self.pm_wake_permits.finish_mobile(&identity, &transaction);
                    transaction.finish(attempted, result, observation);
                }
                OwnerMessage::PmWakeWritten {
                    operation_id,
                    facts,
                    reply,
                    result,
                    input: (id, incarnation, text, started),
                } => {
                    self.input_jobs -= 1;
                    self.pm_wake_permits.finish(&operation_id);
                    if matches!(result, Ok(super::pm_delivery::PmWakeWrite::Injected)) {
                        self.remember_account_input(
                            &id,
                            incarnation,
                            text.as_bytes(),
                            accounts::InputBy::Wake,
                            started,
                        );
                    }
                    self.account_input_finished(&id);
                    let _ = reply.send(result.map(|status| json!({"status":status,"facts":facts})));
                }
                OwnerMessage::PmWakeAcknowledged { result } => {
                    self.input_jobs -= 1;
                    if let Err(error) = result {
                        tracing::warn!(%error, "owner PM wake acknowledgement is unconfirmed");
                    }
                }
                OwnerMessage::Pane(event) => self.pane_event(event),
                OwnerMessage::PaneOutput(event, _waiting) => self.pane_event(event),
                OwnerMessage::Transport(event) => self.handle_transport_event(event),
                OwnerMessage::DriveAgentSwitch => {
                    let (reply, _) = oneshot::channel();
                    self.begin_agent_switch(None, reply);
                }
                OwnerMessage::MonitorWindowSnapshot(reply) => {
                    let _ = reply
                        .send((!self.stopping).then(|| self.owner_monitor_window_snapshot("")));
                }
                OwnerMessage::Shutdown(reply) => self.begin_shutdown(Some(reply)),
            }
            #[cfg(any(test, feature = "test-gh-guard"))]
            if self.agent_dispatch_jobs == 0
                && self.pending_transport.is_empty()
                && self.deferred_agent_frontend.is_empty()
            {
                let mut retained = Vec::new();
                for (wait_for_self_closes, barrier) in self.test_dispatch_barriers.drain(..) {
                    if wait_for_self_closes
                        && (!self.pending_agent_self_closes.is_empty()
                            || self.retiring != 0
                            || !self.closing.is_empty())
                    {
                        retained.push((wait_for_self_closes, barrier));
                    } else {
                        let _ = barrier.send(());
                    }
                }
                self.test_dispatch_barriers = retained;
            }
        }
        std::mem::take(&mut self.shutdown_replies)
    }
    fn begin_shutdown(&mut self, reply: Option<oneshot::Sender<()>>) {
        tracing::info!(target: "gwt.owner.recovery", project_key = %self.project_key,
            gui_presence_count = self.gui_presence.count(), retained_cleanups = self.retirements.len(),
            reason = if reply.is_some() { "shutdown_requested" } else if self.gui_presence.update_requested() { "gui_update" } else if self.gui_presence.quit_requested() { "gui_quit" } else { "gui_presence_expired" },
            "project owner shutdown started");
        // Only a person who quits GWT ends its agents. An owner that is
        // replaced, updated or terminated leaves them to its successor.
        if !self.gui_presence.quit_requested() || self.gui_presence.update_requested() {
            self.leave_hosted_seats();
        }
        self.stopping = true;
        self.next_switch_drive = None;
        self.pm_wake_permits.cancel_mobile_for_pane(None);
        self.residency.send_replace(ResidencySnapshot {
            startup_intent: self.gui_presence.intent(),
            exit_started: true,
        });
        for operation in self.agent_operations.values() {
            let repairing = self.runtimes.get(&operation.id).is_some_and(|runtime| {
                runtime.incarnation == operation.incarnation
                    && Arc::ptr_eq(&runtime.current, &operation.current)
                    && runtime
                        .agent
                        .as_ref()
                        .is_some_and(|agent| agent.binding_repair_inflight)
            });
            if !repairing {
                operation.current.store(false, Ordering::Release);
            }
        }
        if let Some(reply) = reply {
            self.shutdown_replies.push(reply);
        }
        let runtimes = self.runtimes.drain().collect::<Vec<_>>();
        for (id, runtime) in runtimes {
            let awaiting_origin = self.pending_agent_self_closes.values().any(|pending| {
                pending.window_id == id
                    && pending.window_lifecycle_generation == runtime.incarnation
                    && runtime
                        .agent
                        .as_ref()
                        .is_some_and(|agent| agent.snapshot.id == pending.session_id)
            });
            if awaiting_origin {
                // DirectAcceptance owns the bounded origin response attempt.
                // Its completion must choose the explicit close before a
                // lifetime drain can retire this exact runtime.
                runtime.current.store(false, Ordering::Release);
                runtime.pty.revoke_input_generation();
                if let Some(agent) = &runtime.agent {
                    agent.current.store(false, Ordering::Release);
                }
                self.runtimes.insert(id, runtime);
                continue;
            }
            let (reply, _) = oneshot::channel();
            self.start_close(id, runtime, CloseCause::GuiLifetime, reply);
        }
    }
    /// Whether an agent can outlive this owner.
    fn has_lasting_seat(&self) -> bool {
        self.runtimes.values().any(|runtime| {
            runtime.seat_note.is_some() && runtime.pty_status == crate::WindowProcessStatus::Running
        })
    }

    /// Keep each seat host informed of what a successor needs. An agent that
    /// is still being launched has no note and ends with this owner.
    fn leave_notes_with_seat_hosts(&mut self) {
        for (id, runtime) in &mut self.runtimes {
            if !runtime.pty.is_hosted() {
                continue;
            }
            let Some(agent) = runtime.agent.as_ref() else {
                continue;
            };
            let scheduled = monitor_launch_for_agent(id, runtime.incarnation, agent).is_some();
            if !agent.monitor_ready
                || agent.pending_fresh.is_some()
                || agent.pending_continue.is_some()
                || agent.binding_repair_inflight
                || (scheduled && agent.monitor_source.is_none())
            {
                continue;
            }
            let (Some(token), Some(child_started_at)) =
                (agent.capability_token.clone(), runtime.child_started_at)
            else {
                continue;
            };
            let note = super::seat_takeover::SeatNote::new(
                runtime.incarnation,
                runtime.started_at_ms,
                child_started_at,
                runtime.launched_by,
                agent.active.clone(),
                token.clone(),
                agent
                    .issuer
                    .active_execution_binding_for_token(&token)
                    .is_some(),
                agent.purpose_title.clone(),
                runtime
                    .member_cleanup
                    .as_ref()
                    .map(|(_, reservation)| reservation.clone()),
                runtime.hook_status,
                scheduled,
            );
            let note = match serde_json::to_string(&note) {
                Ok(note) => note,
                Err(error) => {
                    tracing::error!(%error, window_id = %id, "seat note could not be written");
                    continue;
                }
            };
            if runtime.seat_note.as_ref() == Some(&note) {
                continue;
            }
            match runtime.pty.note_seat(note.clone()) {
                Ok(_) => runtime.seat_note = Some(note),
                Err(error) => {
                    tracing::warn!(%error, window_id = %id, "seat host did not take its note")
                }
            }
        }
    }

    /// Hand every fully launched seat to the next owner.
    fn leave_hosted_seats(&mut self) {
        self.leave_notes_with_seat_hosts();
        let ids = self
            .runtimes
            .iter()
            .filter(|(id, runtime)| {
                runtime.seat_note.is_some()
                    && !self
                        .pending_agent_self_closes
                        .values()
                        .any(|pending| &pending.window_id == *id)
            })
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        for id in ids {
            let left = self.runtimes[&id].pty.leave_seat_running();
            if !left {
                continue;
            }
            let runtime = self.runtimes.remove(&id).expect("captured hosted seat");
            tracing::info!(target: "gwt.owner.recovery", window_id = %id,
                "left a running seat to the next owner");
            // Its drop revokes this owner's input and stops nothing.
            drop(runtime);
        }
    }

    /// Continue an agent that its seat host kept running for this owner.
    fn install_taken_over_seat(&mut self, seat: super::seat_takeover::TakenOverSeat) {
        let super::seat_takeover::TakenOverSeat {
            note,
            pane,
            current,
            session,
            monitor,
        } = seat;
        let id = note.active.window_id.clone();
        let incarnation = note.incarnation;
        let session_id = session.id.clone();
        // Its process never ended.
        if let Some(mut registry) = self
            .agent_registry
            .as_ref()
            .ok()
            .and_then(|registry| registry.lock().ok())
        {
            registry.take_worked_at_end(&session_id);
        }
        let result = self.install_pane(id.clone(), incarnation, pane, current.clone());
        let Some(runtime) = self
            .runtimes
            .get_mut(&id)
            .filter(|runtime| runtime.incarnation == incarnation)
        else {
            // install_pane already retired the seat.
            tracing::error!(target: "gwt.owner.recovery", window_id = %id, ?result,
                "a running seat has no place in this owner");
            return;
        };
        runtime.started_at_ms = note.started_at_ms;
        runtime.child_started_at = Some(note.child_started_at);
        runtime.launched_by = note.launched_by;
        runtime.hook_status = note.hook_status;
        runtime.member_cleanup = note
            .member_reservation
            .map(|reservation| (session.clone(), reservation));
        let (feedback, monitor_source) = monitor
            .map(|monitor| (Some(monitor.feedback), monitor.source))
            .unwrap_or_default();
        runtime.agent = Some(AgentRuntimeRecord {
            feedback,
            monitor_owner: Some((self.root.clone(), self.host_instance_id.clone())),
            monitor_terminal_failure: None,
            monitor_answer_inflight: false,
            binding_repair_inflight: false,
            monitor_source,
            monitor_commit_inflight: false,
            monitor_ready: true,
            monitor_retry_at: None,
            monitor_startup_at: None,
            monitor_startup_reported: false,
            monitor_adopt_claim: false,
            monitor_ack_replies: Vec::new(),
            current,
            active: note.active,
            snapshot: session,
            capability_token: Some(note.capability_token),
            issuer: self.issuer.clone(),
            pending_fresh: None,
            pending_fresh_activation_poll_at: None,
            pending_continue: None,
            purpose_title: note.purpose_title,
            readiness_deadline: None,
        });
        // The writer index names the Issue, which only the agent record has.
        if let Err(error) = result.and_then(|_| self.register_owner_writer(&id)) {
            tracing::error!(target: "gwt.owner.recovery", window_id = %id, %error,
                "a running seat cannot receive input from its owner");
        }
        // The Session was read just now, the runtime's record is the one that
        // the previous owner left.
        self.binding_retries.insert(
            (id.clone(), incarnation),
            BindingRetry::due(std::time::Instant::now()),
        );
        let status = Self::runtime_status(&self.runtimes[&id]);
        self.publish_status(id.clone(), incarnation, status, None, false);
        self.runtime_monitor_heartbeat(&id, Some("SeatTakenOver"), None);
        let _ = self.events.send(OwnerEvent::AgentStarted {
            id,
            incarnation,
            session_id,
            awaiting_readiness: false,
        });
        let _ = self.events.send(OwnerEvent::Invalidated);
    }

    fn finish_shutdown_if_drained(&mut self) -> bool {
        let drained = self.stopping
            && self.pending.is_empty()
            && self.closing.is_empty()
            && self.retiring == 0
            && self.input_jobs == 0
            && self.agent_dispatch_jobs == 0
            && self.deferred_agent_frontend.is_empty()
            && self.pending_agent_self_closes.is_empty()
            && self.runtimes.is_empty()
            && self.readiness.is_empty()
            && self.close_replies.is_empty()
            && self.deferred_readiness_closes.is_empty();
        if !drained || self.retirements.is_empty() {
            return drained;
        }
        if self
            .retirements
            .iter()
            .any(|((id, incarnation), captured)| {
                captured.is_none()
                    || !matches!(
                        self.reconciliation
                            .attempts
                            .get(&ReconciliationTarget::Retirement(id.clone(), *incarnation)),
                        Some(ReconciliationAttempt::NeedsHuman)
                    )
            })
        {
            return false;
        }
        match self.handoff_shutdown_retirements() {
            Ok(()) => true,
            Err(error) => {
                tracing::error!(target: "gwt.owner.recovery", project_key = %self.project_key, %error,
                    "shutdown cannot relinquish unresolved exact retirements");
                false
            }
        }
    }

    fn shutdown_retirements_path(&self) -> std::io::Result<PathBuf> {
        let project_key = gwt_core::repo_hash::RepoHash::parse(&self.project_key)
            .map_err(std::io::Error::other)?;
        Ok(gwt_core::paths::gwt_project_dir(&project_key).join("owner-shutdown-retirements.json"))
    }

    fn handoff_shutdown_retirements(&self) -> std::io::Result<()> {
        let path = self.shutdown_retirements_path()?;
        let mut batches = read_shutdown_retirements(&path)?;
        batches.retain(|batch| batch.host_instance_id != self.host_instance_id);
        batches.push(OwnerShutdownRetirements {
            host_instance_id: self.host_instance_id.clone(),
            host_pid: std::process::id(),
            host_started_at: crate::process::host_process_start_time(std::process::id()),
            retirements: self
                .retirements
                .iter()
                .filter_map(|((id, incarnation), captured)| {
                    Some(captured.as_ref()?.shutdown_record(id, *incarnation))
                })
                .collect(),
        });
        std::fs::create_dir_all(path.parent().expect("project data directory"))?;
        crate::persistence::write_durable_bytes(&path, &serde_json::to_vec(&batches)?)?;

        // Dropping a live PTY normally kills it. Relinquish the in-memory
        // stop authority only after its unresolved retirement is durable.
        for pty in self
            .retirements
            .values()
            .filter_map(|captured| captured.as_ref()?.pty())
        {
            pty.disarm_termination().map_err(std::io::Error::other)?;
        }
        Ok(())
    }

    fn resume_shutdown_reconciliation(&mut self) {
        match self
            .shutdown_retirements_path()
            .and_then(|path| read_shutdown_retirements(&path))
        {
            Ok(mut batches) => {
                for retirement in batches.iter_mut().flat_map(|batch| &mut batch.retirements) {
                    retirement.observation = Some(retirement.observe());
                }
                self.previous_shutdown_retirements = batches;
            }
            Err(error) => {
                tracing::error!(target: "gwt.owner.recovery", project_key = %self.project_key, %error,
                "could not read previous owner shutdown retirements")
            }
        }
    }

    fn reconcile_failed_retirements(&mut self, now: std::time::Instant) {
        let registry_failed = self.agent_registry.is_err();
        let mut retained = self
            .retirements
            .keys()
            .map(|(id, incarnation)| ReconciliationTarget::Retirement(id.clone(), *incarnation))
            .chain(self.closing.iter().map(|(id, closing)| {
                ReconciliationTarget::Retirement(id.clone(), closing.incarnation)
            }))
            .collect::<HashSet<_>>();
        let mut failed = self
            .retirements
            .iter()
            .filter(|(_, captured)| captured.is_some())
            .map(|((id, incarnation), _)| {
                ReconciliationTarget::Retirement(id.clone(), *incarnation)
            })
            .collect::<HashSet<_>>();
        if registry_failed {
            retained.insert(ReconciliationTarget::Registry);
            failed.insert(ReconciliationTarget::Registry);
        }
        let previous_retry_at = self.reconciliation.retry_at;
        let (retry, exhausted) = self.reconciliation.advance(now, &retained, &failed);
        if self.reconciliation.retry_at.is_some()
            && self.reconciliation.retry_at != previous_retry_at
        {
            tracing::warn!(target: "gwt.owner.recovery", project_key = %self.project_key,
                attempts = ?self.reconciliation.attempts, timeout_secs = self.reconciliation.timeout.as_secs(),
                "exact owner cleanup scheduled for automatic reconciliation");
        }
        if !exhausted.is_empty() {
            use gwt_core::error_ledger::{ErrorKind, ErrorRecord, ErrorTarget};
            let message = "Project owner exact cleanup recovery needs_human; retained identities require reconciliation";
            tracing::error!(target: "gwt.owner.recovery", project_key = %self.project_key,
                identities = ?exhausted, recovery = "needs_human", "{message}");
            let record = ErrorRecord::new(
                ErrorKind::DaemonFault,
                message,
                ErrorTarget {
                    project_root: Some(self.root.to_string_lossy().into_owned()),
                    ..Default::default()
                },
            )
            .with_context(std::collections::BTreeMap::from([
                ("operation".into(), "project_owner_reconciliation".into()),
                ("recovery".into(), "needs_human".into()),
                ("identities".into(), format!("{exhausted:?}")),
            ]));
            if let Err(error) = gwt_core::error_ledger::record_once(record) {
                tracing::warn!(%error, "could not record project owner reconciliation recovery");
            }
        }
        if !retry.is_empty() {
            tracing::info!(target: "gwt.owner.recovery", project_key = %self.project_key,
                identities = ?retry, "retrying exact owner cleanup");
        }
        for target in retry {
            let ReconciliationTarget::Retirement(id, incarnation) = target else {
                self.agent_registry = super::agent_dispatch::load_owner_registry(&self.root);
                self.refresh_registry_projection();
                continue;
            };
            let Some(captured) = self
                .retirements
                .get_mut(&(id.clone(), incarnation))
                .and_then(Option::take)
            else {
                continue;
            };
            match captured {
                Retirement::Runtime { runtime, cause } => {
                    self.retirements.remove(&(id.clone(), incarnation));
                    let (reply, _) = oneshot::channel();
                    self.start_close(id.clone(), *runtime, cause, reply);
                    // Keep the attempt's identity until Closed acknowledges it.
                    self.retirements.insert((id, incarnation), None);
                }
                captured => self.start_retirement(id, incarnation, captured, None, None),
            }
        }
    }
    pub(crate) fn install_pane(
        &mut self,
        id: String,
        incarnation: u64,
        pane: Pane,
        current: Arc<AtomicBool>,
    ) -> OwnerReply {
        if self.runtimes.contains_key(&id)
            || self.closing.contains_key(&id)
            || self
                .retirements
                .keys()
                .any(|(retired_id, _)| retired_id == &id)
        {
            self.retire_uninstalled(id, incarnation, Ok(pane), None, "pane already exists");
            return Err("pane already exists".into());
        }
        self.next_incarnation = self.next_incarnation.max(incarnation);
        let child_pid = pane.pty().process_id();
        let child_started_at = child_pid.and_then(crate::process::host_process_start_time);
        let started_at_ms = gwt_core::timestamp::UtcTimestamp::now()
            .timestamp_millis()
            .max(0) as u64;
        let pty = pane.shared_pty();
        let pane = Arc::new(Mutex::new(pane));
        let send = self.sender.clone();
        let waiting = pane_runtime::OutputWaiting::default();
        let live = current.clone();
        let output_thread = pane_runtime::spawn_output_thread(
            id.clone(),
            incarnation,
            pane.clone(),
            current.clone(),
            move |event| {
                let held = waiting.hold(&event, &live);
                let _ = send.send(OwnerMessage::PaneOutput(event, held));
            },
        );
        let send = self.sender.clone();
        let status_thread = pane_runtime::spawn_status_thread(
            id.clone(),
            incarnation,
            pane.clone(),
            move |event| {
                let _ = send.send(OwnerMessage::Pane(event));
            },
        );
        self.runtimes.insert(
            id.clone(),
            WindowRuntime {
                project_root: self.root.clone(),
                policy: Default::default(),
                incarnation,
                _initial_prompt_file: None,
                registry_cleanup: None,
                close_handoff: None,
                self_close: None,
                close_monitor_snapshot: None,
                pm_lifecycle: None,
                rollback_monitor_failure: None,
                member_cleanup: None,
                started_at_ms,
                child_started_at,
                current,
                detail: None,
                told: None,
                ordinary_error_detail: None,
                last_output_at: None,
                last_published_output_seq: 0,
                told_deleted: false,
                pty,
                pane,
                output_thread: Some(output_thread),
                status_thread: Some(status_thread),
                pending_exit: None,
                exit_drained: false,
                worker_error: None,
                pty_status: crate::WindowProcessStatus::Running,
                hook_status: None,
                output_bytes: 0,
                launched_by: std::process::id(),
                seat_note: None,
                agent: None,
            },
        );
        self.register_owner_writer(&id)?;
        Ok(
            json!({"id":id,"incarnation":incarnation,"child_pid":child_pid,"host_pid":std::process::id(),"host_instance_id":self.host_instance_id,"started_at_ms":started_at_ms}),
        )
    }
    fn retire_switch_source(&mut self, exited: Box<super::agent_switch::AgentSwitchSourceExited>) {
        let proof = &exited.proof;
        let id = &proof.window_id;
        if !exited.pty.tree_exit_confirmed()
            || exited.pty.process_id() != Some(proof.child_pid)
            || proof.host_pid != std::process::id()
            || crate::process::host_process_start_time(proof.host_pid)
                != Some(proof.host_started_at)
        {
            return;
        }
        if let Some(closing) = self.closing.get(id) {
            if closing.incarnation != proof.runtime_incarnation {
                return;
            }
            // Observe the already-owned close receipt, never poll or start a
            // competing finalizer. Shutdown tracks this continuation as input.
            let (reply, done) = oneshot::channel();
            self.close_replies
                .entry((id.clone(), proof.runtime_incarnation))
                .or_default()
                .push(reply);
            self.input_jobs += 1;
            let sender = self.sender.clone();
            spawn_owner_worker(move || {
                let result = done
                    .blocking_recv()
                    .unwrap_or_else(|_| Err("owner close receipt unavailable".into()));
                if result.is_ok() {
                    let _ = sender.send(OwnerMessage::AgentSwitchSourceExited(exited));
                }
                let (reply, _) = oneshot::channel();
                let _ = sender.send(OwnerMessage::AgentSwitchFinished {
                    drove: false,
                    recheck_after: None,
                    result,
                    reply,
                });
            });
            return;
        }
        if let Some(runtime) = self.runtimes.get(id) {
            if runtime.incarnation != proof.runtime_incarnation
                || !Arc::ptr_eq(&runtime.pty, &exited.pty)
                || runtime.agent.as_ref().is_none_or(|agent| {
                    agent.active.session_id != proof.session_id
                        || gwt_agent::SessionExecutionIdentity::from_session(&agent.snapshot)
                            .ok()
                            .flatten()
                            .as_ref()
                            != Some(&proof.execution_identity)
                })
            {
                return;
            }
            tracing::info!(operation_id = %exited.operation_id, window_id = %id, "retiring exact exited Switch source in project owner");
            let mut runtime = self.runtimes.remove(id).unwrap();
            self.capture_close_monitor_snapshot(id, &mut runtime);
            let (reply, _) = oneshot::channel();
            self.start_close(id.clone(), runtime, CloseCause::ExplicitClose, reply);
            return;
        }
        if self.pending.contains_key(id)
            || self
                .retirements
                .keys()
                .any(|(candidate, _)| candidate == id)
            || !self.agent_operations.values().any(|operation| {
                operation.id == *id
                    && operation.incarnation == proof.runtime_incarnation
                    && operation.session_id.as_deref() == Some(proof.session_id.as_str())
                    && operation.result.as_ref().is_some_and(|result| {
                        result.as_ref().is_ok_and(|receipt| {
                            receipt["closed"] == true && receipt["diagnostic_exit"] == true
                        })
                    })
            })
        {
            return;
        }
        let Some(raw) = id.strip_prefix(&format!("{}::", self.project_key)) else {
            return;
        };
        if !self
            .registry_projection
            .windows
            .iter()
            .any(|row| row.id == raw && row.session_id.as_deref() == Some(&proof.session_id))
        {
            return;
        }
        let Ok(registry) = &self.agent_registry else {
            return;
        };
        let cleanup = super::agent_dispatch::OwnedWindowRecordCleanup {
            registry: registry.clone(),
            registry_path: crate::persistence::workspace_state_path(&self.root),
            root: self.root.clone(),
            project_key: self.project_key.clone(),
            canonical_id: id.clone(),
            expected_session_id: Some(proof.session_id.clone()),
        };
        self.start_retirement(
            id.clone(),
            proof.runtime_incarnation,
            Retirement::SwitchStoppedWindow {
                proof: Box::new(exited.proof),
                exit: StoppedOwnerWindowExit::CapturedPty(exited.pty),
                cleanup: Box::new(cleanup),
            },
            None,
            None,
        );
    }

    fn rearm_agent_switch(
        &mut self,
        recheck_after: Option<std::time::Duration>,
        now: std::time::Instant,
    ) {
        if self.stopping {
            return;
        }
        if let Some(delay) = recheck_after {
            let due = now + delay;
            if delay > std::time::Duration::from_secs(1) {
                // A busy tick's earlier wake must not bypass target backoff.
                self.next_switch_drive = Some(self.next_switch_drive.map_or(due, |at| at.max(due)));
            } else {
                // An older terminal reply must not erase a newer request's wake.
                self.next_switch_drive.get_or_insert(due);
            }
        }
    }

    fn tick_agent_switch(&mut self, now: std::time::Instant) {
        if self.stopping {
            self.next_switch_drive = None;
            return;
        }
        if !self.next_switch_drive.is_some_and(|due| due <= now) {
            return;
        }
        self.next_switch_drive = None;
        if self.switch_job_inflight {
            self.rearm_agent_switch(Some(std::time::Duration::from_secs(1)), now);
            return;
        }
        // Hook exit and launch acknowledgements can finish without a mailbox
        // notification. Reobserve through the same guarded driver, off-thread.
        let (reply, _) = oneshot::channel();
        self.begin_agent_switch(None, reply);
    }

    fn begin_agent_switch(
        &mut self,
        action: Option<crate::scheduler::AgentSwitchAction>,
        reply: oneshot::Sender<OwnerReply>,
    ) {
        if self.stopping {
            let _ = reply.send(Err("project owner is stopping".into()));
            return;
        }
        let drove = action.is_none();
        if drove && self.switch_job_inflight {
            let _ = reply.send(Ok(json!({"busy":true})));
            return;
        }
        if drove {
            self.switch_job_inflight = true;
        }
        let root = self.root.clone();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let entries = self
            .pty_writers
            .read()
            .map(|entries| {
                entries
                    .values()
                    .filter(|entry| {
                        entry.project_key.as_str() == self.project_key
                            && entry.monitor_runtime.is_some()
                    })
                    .cloned()
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let writers = self.pty_writers.clone();
        let sender = self.sender.clone();
        self.input_jobs += 1;
        spawn_owner_worker(move || {
            let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
                gwt_core::operation_deadline::now() + std::time::Duration::from_secs(60),
            );
            let mut target_waited = false;
            let result = match action {
                Some(action) => super::agent_switch::apply_action(&root, &sessions, action),
                None => super::agent_switch::drive_pending(
                    &root,
                    &sessions,
                    &entries,
                    &writers,
                    &mut target_waited,
                    |exited| {
                        let _ =
                            sender.send(OwnerMessage::AgentSwitchSourceExited(Box::new(exited)));
                    },
                ),
            }
            .map(|snapshot| json!({"snapshot":snapshot}));
            let pending_local = result.is_ok()
                && super::agent_switch::has_pending_local_switch(&root).unwrap_or(false);
            let recheck_after = pending_local.then(|| {
                std::time::Duration::from_secs(if target_waited {
                    crate::SchedulerConfig::default().poll_interval_secs.max(60)
                } else {
                    1
                })
            });
            let _ = sender.send(OwnerMessage::AgentSwitchFinished {
                drove,
                recheck_after,
                result,
                reply,
            });
        });
    }

    fn project_execution_status(
        &self,
        operation_id: Option<&str>,
    ) -> crate::protocol::ProjectExecutionStatusView {
        let mut status = crate::project_execution_policy::local_status(&self.root, operation_id);
        if status.generation == 0 {
            status.generation = gwt_core::project_execution_policy::load(&self.root)
                .ok()
                .and_then(|policy| policy.last_operation().map(|receipt| receipt.generation))
                .unwrap_or(0);
        }
        let observed_continue = status.choice
            == Some(gwt_core::project_execution_policy::Choice::Continue)
            && status.start_reason == "runtime_observation_unavailable";
        let mut running = false;
        let mut runtime_unavailable = false;
        for runtime in self.runtimes.values() {
            match runtime.pty.try_wait() {
                Ok(None) => running = true,
                Ok(Some(_)) => {}
                Err(_) => runtime_unavailable = true,
            }
        }
        if runtime_unavailable {
            status.effective_state = "unknown".into();
            status.start_reason = "runtime_status_unavailable".into();
            status.degraded = true;
            status.recovery_operation = Some("project.execution.status".into());
            return status;
        }
        let draining = !self.pending.is_empty()
            || !self.closing.is_empty()
            || !self.retirements.is_empty()
            || self.retiring != 0;
        if status.choice == Some(gwt_core::project_execution_policy::Choice::Stop)
            && status.view_state != "open"
            && status.effective_state != "unknown"
            && draining
        {
            status.effective_state = "stopping".into();
            status.start_reason = "drain_pending".into();
            status.degraded = false;
            status.recovery_operation = None;
        } else if running
            && (observed_continue
                || (status.effective_state != "stopping"
                    && status.effective_state != "unknown"
                    && status.effective_state != "selection_pending"))
        {
            status.effective_state = "running".into();
            if status.choice == Some(gwt_core::project_execution_policy::Choice::Continue) {
                status.start_reason = "authorized_resume".into();
                status.degraded = false;
            }
        } else if status.choice == Some(gwt_core::project_execution_policy::Choice::Continue)
            && !running
            && self.pending.is_empty()
            && status.start_reason != "policy_unreadable"
            && status.start_reason != "runtime_observation_unreadable"
        {
            status.effective_state = "waiting".into();
            status.start_reason = "user_continue".into();
            status.degraded = false;
        }
        status
    }

    fn choose_project_execution(
        &mut self,
        mut request: gwt_core::project_execution_policy::ChoiceRequest,
        caller: Option<&str>,
        expected_view_revision: Option<u64>,
    ) -> Result<serde_json::Value, ProjectChoiceError> {
        use gwt_core::project_execution_policy::{self as store, Choice, EffectState};
        self.reconcile_project_execution_stop();
        let corruption_digest =
            crate::project_execution_policy::policy_corruption_digest(&self.root);
        let policy = match store::load(&self.root) {
            Ok(policy) => policy,
            Err(error) if corruption_digest.is_some() => {
                tracing::warn!(%error, "Project policy needs explicit digest-bound recovery");
                store::Policy {
                    schema_version: 1,
                    project_key: self.project_key.clone(),
                    revision: 0,
                    choice: None,
                    consent_source_id: None,
                    actor: None,
                    decided_at: None,
                    authorized_work_lineage: Vec::new(),
                    receipts: Vec::new(),
                }
            }
            Err(error) => return Err(error.to_string().into()),
        };
        let mut pm_attempt = None;
        if let Some(existing) = policy.operation(&request.operation_id) {
            if existing.before_revision != request.expected_revision
                || existing.generation != request.generation
                || existing.choice != request.choice
                || existing.actor != request.actor
                || existing.consent_source_id != request.consent_source_id
            {
                return Err("operation_id is already bound to a different Project choice".into());
            }
            self.reconcile_project_execution_stop();
            let status = self.project_execution_status(Some(&request.operation_id));
            return Ok(json!({"receipt":status.operation_outcome,"status":status}));
        }
        if request.choice == Choice::Continue
            && policy.choice == Some(Choice::Stop)
            && (policy
                .last_operation()
                .is_none_or(|receipt| receipt.effect_state != EffectState::Confirmed)
                || !self.pending.is_empty()
                || !self.closing.is_empty()
                || !self.retirements.is_empty()
                || self.retiring != 0)
        {
            return Err("Project Stop is still draining or unknown; reconcile the existing operation before Continue".into());
        }
        if request.choice == Choice::Continue && !self.pending.is_empty() {
            return Err(
                "Project launches are still pending; retry Continue after they settle".into(),
            );
        }
        if policy.receipts.iter().any(|receipt| {
            receipt.choice == Choice::Stop
                && receipt.effect_state != EffectState::Confirmed
                && self.project_stop_operation.as_deref() != Some(receipt.operation_id.as_str())
        }) {
            return Err("A previous owner's Stop is unconfirmed; reconcile the original operation before choosing again".into());
        }
        if let Some(caller) = caller {
            let local = crate::pm_registry::load_pm_prefs(
                &crate::pm_registry::pm_prefs_path_for_repo_path(&self.root),
            )
            .ok()
            .and_then(|prefs| prefs.registration);
            let registered = local
                .as_ref()
                .is_some_and(|registration| registration.session_id == caller)
                || crate::pm_registry::pm_repository_key(&self.root).is_some_and(|repository| {
                    crate::pm_registry::pm_registrations_for_repository(&repository)
                        .iter()
                        .any(|registration| registration.registration.session_id == caller)
                });
            if !registered || request.actor != caller {
                return Err("Project choice requires the currently registered PM session".into());
            }
            let intent = gwt_core::pm_authorization::OperationIntent {
                operation: "project.execution.choose".into(),
                params: json!({
                    "operation_id": request.operation_id, "expected_revision": request.expected_revision,
                    "expected_generation": request.generation, "choice": request.choice,
                }),
            };
            pm_attempt = Some(
                gwt_core::pm_authorization::validate_project_choice_attempt(
                    &self.root,
                    &intent,
                    caller,
                    &request.consent_source_id,
                )
                .map_err(|error| error.to_string())?,
            );
        }
        let observation_lock = crate::project_execution_policy::lock_observation(&self.root)
            .map_err(|error| error.to_string())?;
        let observed = crate::project_execution_policy::observation_unlocked(&self.root)?;
        if observed
            .as_ref()
            .is_some_and(crate::project_execution_policy::observation_is_revoked)
        {
            return Err("Project view observation is invalidated; reconcile a fresh actual view before choosing".into());
        }
        if let Some(attempt) = pm_attempt.as_ref() {
            let owner_identity = json!({"pid":std::process::id(),"host_started_at":crate::process::host_process_start_time(std::process::id()),"host_instance_id":self.host_instance_id});
            if attempt.before.get("execution_owner") != Some(&owner_identity) {
                return Err("Project execution owner changed after PM choice authorization".into());
            }
            let host_observation = observed.as_ref().map(|observation| json!({"host_pid":observation.host_pid,"host_started_at":observation.host_started_at,"generation":observation.generation,"view_set_revision":observation.view_set_revision})).unwrap_or(serde_json::Value::Null);
            if attempt.before.get("host_observation") != Some(&host_observation) {
                return Err(
                    "Project GUI host incarnation changed after PM choice authorization".into(),
                );
            }
            if attempt
                .before
                .get("view_set_revision")
                .and_then(serde_json::Value::as_u64)
                != Some(
                    observed
                        .as_ref()
                        .map_or(0, |observation| observation.view_set_revision),
                )
            {
                return Err("Project view set changed after PM choice authorization".into());
            }
            let approved_digest = attempt
                .before
                .get("policy_corruption_digest")
                .and_then(serde_json::Value::as_str);
            if approved_digest != corruption_digest.as_deref() {
                return Err("Project policy readset changed after PM choice authorization".into());
            }
        }
        if caller.is_none() {
            let valid = observed
                .as_ref()
                .and_then(|observation| observation.close_intents.get(&request.operation_id))
                .is_some_and(|intent| {
                    intent.request == request
                        && Some(intent.view_set_revision) == expected_view_revision
                        && intent.policy_corruption_digest == corruption_digest
                });
            if !valid {
                return Err("Project choice has no accepted client-bound Close intent".into());
            }
        }
        let current_generation = observed
            .as_ref()
            .map(|observed| observed.generation)
            .or_else(|| policy.last_operation().map(|receipt| receipt.generation));
        if current_generation != Some(request.generation) {
            return Err("Project generation changed; reconcile project.execution.status".into());
        }
        if let Some(revision) = expected_view_revision {
            if observed.as_ref().map(|observed| observed.view_set_revision) != Some(revision) {
                return Err("Project view set changed; preview Close again".into());
            }
        }
        if request.choice == Choice::Continue
            && !observed
                .as_ref()
                .is_some_and(|observed| observed.last_open_receipt.is_some())
            && policy.choice != Some(Choice::Continue)
            && !self.runtimes.values().any(|runtime| {
                runtime.current.load(Ordering::Acquire)
                    && runtime.child_started_at.is_some_and(|started| {
                        runtime.pty.process_id().is_some_and(|pid| {
                            crate::process::host_process_start_time(pid) == Some(started)
                        })
                    })
                    && matches!(runtime.pty.try_wait(), Ok(None))
            })
        {
            return Err("Continue requires a previously admitted actual Project view; it cannot cold start a Project".into());
        }
        let mut lineage = policy.authorized_work_lineage.clone();
        for (pane_id, runtime) in &self.runtimes {
            lineage.push(format!("pane:{pane_id}"));
            if let Some(agent) = runtime.agent.as_ref() {
                lineage.push(format!("session:{}", agent.snapshot.id));
                lineage.extend(
                    agent
                        .snapshot
                        .linked_issue_number
                        .map(|issue| format!("issue:{issue}")),
                );
                if crate::pm_registry::load_pm_prefs(
                    &crate::pm_registry::pm_prefs_path_for_repo_path(&self.root),
                )
                .ok()
                .and_then(|prefs| prefs.registration)
                .is_some_and(|registration| registration.session_id == agent.snapshot.id)
                {
                    lineage.push("pm".into());
                }
            }
        }
        let prefs =
            crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(&self.root))
                .map_err(|error| error.to_string())?;
        let monitor = crate::SchedulerState::with_prefs(crate::SchedulerConfig::default(), prefs);
        lineage.extend(
            monitor
                .local_terminal_queue_numbers()
                .into_iter()
                .chain(monitor.active_issue_numbers())
                .map(|issue| format!("issue:{issue}")),
        );
        if let Ok(Some(works)) =
            gwt_core::workspace_projection::load_shared_workspace_work_items(&self.root)
        {
            for work in &works.work_items {
                if work
                    .agents
                    .iter()
                    .any(|agent| lineage.contains(&format!("session:{}", agent.session_id)))
                {
                    lineage.push(format!("work:{}", work.id));
                }
            }
        }
        lineage.sort();
        lineage.dedup();
        request.authorized_work_lineage = lineage;
        let receipt = match corruption_digest {
            Some(digest) => store::choose_recovering(&self.root, &request, &digest),
            None => store::choose(&self.root, &request),
        }
        .map_err(|error| {
            if store::load(&self.root).is_ok_and(|current| {
                current.revision == request.expected_revision
                    && current.operation(&request.operation_id).is_none()
            }) {
                ProjectChoiceError::BeforeSave(error.to_string())
            } else {
                ProjectChoiceError::Unconfirmed(error.to_string())
            }
        })?;
        drop(observation_lock);
        // PM revoke/supersede may proceed once the exact choice is durable;
        // physical draining and status publication must not retain these locks.
        drop(pm_attempt);
        if request.choice == Choice::Continue {
            store::record_effect(
                &self.root,
                &receipt.operation_id,
                EffectState::Confirmed,
                None,
            )
            .map_err(|error| ProjectChoiceError::Unconfirmed(error.to_string()))?;
        } else {
            self.project_stop_operation = Some(receipt.operation_id.clone());
            for operation in self.agent_operations.values() {
                operation.current.store(false, Ordering::Release);
            }
            let runtimes = self.runtimes.drain().collect::<Vec<_>>();
            for (id, runtime) in runtimes {
                let (reply, _) = oneshot::channel();
                self.start_close(id, runtime, CloseCause::GuiLifetime, reply);
            }
            self.show_agents_stopped_with_the_project();
            self.reconcile_project_execution_stop();
        }
        let status = self.project_execution_status(Some(&request.operation_id));
        let _ = self.events.send(OwnerEvent::ProjectExecutionStatus {
            status: status.clone(),
        });
        Ok(json!({"receipt":status.operation_outcome,"status":status}))
    }

    /// The policy of the project this owner stands for.
    fn project_policy(&self) -> std::io::Result<gwt_core::project_execution_policy::Policy> {
        self.policy_store
            .get_or_init(|| gwt_core::project_execution_policy::PolicyStore::of(&self.root))
            .load()
    }

    fn reconcile_project_execution_stop(&mut self) {
        use gwt_core::project_execution_policy::{self as store, Choice, EffectState};
        let Ok(policy) = self.project_policy() else {
            return;
        };
        if policy.choice != Some(Choice::Stop) {
            return;
        }
        let Some(receipt) = policy.last_operation() else {
            return;
        };
        if receipt.effect_state == EffectState::Confirmed {
            return;
        }
        if self.project_stop_operation.as_deref() != Some(receipt.operation_id.as_str()) {
            // A replacement owner has not observed its predecessor's drain.
            if receipt.effect_state != EffectState::Unknown {
                let _ = store::record_effect(
                    &self.root,
                    &receipt.operation_id,
                    EffectState::Unknown,
                    Some("previous owner drain is unconfirmed; inspect project.execution.status"),
                );
            }
            return;
        }
        // A producer admitted before the Stop may finish materializing later.
        // Drain that exact new runtime once through the existing finalizer too.
        let admitted = self.runtimes.drain().collect::<Vec<_>>();
        for (id, runtime) in admitted {
            let (reply, _) = oneshot::channel();
            self.start_close(id, runtime, CloseCause::GuiLifetime, reply);
        }
        if !self.retirements.is_empty() {
            if receipt.effect_state != EffectState::Unknown {
                let _ = store::record_effect(
                    &self.root,
                    &receipt.operation_id,
                    EffectState::Unknown,
                    Some("runtime drain requires reconciliation"),
                );
            }
        } else if self.runtimes.is_empty()
            && self.pending.is_empty()
            && self.closing.is_empty()
            && self.retiring == 0
            && self.input_jobs == 0
            && self.agent_dispatch_jobs == 0
            && self.readiness.is_empty()
            && self.pending_agent_self_closes.is_empty()
            && store::record_effect(
                &self.root,
                &receipt.operation_id,
                EffectState::Confirmed,
                None,
            )
            .is_ok()
        {
            let _ = self.events.send(OwnerEvent::ProjectExecutionStatus {
                status: self.project_execution_status(Some(&receipt.operation_id)),
            });
        }
    }

    fn has_unfinished_project_continue(&self) -> bool {
        use gwt_core::project_execution_policy::Choice;
        let Ok(policy) = self.project_policy() else {
            // Unknown policy cannot grant admission or imply consent to stop
            // physical work and producers which were already admitted.
            return !self.runtimes.is_empty()
                || !self.pending.is_empty()
                || !self.closing.is_empty()
                || self.retiring != 0
                || self.agent_dispatch_jobs != 0
                || !self.retirements.is_empty();
        };
        if policy.choice != Some(Choice::Continue) {
            return false;
        }
        if crate::project_execution_policy::has_queued_continue_work(&self.root) {
            return true;
        }
        if !self.pending.is_empty() || !self.closing.is_empty() {
            return true;
        }
        let pm_session = crate::pm_registry::load_pm_prefs(
            &crate::pm_registry::pm_prefs_path_for_repo_path(&self.root),
        )
        .ok()
        .and_then(|prefs| prefs.registration)
        .map(|registration| registration.session_id);
        self.runtimes
            .iter()
            .any(|(pane, runtime)| match runtime.agent.as_ref() {
                Some(agent) => {
                    pm_session.as_deref() != Some(agent.snapshot.id.as_str())
                        && crate::project_execution_policy::session_work_is_unfinished(
                            &agent.snapshot,
                        )
                        && crate::project_execution_policy::admission_without_actual_view(
                            &self.root,
                            &crate::project_execution_policy::session_lineage(
                                &self.root,
                                &agent.snapshot,
                            ),
                        )
                        .is_ok()
                }
                None => policy
                    .authorized_work_lineage
                    .contains(&format!("pane:{pane}")),
            })
    }

    fn request(&mut self, request: OwnerRequest, reply: oneshot::Sender<OwnerReply>) {
        if request.project_key != self.project_key {
            let _ = reply.send(Err("project key mismatch".into()));
            return;
        }
        if let OwnerCommand::WithFirstMessage { text, command } = request.command {
            if !matches!(
                *command,
                OwnerCommand::RestoreSavedSession { .. } | OwnerCommand::ContinueWork { .. }
            ) {
                let _ = reply.send(Err("only a resumed agent takes a first message".into()));
                return;
            }
            // A launch is admitted within this call. Whatever did not start an
            // agent here must not hand these words to a later launch.
            self.first_message = Some(text);
            self.request(
                OwnerRequest {
                    command: *command,
                    ..request
                },
                reply,
            );
            self.first_message = None;
            return;
        }
        if let OwnerCommand::InvalidateProjectObservation {
            host_pid,
            host_started_at,
            generation,
            view_set_revision,
            last_open_receipt_id,
        } = request.command
        {
            crate::project_execution_policy::invalidate_observation(
                &self.root,
                crate::project_execution_policy::ObservationInvalidation {
                    host_pid,
                    host_started_at,
                    generation,
                    view_set_revision,
                    last_open_receipt_id,
                },
            );
            let _ = reply.send(Ok(json!({"invalidated":true})));
            return;
        }
        if let OwnerCommand::ProjectExecutionChoose {
            request,
            caller_session_id,
            expected_view_set_revision,
        } = request.command
        {
            let browser_choice = caller_session_id.is_none();
            let result = self
                .choose_project_execution(
                    request,
                    caller_session_id.as_deref(),
                    expected_view_set_revision,
                )
                .or_else(|error| match error {
                    ProjectChoiceError::BeforeSave(message) if browser_choice => {
                        Ok(json!({"choice_not_started":true,"message":message}))
                    }
                    ProjectChoiceError::BeforeSave(message)
                    | ProjectChoiceError::Unconfirmed(message) => Err(message),
                });
            let _ = reply.send(result);
            return;
        }
        if let OwnerCommand::ProjectExecutionStatus { operation_id } = request.command {
            self.reconcile_project_execution_stop();
            let _ = reply.send(Ok(serde_json::to_value(
                self.project_execution_status(operation_id.as_deref()),
            )
            .expect("status serializes")));
            return;
        }
        let cached_launch = match &request.command {
            OwnerCommand::LaunchAgent { operation_id, .. }
            | OwnerCommand::LaunchConfiguredShell { operation_id, .. }
            | OwnerCommand::RestoreSavedSession { operation_id, .. } => {
                self.agent_operations.get(operation_id)
            }
            _ => None,
        }
        .filter(|operation| operation.result.as_ref().is_some_and(Result::is_ok));
        if let Some(operation) = cached_launch {
            let result = if serde_json::to_value(&request.command)
                .is_ok_and(|command| command == operation.request)
            {
                operation.result.clone().expect("completed launch receipt")
            } else {
                Err("operation identity is already bound to a different launch".into())
            };
            let _ = reply.send(result);
            return;
        }
        if let OwnerCommand::ContinueWork {
            client_id,
            operation_id,
            work_id,
        } = &request.command
        {
            if self.continue_work_outcomes.contains_key(operation_id) {
                self.continue_work(
                    client_id.clone(),
                    operation_id.clone(),
                    work_id.clone(),
                    reply,
                );
                return;
            }
        }
        let lineage = match &request.command {
            OwnerCommand::LaunchAgent { config, .. } => {
                crate::project_execution_policy::agent_lineage(&self.root, config)
            }
            OwnerCommand::RestoreSavedSession {
                expected_source, ..
            } => crate::project_execution_policy::session_lineage(&self.root, expected_source),
            OwnerCommand::ContinueWork { work_id, .. } => vec![format!("work:{work_id}")],
            _ => Vec::new(),
        };
        if matches!(
            &request.command,
            OwnerCommand::LaunchAgent { .. }
                | OwnerCommand::LaunchShell { .. }
                | OwnerCommand::LaunchConfiguredShell { .. }
                | OwnerCommand::RestoreSavedSession { .. }
                | OwnerCommand::ContinueWork { .. }
        ) {
            let admission = crate::project_execution_policy::admission(&self.root, &lineage);
            if let Err(reason) = admission {
                if !matches!(&request.command, OwnerCommand::LaunchAgent { config, metadata, .. }
                    if crate::project_execution_policy::monitor_agent_permitted(&self.root, config, metadata))
                {
                    let _ = reply.send(Err(reason));
                    return;
                }
            }
        }
        if !self.stopping {
            if matches!(request.command, OwnerCommand::Health) {
                // GUI clients verify Health before sending a launch command.
                // Retrying here makes external registry recovery reachable on
                // the same owner rather than leaving discovery permanently degraded.
                let _ = self.initialize_shared_registry();
            } else if matches!(
                request.command,
                OwnerCommand::LaunchAgent { .. }
                    | OwnerCommand::RestoreSavedSession { .. }
                    | OwnerCommand::ContinueWork { .. }
                    | OwnerCommand::AgentSwitch { .. }
                    | OwnerCommand::DriveAgentSwitch
                    | OwnerCommand::UpdateLayout { .. }
            ) {
                if let Err(error) = self.initialize_shared_registry() {
                    let _ = reply.send(Err(error));
                    return;
                }
            }
        }
        if matches!(
            request.command,
            OwnerCommand::PrepareMobileInput { .. }
                | OwnerCommand::CommitMobileInput { .. }
                | OwnerCommand::CancelMobileInput { .. }
                | OwnerCommand::MobileInputOutcome { .. }
                | OwnerCommand::SettleMobileInput { .. }
        ) {
            let deferred_reply = match &request.command {
                OwnerCommand::PrepareMobileInput { identity, .. } => Some((identity.clone(), true)),
                OwnerCommand::CommitMobileInput { ready } => Some((ready.identity.clone(), false)),
                _ => None,
            };
            let result = self.mobile_input_command(request.command);
            if result.is_ok() {
                if let Some((identity, preparing)) = deferred_reply {
                    if let Ok(transaction) = self.pm_wake_permits.mobile(&identity) {
                        transaction.reply_when_observed(reply, preparing);
                        return;
                    }
                }
            }
            let _ = reply.send(result);
            return;
        }
        if matches!(
            request.command,
            OwnerCommand::AgentSwitch { .. } | OwnerCommand::DriveAgentSwitch
        ) {
            let action = match request.command {
                OwnerCommand::AgentSwitch { action } => Some(*action),
                OwnerCommand::DriveAgentSwitch => None,
                _ => unreachable!(),
            };
            self.begin_agent_switch(action, reply);
            return;
        }
        if let OwnerCommand::NotifyBoardDecision {
            entry_id,
            session_id,
        } = request.command
        {
            self.notify_board_decision(entry_id, session_id, reply);
            return;
        }
        if matches!(
            &request.command,
            OwnerCommand::LaunchAgent { .. }
                | OwnerCommand::LaunchShell { .. }
                | OwnerCommand::LaunchConfiguredShell { .. }
                | OwnerCommand::RestoreSavedSession { .. }
                | OwnerCommand::ContinueWork { .. }
                | OwnerCommand::Close { .. }
                | OwnerCommand::Stop { .. }
                | OwnerCommand::ReleaseSeat { .. }
                | OwnerCommand::CloseStoppedSession { .. }
        ) {
            let issues = match &request.command {
                OwnerCommand::LaunchAgent {
                    config, metadata, ..
                } => [
                    config.linked_issue_number,
                    metadata
                        .launch_feedback_context
                        .as_ref()
                        .and_then(|feedback| feedback.scheduler_launch_binding_issue_number()),
                ],
                OwnerCommand::RestoreSavedSession {
                    expected_source, ..
                } => [expected_source.linked_issue_number, None],
                _ => [None, None],
            };
            let continuing = matches!(&request.command, OwnerCommand::ContinueWork { .. });
            for operation in self.agent_operations.values_mut() {
                if let Some(issue) = operation.pending_monitor_rejection_issue() {
                    // The matching producer is rejected after immutable replay,
                    // without invalidating the original rejection worker first.
                    if !continuing && !issues.contains(&Some(issue)) {
                        operation.current.store(false, Ordering::Release);
                    }
                }
            }
        }
        if matches!(&request.command, OwnerCommand::CheckLaunchPermission { .. }) {
            self.check_launch_permission(request.command, reply);
            return;
        }
        if matches!(&request.command, OwnerCommand::RejectMonitorLaunch { .. }) {
            self.reject_monitor_launch(request.command, reply);
            return;
        }
        if let OwnerCommand::DeliverAutonomousAnswer {
            id,
            incarnation,
            issue_number,
            delivery_id,
        } = request.command
        {
            self.deliver_owner_answer(id, incarnation, issue_number, delivery_id, reply);
            return;
        }
        if matches!(
            request.command,
            OwnerCommand::AcknowledgeMonitorLaunch { .. } | OwnerCommand::AdoptMonitorLaunch { .. }
        ) {
            self.acknowledge_owner_monitor(request.command, reply);
            return;
        }
        if let OwnerCommand::ProviderUsageSnapshot { accounts } = request.command {
            self.apply_policy_usage_snapshot(accounts);
            let _ = reply.send(Ok(json!({"ok":true})));
            return;
        }
        if matches!(
            request.command,
            OwnerCommand::LaunchShell { .. }
                | OwnerCommand::LaunchConfiguredShell { .. }
                | OwnerCommand::RestoreSavedSession { .. }
                | OwnerCommand::LaunchAgent { .. }
                | OwnerCommand::ContinueWork { .. }
        ) {
            if let Err(error) = &self.agent_registry {
                let _ = reply.send(Err(error.clone()));
                return;
            }
        }
        if matches!(request.command, OwnerCommand::LaunchConfiguredShell { .. }) {
            self.launch_configured_shell(request.command, reply);
            return;
        }
        if matches!(request.command, OwnerCommand::RestoreSavedSession { .. }) {
            self.restore_saved_session(request.command, reply);
            return;
        }
        if let OwnerCommand::CloseWork {
            work_id,
            close_kind,
        } = request.command
        {
            let live = self
                .runtimes
                .values()
                .filter_map(|runtime| {
                    runtime
                        .agent
                        .as_ref()
                        .map(|agent| agent.active.session_id.clone())
                })
                .chain(
                    self.agent_operations
                        .values()
                        .filter(|operation| operation.result.is_none())
                        .filter_map(|operation| operation.session_id.clone()),
                )
                .collect();
            self.agent_dispatch_jobs += 1;
            let sender = self.sender.clone();
            let root = self.root.clone();
            spawn_owner_worker(move || {
                let result = super::agent_dispatch::close_work_from_native(
                    &root,
                    &gwt_core::paths::gwt_sessions_dir(),
                    &work_id,
                    &close_kind,
                    &live,
                );
                let _ = sender.send(OwnerMessage::NativeWorkClosed { result, reply });
            });
            return;
        }
        if let OwnerCommand::UpdateLayout { layout } = request.command {
            self.update_owner_layout(layout, reply);
            return;
        }
        if let OwnerCommand::CloseStoppedSession {
            session_id,
            expected,
        } = request.command
        {
            self.close_stopped_owner_session(session_id, expected, reply);
            return;
        }
        if let OwnerCommand::PendingCancel { id, operation_id } = request.command {
            self.cancel_pending(id, operation_id, None, reply);
            return;
        }
        if let OwnerCommand::PendingCancelExact {
            id,
            operation_id,
            expected_request,
        } = request.command
        {
            self.cancel_pending(id, operation_id, Some(expected_request), reply);
            return;
        }
        if let OwnerCommand::ContinueWork {
            client_id,
            operation_id,
            work_id,
        } = request.command
        {
            self.continue_work(client_id, operation_id, work_id, reply);
            return;
        }
        if matches!(request.command, OwnerCommand::LaunchAgent { .. }) {
            self.launch_agent(request.command, reply);
            return;
        }
        if let OwnerCommand::LaunchShell {
            id,
            command,
            args,
            cols,
            rows,
        } = request.command
        {
            if !id
                .strip_prefix(&format!("{}::", self.project_key))
                .is_some_and(|raw| !raw.is_empty())
            {
                let _ = reply.send(Err("pane is outside the fixed project scope".into()));
                return;
            }
            if self.runtimes.contains_key(&id)
                || self.pending.contains_key(&id)
                || self.closing.contains_key(&id)
                || self
                    .retirements
                    .keys()
                    .any(|(retired_id, _)| retired_id == &id)
            {
                let _ = reply.send(Err("pane already exists".into()));
                return;
            }
            self.next_incarnation += 1;
            let incarnation = self.next_incarnation;
            self.pending.insert(id.clone(), incarnation);
            let cwd = self.root.clone();
            let send = self.sender.clone();
            spawn_owner_worker(move || {
                let config = SpawnConfig {
                    command,
                    args,
                    cols,
                    rows,
                    env: Default::default(),
                    remove_env: Vec::new(),
                    cwd: Some(cwd),
                };
                let pane = super::spawn_unbound_pane(&id, config, None, incarnation, None, false);
                if let Err(error) = send.send(OwnerMessage::Prepared {
                    id,
                    incarnation,
                    pane: pane.map(Box::new),
                    reply: Some(reply),
                    operation_id: None,
                    shell: PreparedShell::default(),
                }) {
                    if let OwnerMessage::Prepared {
                        id, pane: Ok(pane), ..
                    } = error.0
                    {
                        let _ = crate::session_finalizer::kill_and_reap(&pane.shared_pty(), &id);
                    }
                }
            });
            return;
        }
        if let OwnerCommand::AttachmentInput {
            id,
            incarnation,
            session_id,
            data,
        } = request.command
        {
            use super::events::{
                OwnerAttachmentInputOutcome as Outcome, OwnerAttachmentInputReason as Reason,
                OwnerAttachmentInputReceipt,
            };
            let mut receipt = OwnerAttachmentInputReceipt {
                tag: "attachment_input_receipt".into(),
                schema_version: 1,
                pane_id: id.clone(),
                incarnation,
                session_id: session_id.clone(),
                outcome: Outcome::NotStarted,
                reason: Some(Reason::TargetUnavailable),
                input_observation: None,
            };
            let captured = self.exact(&id, incarnation).and_then(|runtime| {
                let agent = runtime
                    .agent
                    .as_ref()
                    .filter(|agent| {
                        !session_id.is_empty()
                            && agent.active.session_id == session_id
                            && agent.current.load(Ordering::Acquire)
                    })
                    .ok_or("attachment Agent Session unavailable")?;
                let writers = self.pty_writers.read().map_err(|error| error.to_string())?;
                let entry = writers
                    .get(&id)
                    .filter(|entry| {
                        entry.current.load(Ordering::Acquire)
                            && Arc::ptr_eq(&entry.current, &runtime.current)
                            && Arc::ptr_eq(&entry.handle, &runtime.pty)
                    })
                    .cloned()
                    .ok_or("attachment physical writer unavailable")?;
                Ok((entry, agent.current.clone()))
            });
            match captured {
                Err(_) => {
                    let _ = reply
                        .send(serde_json::to_value(receipt).map_err(|error| error.to_string()));
                }
                Ok((entry, session_current)) => {
                    self.begin_policy_input(&id, &data);
                    self.input_jobs += 1;
                    let writers = self.pty_writers.clone();
                    let sender = self.sender.clone();
                    spawn_owner_worker(move || {
                        receipt.outcome = super::agent_dispatch::write_current_attachment_input(
                            &writers,
                            &id,
                            &entry,
                            &session_current,
                            &data,
                        );
                        receipt.reason = match receipt.outcome {
                            Outcome::Written => None,
                            Outcome::NotStarted => Some(Reason::WriterUnavailable),
                            Outcome::OutcomeUnknown => Some(Reason::WriteUncertain),
                        };
                        receipt.input_observation =
                            super::events::OwnerInputObservation::capture(&entry.handle);
                        let _ =
                            sender.send(OwnerMessage::AttachmentInputWritten { reply, receipt });
                    });
                }
            }
            return;
        }
        if matches!(
            request.command,
            OwnerCommand::Input { .. } | OwnerCommand::SendInput { .. }
        ) {
            let (id, incarnation, bytes, text) = match request.command {
                OwnerCommand::Input {
                    id,
                    incarnation,
                    data,
                } => (id, incarnation, Some(data), None),
                OwnerCommand::SendInput {
                    id,
                    incarnation,
                    text,
                } => (id, incarnation, None, Some(text)),
                _ => unreachable!(),
            };
            match self.current_writer(&id, incarnation) {
                Err(error) => {
                    let _ = reply.send(Err(error));
                }
                // Keys from the terminal itself answer the question.
                Ok(_) if text.is_some() && self.choice_is_open(&id) => {
                    let input = accounts::InputCapture {
                        id,
                        incarnation,
                        bytes: text.expect("typed input").into_bytes(),
                        typed: true,
                        started: std::time::Instant::now(),
                        began: false,
                    };
                    let refused = super::events::QUESTION_ON_SCREEN;
                    if let Some((reply, _)) = self.keep_words_at_a_menu(reply, refused, input) {
                        let _ = reply.send(Err(refused.into()));
                    }
                }
                Ok(entry) => {
                    let mut started = std::time::Instant::now();
                    let question = self.question_on_screen(&id);
                    self.account_input_started(&id, incarnation);
                    // The pointer passing over a pane or its focus changing is
                    // not a person answering, resuming or taking over.
                    let reported = bytes
                        .as_deref()
                        .is_some_and(gwt_terminal::pty::is_terminal_report);
                    if !reported {
                        self.begin_policy_input(
                            &id,
                            bytes
                                .as_deref()
                                .unwrap_or_else(|| text.as_deref().unwrap_or_default().as_bytes()),
                        );
                    }
                    self.input_jobs += 1;
                    let writers = self.pty_writers.clone();
                    let sender = self.sender.clone();
                    spawn_owner_worker(move || {
                        // Issue #7701: human input outranks an unconfirmed wake.
                        let release = || {
                            if let Err(error) = super::pm_delivery::release_retained_wake(
                                &entry,
                                None,
                                super::pm_delivery::RetainedWakeRelease::HumanInput,
                                std::time::Instant::now(),
                            ) {
                                tracing::warn!(%error, "PM wake input retention was not released");
                            }
                        };
                        if !reported {
                            release();
                        }
                        let reached = std::cell::Cell::default();
                        let result = match bytes.as_deref() {
                            Some(bytes) => super::agent_dispatch::write_current_raw_input(
                                &writers, &id, &entry, bytes,
                            ),
                            None => {
                                let (result, last) = write_words(
                                    || {
                                        super::agent_dispatch::write_current_pane_input_noting(
                                            &writers,
                                            &id,
                                            &entry,
                                            text.as_deref().expect("typed input"),
                                            None,
                                            &reached,
                                        )
                                    },
                                    || {
                                        release();
                                        question()
                                    },
                                    || reached.get() != super::agent_dispatch::Reached::Nothing,
                                );
                                started = last;
                                // Without bracketed paste the tool took the lines
                                // of it before the last Enter was refused.
                                let is_begun =
                                    reached.get() == super::agent_dispatch::Reached::Agent;
                                result.map_err(|error| {
                                    use gwt_terminal::submit::{
                                        ENTER_IS_NOT_FOR_THE_TEXT, WORDS_WAIT,
                                    };
                                    let is_refused = [ENTER_IS_NOT_FOR_THE_TEXT, WORDS_WAIT]
                                        .iter()
                                        .any(|why| error.contains(why));
                                    if is_begun && is_refused {
                                        super::events::ONLY_A_PART_WENT.into()
                                    } else {
                                        error
                                    }
                                })
                            }
                        };
                        let result = result
                            .map(|()| super::events::OwnerInputObservation::capture(&entry.handle));
                        let typed = bytes.is_none();
                        let bytes =
                            bytes.unwrap_or_else(|| text.expect("typed input").into_bytes());
                        let input = Some(accounts::InputCapture {
                            id,
                            incarnation,
                            bytes,
                            typed,
                            started,
                            began: reached.get() == super::agent_dispatch::Reached::Agent,
                        });
                        let _ = sender.send(OwnerMessage::InputWritten {
                            reply,
                            result,
                            input,
                        });
                    });
                }
            }
            return;
        }
        if let OwnerCommand::AnswerQuestion {
            id,
            incarnation,
            asking,
            answers,
        } = request.command
        {
            self.answer_question(id, incarnation, asking, answers, reply);
            return;
        }
        if let OwnerCommand::CancelPmWake {
            id,
            incarnation,
            host_instance_id,
            operation_id,
        } = &request.command
        {
            let result = if host_instance_id != &self.host_instance_id {
                Err("PM wake owner identity changed".into())
            } else {
                self.exact(id, *incarnation)
                    .map(|_| ())
                    .and_then(|()| self.pm_wake_permits.cancel(operation_id, id, *incarnation))
            };
            let _ = reply.send(result.map(|()| json!({"ok":true})));
            return;
        }
        if let OwnerCommand::PmWakeInput {
            id,
            incarnation,
            host_instance_id,
            delivery,
        } = request.command
        {
            let captured = (|| {
                if host_instance_id != self.host_instance_id {
                    return Err("PM wake owner identity changed".into());
                }
                let runtime = self.exact(&id, incarnation)?;
                let writers = self.pty_writers.read().map_err(|error| error.to_string())?;
                let entry = writers
                    .get(&id)
                    .filter(|entry| {
                        Arc::ptr_eq(&entry.current, &runtime.current)
                            && Arc::ptr_eq(&entry.handle, &runtime.pty)
                    })
                    .cloned()
                    .ok_or("PM wake has no current physical writer")?;
                drop(writers);
                let session = runtime
                    .agent
                    .as_ref()
                    .map(|agent| agent.active.session_id.clone());
                let pane = runtime.pane.clone();
                let output_seq = pane.lock().map_err(|error| error.to_string())?.output_seq();
                let permit =
                    self.pm_wake_permits
                        .start(&delivery.operation_id, &id, incarnation)?;
                Ok::<_, String>((entry, permit, session, pane, output_seq))
            })();
            match captured {
                Err(error) => {
                    let _ = reply.send(Err(error));
                }
                Ok((entry, permit, session, pane, output_seq)) => {
                    let started = std::time::Instant::now();
                    self.account_input_started(&id, incarnation);
                    self.input_jobs += 1;
                    let writers = self.pty_writers.clone();
                    let root = self.root.clone();
                    let sessions_dir = gwt_core::paths::gwt_sessions_dir();
                    let sender = self.sender.clone();
                    spawn_owner_worker(move || {
                        let result = super::pm_delivery::deliver_pm_wake(
                            &root,
                            &id,
                            &entry,
                            &writers,
                            &delivery,
                            &permit,
                            (
                                &sessions_dir,
                                session.as_deref(),
                                incarnation,
                                &pane,
                                output_seq,
                            ),
                        );
                        // Issue #7694 AC-4: the delivery clock a stalled wake
                        // is measured against, stamped where the commit happens.
                        if matches!(result, Ok(super::pm_delivery::PmWakeWrite::Injected)) {
                            let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds();
                            if let Err(error) =
                                crate::pm_registry::record_pm_wake_delivered(&root, &now)
                            {
                                tracing::warn!(%error, "PM wake delivery time could not be saved");
                            }
                        }
                        let facts = json!({
                            "input_observation":
                                super::events::OwnerInputObservation::capture(&entry.handle),
                            "runtime_busy": session.as_deref().map(|session| {
                                super::pm_delivery::pm_wake_runtime_is_busy(
                                    &gwt_agent::runtime_state_path(&sessions_dir, session),
                                    incarnation,
                                )
                            }),
                        });
                        let _ = sender.send(OwnerMessage::PmWakeWritten {
                            operation_id: delivery.operation_id,
                            facts,
                            reply,
                            result,
                            input: (id, incarnation, delivery.prompt, started),
                        });
                    });
                }
            }
            return;
        }
        let explicit_stop = matches!(&request.command, OwnerCommand::Stop { .. });
        let result = match request.command {
            OwnerCommand::PromoteStandalone => {
                self.gui_presence.promote();
                super::quit_note::served();
                self.residency.send_replace(ResidencySnapshot {
                    startup_intent: self.gui_presence.intent(),
                    exit_started: false,
                });
                Ok(json!({"startup_intent":self.gui_presence.intent()}))
            }
            OwnerCommand::Health => {
                let initialization_error = self
                    .shared_registry_initialization
                    .as_ref()
                    .and_then(|result| result.as_ref().err());
                let health = json!({"terminal_window_only_shells":true,"mobile_input_permit_version":super::events::MOBILE_INPUT_PERMIT_PROTOCOL_VERSION,"startup_intent":self.gui_presence.intent(),"gui_presence_count":self.gui_presence.count(),"pid":std::process::id(),"host_started_at":crate::process::host_process_start_time(std::process::id()),"host_instance_id":self.host_instance_id,"project_key":self.project_key,"panes":self.runtimes.len(),"pending_transport":self.pending_transport.len(),"draining":self.stopping,"reconciliation_retry_pending":self.reconciliation.retry_at.is_some(),"reconciliation_needs_human":self.reconciliation.needs_human,"reconciliation_required":self.retirements.values().any(Option::is_some)||self.agent_registry.is_err()||initialization_error.is_some(),"agent_registry_initialization_error":initialization_error,"reconciliation":self.retirements.iter().filter_map(|((id,incarnation),captured)| captured.as_ref().map(|_| json!({"id":id,"incarnation":incarnation}))).collect::<Vec<_>>(),"previous_shutdown_retirements":self.previous_shutdown_retirements});
                #[cfg(any(test, feature = "test-gh-guard"))]
                let health = {
                    let mut health = health;
                    health["test_pty_writers"] = json!(self
                        .pty_writers
                        .read()
                        .map(|writers| writers.len())
                        .unwrap_or(usize::MAX));
                    health
                };
                Ok(health)
            }
            OwnerCommand::ListPanes => Ok(json!({
                "panes":self.runtimes.iter().filter_map(|(id,runtime)| self.pane_snapshot(id,runtime.incarnation).ok()).collect::<Vec<_>>(),
                "ended":self.ended,
                "canonical_rows":self.registry_projection,
                "pending":self.pending.iter().map(|(id,incarnation)| json!({"id":id,"incarnation":incarnation})).collect::<Vec<_>>(),
                "closing":self.closing.iter().map(|(id,closing)| json!({"id":id,"incarnation":closing.incarnation})).collect::<Vec<_>>(),
                "reconciliation":self.retirements.keys().map(|(id,incarnation)| json!({"id":id,"incarnation":incarnation})).collect::<Vec<_>>(),
            })),

            OwnerCommand::ReleaseSeat { id, incarnation } => {
                // The decision was made outside. Work that began meanwhile wins.
                // A temporary worktree ends with its process, so it is refused.
                let without_work = self.runtimes.get(&id).is_some_and(|runtime| {
                    runtime.incarnation == incarnation
                        && runtime.agent.as_ref().is_some_and(|agent| {
                            !crate::worktree_form::is_ephemeral_worktree_path(
                                &agent.active.worktree_path,
                            )
                        })
                        && !runtime_uses_pm_worktree(runtime)
                        && Self::runtime_status(runtime) == WindowProcessStatus::Idle
                        && !runtime.pty.has_unsent_user_input()
                });
                match self.runtimes.remove(&id) {
                    Some(runtime) if without_work => {
                        self.cancel_account_switch_request(&id, incarnation);
                        self.start_close(id, runtime, CloseCause::SeatRelease, reply);
                        return;
                    }
                    Some(runtime) => {
                        self.runtimes.insert(id, runtime);
                        Err("the seat is in use again".into())
                    }
                    None => Err("pane incarnation mismatch".into()),
                }
            }
            OwnerCommand::Close { id, incarnation } | OwnerCommand::Stop { id, incarnation } => {
                self.cancel_account_switch_request(&id, incarnation);
                if self
                    .closing
                    .get(&id)
                    .is_some_and(|closing| closing.incarnation == incarnation)
                {
                    if explicit_stop {
                        self.close_replies
                            .entry((id, incarnation))
                            .or_default()
                            .push(reply);
                    } else {
                        // A stop or diagnostic exit can retire the exact PTY
                        // while leaving its workspace row for Close to remove.
                        let (completed, receive) = oneshot::channel();
                        self.close_replies
                            .entry((id.clone(), incarnation))
                            .or_default()
                            .push(completed);
                        let sender = self.sender.clone();
                        self.input_jobs += 1;
                        spawn_owner_worker(move || {
                            let result = receive.blocking_recv().unwrap_or_else(|_| {
                                Err("owner stopped before close acknowledgement".into())
                            });
                            let _ = sender.send(OwnerMessage::CloseAfterRuntimeExit {
                                id,
                                incarnation,
                                result,
                                reply,
                            });
                        });
                    }
                    return;
                }
                if let Some(captured) = self
                    .retirements
                    .get_mut(&(id.clone(), incarnation))
                    .and_then(Option::take)
                {
                    match captured {
                        Retirement::Runtime { runtime, cause } => {
                            self.retirements.remove(&(id.clone(), incarnation));
                            let cause =
                                if !explicit_stop && cause.permits_retained_row_close(&runtime) {
                                    CloseCause::ExplicitClose
                                } else {
                                    cause
                                };
                            self.start_close(id, *runtime, cause, reply);
                        }
                        captured => {
                            self.start_retirement(id, incarnation, captured, Some(reply), None)
                        }
                    }
                    return;
                }
                if !self
                    .runtimes
                    .get(&id)
                    .is_some_and(|runtime| runtime.incarnation == incarnation)
                {
                    if !explicit_stop {
                        if let Some(capture) = self.stopped_window_close_capture(&id, incarnation) {
                            self.start_retirement(
                                id,
                                incarnation,
                                Retirement::StoppedWindow(Box::new(capture)),
                                Some(reply),
                                None,
                            );
                            return;
                        }
                    }
                    Err("pane incarnation mismatch".into())
                } else {
                    let runtime = self.runtimes.remove(&id).expect("validated exact pane");
                    let cause = if explicit_stop {
                        CloseCause::ExplicitStop
                    } else {
                        CloseCause::ExplicitClose
                    };
                    self.start_close(id, runtime, cause, reply);
                    return;
                }
            }
            // The page lays a pane out anew as it stops. A pane that is going, or
            // gone, has no size left to change, and nobody is to be told so.
            OwnerCommand::Resize { id, .. }
                if !self.runtimes.contains_key(&id) || self.closing.contains_key(&id) =>
            {
                Ok(json!({"ok":true}))
            }
            OwnerCommand::Resize {
                id,
                incarnation,
                cols,
                rows,
            } => self
                .exact(&id, incarnation)
                .and_then(|runtime| {
                    runtime
                        .pane
                        .lock()
                        .map_err(|e| e.to_string())?
                        .resize(cols, rows)
                        .map_err(|e| e.to_string())
                })
                .map(|_| json!({"ok":true})),
            OwnerCommand::Snapshot { id, incarnation } => self.pane_snapshot(&id, incarnation),
            OwnerCommand::SwitchExecutionAccount {
                id,
                incarnation,
                deleted_account_id,
                to_account_id,
            } => self
                .request_account_switch(
                    &id,
                    incarnation,
                    deleted_account_id.as_deref(),
                    to_account_id,
                )
                .map(|()| json!({"ok":true})),

            OwnerCommand::InvalidateProjectObservation { .. }
            | OwnerCommand::ProjectExecutionChoose { .. }
            | OwnerCommand::ProjectExecutionStatus { .. }
            | OwnerCommand::AgentSwitch { .. }
            | OwnerCommand::DriveAgentSwitch
            | OwnerCommand::DeliverAutonomousAnswer { .. }
            | OwnerCommand::RejectMonitorLaunch { .. }
            | OwnerCommand::CheckLaunchPermission { .. }
            | OwnerCommand::NotifyBoardDecision { .. }
            | OwnerCommand::AcknowledgeMonitorLaunch { .. }
            | OwnerCommand::AdoptMonitorLaunch { .. }
            | OwnerCommand::ProviderUsageSnapshot { .. }
            | OwnerCommand::UpdateLayout { .. }
            | OwnerCommand::CloseWork { .. }
            | OwnerCommand::CloseStoppedSession { .. }
            | OwnerCommand::LaunchShell { .. }
            | OwnerCommand::LaunchConfiguredShell { .. }
            | OwnerCommand::RestoreSavedSession { .. }
            | OwnerCommand::LaunchAgent { .. }
            | OwnerCommand::Input { .. }
            | OwnerCommand::AttachmentInput { .. }
            | OwnerCommand::PrepareMobileInput { .. }
            | OwnerCommand::CommitMobileInput { .. }
            | OwnerCommand::CancelMobileInput { .. }
            | OwnerCommand::MobileInputOutcome { .. }
            | OwnerCommand::SettleMobileInput { .. }
            | OwnerCommand::SendInput { .. }
            | OwnerCommand::AnswerQuestion { .. }
            | OwnerCommand::PmWakeInput { .. }
            | OwnerCommand::CancelPmWake { .. }
            | OwnerCommand::PendingCancel { .. }
            | OwnerCommand::PendingCancelExact { .. }
            | OwnerCommand::WithFirstMessage { .. }
            | OwnerCommand::ContinueWork { .. } => unreachable!(),
        };
        let _ = reply.send(result);
    }

    fn current_writer(
        &self,
        id: &str,
        incarnation: u64,
    ) -> Result<Arc<super::agent_dispatch::PtyWriterEntry>, String> {
        let runtime = self.exact(id, incarnation)?;
        let writers = self.pty_writers.read().map_err(|error| error.to_string())?;
        writers
            .get(id)
            .filter(|entry| {
                entry.current.load(Ordering::Acquire)
                    && Arc::ptr_eq(&entry.current, &runtime.current)
                    && Arc::ptr_eq(&entry.handle, &runtime.pty)
            })
            .cloned()
            .ok_or_else(|| "pane has no current physical writer".into())
    }

    /// What a person chose on the page goes into the menu that the tool shows,
    /// key by key (task-conversation-screen FR-089).
    fn answer_question(
        &mut self,
        id: String,
        incarnation: u64,
        asking: String,
        answers: Vec<super::agent_question::QuestionAnswer>,
        reply: oneshot::Sender<OwnerReply>,
    ) {
        // Only the tool's own question, never a permission or a sign-in.
        let captured = self.current_writer(&id, incarnation).and_then(|entry| {
            let runtime = self.exact(&id, incarnation)?;
            if !runtime
                .policy
                .approval
                .is_some_and(|prompt| prompt.question)
            {
                return Err("This agent does not wait for an answer any more.".into());
            }
            let agent = runtime.agent.as_ref().ok_or("This is no agent.")?;
            let session = agent.active.session_id.clone();
            Ok((entry, runtime.pane.clone(), session))
        });
        let (entry, pane, session) = match captured {
            Ok(captured) => captured,
            Err(error) => {
                let _ = reply.send(Err(error));
                return;
            }
        };
        let started = std::time::Instant::now();
        self.account_input_started(&id, incarnation);
        self.begin_policy_input(&id, b"\r");
        self.input_jobs += 1;
        let writers = self.pty_writers.clone();
        let sender = self.sender.clone();
        spawn_owner_worker(move || {
            let mut began = false;
            // Two questions can have the same words.
            let result = super::agent_question::is_asking(&session, &asking)
                .and_then(|()| {
                    super::agent_question::Keyboard {
                        screen: &|| pane.lock().ok().map(|pane| pane.screen().contents()),
                        write: &mut |keys| {
                            super::agent_dispatch::write_current_raw_input(
                                &writers, &id, &entry, keys,
                            )?;
                            began = true;
                            Ok(())
                        },
                        patience: super::agent_question::PATIENCE,
                    }
                    .answer(&answers)
                })
                .map(|()| super::events::OwnerInputObservation::capture(&entry.handle));
            let _ = sender.send(OwnerMessage::InputWritten {
                reply,
                result,
                input: Some(accounts::InputCapture {
                    id,
                    incarnation,
                    bytes: b"\r".to_vec(),
                    typed: false,
                    started,
                    began,
                }),
            });
        });
    }

    fn mobile_input_command(&mut self, command: OwnerCommand) -> OwnerReply {
        use super::events::OwnerMobileInputIdentity;
        let check_owner = |identity: &OwnerMobileInputIdentity| {
            if identity.host_instance_id != self.host_instance_id
                || !identity.id.starts_with(&format!("{}::", self.project_key))
            {
                return Err("native mobile input owner identity changed".to_string());
            }
            Ok(())
        };
        match command {
            OwnerCommand::PrepareMobileInput { identity, data } => {
                use sha2::{Digest, Sha256};
                check_owner(&identity)?;
                if self.stopping || hex::encode(Sha256::digest(&data)) != identity.data_sha256 {
                    return Err("native mobile input preparation is unavailable".into());
                }
                let runtime = self.exact(&identity.id, identity.incarnation)?;
                if runtime.agent.as_ref().map(|agent| &agent.active.session_id)
                    != identity.session_id.as_ref()
                {
                    return Err("native mobile input Session changed".into());
                }
                let entry = self
                    .pty_writers
                    .read()
                    .map_err(|error| error.to_string())?
                    .get(&identity.id)
                    .filter(|entry| {
                        Arc::ptr_eq(&entry.current, &runtime.current)
                            && Arc::ptr_eq(&entry.handle, &runtime.pty)
                            && entry.current.load(Ordering::Acquire)
                    })
                    .cloned()
                    .ok_or("native mobile input has no current physical writer")?;
                let (transaction, created) = self.pm_wake_permits.prepare_mobile(&identity)?;
                if created {
                    self.input_jobs += 1;
                    let transaction = transaction.clone();
                    let sender = self.sender.clone();
                    spawn_owner_worker(move || {
                        let mut attempted = false;
                        let mut started = std::time::Instant::now();
                        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            // Issue #7701: human mobile input outranks an unconfirmed wake.
                            if !gwt_terminal::pty::is_terminal_report(&data) {
                                super::pm_delivery::release_retained_wake(
                                    &entry,
                                    None,
                                    super::pm_delivery::RetainedWakeRelease::HumanInput,
                                    std::time::Instant::now(),
                                )?;
                            }
                            let reservation = entry
                                .handle
                                .reserve_input_transaction()
                                .map_err(|error| error.to_string())?;
                            reservation
                                .write_ordinary_input_authorized(&data, |commit| {
                                    let refused = |details| {
                                        gwt_terminal::TerminalError::PtyIoError { details }
                                    };
                                    transaction.wait_for_commit().map_err(refused)?;
                                    if !entry.current.load(Ordering::Acquire)
                                        || !transaction.can_write()
                                    {
                                        return Err(refused(
                                            "native prepared input is no longer current".into(),
                                        ));
                                    }
                                    transaction.accept_native().map_err(refused)?;
                                    commit(&mut || {
                                        attempted = true;
                                        started = std::time::Instant::now();
                                    })
                                })
                                .map_err(|error| error.to_string())
                            // Reservation Drop releases the physical writer before completion.
                        }))
                        .unwrap_or_else(|_| Err("native prepared input worker panicked".into()));
                        let observation =
                            super::events::OwnerInputObservation::capture(&entry.handle);
                        let _ = sender.send(OwnerMessage::MobileInputWritten {
                            identity,
                            data,
                            transaction,
                            attempted,
                            result,
                            observation,
                            started,
                        });
                    });
                }
                serde_json::to_value(transaction.outcome()?).map_err(|error| error.to_string())
            }
            OwnerCommand::CommitMobileInput { ready } => {
                check_owner(&ready.identity)?;
                let transaction = self.pm_wake_permits.mobile(&ready.identity)?;
                let current = self
                    .exact(&ready.identity.id, ready.identity.incarnation)
                    .is_ok_and(|runtime| {
                        runtime.agent.as_ref().map(|agent| &agent.active.session_id)
                            == ready.identity.session_id.as_ref()
                    });
                if self.stopping || !current {
                    self.pm_wake_permits.cancel_mobile(&ready.identity)?;
                    return Err("native prepared input Session or pane changed".into());
                }
                transaction.commit(&ready)?;
                serde_json::to_value(transaction.outcome()?).map_err(|error| error.to_string())
            }
            OwnerCommand::CancelMobileInput { identity } => {
                check_owner(&identity)?;
                serde_json::to_value(self.pm_wake_permits.cancel_mobile(&identity)?)
                    .map_err(|error| error.to_string())
            }
            OwnerCommand::MobileInputOutcome { identity } => {
                check_owner(&identity)?;
                serde_json::to_value(self.pm_wake_permits.mobile(&identity)?.outcome()?)
                    .map_err(|error| error.to_string())
            }
            OwnerCommand::SettleMobileInput { ready } => {
                check_owner(&ready.identity)?;
                self.pm_wake_permits.settle_mobile(&ready)?;
                Ok(json!({"ok":true}))
            }
            _ => unreachable!("private mobile transaction command"),
        }
    }
    fn pane_snapshot(&self, id: &str, incarnation: u64) -> OwnerReply {
        self.runtimes.get(id).filter(|runtime| runtime.incarnation == incarnation)
            .ok_or_else(|| "pane incarnation mismatch".to_string()).and_then(|runtime| {
            let pane = runtime.pane.lock().map_err(|error| error.to_string())?;
            let agent = runtime.agent.as_ref();
            let (rows, cols) = pane.screen().size();
            // Words from before say nothing of an agent that is there. How one
            // ended is the last that it said.
            let ended = runtime.pending_exit.is_some() || pane.last_exit().is_some();
            let detail = if ended { &runtime.detail } else { &runtime.told };
            Ok(json!({
                "id":id, "incarnation":incarnation, "grid":(cols, rows), "screen":pane.screen().contents(),
                "screen_ansi":pane.snapshot_bytes(), "screen_seq":pane.output_seq(), "seq":pane.output_seq(),
                "has_unsent_user_input":pane.has_unsent_user_input(),
                "input_observation":super::events::OwnerInputObservation::capture(&runtime.pty),
                "child_pid":runtime.pty.process_id(), "started_at_ms":runtime.started_at_ms,
                "raw_status":runtime.pty_status, "status":Self::runtime_status(runtime), "detail":detail,
                "last_output_at":runtime.last_output_at,
                "exit_confirmed":pane.last_exit().is_some(), "exit_code":pane.last_exit().map(|exit| exit.exit_code),
                "session_id":agent.map(|agent| &agent.active.session_id),
                "agent_id":agent.map(|agent| &agent.active.agent_id),
                "agent_name":agent.and_then(|agent| agent.snapshot.agent_name.as_deref()),
                "display_name":agent.map(|agent| &agent.active.display_name),
                "purpose_title":agent.and_then(|agent| agent.purpose_title.as_deref()),
                "branch":agent.map(|agent| &agent.active.branch_name),
                "runtime_target":agent.map(|agent| &agent.active.runtime_target),
                "worktree_path":agent.map(|agent| &agent.active.worktree_path),
                "closing":self.closing.get(id).is_some_and(|closing| closing.incarnation == incarnation),
            }))
        })
    }
    /// Read-only retry evidence; the ordinary preparation/claim path still
    /// reacquires its canonical leases before any subsequent launch mutation.
    fn manual_retry_preparation_is_exact(
        sessions: &Path,
        stopped: &gwt_agent::SessionExecutionIdentity,
        operation_id: &str,
    ) -> Result<bool, String> {
        use crate::cli::execution_state as execution;
        let owner = execution::ExecutionOwnerKey {
            kind: match stopped.execution_binding.owner_kind.as_str() {
                "issue" => execution::ExecutionOwnerKind::Issue,
                "spec" => execution::ExecutionOwnerKind::Spec,
                _ => return Err("manual retry source owner is not canonical".into()),
            },
            number: stopped.execution_binding.owner_number,
        };
        if !matches!(
            execution::classify_exact_session_runtime(sessions, stopped)
                .map_err(|error| error.to_string())?,
            execution::ExactSessionRuntimeDisposition::Terminal(_)
        ) {
            return Err("manual retry source has no exact terminal runtime proof".into());
        }
        let attempt = execution::continuation_attempt_for_operation(
            &stopped.worktree_path,
            owner,
            operation_id,
        )
        .map_err(|error| error.to_string())?;
        let current = execution::current_execution_binding(&stopped.worktree_path, owner)
            .map_err(|error| error.to_string())?
            .ok_or("manual retry has no current execution binding")?;
        let prepared = if let Some(attempt) = attempt {
            if attempt.status != execution::ContinuationAttemptStatus::Prepared
                || attempt.predecessor.generation_id
                    != stopped.execution_binding.identity.generation_id
                || attempt.predecessor_generation_content_hash != current.ledger_head_hash
                || attempt.request.initial_session_id
                    != super::continuation::manual_successor_stable_component(
                        "manual-successor",
                        operation_id,
                    )
            {
                return Err("manual retry no longer has its exact Prepared operation".into());
            }
            let binding = execution::prepared_successor_execution_binding(
                &stopped.worktree_path,
                owner,
                &attempt.request,
            )
            .map_err(|error| error.to_string())?;
            match gwt_agent::inspect_session_path(
                &sessions.join(format!("{}.toml", attempt.request.initial_session_id)),
            ) {
                gwt_agent::SessionPathState::Missing => {}
                gwt_agent::SessionPathState::Present(candidate) => {
                    let identity = gwt_agent::SessionExecutionIdentity::from_session(&candidate)
                        .map_err(|error| error.to_string())?
                        .ok_or("manual retry candidate is unbound")?;
                    let recovery =
                        crate::session_launch::recovery::durable_launch_recovery_session_identity(
                            sessions,
                            &candidate.id,
                        )?;
                    if recovery.as_ref() != Some(&identity)
                        || identity.execution_binding.identity != binding
                        || !matches!(
                            execution::classify_exact_session_runtime(sessions, &identity)
                                .map_err(|error| error.to_string())?,
                            execution::ExactSessionRuntimeDisposition::Absent
                        )
                    {
                        return Err("manual retry candidate changed or has runtime evidence".into());
                    }
                }
                gwt_agent::SessionPathState::Error(error) => return Err(error.to_string()),
            }
            true
        } else {
            false
        };
        let expected = &stopped.execution_binding.identity;
        let projection = execution::load(&stopped.worktree_path)
            .map_err(|error| error.to_string())?
            .ok_or("manual retry has no current execution projection")?;
        if current.generation_id != expected.generation_id
            || current.binding_id != expected.binding_id
            || (!prepared && current != *expected)
            || projection.owner_kind != owner.kind
            || projection.owner_number != owner.number
            || projection.primary_session_id != stopped.session_id
        {
            return Err(
                "manual retry predecessor is no longer the current generation and Session binding"
                    .into(),
            );
        }
        let exact = execution::with_current_runtime_cleanup_session_execution_identity_lease(
            sessions,
            stopped,
            || {
                let source = gwt_agent::Session::load(
                    &sessions.join(format!("{}.toml", stopped.session_id)),
                )?;
                if source.status != gwt_agent::AgentStatus::Stopped
                    || gwt_agent::read_session_active_launch_handshake_under_lease(
                        sessions, stopped,
                    )?
                    .is_some()
                {
                    return Ok(false);
                }
                Ok(prepared
                    || gwt_agent::read_session_manual_handoff_under_lease(sessions, stopped)?
                        .is_some())
            },
        )
        .map_err(|error| error.to_string())?
        .transpose()
        .map_err(|error: std::io::Error| error.to_string())?;
        if exact != Some(true) {
            return Err("manual retry source authority changed after its exact stop".into());
        }
        Ok(prepared)
    }

    fn cancel_pending(
        &mut self,
        id: String,
        operation_id: String,
        expected_request: Option<serde_json::Value>,
        reply: oneshot::Sender<OwnerReply>,
    ) {
        if let Some(expected) = expected_request.as_ref() {
            let identity = serde_json::from_value::<OwnerCommand>(expected.clone())
                .ok()
                .and_then(|command| match command {
                    OwnerCommand::LaunchAgent {
                        id, operation_id, ..
                    }
                    | OwnerCommand::LaunchConfiguredShell {
                        id, operation_id, ..
                    }
                    | OwnerCommand::RestoreSavedSession {
                        id, operation_id, ..
                    } => Some((id, operation_id)),
                    _ => None,
                });
            if identity
                .as_ref()
                .is_none_or(|(expected_id, expected_operation)| {
                    expected_id != &id || expected_operation != &operation_id
                })
                || operation_id.trim().is_empty()
                || !id
                    .strip_prefix(&format!("{}::", self.project_key))
                    .is_some_and(|raw| !raw.is_empty())
            {
                let _ = reply.send(Err(
                    "exact cancellation requires its original fixed-project launch request".into(),
                ));
                return;
            }
        }
        let Some(operation) = self.agent_operations.get_mut(&operation_id) else {
            // Cancel may arrive over HTTP before the corresponding LaunchAgent.
            // Keep the exact command in this same operation-cache tombstone.
            // A later different payload cannot inherit its cancellation proof.
            self.agent_operations.insert(
                operation_id.clone(),
                AgentOperation {
                    pane_create_timer: None,
                    session_id: None,
                    early_events: VecDeque::new(),
                    request: expected_request.unwrap_or(serde_json::Value::Null),
                    id: id.clone(),
                    incarnation: 0,
                    current: Arc::new(AtomicBool::new(false)),
                    replies: Vec::new(),
                    cancel_replies: Vec::new(),
                    cancellation_cleaned: true,
                    stale_monitor_cleanup: None,
                    manual_predecessor_stopped: None,
                    retained_manual_failure: None,
                    pending_continue: None,
                    failed_session: None,
                    result: Some(Err("launch cancelled before owner admission".into())),
                },
            );
            let _ = reply.send(Ok(
                json!({"cancelled":true,"id":id,"operation_id":operation_id}),
            ));
            return;
        };
        if expected_request
            .as_ref()
            .is_some_and(|expected| operation.request != *expected)
        {
            // Another immutable command owns this key. This caller has no
            // candidate here to drain, including when the old entry is legacy Null.
            let _ = reply.send(Ok(json!({
                "cancelled":false, "request_matches":false,
                "id":id, "operation_id":operation_id,
            })));
            return;
        }
        if operation.id != id {
            let _ = reply.send(Err("operation identity belongs to another pane".into()));
            return;
        }
        let repairing = self.runtimes.get(&id).is_some_and(|runtime| {
            runtime.incarnation == operation.incarnation
                && Arc::ptr_eq(&runtime.current, &operation.current)
                && runtime
                    .agent
                    .as_ref()
                    .is_some_and(|agent| agent.binding_repair_inflight)
        });
        if !repairing {
            operation.current.store(false, Ordering::Release);
            operation.retained_manual_failure = None;
        }
        if operation.result.is_none() {
            operation.cancel_replies.push(reply);
            return;
        }
        if operation.cancellation_cleaned {
            let _ = reply.send(Ok(
                json!({"cancelled":true,"id":id,"operation_id":operation_id}),
            ));
            return;
        }
        if let Some(cleanup) = operation.stale_monitor_cleanup.clone() {
            let in_flight = !operation.cancel_replies.is_empty();
            operation.cancel_replies.push(reply);
            if !in_flight {
                self.agent_dispatch_jobs += 1;
                let sender = self.sender.clone();
                spawn_owner_worker(move || {
                    let cleanup = cleanup.finish(&AtomicBool::new(true)).map(|_| json!({}));
                    let _ = sender.send(OwnerMessage::ProcessLaunchFailed {
                        operation_id,
                        detail: super::installation::SCHEDULER_SPAWN_ADMISSION_STALE.into(),
                        cleanup,
                    });
                });
            }
            return;
        }
        if operation.failed_session.is_some() {
            let in_flight = !operation.cancel_replies.is_empty();
            operation.cancel_replies.push(reply);
            if !in_flight {
                self.close_failed_manual_launch(&operation_id);
            }
            return;
        }
        let incarnation = operation.incarnation;
        if self
            .runtimes
            .get(&id)
            .is_some_and(|runtime| runtime.incarnation == incarnation)
            || self
                .closing
                .get(&id)
                .is_some_and(|closing| closing.incarnation == incarnation)
            || self.retirements.contains_key(&(id.clone(), incarnation))
        {
            self.request(
                OwnerRequest {
                    project_key: self.project_key.clone(),
                    command: OwnerCommand::Close { id, incarnation },
                },
                reply,
            );
        } else {
            let _ = reply.send(Err(
                "cancelled launch cleanup requires exact reconciliation".into(),
            ));
        }
    }
    fn continue_work(
        &mut self,
        client_id: String,
        operation_id: String,
        work_id: String,
        reply: oneshot::Sender<OwnerReply>,
    ) {
        use super::continuation::{
            ContinueWorkInput, ContinueWorkPane, ContinueWorkPending, ContinueWorkView,
        };
        let panes: Vec<_> = self
            .runtimes
            .iter()
            .filter_map(|(id, runtime)| {
                let agent = runtime.agent.as_ref()?;
                Some(ContinueWorkPane {
                    id,
                    active: &agent.active,
                    token: agent.capability_token.as_deref(),
                    live: !self.closing.contains_key(id)
                        && !matches!(
                            Self::runtime_status(runtime),
                            crate::WindowProcessStatus::Stopped | crate::WindowProcessStatus::Error
                        ),
                })
            })
            .collect();
        let pending: Vec<_> = self
            .runtimes
            .iter()
            .filter_map(|(id, runtime)| {
                Some(ContinueWorkPending {
                    id,
                    pending: runtime.agent.as_ref()?.pending_continue.as_ref()?,
                })
            })
            .chain(
                self.agent_operations
                    .values()
                    .filter(|operation| operation.result.is_none())
                    .filter_map(|operation| {
                        Some(ContinueWorkPending {
                            id: &operation.id,
                            pending: operation.pending_continue.as_ref()?,
                        })
                    }),
            )
            .collect();
        let profile = gwt_core::paths::gwt_config_path();
        let is_git = !matches!(
            gwt_git::detect_repo_type(&self.root),
            gwt_git::RepoType::NonRepo
        );
        let action = super::continuation::coordinate_continue_work_with_monitor_rejection_guard(
            ContinueWorkInput {
                project_root: &self.root,
                sessions_dir: &gwt_core::paths::gwt_sessions_dir(),
                profile_config_path: Some(&profile),
                is_git,
                migration_pending: false,
                client_id: &client_id,
                operation_id: &operation_id,
                work_id: &work_id,
            },
            ContinueWorkView {
                panes: &panes,
                pending: &pending,
                outcomes: &self.continue_work_outcomes,
                issuer: Some(&self.issuer),
            },
            |owner, worktree_path, branch, source_session_id| {
                self.agent_operations.values().any(|operation| {
                    operation.pending_monitor_rejection_matches_source(
                        owner,
                        worktree_path,
                        branch,
                        source_session_id,
                    )
                })
            },
        );
        if matches!(&action, super::continuation::ContinueWorkAction::Failure { failure, cacheable: false }
            if failure.code == "monitor_rejection_in_progress")
        {
            let _ = reply.send(Err("an agent operation is in progress".into()));
            return;
        }
        self.apply_continue_action(client_id, operation_id, work_id, action, reply);
    }
    fn refresh_owner_session_snapshot(&mut self, id: &str) {
        if let Some(runtime) = self.runtimes.get_mut(id) {
            if let Some(agent) = runtime.agent.as_mut() {
                // Inspection promotion may have installed a repaired binding.
                // Refresh only this same durable Session incarnation.
                if let Ok(snapshot) = gwt_agent::Session::load(
                    &gwt_core::paths::gwt_sessions_dir()
                        .join(format!("{}.toml", agent.active.session_id)),
                ) {
                    if snapshot.id == agent.snapshot.id
                        && snapshot.created_at == agent.snapshot.created_at
                        && snapshot.worktree_path == agent.snapshot.worktree_path
                        && snapshot.branch == agent.snapshot.branch
                        && snapshot.agent_id == agent.snapshot.agent_id
                    {
                        if snapshot.execution_binding != agent.snapshot.execution_binding {
                            // The runtime's record still has to follow, maybe
                            // before the capability does.
                            self.binding_retries
                                .entry((id.into(), runtime.incarnation))
                                .or_insert_with(|| BindingRetry::due(std::time::Instant::now()));
                        }
                        agent.snapshot = snapshot;
                    }
                }
            }
        }
    }
    /// Issue #9844: an agent that went on in another execution generation is
    /// still this process in this pane. Until its runtime names the generation
    /// too, a message, a stop or a close meant for it reads another agent.
    fn follow_moved_executions(&mut self) {
        if self.stopping {
            return;
        }
        let now = std::time::Instant::now();
        self.binding_retries.retain(|(id, incarnation), _| {
            self.runtimes
                .get(id)
                .filter(|runtime| runtime.incarnation == *incarnation)
                .and_then(|runtime| runtime.agent.as_ref())
                .is_some_and(|agent| active_execution_binding(agent).is_some())
        });
        let moved = self
            .runtimes
            .iter()
            .filter(|(id, runtime)| {
                !self.closing.contains_key(*id)
                    && runtime.pty_status == WindowProcessStatus::Running
                    && runtime.agent.as_ref().is_some_and(|agent| {
                        !agent.binding_repair_inflight
                            && agent.pending_fresh.is_none()
                            && agent.pending_continue.is_none()
                            && match self
                                .binding_retries
                                .get(&((*id).clone(), runtime.incarnation))
                            {
                                Some(retry) => retry.at <= now,
                                None => moved_execution_binding(agent).is_some(),
                            }
                    })
            })
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        for id in moved {
            self.publish_binding(id, BindingFollowUp::Moved(None));
        }
    }

    /// The transport already gave this agent its next generation.
    fn execution_moved(
        &mut self,
        grant: &crate::agent_capability::AgentCapabilityGrant,
        reply: mpsc::Sender<Result<(), String>>,
    ) {
        let id = self.runtimes.iter().find_map(|(id, runtime)| {
            runtime
                .agent
                .as_ref()?
                .capability_token
                .as_deref()
                .is_some_and(|token| grant.matches_token(token))
                .then(|| id.clone())
        });
        match id.filter(|id| {
            let runtime = &self.runtimes[id];
            runtime
                .agent
                .as_ref()
                .is_some_and(|agent| moved_execution_binding(agent).is_some())
                || self
                    .binding_retries
                    .contains_key(&(id.clone(), runtime.incarnation))
        }) {
            Some(id) => self.publish_binding(id, BindingFollowUp::Moved(Some(reply))),
            // It stayed, its launch still installs the runtime, or it closed.
            None => {
                let _ = reply.send(Ok(()));
            }
        }
    }

    /// Let the live runtime name the execution its Session holds now.
    fn publish_binding(&mut self, id: String, follow_up: BindingFollowUp) {
        let runtime = self.runtimes.get_mut(&id).expect("classified live runtime");
        let agent = runtime.agent.as_mut().expect("classified live owner agent");
        if agent.binding_repair_inflight {
            follow_up.refuse(
                "the execution binding of this pane is still being published; retry after it settles"
                    .into(),
            );
            return;
        }
        let Some(token) = agent.capability_token.clone() else {
            follow_up.refuse("the execution binding lost its actual capability".into());
            return;
        };
        agent.binding_repair_inflight = true;
        let incarnation = runtime.incarnation;
        let current = runtime.current.clone();
        let source = agent.snapshot.clone();
        let pty = runtime.pty.clone();
        let child_started_at = runtime.child_started_at;
        let issuer = agent.issuer.clone();
        let sender = self.sender.clone();
        self.agent_dispatch_jobs += 1;
        spawn_owner_worker(move || {
            let result = publish_current_execution_binding(
                &source,
                incarnation,
                Some(&current),
                &pty,
                child_started_at,
                &issuer,
                BindingBearer::Token(&token),
            );
            let _ = sender.send(OwnerMessage::BindingPublished(Box::new(
                BindingPublication {
                    id,
                    incarnation,
                    current,
                    token,
                    source,
                    result,
                    follow_up,
                },
            )));
        });
    }

    fn binding_published(&mut self, publication: BindingPublication) {
        self.agent_dispatch_jobs -= 1;
        let BindingPublication {
            id,
            incarnation,
            current,
            token,
            source,
            result,
            follow_up,
        } = publication;
        let closing = self.stopping
            || self
                .closing
                .get(&id)
                .is_some_and(|closing| closing.incarnation == incarnation);
        // The try is over even when its result came too late to count. A close
        // that waits for it goes on.
        let exact = self
            .runtimes
            .get_mut(&id)
            .filter(|runtime| {
                runtime.incarnation == incarnation && Arc::ptr_eq(&runtime.current, &current)
            })
            .and_then(|runtime| runtime.agent.as_mut())
            .is_some_and(|agent| {
                std::mem::take(&mut agent.binding_repair_inflight)
                    && agent.capability_token.as_deref() == Some(token.as_str())
                    && same_legacy_session_source(&agent.snapshot, &source)
            })
            && current.load(Ordering::Acquire);
        let mut again = true;
        let mut worked = false;
        let result = result.and_then(|published| {
            if !exact {
                return Err("execution binding target changed before publication ACK".into());
            }
            let binding = published
                .session
                .execution_binding
                .as_ref()
                .ok_or("published Session lost its binding")?;
            let runtime = self.runtimes.get_mut(&id).expect("exact published runtime");
            let agent = runtime.agent.as_mut().expect("exact published agent");
            if !agent.issuer.active_token_is_current(&token, binding) {
                return Err("execution binding capability changed before publication ACK".into());
            }
            if let Err(error) = &published.stops {
                tracing::warn!(%error, window_id = %id, "a waiting stop does not follow its agent yet");
            }
            // A stop that was captured just before the move can be saved only
            // now, so a move is published twice.
            worked = published.stops.is_ok();
            again = published.changed || !worked;
            agent.snapshot = published.session;
            if closing {
                return Err(
                    "the exact pane closed while its execution binding was being published"
                        .to_string(),
                );
            }
            Ok(())
        });
        match follow_up {
            BindingFollowUp::Focus {
                client_id,
                operation_id,
                outcome,
                reply,
            } => match result {
                Ok(()) => {
                    let _ = self.events.send(OwnerEvent::FocusExisting {
                        id: id.clone(),
                        incarnation,
                    });
                    self.publish_continue_outcome(&client_id, &operation_id, outcome, true, false);
                    let _ = reply.send(self.pane_snapshot(&id, incarnation));
                }
                Err(error) => {
                    self.publish_continue_outcome(
                        &client_id,
                        &operation_id,
                        super::continuation::CachedContinueWorkOutcome {
                            work_id: outcome.work_id,
                            outcome: crate::ContinueWorkOutcomeKind::ConflictUnknown,
                            message: Some(error.clone()),
                            error_code: Some("continuation_reconciliation_required".into()),
                            retryable: true,
                        },
                        false,
                        false,
                    );
                    let _ = reply.send(Err(error));
                }
            },
            BindingFollowUp::Moved(reply) => {
                let pane = (id.clone(), incarnation);
                let now = std::time::Instant::now();
                let mut retry = self
                    .binding_retries
                    .remove(&pane)
                    .unwrap_or_else(|| BindingRetry::due(now));
                let told = std::mem::take(&mut retry.told);
                if let (Err(error), false) = (&result, closing) {
                    retry.told = true;
                    if !told {
                        tracing::warn!(%error, window_id = %id,
                            "a live agent's next execution generation is not published yet");
                    }
                }
                if again {
                    retry.after_a_try(worked, now);
                    self.binding_retries.insert(pane, retry);
                }
                if let Some(reply) = reply {
                    let _ = reply.send(result);
                }
            }
        }
        self.resume_deferred_agent_frontend(&id, incarnation);
        self.resume_deferred_close(&id, incarnation);
    }

    fn focus_owner_pane(&mut self, id: &str) {
        self.refresh_owner_session_snapshot(id);
        if let Some(runtime) = self.runtimes.get(id) {
            let _ = self.events.send(OwnerEvent::FocusExisting {
                id: id.into(),
                incarnation: runtime.incarnation,
            });
        } else if let Some(operation) = self
            .agent_operations
            .values()
            .find(|operation| operation.id == id && operation.result.is_none())
        {
            let _ = self.events.send(OwnerEvent::FocusExisting {
                id: id.into(),
                incarnation: operation.incarnation,
            });
        }
    }
    fn publish_continue_outcome(
        &mut self,
        client_id: &str,
        operation_id: &str,
        outcome: super::continuation::CachedContinueWorkOutcome,
        cacheable: bool,
        fanout: bool,
    ) {
        if cacheable {
            self.continue_work_outcomes
                .insert(operation_id.into(), outcome.clone());
        }
        let mut clients = vec![client_id.to_string()];
        if fanout {
            if let Some(waiters) = self.continue_work_waiters.remove(operation_id) {
                clients.extend(waiters);
            }
        }
        clients.sort();
        clients.dedup();
        for client_id in clients {
            let _ = self.events.send(OwnerEvent::ContinueWorkOutcome {
                client_id,
                operation_id: operation_id.into(),
                work_id: outcome.work_id.clone(),
                outcome: outcome.outcome,
                message: outcome.message.clone(),
                error_code: outcome.error_code.clone(),
                retryable: outcome.retryable,
            });
        }
    }
    fn apply_continue_action(
        &mut self,
        client_id: String,
        operation_id: String,
        work_id: String,
        action: super::continuation::ContinueWorkAction,
        reply: oneshot::Sender<OwnerReply>,
    ) {
        use super::continuation::{CachedContinueWorkOutcome, ContinueWorkAction};
        match action {
            ContinueWorkAction::Failure { failure, cacheable } => {
                self.publish_continue_outcome(
                    &client_id,
                    &operation_id,
                    CachedContinueWorkOutcome {
                        work_id,
                        outcome: failure.outcome,
                        message: Some(failure.message),
                        error_code: Some(failure.code.into()),
                        retryable: failure.retryable,
                    },
                    cacheable,
                    false,
                );
                let _ = reply.send(Ok(json!({"accepted":true,"operation_id":operation_id})));
            }
            ContinueWorkAction::Pending { window_id } => {
                self.continue_work_waiters
                    .entry(operation_id.clone())
                    .or_default()
                    .insert(client_id);
                self.focus_owner_pane(&window_id);
                let incarnation = self
                    .runtimes
                    .get(&window_id)
                    .map(|runtime| runtime.incarnation)
                    .or_else(|| {
                        self.agent_operations
                            .values()
                            .find(|operation| operation.id == window_id)
                            .map(|operation| operation.incarnation)
                    });
                let _ = reply.send(Ok(json!({"pending":true,"id":window_id,"incarnation":incarnation,"operation_id":operation_id})));
            }
            ContinueWorkAction::FocusExisting { window_id, outcome } => {
                if self
                    .runtimes
                    .get(&window_id)
                    .and_then(|runtime| runtime.agent.as_ref())
                    .is_some_and(|agent| agent.snapshot.execution_binding.is_none())
                {
                    self.publish_binding(
                        window_id,
                        BindingFollowUp::Focus {
                            client_id,
                            operation_id,
                            outcome,
                            reply,
                        },
                    );
                    return;
                }
                self.focus_owner_pane(&window_id);
                self.publish_continue_outcome(&client_id, &operation_id, outcome, true, false);
                let receipt = self.pane_snapshot(&window_id, self.runtimes[&window_id].incarnation);
                let _ = reply.send(receipt);
            }
            ContinueWorkAction::Replay {
                outcome,
                focus,
                completed_window,
                clear_operation,
                refresh_projection,
            } => {
                if let Some(id) = completed_window {
                    if let Some(agent) = self
                        .runtimes
                        .get_mut(&id)
                        .and_then(|runtime| runtime.agent.as_mut())
                    {
                        if agent
                            .pending_continue
                            .as_ref()
                            .is_some_and(|pending| pending.operation_id == operation_id)
                        {
                            agent.pending_continue = None;
                            agent.readiness_deadline = None;
                        }
                    }
                    self.refresh_owner_session_snapshot(&id);
                }
                if clear_operation {
                    for runtime in self.runtimes.values_mut() {
                        if let Some(agent) = runtime.agent.as_mut() {
                            if agent
                                .pending_continue
                                .as_ref()
                                .is_some_and(|pending| pending.operation_id == operation_id)
                            {
                                agent.pending_continue = None;
                                agent.readiness_deadline = None;
                            }
                        }
                    }
                    for operation in self.agent_operations.values_mut() {
                        if operation
                            .pending_continue
                            .as_ref()
                            .is_some_and(|pending| pending.operation_id == operation_id)
                        {
                            operation.pending_continue = None;
                        }
                    }
                }
                if let Some(id) = focus.as_deref() {
                    self.focus_owner_pane(id);
                }
                self.publish_continue_outcome(
                    &client_id,
                    &operation_id,
                    outcome,
                    clear_operation || refresh_projection,
                    true,
                );
                if refresh_projection {
                    let _ = self.events.send(OwnerEvent::Invalidated);
                }
                let _ = reply.send(Ok(
                    json!({"accepted":true,"operation_id":operation_id,"id":focus}),
                ));
            }
            ContinueWorkAction::PreparedLaunch { config, pending } => {
                let id = format!(
                    "{}::continue-{}",
                    self.project_key,
                    uuid::Uuid::new_v4().simple()
                );
                let metadata = super::launch_payload::OwnerLaunchMetadata {
                    workspace_resume_context: Some(pending.resume_context.clone()),
                    ..Default::default()
                };
                self.launch_agent_inner(
                    OwnerCommand::LaunchAgent {
                        id,
                        operation_id,
                        tab_id: self.project_key.clone(),
                        config,
                        metadata: Box::new(metadata),
                        cols: 80,
                        rows: 24,
                    },
                    reply,
                    Some(*pending),
                    None,
                    None,
                );
            }
        }
    }
    /// An explicit saved-Session restart may replace only its unique,
    /// physically exited diagnostic predecessor in this fixed owner.
    fn retained_restore_predecessor(
        &self,
        source: &gwt_agent::Session,
        origin: gwt_agent::SessionLaunchOrigin,
    ) -> Result<Option<String>, String> {
        if origin != gwt_agent::SessionLaunchOrigin::UserRestart {
            return Ok(None);
        }
        let installed = self
            .runtimes
            .iter()
            .filter(|(_, runtime)| {
                runtime.agent.as_ref().is_some_and(|agent| {
                    agent.active.session_id == source.id || agent.snapshot.id == source.id
                })
            })
            .collect::<Vec<_>>();
        let [(id, runtime)] = installed.as_slice() else {
            return if installed.is_empty() {
                Ok(None)
            } else {
                Err("The restart source has multiple installed runtimes".into())
            };
        };
        let agent = runtime.agent.as_ref().expect("installed predecessor");
        if runtime.project_root != self.root
            || !same_legacy_session_source(&agent.snapshot, source)
            || agent.snapshot.project_state_root != source.project_state_root
            || agent.snapshot.execution_binding != source.execution_binding
            || agent.active.session_id != source.id
            || self.closing.contains_key(*id)
            || self.readiness.contains_key(*id)
            || self.retirements.keys().any(|(retired, _)| retired == *id)
            || agent.binding_repair_inflight
            || agent.monitor_commit_inflight
            || agent.monitor_answer_inflight
            || agent.pending_fresh.is_some()
            || agent.pending_continue.is_some()
            || !matches!(
                Self::runtime_status(runtime),
                crate::WindowProcessStatus::Error | crate::WindowProcessStatus::Stopped
            )
            || runtime
                .pty
                .try_wait()
                .map_err(|error| error.to_string())?
                .is_none()
            || runtime
                .pane
                .lock()
                .map_err(|error| error.to_string())?
                .last_exit()
                .is_none()
        {
            return Err("The exact restart source is live, unconfirmed, or changed".into());
        }
        let saved = gwt_agent::Session::load(
            &gwt_core::paths::gwt_sessions_dir().join(format!("{}.toml", source.id)),
        )
        .map_err(|error| error.to_string())?;
        if serde_json::to_value(&saved).map_err(|error| error.to_string())?
            != serde_json::to_value(source).map_err(|error| error.to_string())?
        {
            return Err("The saved restart source changed before capture".into());
        }
        Ok(Some((*id).clone()))
    }

    fn restore_saved_session(&mut self, command: OwnerCommand, reply: oneshot::Sender<OwnerReply>) {
        self.restore_saved_session_with_account(command, reply, None);
    }

    fn restore_saved_session_with_account(
        &mut self,
        command: OwnerCommand,
        reply: oneshot::Sender<OwnerReply>,
        account_switch: Option<(String, gwt_agent::AccountSwitchReason)>,
    ) {
        let request = match serde_json::to_value(&command) {
            Ok(request) => request,
            Err(error) => {
                let _ = reply.send(Err(error.to_string()));
                return;
            }
        };
        let OwnerCommand::RestoreSavedSession {
            id,
            operation_id,
            source_session_id,
            expected_source,
            origin,
            cols,
            rows,
        } = command
        else {
            unreachable!()
        };
        if !matches!(
            origin,
            gwt_agent::SessionLaunchOrigin::AutomaticRestore
                | gwt_agent::SessionLaunchOrigin::UserRestart
        ) || source_session_id != expected_source.id
            || !gwt_agent::validate_session_id_path_component(&source_session_id).is_ok()
            || !id
                .strip_prefix(&format!("{}::", self.project_key))
                .is_some_and(|raw| !raw.is_empty())
        {
            let _ = reply.send(Err(
                "restore requires an exact source, origin, and fixed-project pane identity".into(),
            ));
            return;
        }
        let predecessor = match self.retained_restore_predecessor(&expected_source, origin) {
            Ok(predecessor) => predecessor,
            Err(error) => {
                let _ = reply.send(Err(error));
                return;
            }
        };
        // Only the same conversation holds back an agent that a person started:
        // a person may work with several agents in one worktree
        // (execution-gate-removal FR-006, FR-007). A launch of the scheduler
        // and the resident PM still need the worktree to themselves.
        let shares_worktree = expected_source.launch_route == gwt_agent::LaunchRoute::Manual
            && !crate::pm_registry::is_pm_worktree(&expected_source.worktree_path);
        let held_by = |session: &gwt_agent::Session| {
            crate::launch_runtime::same_worktree_path(
                &session.worktree_path,
                &expected_source.worktree_path,
            ) && (!shares_worktree || same_conversation(session, &expected_source))
        };
        let reserved = self.runtimes.iter().any(|(id, runtime)| {
            predecessor.as_ref() != Some(id)
                && runtime
                    .agent
                    .as_ref()
                    .is_some_and(|agent| held_by(&agent.snapshot))
        }) || self
            .agent_operations
            .values()
            .filter(|operation| operation.result.is_none())
            .any(|operation| {
                match serde_json::from_value::<OwnerCommand>(operation.request.clone()) {
                    Ok(OwnerCommand::LaunchAgent { config, .. }) => {
                        (!shares_worktree
                            || config.predecessor_session_id.as_ref() == Some(&expected_source.id))
                            && config.working_dir.is_some_and(|path| {
                                crate::launch_runtime::same_worktree_path(
                                    &path,
                                    &expected_source.worktree_path,
                                )
                            })
                    }
                    Ok(OwnerCommand::RestoreSavedSession {
                        expected_source: other,
                        ..
                    }) => held_by(&other),
                    _ => false,
                }
            })
            || self
                .retirements
                .values()
                .flatten()
                .any(|retirement| match retirement {
                    Retirement::Runtime { runtime, .. } => runtime
                        .agent
                        .as_ref()
                        .is_some_and(|agent| held_by(&agent.snapshot)),
                    _ => false,
                });
        let registry = match &self.agent_registry {
            Ok(registry) => registry.clone(),
            Err(error) => {
                let _ = reply.send(Err(error.clone()));
                return;
            }
        };
        let placeholders = self
            .registry_projection
            .windows
            .iter()
            .filter(|row| row.session_id.as_deref() == Some(&source_session_id))
            .cloned()
            .collect();
        // This routing draft grants no authority. The worker rereads the exact
        // saved snapshot and rebuilds the complete config before preparation.
        let mut config =
            gwt_agent::AgentLaunchBuilder::new(expected_source.agent_id.clone()).build();
        config.working_dir = Some(expected_source.worktree_path.clone());
        config.branch = Some(expected_source.branch.clone());
        config.linked_issue_number = expected_source.linked_issue_number;
        config.predecessor_session_id = Some(source_session_id);
        config.automatic_restore = origin == gwt_agent::SessionLaunchOrigin::AutomaticRestore;
        let metadata = Box::new(super::launch_payload::OwnerLaunchMetadata::default());
        let restore = super::installation::OwnerSavedSessionRestore {
            request,
            source: *expected_source,
            origin,
            account_switch,
            registry,
            placeholders,
            worktree_reserved: reserved,
            registry_after: None,
            launch_started: false,
            member_reservation: None,
            pm_prior_assignment: None,
            refusal: None,
        };
        self.launch_agent_inner(
            OwnerCommand::LaunchAgent {
                id,
                operation_id,
                tab_id: self.project_key.clone(),
                config: Box::new(config),
                metadata,
                cols,
                rows,
            },
            reply,
            None,
            Some(restore),
            predecessor,
        );
    }

    fn launch_configured_shell(
        &mut self,
        command: OwnerCommand,
        reply: oneshot::Sender<OwnerReply>,
    ) {
        let started = std::time::Instant::now();
        let request = match serde_json::to_value(&command) {
            Ok(request) => request,
            Err(error) => {
                let _ = reply.send(Err(error.to_string()));
                return;
            }
        };
        let OwnerCommand::LaunchConfiguredShell {
            terminal_window_only,
            id,
            operation_id,
            mut config,
            cols,
            rows,
        } = command
        else {
            unreachable!()
        };
        if operation_id.trim().is_empty()
            || !id
                .strip_prefix(&format!("{}::", self.project_key))
                .is_some_and(|raw| !raw.is_empty())
        {
            let _ = reply.send(Err(
                "shell launch requires a fixed-project pane and operation identity".into(),
            ));
            return;
        }
        if let Some(operation) = self.agent_operations.get_mut(&operation_id) {
            if operation.request.is_null() && operation.cancellation_cleaned && operation.id == id {
                let _ = reply.send(Err("launch cancelled before owner admission".into()));
            } else if operation.request != request {
                let _ = reply.send(Err(
                    "operation identity is already bound to a different launch".into(),
                ));
            } else if let Some(result) = &operation.result {
                let _ = reply.send(result.clone());
            } else {
                operation.replies.push(reply);
            }
            return;
        }
        if self.runtimes.contains_key(&id)
            || self.pending.contains_key(&id)
            || self.closing.contains_key(&id)
            || self
                .retirements
                .keys()
                .any(|(retired_id, _)| retired_id == &id)
        {
            let _ = reply.send(Err("pane already exists".into()));
            return;
        }
        self.next_incarnation += 1;
        let incarnation = self.next_incarnation;
        let current = Arc::new(AtomicBool::new(true));
        self.pending.insert(id.clone(), incarnation);
        self.agent_operations.insert(
            operation_id.clone(),
            AgentOperation {
                pane_create_timer: Some(crate::perf::RouteTimer::from_start(
                    crate::perf::PerfRoute::PaneCreate,
                    started,
                )),
                session_id: None,
                early_events: VecDeque::new(),
                request,
                id: id.clone(),
                incarnation,
                current: current.clone(),
                replies: vec![reply],
                cancel_replies: Vec::new(),
                cancellation_cleaned: false,
                stale_monitor_cleanup: None,
                manual_predecessor_stopped: None,
                retained_manual_failure: None,
                pending_continue: None,
                failed_session: None,
                result: None,
            },
        );
        let root = self.root.clone();
        let project_key = self.project_key.clone();
        let sender = self.sender.clone();
        let events = self.events.clone();
        spawn_owner_worker(move || {
            let prepared = (|| {
                if let Some(path) = config.working_dir.as_deref().filter(|path| path.exists()) {
                    let scope = gwt_core::daemon::RuntimeScope::from_project_root(
                        path,
                        gwt_core::daemon::RuntimeTarget::Host,
                    )
                    .map_err(|error| error.to_string())?;
                    // Without an `origin`, each worktree has a hash of its own.
                    if scope.repo_hash != project_key
                        && !super::continuation::worktree_matches_project_state(path, &root)
                    {
                        return Err("shell worktree belongs to another project".into());
                    }
                }
                super::installation::prepare_owner_shell_launch(
                    &root,
                    &mut config,
                    &current,
                    |stage| {
                        let _ = events.send(OwnerEvent::LaunchProgress {
                            operation_id: operation_id.clone(),
                            id: id.clone(),
                            incarnation,
                            message: stage.message().into(),
                            stage: Some(stage),
                        });
                    },
                )
            })();
            let _ = events.send(OwnerEvent::Invalidated);
            let mut initial_prompt_file = None;
            let pane = prepared.and_then(|launch| {
                if !current.load(Ordering::Acquire) {
                    return Err("shell launch cancelled before PTY spawn".into());
                }
                initial_prompt_file = launch.initial_prompt_file;
                let pane = super::spawn_unbound_pane(
                    &id,
                    SpawnConfig {
                        command: launch.command,
                        args: launch.args,
                        cols,
                        rows,
                        env: launch.env,
                        remove_env: launch.remove_env,
                        cwd: launch.cwd,
                    },
                    None,
                    incarnation,
                    None,
                    false,
                )?;
                Ok(pane)
            });
            if let Err(error) = sender.send(OwnerMessage::Prepared {
                id,
                incarnation,
                pane: pane.map(Box::new),
                reply: None,
                operation_id: Some(operation_id),
                shell: PreparedShell {
                    initial_prompt_file,
                    work: (!terminal_window_only).then_some(ShellWorkRegistration {
                        worktree: config.working_dir,
                        branch: config.branch,
                    }),
                },
            }) {
                if let OwnerMessage::Prepared {
                    id, pane: Ok(pane), ..
                } = error.0
                {
                    let _ = crate::session_finalizer::kill_and_reap(&pane.shared_pty(), &id);
                }
            }
        });
    }

    fn check_launch_permission(
        &mut self,
        command: OwnerCommand,
        reply: oneshot::Sender<OwnerReply>,
    ) {
        let request = match serde_json::to_value(&command) {
            Ok(request) => request,
            Err(error) => {
                let _ = reply.send(Err(error.to_string()));
                return;
            }
        };
        let OwnerCommand::CheckLaunchPermission {
            operation_id,
            config,
        } = command
        else {
            unreachable!()
        };
        if uuid::Uuid::parse_str(&operation_id).is_err() {
            let _ = reply.send(Err("permission audit operation must be a UUID".into()));
            return;
        }
        if let Some(operation) = self.agent_operations.get_mut(&operation_id) {
            if operation.request != request {
                let _ = reply.send(Err("permission audit operation changed".into()));
            } else if let Some(result) = operation.result.as_ref() {
                let _ = reply.send(result.clone());
            } else {
                operation.replies.push(reply);
            }
            return;
        }
        let current = Arc::new(AtomicBool::new(true));
        self.agent_operations.insert(
            operation_id.clone(),
            AgentOperation {
                pane_create_timer: None,
                session_id: None,
                early_events: VecDeque::new(),
                request,
                id: format!("permission-check:{operation_id}"),
                incarnation: 0,
                current: current.clone(),
                replies: vec![reply],
                cancel_replies: Vec::new(),
                cancellation_cleaned: false,
                stale_monitor_cleanup: None,
                manual_predecessor_stopped: None,
                retained_manual_failure: None,
                pending_continue: None,
                failed_session: None,
                result: None,
            },
        );
        let root = self.root.clone();
        let project_key = self.project_key.clone();
        let host_instance_id = self.host_instance_id.clone();
        let sender = self.sender.clone();
        self.input_jobs += 1;
        spawn_owner_worker(move || {
            let result = (|| {
                let config_hash = super::events::OwnerLaunchPermissionCheck::config_hash(&config)?;
                let record = super::launch::check_launch_permission(
                    &root,
                    &project_key,
                    &operation_id,
                    &config,
                    &current,
                )?;
                serde_json::to_value(super::events::OwnerLaunchPermissionCheck {
                    operation_id: operation_id.clone(),
                    project_key,
                    host_instance_id,
                    config_hash,
                    blocked: record.is_some(),
                    record,
                })
                .map_err(|error| error.to_string())
            })();
            let _ = sender.send(OwnerMessage::PermissionCheckFinished {
                operation_id,
                result,
            });
        });
    }

    fn reject_monitor_launch(&mut self, command: OwnerCommand, reply: oneshot::Sender<OwnerReply>) {
        let request = match serde_json::to_value(&command) {
            Ok(request) => request,
            Err(error) => {
                let _ = reply.send(Err(error.to_string()));
                return;
            }
        };
        let OwnerCommand::RejectMonitorLaunch { rejection } = command else {
            unreachable!()
        };
        let operation_id = rejection.operation_id.clone();
        let issue = rejection
            .expected_delivery
            .as_deref()
            .map(|delivery| delivery.issue_number)
            .or_else(|| {
                rejection
                    .expected_handoff
                    .as_deref()
                    .map(|handoff| handoff.issue_number)
            });
        if uuid::Uuid::parse_str(&operation_id).is_err()
            || issue.is_none_or(|issue| issue == 0)
            || rejection.expected_delivery.is_none()
                && (rejection.expected_handoff.is_none()
                    || rejection.expected_session.is_none()
                    || rejection.expected_profile_readset.is_none())
        {
            let _ = reply.send(Err("Monitor rejection identity is invalid".into()));
            return;
        }
        if let Some(operation) = self.agent_operations.get_mut(&operation_id) {
            if operation.request != request {
                let _ = reply.send(Err("Monitor rejection operation changed".into()));
            } else if let Some(result) = operation.result.as_ref() {
                let _ = reply.send(result.clone());
            } else {
                operation.replies.push(reply);
            }
            return;
        }
        let issue = issue.unwrap();
        let preparing = self.agent_operations.values().any(|operation| {
            operation.result.is_none()
                && [
                    operation
                        .request
                        .pointer("/config/linked_issue_number")
                        .and_then(serde_json::Value::as_u64),
                    operation
                        .request
                        .pointer("/rejection/expected_delivery/issue_number")
                        .and_then(serde_json::Value::as_u64),
                    operation
                        .request
                        .pointer("/rejection/expected_handoff/issue_number")
                        .and_then(serde_json::Value::as_u64),
                    operation
                        .request
                        .pointer("/expected_source/linked_issue_number")
                        .and_then(serde_json::Value::as_u64),
                ]
                .contains(&Some(issue))
        });
        // A launch the GUI could not prepare is only written down, for the exact
        // delivery that nobody claimed. A pane of another Issue that opens or
        // closes meanwhile says nothing about it, and the record is not asked
        // for again.
        let only_recorded = rejection.refusal.is_some() && rejection.expected_delivery.is_some();
        if self.stopping
            || !only_recorded
                && (!self.closing.is_empty()
                    || !self.pending.is_empty()
                    || self.retiring != 0
                    || !self.retirements.is_empty())
            || preparing
            || self.runtimes.values().any(|runtime| {
                runtime
                    .agent
                    .as_ref()
                    .is_some_and(|agent| agent.snapshot.linked_issue_number == Some(issue))
            })
        {
            let _ = reply.send(Err(
                "Monitor rejection has a live, preparing or closing owner".into(),
            ));
            return;
        }
        let id = format!("{}::preflight-reject-{operation_id}", self.project_key);
        let current = Arc::new(AtomicBool::new(true));
        self.agent_operations.insert(
            operation_id.clone(),
            AgentOperation {
                pane_create_timer: None,
                session_id: None,
                early_events: VecDeque::new(),
                request,
                id: id.clone(),
                incarnation: 0,
                current: current.clone(),
                replies: vec![reply],
                cancel_replies: Vec::new(),
                cancellation_cleaned: false,
                stale_monitor_cleanup: None,
                manual_predecessor_stopped: None,
                retained_manual_failure: None,
                pending_continue: None,
                failed_session: None,
                result: None,
            },
        );
        let snapshot = self.owner_monitor_window_snapshot(&id);
        let root = self.root.clone();
        let materializer_id = self.host_instance_id.clone();
        let sender = self.sender.clone();
        #[cfg(any(test, feature = "test-gh-guard"))]
        let checkpoint = self
            .next_launch_checkpoint
            .take()
            .map(|checkpoint| (checkpoint, self.issuer.clone()));
        self.input_jobs += 1;
        spawn_owner_worker(move || {
            if let (Some(refusal), Some(delivery)) = (
                rejection.refusal.as_deref(),
                rejection.expected_delivery.as_deref(),
            ) {
                let result =
                    settle_refused_preparation(&root, delivery, &current, refusal).map(|settled| {
                        serde_json::json!({
                            "operation_id": operation_id, "settled": settled, "message": refusal,
                        })
                    });
                let _ = sender.send(OwnerMessage::MonitorRejectionFinished {
                    operation_id,
                    result,
                });
                return;
            }
            let result = super::monitor::reject_preflight_launch(
                &root,
                &id,
                &materializer_id,
                current,
                &rejection,
                snapshot,
                #[cfg(any(test, feature = "test-gh-guard"))]
                checkpoint,
            );
            let _ = sender.send(OwnerMessage::MonitorRejectionFinished {
                operation_id,
                result,
            });
        });
    }

    fn launch_agent(&mut self, command: OwnerCommand, reply: oneshot::Sender<OwnerReply>) {
        self.launch_agent_inner(command, reply, None, None, None);
    }
    fn launch_agent_inner(
        &mut self,
        command: OwnerCommand,
        reply: oneshot::Sender<OwnerReply>,
        continuation: Option<super::launch_payload::PendingContinueWork>,
        mut restore: Option<super::installation::OwnerSavedSessionRestore>,
        restore_predecessor: Option<String>,
    ) {
        let started = std::time::Instant::now();
        let first_message = self.first_message.take();
        if let Err(error) = &self.agent_registry {
            let _ = reply.send(Err(error.clone()));
            return;
        }
        let request = match restore
            .as_ref()
            .map(|restore| Ok(restore.request.clone()))
            .unwrap_or_else(|| serde_json::to_value(&command))
        {
            Ok(request) => request,
            Err(error) => {
                let _ = reply.send(Err(error.to_string()));
                return;
            }
        };
        let OwnerCommand::LaunchAgent {
            id,
            operation_id,
            tab_id,
            mut config,
            mut metadata,
            cols,
            rows,
        } = command
        else {
            unreachable!()
        };
        if config
            .working_dir
            .as_deref()
            .is_some_and(crate::pm_registry::is_canonical_pm_worktree)
            && (self.closing.values().any(|closing| closing.pm_worktree)
                || self
                    .retirements
                    .values()
                    .flatten()
                    .any(|retirement| match retirement {
                        Retirement::Runtime { runtime, .. } => runtime_uses_pm_worktree(runtime),
                        Retirement::Agent { success, .. } => {
                            crate::pm_registry::is_canonical_pm_worktree(
                                &success.active_session.worktree_path,
                            )
                        }
                        _ => false,
                    }))
        {
            let _ = reply.send(Err(
                "the canonical PM worktree is still closing or requires reconciliation".into(),
            ));
            return;
        }
        if continuation.is_none() {
            config.execution_intent = metadata
                .manual_successor
                .clone()
                .map(|choice| choice.into_intent())
                .unwrap_or_default();
        }
        if metadata
            .launch_feedback_context
            .as_ref()
            .and_then(|feedback| feedback.scheduler_project_root.as_deref())
            .is_some_and(|project_root| {
                gwt_core::paths::project_scope_hash(project_root).as_str() != self.project_key
            })
        {
            let _ = reply.send(Err("launch feedback belongs to another project".into()));
            return;
        }
        if id.trim().is_empty() || operation_id.trim().is_empty() {
            let _ = reply.send(Err("pane and operation identity must not be empty".into()));
            return;
        }
        let rejection_in_progress = self.agent_operations.values().any(|operation| {
            (operation.id == id && operation.stale_monitor_cleanup.is_some())
                || operation
                    .pending_monitor_rejection_issue()
                    .or_else(|| {
                        operation
                            .stale_monitor_cleanup
                            .as_ref()
                            .and_then(|cleanup| cleanup.feedback.scheduler_issue_number)
                    })
                    .is_some_and(|issue| {
                        config.linked_issue_number == Some(issue)
                            || metadata
                                .launch_feedback_context
                                .as_ref()
                                .and_then(|feedback| {
                                    feedback.scheduler_launch_binding_issue_number()
                                })
                                == Some(issue)
                    })
        });
        let retry_stopped_predecessor = metadata.manual_successor.as_ref().and_then(|choice| {
            let operation = self.agent_operations.get(&operation_id)?;
            let stopped = operation.manual_predecessor_stopped.as_ref()?;
            (operation.id == id
                && operation.request == request
                && operation.result.as_ref().is_some_and(Result::is_err)
                && operation.retained_manual_failure.is_some()
                && operation.current.load(Ordering::Acquire)
                && choice.expected_predecessor.as_deref() == Some(stopped)
                && Self::manual_retry_preparation_is_exact(
                    &gwt_core::paths::gwt_sessions_dir(),
                    stopped,
                    &operation_id,
                )
                .is_ok()
                && !self.pending.contains_key(&id)
                && !self.runtimes.contains_key(&id)
                && !self.closing.contains_key(&id)
                && !self
                    .retirements
                    .keys()
                    .any(|(retired_id, _)| retired_id == &id))
            .then(|| stopped.clone())
        });
        if (continuation.is_some() || retry_stopped_predecessor.is_some())
            && self
                .agent_operations
                .get(&operation_id)
                .is_some_and(|operation| {
                    operation.result.as_ref().is_some_and(Result::is_err)
                        && !operation.request.is_null()
                })
            && !self
                .retirements
                .keys()
                .any(|(retired_id, _)| retired_id == &id)
        {
            if rejection_in_progress {
                let _ = reply.send(Err("an agent operation is in progress".into()));
                return;
            }
            self.agent_operations.remove(&operation_id);
        }
        if let Some(operation) = self.agent_operations.get_mut(&operation_id) {
            if operation.request.is_null() && operation.cancellation_cleaned && operation.id == id {
                let _ = reply.send(Err("launch cancelled before owner admission".into()));
            } else if operation.request != request {
                let _ = reply.send(Err(
                    "operation identity is already bound to a different launch".into(),
                ));
            } else if let Some(result) = &operation.result {
                let _ = reply.send(result.clone());
            } else {
                operation.replies.push(reply);
            }
            return;
        }
        if rejection_in_progress {
            let _ = reply.send(Err("an agent operation is in progress".into()));
            return;
        }
        let is_monitor = metadata
            .launch_feedback_context
            .as_ref()
            .is_some_and(|feedback| feedback.scheduler_issue_number.is_some());
        let is_review = config
            .env_vars
            .get("GWT_REVIEW_DISPATCH")
            .is_some_and(|value| value == "1");
        if continuation.is_none()
            && restore.is_none()
            && !is_monitor
            && !is_review
            && metadata.manual_successor.is_none()
            && !(metadata.explicit_alongside
                && config.session_mode == gwt_agent::SessionMode::Normal)
        {
            let branch = config
                .branch
                .as_deref()
                .map(crate::launch_runtime::normalize_branch_name);
            let existing = self
                .runtimes
                .iter()
                .find_map(|(existing_id, runtime)| {
                    let agent = runtime.agent.as_ref()?;
                    (!self.closing.contains_key(existing_id)
                        && agent.snapshot.agent_id == config.agent_id
                        && !matches!(
                            Self::runtime_status(runtime),
                            crate::WindowProcessStatus::Stopped | crate::WindowProcessStatus::Error
                        )
                        && (branch.as_deref().is_some_and(|branch| {
                            crate::launch_runtime::normalize_branch_name(&agent.active.branch_name)
                                == branch
                        }) || config.working_dir.as_deref().is_some_and(|path| {
                            crate::launch_runtime::same_worktree_path(
                                path,
                                &agent.active.worktree_path,
                            )
                        })))
                    .then(|| (existing_id.clone(), runtime.incarnation))
                })
                .or_else(|| {
                    let key = super::installation::inflight_launch_key(&self.project_key, &config)?;
                    self.agent_operations
                        .values()
                        .filter(|operation| {
                            operation.result.is_none() && operation.current.load(Ordering::Acquire)
                        })
                        .find_map(|operation| {
                            let config = serde_json::from_value::<gwt_agent::LaunchConfig>(
                                operation.request.get("config")?.clone(),
                            )
                            .ok()?;
                            (super::installation::inflight_launch_key(&self.project_key, &config)
                                .as_ref()
                                == Some(&key))
                            .then(|| (operation.id.clone(), operation.incarnation))
                        })
                });
            if let Some((existing_id, incarnation)) = existing {
                let receipt = self
                    .pane_snapshot(&existing_id, incarnation)
                    .unwrap_or_else(
                        |_| json!({"id":existing_id,"incarnation":incarnation,"pending":true}),
                    );
                self.agent_operations.insert(
                    operation_id.clone(),
                    AgentOperation {
                        pane_create_timer: None,
                        session_id: None,
                        early_events: VecDeque::new(),
                        request,
                        id,
                        incarnation,
                        current: Arc::new(AtomicBool::new(false)),
                        replies: Vec::new(),
                        cancel_replies: Vec::new(),
                        cancellation_cleaned: true,
                        stale_monitor_cleanup: None,
                        manual_predecessor_stopped: None,
                        retained_manual_failure: None,
                        pending_continue: None,
                        failed_session: None,
                        result: Some(Ok(receipt.clone())),
                    },
                );
                self.focus_owner_pane(&existing_id);
                let _ = reply.send(Ok(receipt));
                return;
            }
        }
        let restore_predecessor = restore_predecessor.filter(|_| {
            restore
                .as_ref()
                .is_some_and(|restore| !restore.worktree_reserved)
        });
        if (self.runtimes.contains_key(&id) && restore_predecessor.as_ref() != Some(&id))
            || self.pending.contains_key(&id)
            || self.closing.contains_key(&id)
            || self
                .retirements
                .keys()
                .any(|(retired_id, _)| retired_id == &id)
        {
            let _ = reply.send(Err("pane already exists".into()));
            return;
        }
        if let Some(path) = config.working_dir.as_deref().filter(|path| path.exists()) {
            let scope = gwt_core::daemon::RuntimeScope::from_project_root(
                path,
                gwt_core::daemon::RuntimeTarget::Host,
            );
            if !scope.is_ok_and(|scope| scope.repo_hash == self.project_key)
                && !super::continuation::worktree_matches_project_state(path, &self.root)
            {
                let _ = reply.send(Err("launch worktree belongs to another project".into()));
                return;
            }
        }
        let manual_stop = if let Some(choice) =
            metadata.manual_successor.as_ref().filter(|choice| {
                retry_stopped_predecessor.is_none()
                    && choice.predecessor_kind
                        == gwt_agent::ManualLaunchSuccessorPredecessor::ExactTerminalActive
            }) {
            let Some(expected) = choice.expected_predecessor.as_deref() else {
                let _ = reply.send(Err(
                    "Active manual successor requires an exact predecessor Session".into(),
                ));
                return;
            };
            let installed = self
                .runtimes
                .iter()
                .filter_map(|(id, runtime)| {
                    let agent = runtime.agent.as_ref()?;
                    (agent.active.session_id == expected.session_id
                        || agent.snapshot.id == expected.session_id)
                        .then(|| id.clone())
                })
                .collect::<Vec<_>>();
            if installed.len() > 1 {
                let _ = reply.send(Err(
                    "The exact holder has multiple installed runtimes".into()
                ));
                return;
            }
            if let Some(predecessor_id) = installed.into_iter().next() {
                let runtime = &self.runtimes[&predecessor_id];
                let agent = runtime.agent.as_ref().expect("installed predecessor");
                let exact = matches!(choice.expected_runtime,
                    Some(gwt_agent::ManualLaunchRuntimeEvidence::Proof(proof))
                        if proof.host_pid == std::process::id()
                            && proof.runtime_incarnation == runtime.incarnation)
                    && agent.active.session_id == expected.session_id
                    && !self.closing.contains_key(&predecessor_id)
                    && !self.readiness.contains_key(&predecessor_id)
                    && agent.pending_fresh.is_none()
                    && agent.pending_continue.is_none()
                    && gwt_agent::SessionExecutionIdentity::from_session(&agent.snapshot)
                        .ok()
                        .flatten()
                        .as_ref()
                        == Some(expected)
                    && agent.capability_token.is_some();
                if !exact {
                    let _ = reply.send(Err(
                        "The exact holder runtime or Session changed before termination".into(),
                    ));
                    return;
                }
                let runtime = self
                    .runtimes
                    .remove(&predecessor_id)
                    .expect("exact manual predecessor");
                self.retirements
                    .insert((predecessor_id.clone(), runtime.incarnation), None);
                self.retiring += 1;
                Some((predecessor_id, runtime, expected.clone()))
            } else {
                // An already terminal historical source has no local child to
                // stop. The existing worker must validate the full immutable
                // Session/binding and captured terminal/Absent proof under leases.
                None
            }
        } else {
            None
        };
        let restore_stop = restore_predecessor.map(|id| {
            let runtime = self
                .runtimes
                .remove(&id)
                .expect("exact restore predecessor");
            runtime.current.store(false, Ordering::Release);
            runtime.pty.revoke_input_generation();
            runtime
                .agent
                .as_ref()
                .expect("restore agent")
                .current
                .store(false, Ordering::Release);
            self.closing.insert(
                id.clone(),
                ClosingRuntime {
                    incarnation: runtime.incarnation,
                    pm_worktree: runtime_uses_pm_worktree(&runtime),
                    held_exit: Vec::new(),
                    may_return: false,
                    held_results: Vec::new(),
                },
            );
            let (reply, closed) = oneshot::channel();
            self.close_replies
                .entry((id.clone(), runtime.incarnation))
                .or_default()
                .push(reply);
            (id, runtime, closed)
        });
        self.next_incarnation += 1;
        let incarnation = self.next_incarnation;
        let current = Arc::new(AtomicBool::new(true));
        self.pending.insert(id.clone(), incarnation);
        self.agent_operations.insert(
            operation_id.clone(),
            AgentOperation {
                pane_create_timer: Some(crate::perf::RouteTimer::from_start(
                    crate::perf::PerfRoute::PaneCreate,
                    started,
                )),
                session_id: None,
                early_events: VecDeque::new(),
                request,
                id: id.clone(),
                incarnation,
                current: current.clone(),
                replies: vec![reply],
                cancel_replies: Vec::new(),
                cancellation_cleaned: false,
                stale_monitor_cleanup: None,
                manual_predecessor_stopped: retry_stopped_predecessor.clone(),
                retained_manual_failure: None,
                pending_continue: continuation.clone(),
                failed_session: None,
                result: None,
            },
        );
        let snapshot = self.owner_monitor_window_snapshot(&id);
        let runtime_handles = self
            .runtimes
            .iter()
            .map(|(id, runtime)| (id.clone(), runtime.pty.clone()))
            .collect();
        let snapshot_tabs: std::collections::BTreeSet<String> = snapshot
            .windows
            .iter()
            .filter_map(|window| {
                window
                    .window_id
                    .split_once("::")
                    .map(|(tab, _)| tab.to_string())
            })
            .chain(std::iter::once(self.project_key.clone()))
            .collect();
        let known_names: HashSet<_> = self
            .runtimes
            .values()
            .filter_map(|runtime| runtime.agent.as_ref()?.snapshot.agent_name.clone())
            .collect();
        let owner_registry = self.agent_registry.clone();
        let owner_registry_path = crate::persistence::workspace_state_path(&self.root);
        let cleanup_project_key = self.project_key.clone();
        let root = self.root.clone();
        let issuer = self.issuer.clone();
        let materializer_id = self.host_instance_id.clone();
        let sender = self.sender.clone();
        let events = self.events.clone();
        let restore_writers = self.pty_writers.clone();
        let live_pm_session_ids = self
            .runtimes
            .values()
            .filter_map(|runtime| {
                runtime
                    .agent
                    .as_ref()
                    .map(|agent| agent.active.session_id.clone())
            })
            .collect();
        #[cfg(any(test, feature = "test-gh-guard"))]
        let launch_checkpoint = self.next_launch_checkpoint.take();
        let linked_issue_number = config.linked_issue_number;
        #[cfg(any(test, feature = "test-gh-guard"))]
        let test_pty_start_gate = self.test_pty_start_gate.clone();
        let launch_requested = std::time::Instant::now();
        let owner_residency = self.residency.subscribe();
        spawn_owner_worker(move || {
            let launch_span = tracing::info_span!(target: "gwt.launch.timing", "issue_monitor_owner_launch",
                issue_number = linked_issue_number,
                delivery_id = metadata.launch_feedback_context.as_ref()
                    .and_then(|feedback| feedback.scheduler_delivery_id.as_deref()).unwrap_or("none"),
                window_id = %id, operation_id = %operation_id);
            let _launch_span = launch_span.enter();
            tracing::info!(target: "gwt.launch.timing", phase = "owner_dispatch", state = "finished",
                elapsed_ms = launch_requested.elapsed().as_secs_f64() * 1000.0, "Issues owner launch phase");
            let owner_phase = super::launch::LaunchPhaseTimer::start("owner_materialization");
            let mut launch_deadline = Some(
                gwt_core::operation_deadline::ScopedOperationDeadline::enter(
                    gwt_core::operation_deadline::now() + std::time::Duration::from_secs(120),
                ),
            );
            let sessions_dir = gwt_core::paths::gwt_sessions_dir();
            let expected_registry_row: Result<
                Option<crate::persistence::PersistedWindowState>,
                String,
            > = (|| {
                let registry = owner_registry.as_ref().map_err(Clone::clone)?;
                let raw = id
                    .strip_prefix(&format!(
                        "{}::",
                        gwt_core::paths::resolve_project_scope(&root).hash.as_str()
                    ))
                    .filter(|raw| !raw.is_empty())
                    .ok_or("agent pane is outside fixed project identity")?;
                let registry = registry.lock().map_err(|error| error.to_string())?;
                let row = registry.window(raw).cloned();
                let source = config.predecessor_session_id.as_deref().or_else(|| {
                    metadata
                        .manual_successor
                        .as_ref()
                        .and_then(|choice| choice.expected_predecessor.as_ref())
                        .map(|identity| identity.session_id.as_str())
                });
                if row
                    .as_ref()
                    .and_then(|row| row.session_id.as_deref())
                    .is_some_and(|session| Some(session) != source)
                {
                    return Err(
                        "existing window Session does not match the typed launch predecessor"
                            .into(),
                    );
                }
                Ok(row)
            })();

            let restored_monitor_launch = restore.as_ref().and_then(|restore| {
                let row = expected_registry_row.as_ref().ok()?;
                match super::monitor::capture_restored_launch(
                    &root,
                    &id,
                    incarnation,
                    &materializer_id,
                    current.clone(),
                    &restore.source,
                    row.as_ref(),
                ) {
                    Ok(captured) => captured,
                    Err(error) => {
                        tracing::warn!(%error, "restored Monitor source capture remains unknown");
                        None
                    }
                }
            });

            let restore_stop_result = if let Some((id, mut runtime, closed)) = restore_stop {
                let registry_result = super::agent_dispatch::forget_owner_writer(
                    &restore_writers,
                    &id,
                    &runtime.current,
                );
                let result = close_runtime_inner(
                    &id,
                    &mut runtime,
                    CloseCause::GuiLifetime,
                    Some(&restore.as_ref().expect("saved restore capture").source),
                )
                .and(registry_result);
                if sender
                    .send(OwnerMessage::Closed {
                        id,
                        incarnation: runtime.incarnation,
                        runtime: Box::new(runtime),
                        cause: CloseCause::GuiLifetime,
                        result,
                    })
                    .is_ok()
                {
                    closed
                        .blocking_recv()
                        .map_err(|_| "owner stopped before restore retirement".to_string())
                        .and_then(|reply| reply.map(|_| ()))
                } else {
                    Err("owner stopped before restore retirement".into())
                }
            } else {
                Ok(())
            };
            let had_manual_predecessor = manual_stop.is_some();
            let manual_stop_result = if let Some((predecessor_id, mut runtime, identity)) =
                manual_stop
            {
                let predecessor_incarnation = runtime.incarnation;
                let result = (|| {
                    let agent = runtime.agent.as_ref().expect("captured manual predecessor");
                    crate::session_finalizer::stop_exact_runtime(
                        &sessions_dir,
                        &identity,
                        predecessor_incarnation,
                        &runtime.pty,
                        &predecessor_id,
                        agent
                            .capability_token
                            .as_ref()
                            .map(|token| (agent.issuer.clone(), token.clone())),
                        true,
                    )?;
                    if !crate::session_finalizer::kill_and_reap(&runtime.pty, &predecessor_id)
                        .map_err(|error| error.to_string())?
                    {
                        return Err("The exact holder child has not exited".to_string());
                    }
                    runtime.pty.release_descriptors();
                    if let Some(worker) = runtime.output_thread.take() {
                        worker
                            .join()
                            .map_err(|_| "holder output worker panicked".to_string())?;
                    }
                    if let Some(worker) = runtime.status_thread.take() {
                        worker
                            .join()
                            .map_err(|_| "holder status worker panicked".to_string())?;
                    }
                    if !crate::session_finalizer::persist_exact_terminal_after_exit(
                        &runtime.pty,
                        &sessions_dir,
                        &identity,
                        predecessor_incarnation,
                        &predecessor_id,
                    )
                    .map_err(|error| error.to_string())?
                    {
                        return Err("The exact holder terminal proof changed before preparation"
                            .to_string());
                    }
                    if let Some((snapshot, reservation)) = runtime.member_cleanup.as_ref() {
                        crate::agent_names::release_reaped_project_member(
                            &root,
                            &sessions_dir,
                            snapshot,
                            reservation,
                            &runtime.pty,
                        )?;
                        runtime.member_cleanup = None;
                    }
                    Ok(())
                })();
                let (ack, accepted) = mpsc::channel();
                let sent = sender.send(OwnerMessage::ManualPredecessorStopped {
                    operation_id: operation_id.clone(),
                    launch_incarnation: incarnation,
                    predecessor: identity,
                    id: predecessor_id,
                    incarnation: predecessor_incarnation,
                    runtime: Box::new(runtime),
                    result: result.clone(),
                    ack,
                });
                if sent.is_ok() {
                    let _ = accepted.recv();
                    result
                } else {
                    Err("owner stopped before manual holder retirement".into())
                }
            } else {
                Ok(())
            };
            #[cfg(any(test, feature = "test-gh-guard"))]
            if let Some(checkpoint) = launch_checkpoint.as_ref().filter(|checkpoint| {
                had_manual_predecessor
                    && manual_stop_result.is_ok()
                    && checkpoint.stage
                        == super::test_support::OwnerLaunchStage::ManualPredecessorStoppedBeforePreparation
            }) {
                let predecessor = metadata
                    .manual_successor
                    .as_ref()
                    .and_then(|choice| choice.expected_predecessor.as_deref());
                checkpoint.pause(super::test_support::OwnerLaunchEvidence {
                    id: id.clone(),
                    incarnation,
                    operation_id: operation_id.clone(),
                    session_id: predecessor.map(|identity| identity.session_id.clone()),
                    current: current.clone(),
                    session: predecessor.and_then(|identity| {
                        gwt_agent::Session::load(
                            &sessions_dir.join(format!("{}.toml", identity.session_id)),
                        )
                        .ok()
                    }),
                    pty: None,
                    issuer: issuer.clone(),
                    grant: None,
                    pending_continue_work: None,
                    pending_fresh_execution: None,
                });
            }
            let retained_manual_predecessor = metadata
                .manual_successor
                .as_ref()
                .filter(|_| {
                    manual_stop_result.is_ok()
                        && (had_manual_predecessor || retry_stopped_predecessor.is_some())
                })
                .and_then(|choice| choice.expected_predecessor.as_deref())
                .cloned();
            let is_restart = continuation.is_none()
                && metadata.inherited_agent_name.is_some()
                && config.predecessor_session_id.is_some();
            let admission_feedback = metadata.launch_feedback_context.clone();
            let mut input = InstallAgentLaunchInput {
                auto_resume_source_snapshot: restore.as_ref().map(|restore| restore.source.clone()),
                auto_resume_source_session_id: config
                    .predecessor_session_id
                    .clone()
                    .filter(|_| config.automatic_restore || is_restart),
                current,
                failure_session: None,
                physical_spawn_started: false,
                failed_launch: None,
                had_window: true,
                is_continue_work: continuation.is_some(),
                issue_link_cache_dir: gwt_core::paths::gwt_cache_dir(),
                launch_feedback_context: None,
                live_pm_session_ids,
                materializer_id,
                origin: if let Some(restore) = restore.as_ref() {
                    restore.origin
                } else if config.automatic_restore {
                    gwt_agent::SessionLaunchOrigin::AutomaticRestore
                } else if is_restart {
                    gwt_agent::SessionLaunchOrigin::UserRestart
                } else {
                    gwt_agent::SessionLaunchOrigin::Launch
                },
                pending_continue_work: continuation,
                pending_fresh_execution: None,
                pending_pm_project_root: None,
                project_root: root.clone(),
                removed_genesis_session: None,
                unsettled_genesis: None,
                sessions_dir: sessions_dir.clone(),
                stage_id: incarnation,
                tab_id,
                window_id: id.clone(),
                workspace_resume_context: None,
                incarnation,
            };
            let output_id = id.clone();
            let output_operation_id = operation_id.clone();
            let mut purpose_title = None;
            let mut manual_successor_prepared = None;
            let mut review_held_before_its_folder = false;
            let result = restore_stop_result
                .and(manual_stop_result)
                .map_err(AgentLaunchError::from)
                .and_then(|()| {
                    if let Some(restore) = restore.as_mut() {
                        super::installation::prepare_owner_saved_session_restore(
                            &root,
                            &sessions_dir,
                            restore,
                            &mut config,
                            &mut metadata,
                            &input.current,
                        )
                        .map_err(AgentLaunchError::from)?;
                        input.auto_resume_source_session_id = Some(restore.source.id.clone());
                        input.auto_resume_source_snapshot = Some(restore.source.clone());
                    }
                    expected_registry_row
                        .as_ref()
                        .map_err(|error| AgentLaunchError::from(error.clone()))?;
                    let preparation = super::continuation::prepare_manual_successor_before_pane(
                        &root,
                        &sessions_dir,
                        Some(&issuer),
                        &mut config,
                        match retry_stopped_predecessor.as_ref() {
                            Some(stopped) => Self::manual_retry_preparation_is_exact(
                                &sessions_dir,
                                stopped,
                                &operation_id,
                            )
                            .map_err(AgentLaunchError::from)?,
                            None => false,
                        },
                    );
                    manual_successor_prepared = match &config.execution_intent {
                        gwt_agent::ExecutionLaunchIntent::PreparedManualSuccessor(binding) => {
                            Some((config.working_dir.clone(), binding.clone()))
                        }
                        _ => None,
                    };
                    let _worktree_hold = preparation.map_err(AgentLaunchError::from)?;
                    if let Some(hold) = super::installation::review_hold_before_its_folder(
                        metadata.launch_feedback_context.as_ref(),
                        &root,
                        &sessions_dir,
                        input.origin,
                    ) {
                        input.launch_feedback_context = metadata.launch_feedback_context.clone();
                        review_held_before_its_folder = true;
                        return Err(AgentLaunchError::from(hold));
                    }
                    let phase = super::launch::LaunchPhaseTimer::start("owner_admission");
                    let reservation = metadata.launch_reservation_id.clone();
                    #[cfg(any(test, feature = "test-gh-guard"))]
                    let pause_after_scheduler_admission = || {
                        if let Some(checkpoint) = launch_checkpoint.as_ref().filter(|checkpoint| {
                            checkpoint.stage
                                == super::test_support::OwnerLaunchStage::SchedulerAdmissionPrepared
                        }) {
                            checkpoint.pause(super::test_support::OwnerLaunchEvidence {
                                id: id.clone(),
                                incarnation,
                                operation_id: operation_id.clone(),
                                session_id: None,
                                current: input.current.clone(),
                                session: None,
                                pty: None,
                                issuer: issuer.clone(),
                                grant: None,
                                pending_continue_work: None,
                                pending_fresh_execution: None,
                            });
                        }
                    };
                    let mut admitted = super::installation::prepare_owner_agent_admission(
                        super::installation::OwnerAgentAdmissionInput {
                            project_root: &root,
                            sessions_dir: &sessions_dir,
                            issue_link_cache_dir: &input.issue_link_cache_dir,
                            window_id: &id,
                            materializer_id: &input.materializer_id,
                            load_host_project_roots: &|| super::installation::owner_host_project_roots(&root),
                            #[cfg(any(test, feature = "test-gh-guard"))]
                            after_scheduler_admission: Some(&pause_after_scheduler_admission),
                            snapshot,
                            snapshot_tabs,
                            runtime_handles: &runtime_handles,
                            known_names: &known_names,
                            metadata: *metadata,
                            is_continue_work: input.is_continue_work,
                            restore_source: input.auto_resume_source_snapshot.as_ref(),
                        },
                        &mut config,
                    )
                    .inspect_err(|error| {
                        // The PM reads this refusal back with its instruction.
                        let recorded = reservation.as_deref().map_or(Ok(()), |id| {
                            crate::scheduler::fail_launch_reservation(&root, id, error)
                        });
                        if let Err(cause) = recorded {
                            tracing::warn!(%cause, "launch refusal was not recorded");
                        }
                        if error == super::installation::SCHEDULER_SPAWN_ADMISSION_STALE
                            && admission_feedback
                                .as_ref()
                                .is_some_and(|feedback| feedback.scheduler_review_dispatch)
                        {
                            input.launch_feedback_context = admission_feedback.clone();
                            review_held_before_its_folder = true;
                        }
                    })
                    .map_err(AgentLaunchError::from)?;
                    phase.finish();
                    input.workspace_resume_context = admitted.workspace_resume_context.take();
                    input.launch_feedback_context = admitted.launch_feedback_context.take();
                    input.pending_pm_project_root = config
                        .working_dir
                        .as_deref()
                        .filter(|path| crate::pm_registry::is_canonical_pm_worktree(path))
                        .map(|_| root.clone());
                    purpose_title = admitted.purpose_title.take();
                    if let Some(text) = first_message {
                        let after_handoff = input.is_continue_work
                            && config.session_mode == gwt_agent::SessionMode::Normal;
                        super::launch::append_first_message(&mut config, text, after_handoff);
                    }
                    if let Some(restore) = restore.as_mut() {
                        restore.launch_started = true;
                    }
                    #[cfg(any(test, feature = "test-gh-guard"))]
                    if let Some(checkpoint) = launch_checkpoint.as_ref().filter(|checkpoint| {
                        checkpoint.stage == super::test_support::OwnerLaunchStage::FinalizedBeforeRuntimePublication
                    }).cloned() {
                        let id = id.clone();
                        let operation_id = operation_id.clone();
                        let current = input.current.clone();
                        let issuer = issuer.clone();
                        crate::session_launch::set_finalized_session_post_save_hook_for_test(Box::new(move |session| {
                            checkpoint.pause(super::test_support::OwnerLaunchEvidence {
                                id, incarnation, operation_id, current,
                                session_id: Some(session.id.clone()), session: Some(session.clone()),
                                pty: None, issuer, grant: None,
                                pending_continue_work: None, pending_fresh_execution: None,
                            });
                            Ok(())
                        }));
                    }
                    super::launch::prepare_agent_launch(
                        super::launch::AgentLaunchInput {
                            sessions_dir: sessions_dir.clone(),
                            project_root: root.to_string_lossy().into_owned(),
                            window_id: id.clone(),
                            config: *config,
                            profile_config_path: gwt_core::paths::gwt_config_path(),
                            agent_capability_issuer: Some(issuer.clone()),
                            prepared_manual_launch_claim: admitted.prepared_manual_launch_claim,
                            scheduler_trust_candidate: admitted.scheduler_trust_candidate,
                            scheduler_launch: admitted.scheduler_launch,
                            pm_restore_prior: restore.as_ref().filter(|restore| crate::pm_registry::is_canonical_pm_worktree(&restore.source.worktree_path))
                                .map(|restore| (restore.source.clone(), restore.pm_prior_assignment.clone())),
                        },
                        move |event| {
                            let event = match event {
                                super::launch::AgentLaunchEvent::Stage(stage) => {
                                    OwnerEvent::LaunchProgress {
                                        operation_id: output_operation_id.clone(),
                                        id: output_id.clone(),
                                        incarnation,
                                        message: stage.message().into(),
                                        stage: Some(stage),
                                    }
                                }
                                super::launch::AgentLaunchEvent::Progress { message } => {
                                    OwnerEvent::LaunchProgress {
                                        operation_id: output_operation_id.clone(),
                                        id: output_id.clone(),
                                        incarnation,
                                        message,
                                        stage: None,
                                    }
                                }
                                super::launch::AgentLaunchEvent::TerminalOutput { data } => {
                                    OwnerEvent::PreparationOutput {
                                        operation_id: output_operation_id.clone(),
                                        id: output_id.clone(),
                                        incarnation,
                                        data,
                                    }
                                }
                                super::launch::AgentLaunchEvent::Toast {
                                    level,
                                    message,
                                    issue_number,
                                } => OwnerEvent::Notice {
                                    level,
                                    message,
                                    issue_number,
                                },
                            };
                            let _ = events.send(event);
                        },
                    )
                });
            let mut materialized_snapshot = result.as_ref().ok().and_then(|launch| {
                gwt_agent::Session::load(&sessions_dir.join(format!("{}.toml", launch.1))).ok()
            });
            if let Ok(launch) = &result {
                let (ack, registered) = mpsc::channel();
                if sender
                    .send(OwnerMessage::AgentMaterialized {
                        operation_id: operation_id.clone(),
                        id: id.clone(),
                        incarnation,
                        session_id: launch.1.clone(),
                        ack,
                    })
                    .is_ok()
                {
                    let _ = registered.recv();
                } else {
                    input.current.store(false, Ordering::Release);
                }
            }
            let token = result.as_ref().ok().and_then(|launch| {
                launch
                    .0
                    .env
                    .get(gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV)
                    .cloned()
            });
            // Unbound preparation publishes a provisional sidecar before a
            // physical child exists. Capture it before installation so failure
            // can retire only this exact pre-child record under its writer lease.
            let provisional_runtime = materialized_snapshot.as_ref().map(|snapshot| {
                let path = gwt_agent::runtime_state_path(&sessions_dir, &snapshot.id);
                match std::fs::read(path) {
                    Ok(bytes) => Ok(Some(bytes)),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
                    Err(error) => Err(error.to_string()),
                }
            });
            #[cfg(any(test, feature = "test-gh-guard"))]
            if let Some(checkpoint) = launch_checkpoint.as_ref().filter(|checkpoint| {
                checkpoint.stage == super::test_support::OwnerLaunchStage::MaterializedBeforeInstall
            }) {
                checkpoint.pause(super::test_support::OwnerLaunchEvidence {
                    id: id.clone(),
                    incarnation,
                    operation_id: operation_id.clone(),
                    session_id: materialized_snapshot
                        .as_ref()
                        .map(|snapshot| snapshot.id.clone()),
                    current: input.current.clone(),
                    session: materialized_snapshot.clone(),
                    pty: None,
                    issuer: issuer.clone(),
                    pending_continue_work: input.pending_continue_work.clone(),
                    pending_fresh_execution: input.pending_fresh_execution.clone().or_else(|| {
                        let launch = result.as_ref().ok()?;
                        let nonce = launch
                            .0
                            .env
                            .get(gwt_agent::GWT_CONTINUE_WORK_READY_NONCE_ENV)?;
                        super::launch_finalization::pending_fresh_execution_launch_from_session(
                            &sessions_dir,
                            &launch.1,
                            &launch.4,
                            &launch.11.agent_project_root,
                            launch.6,
                            launch.7.clone(),
                            input.workspace_resume_context.clone(),
                            input.launch_feedback_context.clone(),
                            nonce,
                            &launch.5,
                        )
                        .ok()
                    }),
                    grant: token
                        .as_deref()
                        .and_then(|token| issuer.grant_for_test(token)),
                });
            }
            let mut retirement_reason = None;
            let mut registry_cleanup = None;
            let mut result = result
                .and_then(|launch| {
                    super::installation::install_agent_launch(&mut input, launch, || {
                        #[cfg(any(test, feature = "test-gh-guard"))]
                        if let Some(gate) = test_pty_start_gate.as_ref() {
                            return Ok((gate.program.clone(), gate.args.clone()));
                        }
                        let executable =
                            std::env::current_exe().map_err(|error| error.to_string())?;
                        let gate =
                            crate::pty_start_gate::resolve_pty_start_gate_program(&executable)?;
                        Ok((
                            gate,
                            vec![crate::pty_start_gate::PTY_START_GATE_ARG.to_string()],
                        ))
                    })
                    .map_err(Into::into)
                })
                .map(|mut success| {
                    if let Err(error) = success.pane.resize(cols, rows) {
                        retirement_reason = Some(format!("agent pane resize failed: {error}"));
                    }
                    if let (Ok(registry), Ok(expected), Some(snapshot)) = (
                        &owner_registry,
                        &expected_registry_row,
                        success.session_snapshot.as_ref(),
                    ) {
                        match super::agent_dispatch::owned_process_window_state(
                            &root,
                            &id,
                            Some(snapshot),
                            Some(&success.active_session),
                            purpose_title.clone(),
                            expected.as_ref(),
                        ) {
                            Ok(row) => {
                                let cleanup = super::agent_dispatch::OwnedWindowRecordCleanup {
                                    registry: registry.clone(),
                                    registry_path: owner_registry_path.clone(),
                                    root: root.clone(),
                                    project_key: cleanup_project_key.clone(),
                                    canonical_id: id.clone(),
                                    expected_session_id: Some(snapshot.id.clone()),
                                };
                                match super::agent_dispatch::publish_owned_process_window(
                                    registry,
                                    &root,
                                    &id,
                                    expected.as_ref(),
                                    row,
                                    &input.current,
                                ) {
                                    Ok(()) => registry_cleanup = Some(cleanup),
                                    Err(error) => {
                                        if error.record_changed {
                                            registry_cleanup = Some(cleanup);
                                        }
                                        retirement_reason = Some(format!(
                                            "owner registry publication failed: {}",
                                            error.detail
                                        ));
                                    }
                                }
                            }
                            Err(error) => retirement_reason = Some(error),
                        }
                    }
                    success
                });
            let mut settlement_deadline = result
                .is_err()
                .then(|| enter_failed_launch_settlement_deadline(&mut launch_deadline));
            if let Err(error) = &mut result {
                if admission_feedback
                    .as_ref()
                    .is_some_and(|feedback| feedback.scheduler_delivery_id.is_some())
                {
                    // Why it failed, and not what then held up its cleanup.
                    let refusal = input.unsettled_genesis.as_ref();
                    let refusal = refusal.map_or(&error.detail, |unsettled| &unsettled.refusal);
                    let reported = monitor_launch_failure_detail(refusal);
                    if reported != *refusal {
                        error.detail = reported;
                    }
                }
            }
            let mut unspawned_runtime_retired = false;
            if result.is_err()
                && !input.physical_spawn_started
                && input.failed_launch.is_none()
                && input.current.load(Ordering::Acquire)
                && input.pending_fresh_execution.is_some()
                && retained_manual_predecessor.is_some()
            {
                if let Some((active, snapshot)) = input.failure_session.clone() {
                    match retire_unspawned_launch_runtime(
                        &sessions_dir,
                        &snapshot,
                        provisional_runtime.as_ref(),
                    ) {
                        Ok(stopped) => {
                            materialized_snapshot = Some(stopped.clone());
                            input.failure_session = Some((active, stopped));
                            unspawned_runtime_retired = true;
                        }
                        Err(error) => {
                            tracing::warn!(%error, "manual no-child provisional runtime remains unconfirmed")
                        }
                    }
                }
            }
            let mut durable_candidate_removed = input.removed_genesis_session.is_some();
            if result.is_err() {
                if let Some(pending) = input.pending_continue_work.as_ref() {
                    match super::launch_finalization::rollback_worker_continue_work(
                        &sessions_dir,
                        pending,
                    ) {
                        Ok(true) => durable_candidate_removed = true,
                        Ok(false) => {}
                        Err(error) => {
                            tracing::warn!(%error, "failed owner continuation retained exact recovery")
                        }
                    }
                }

                let preserve = input
                    .pending_fresh_execution
                    .as_ref()
                    .is_some_and(|pending| {
                        super::launch_finalization::pending_fresh_execution_activation_status(
                            pending,
                        ) != Some(false)
                    });
                let retain_manual_preparation = !input.physical_spawn_started
                    && input.failed_launch.is_none()
                    && input.current.load(Ordering::Acquire)
                    && retained_manual_predecessor.as_ref().is_some_and(|stopped| {
                        Self::manual_retry_preparation_is_exact(
                            &sessions_dir,
                            stopped,
                            &operation_id,
                        )
                        .is_ok()
                    });
                if let Some(pending) = input
                    .pending_fresh_execution
                    .as_ref()
                    .filter(|_| !retain_manual_preparation)
                {
                    match super::launch_finalization::rollback_worker_fresh_execution(
                        &sessions_dir,
                        pending,
                    ) {
                        Ok(true) => durable_candidate_removed = true,
                        Ok(false) => {}
                        Err(error) => {
                            tracing::warn!(%error, "failed agent launch retained fresh execution recovery")
                        }
                    }
                }
                if !preserve {
                    if let Some(token) = token {
                        issuer.revoke_token(&token);
                    }
                }
            }
            if result.is_err()
                && input.failed_launch.is_none()
                && input.pending_continue_work.is_none()
                && input.pending_fresh_execution.is_none()
            {
                if let Some((active, snapshot)) = input.failure_session.clone() {
                    match retire_unspawned_launch_runtime(
                        &sessions_dir,
                        &snapshot,
                        provisional_runtime.as_ref(),
                    ) {
                        Ok(stopped) => {
                            materialized_snapshot = Some(stopped.clone());
                            input.failure_session = Some((active, stopped));
                            unspawned_runtime_retired = true;
                        }
                        Err(error) => {
                            tracing::warn!(%error, "failed launch provisional runtime remains unconfirmed")
                        }
                    }
                }
            }
            let review_restore_capacity_hold = !input.physical_spawn_started
                && input.current.load(Ordering::Acquire)
                && restore.as_ref().is_some_and(|restore| {
                    restore.origin == gwt_agent::SessionLaunchOrigin::AutomaticRestore
                })
                && result.as_ref().is_err_and(|error| {
                    crate::machine_agent_admission::is_auto_capacity_hold(&error.detail)
                });
            let mut restore_cleanup_complete = true;
            if let (Err(error), Some(restore)) = (&result, restore.as_mut()) {
                if input.failed_launch.is_none() {
                    if review_restore_capacity_hold {
                        // A hold is not an attempt to replace the saved source.
                        restore.refuse("auto_capacity_hold", &error.detail, true);
                    }
                    if let Err(cleanup) = super::installation::finish_owner_restore_failure(
                        &root,
                        &sessions_dir,
                        restore,
                        &error.detail,
                    ) {
                        restore_cleanup_complete = false;
                        restore.refuse(
                            "restore_reconciliation_required",
                            format!(
                                "{}; cleanup requires reconciliation: {cleanup}",
                                error.detail
                            ),
                            true,
                        );
                    }
                }
            }
            if result.is_err()
                && input.failed_launch.is_none()
                && input.origin == gwt_agent::SessionLaunchOrigin::AutomaticRestore
            {
                if let Some((_, snapshot)) = input.failure_session.as_ref() {
                    match crate::session_finalizer::remove_restored_stopped_view(
                        &sessions_dir,
                        snapshot,
                    ) {
                        Ok(true) => {}
                        outcome => {
                            restore_cleanup_complete = false;
                            tracing::warn!(
                                ?outcome,
                                "failed restore candidate cleanup remains unconfirmed"
                            );
                            if let Some(restore) = restore.as_mut() {
                                restore.refuse("restore_reconciliation_required",
                                    "The restored window could not be cleaned up. Restore is paused. Open Logs and review the restore error before reopening the window.", true);
                            }
                        }
                    }
                }
            }
            if review_restore_capacity_hold
                && (!unspawned_runtime_retired || !restore_cleanup_complete)
            {
                restore_cleanup_complete = false;
                if let Some(restore) = restore.as_mut() {
                    restore.refuse(
                        "auto_capacity_reconciliation_required",
                        "The automatic review restore was held for capacity. Candidate cleanup requires reconciliation before retry.",
                        true,
                    );
                }
            }
            let compensated_cleanup = !input.physical_spawn_started
                && input.failed_launch.is_none()
                && input
                    .removed_genesis_session
                    .as_ref()
                    .is_some_and(|removed| {
                        matches!(
                            gwt_agent::inspect_session_path(
                                &sessions_dir.join(format!("{}.toml", removed.session_id)),
                            ),
                            gwt_agent::SessionPathState::Missing
                        ) && crate::session_launch::durable_launch_recovery_path(
                            &sessions_dir,
                            &removed.session_id,
                        )
                        .is_ok_and(|path| {
                            std::fs::symlink_metadata(path)
                                .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
                        })
                    });
            let cancelled_cleanup = restore_cleanup_complete
                && (!input.current.load(Ordering::Acquire) || compensated_cleanup)
                && (!input.physical_spawn_started || unspawned_runtime_retired)
                && result.is_err()
                && materialized_snapshot.as_ref().is_none_or(|snapshot| {
                    match gwt_agent::inspect_session_path(
                        &sessions_dir.join(format!("{}.toml", snapshot.id)),
                    ) {
                        gwt_agent::SessionPathState::Missing => true,
                        gwt_agent::SessionPathState::Present(_)
                            if snapshot.execution_binding.is_none() =>
                        {
                            crate::session_finalizer::remove_restored_stopped_view(
                                &sessions_dir,
                                snapshot,
                            )
                            .unwrap_or(false)
                        }
                        _ => false,
                    }
                });
            let cancelled_cleanup = cancelled_cleanup
                || (restore_cleanup_complete
                    && restore
                        .as_ref()
                        .is_some_and(|restore| restore.refusal.is_some())
                    && result.is_err()
                    && input.failed_launch.is_none());
            let unproved_manual_cleanup = manual_successor_prepared.is_some()
                && !input.current.load(Ordering::Acquire)
                && result.is_err()
                && materialized_snapshot.is_none()
                && input.failure_session.is_none()
                && input.failed_launch.is_none()
                && !input.physical_spawn_started
                && input.pending_fresh_execution.is_none()
                && input.pending_continue_work.is_none();
            let mut cancelled_cleanup = if unproved_manual_cleanup {
                let (worktree, binding) = manual_successor_prepared
                    .as_ref()
                    .expect("unmaterialized Manual cleanup has a captured preparation");
                match worktree.as_ref().map_or(Ok(false), |worktree| {
                    super::continuation::abort_unmaterialized_manual_successor(
                        &root,
                        &sessions_dir,
                        worktree,
                        binding,
                        &operation_id,
                    )
                }) {
                    Ok(true) => {
                        durable_candidate_removed = true;
                        cancelled_cleanup
                    }
                    Ok(false) => false,
                    Err(error) => {
                        tracing::warn!(%error, "cancelled Manual preparation requires reconciliation");
                        false
                    }
                }
            } else {
                cancelled_cleanup
            };
            let cleanup_monitor_window_record = || -> Result<(), String> {
                if let (Ok(registry), Ok(expected)) = (&owner_registry, &expected_registry_row) {
                    super::agent_dispatch::OwnedWindowRecordCleanup {
                        registry: registry.clone(),
                        registry_path: owner_registry_path.clone(),
                        root: root.clone(),
                        project_key: cleanup_project_key.clone(),
                        canonical_id: id.clone(),
                        expected_session_id: expected
                            .as_ref()
                            .and_then(|row| row.session_id.clone()),
                    }
                    .finish()?;
                }
                Ok(())
            };
            let mut stale_monitor_cleanup = None;
            let mut admission = MonitorAdmissionSettlement::Unsettled;
            if let Err(error) = &result {
                if !input.physical_spawn_started
                    && input.failure_session.is_none()
                    && input.failed_launch.is_none()
                    && materialized_snapshot.is_none()
                    && input.auto_resume_source_snapshot.is_none()
                    && input.pending_fresh_execution.is_none()
                    && input.pending_continue_work.is_none()
                    && expected_registry_row
                        .as_ref()
                        .is_ok_and(|row| row.as_ref().is_none_or(|row| row.session_id.is_none()))
                {
                    let stale =
                        error.detail == super::installation::SCHEDULER_SPAWN_ADMISSION_STALE;
                    if let (true, Some(feedback), Ok(registry)) = (
                        stale,
                        admission_feedback.as_ref().filter(|feedback| {
                            feedback.scheduler_delivery_id.is_some()
                                && !feedback.scheduler_review_dispatch
                                && feedback.scheduler_autonomous_handoff.is_none()
                        }),
                        &owner_registry,
                    ) {
                        let cleanup = StaleMonitorLaunchCleanup {
                            row: super::agent_dispatch::OwnedWindowRecordCleanup {
                                registry: registry.clone(),
                                registry_path: owner_registry_path.clone(),
                                root: root.clone(),
                                project_key: cleanup_project_key.clone(),
                                canonical_id: id.clone(),
                                expected_session_id: None,
                            },
                            feedback: feedback.clone(),
                        };
                        match cleanup.finish(&input.current) {
                            Ok(committed) => {
                                cancelled_cleanup = true;
                                if committed {
                                    admission = MonitorAdmissionSettlement::Deferred;
                                }
                            }
                            Err(error) => {
                                tracing::warn!(%error, "stale Monitor admission cleanup remains unconfirmed");
                                stale_monitor_cleanup = Some(cleanup);
                            }
                        }
                    } else if !stale {
                        match retry_unclaimed_monitor_capacity(
                            &root,
                            admission_feedback.as_ref(),
                            &input.current,
                            &error.detail,
                        )
                        .and_then(|requeued| {
                            if requeued {
                                return Ok(Some(MonitorAdmissionSettlement::Deferred));
                            }
                            fail_unclaimed_monitor_admission(
                                &root,
                                admission_feedback.as_ref(),
                                &input.current,
                                &error.detail,
                                error.retryable,
                            )
                            .map(|failed| failed.then_some(MonitorAdmissionSettlement::Failed))
                        }) {
                            Ok(Some(settlement)) => match cleanup_monitor_window_record() {
                                Ok(()) => admission = settlement,
                                Err(error) => {
                                    tracing::warn!(%error, "unclaimed Monitor admission row cleanup remains unconfirmed");
                                }
                            },
                            Ok(None) => {
                                if monitor_launch_was_withdrawn(
                                    &root,
                                    admission_feedback.as_ref(),
                                    &error.detail,
                                ) && cleanup_monitor_window_record()
                                    .inspect_err(|error| tracing::warn!(%error, "withdrawn launch row cleanup remains unconfirmed"))
                                    .is_ok()
                                {
                                    admission = MonitorAdmissionSettlement::Withdrawn;
                                }
                            }
                            Err(error) => {
                                tracing::warn!(%error, "unclaimed Monitor admission settlement remains unconfirmed");
                            }
                        }
                    }
                }
            }
            if let Err(error) = &mut result {
                // Review dispatches are excluded from unclaimed delivery settlement,
                // so a review hold cannot overwrite a committed admission failure.
                let deferred_review = input.origin == gwt_agent::SessionLaunchOrigin::Launch
                    && admission_feedback
                        .as_ref()
                        .is_some_and(|feedback| feedback.scheduler_review_dispatch)
                    && super::installation::review_start_waits(&error.detail);
                if deferred_review {
                    let cleanup = (|| {
                        if review_held_before_its_folder && input.current.load(Ordering::Acquire) {
                            return cleanup_monitor_window_record();
                        }
                        let (active, stopped) = input
                            .failure_session
                            .as_ref()
                            .filter(|_| {
                                unspawned_runtime_retired
                                    && !input.physical_spawn_started
                                    && input.current.load(Ordering::Acquire)
                            })
                            .ok_or("unspawned review Session is unconfirmed")?;
                        if !crate::session_finalizer::remove_restored_stopped_view(
                            &sessions_dir,
                            stopped,
                        )
                        .map_err(|error| error.to_string())?
                        {
                            return Err("unspawned review Session changed before cleanup".into());
                        }
                        if super::workspace::session_uses_ephemeral_worktree_for_project(
                            Some(&root),
                            active,
                        ) {
                            super::workspace::finalize_ephemeral_worktree_for_project(
                                Some(&root),
                                active,
                            );
                        }
                        cleanup_monitor_window_record()
                    })();
                    match cleanup {
                        Ok(()) => admission = MonitorAdmissionSettlement::Deferred,
                        Err(cleanup) => {
                            error.detail = format!(
                                "Review launch cleanup requires reconciliation: {cleanup}. {}",
                                error.detail
                            );
                        }
                    }
                }
            }
            let mut monitor_failure_committed = admission.is_committed();
            let launch_withdrawn = matches!(admission, MonitorAdmissionSettlement::Withdrawn);
            if let Some(error) = result.as_ref().err().filter(|_| {
                admission.reports_failure()
                    && restore
                        .as_ref()
                        .filter(|restore| {
                            restore.origin == gwt_agent::SessionLaunchOrigin::AutomaticRestore
                        })
                        .and_then(|restore| restore.refusal.as_ref())
                        .is_none_or(|refusal| {
                            !super::installation::is_expected_restore_exclusion(&refusal.code)
                        })
            }) {
                let source = restore
                    .as_ref()
                    .map(|restore| &restore.source)
                    .or(input.auto_resume_source_snapshot.as_ref())
                    .or_else(|| input.failure_session.as_ref().map(|(_, snapshot)| snapshot))
                    .or(materialized_snapshot.as_ref());
                let sanitized = super::launch::sanitize_launch_log_error(&error.detail);
                tracing::error!(target: "gwt::agent_launch", stage = "launch_complete",
                    window_id = %input.window_id, tab_id = %input.tab_id,
                    raw_window_id = input.window_id.rsplit_once("::").map_or(input.window_id.as_str(), |(_, raw)| raw),
                    session_id = source.map(|session| session.id.as_str()).unwrap_or("unknown"),
                    agent_id = source.map(|session| session.agent_id.command()).unwrap_or("unknown"),
                    branch = source.map(|session| session.branch.as_str()).unwrap_or("unknown"),
                    error = %sanitized, "window launch failed");
                crate::error_report::report_error_and_publish(
                    gwt_core::error_ledger::ErrorKind::LaunchFailure,
                    sanitized,
                    gwt_core::error_ledger::ErrorTarget {
                        window_id: Some(input.window_id.clone()),
                        session_id: source.map(|session| session.id.clone()),
                        project_root: Some(input.project_root.display().to_string()),
                        issue: source
                            .and_then(|session| session.linked_issue_number)
                            .or(linked_issue_number),
                    },
                );
            }
            if let Err(error) = &mut result {
                let launch = restored_monitor_launch.or_else(|| {
                    let feedback = input.launch_feedback_context.as_ref().filter(|feedback| {
                        feedback.scheduler_delivery_id.is_some()
                            || feedback.scheduler_autonomous_handoff.is_some()
                    })?;
                    Some(super::monitor::MonitorLaunch {
                        root: root.clone(),
                        id: id.clone(),
                        incarnation,
                        session_id: input
                            .failure_session
                            .as_ref()
                            .map(|(_, session)| session.id.clone())
                            .unwrap_or_default(),
                        agent_id: input
                            .failure_session
                            .as_ref()
                            .map(|(active, _)| active.agent_id.clone())
                            .unwrap_or_default(),
                        materializer_id: input.materializer_id.clone(),
                        feedback: feedback.clone(),
                        current: input.current.clone(),
                        source: None,
                    })
                });
                let launch = launch.filter(|_| {
                    !monitor_failure_committed
                        && stale_monitor_cleanup.is_none()
                        && restore
                            .as_ref()
                            .is_none_or(|restore| restore.account_switch.is_none())
                        && input.failed_launch.is_none()
                });
                if let Some(launch) = launch.as_ref().filter(|_| {
                    input.physical_spawn_started
                        && !unspawned_runtime_retired
                        && !durable_candidate_removed
                }) {
                    // The refused spawn left no process, only records that
                    // another gwt operation held. Until they are taken back the
                    // delivery cannot be settled, and nothing else would settle it.
                    let mut wait = REFUSED_LAUNCH_SETTLEMENT_RETRY;
                    loop {
                        drop(settlement_deadline.take());
                        settlement_deadline = Some(enter_failed_launch_settlement_deadline(
                            &mut launch_deadline,
                        ));
                        match retry_refused_launch_cleanup(&sessions_dir, &root, &mut input) {
                            Ok(true) => {
                                durable_candidate_removed = true;
                                if let Some(unsettled) = input.unsettled_genesis.take() {
                                    error.detail =
                                        monitor_launch_failure_detail(&unsettled.refusal);
                                }
                                break;
                            }
                            Ok(false) => break,
                            Err(cleanup) => tracing::warn!(target: "gwt.launch.timing",
                                window_id = %id, reason = %cleanup,
                                "refused launch cleanup waits for its records"),
                        }
                        if owner_residency.borrow().exit_started || !launch.still_owns_delivery() {
                            break;
                        }
                        // Quit waits for this worker, so it wakes to look for one.
                        let mut left = wait;
                        while !left.is_zero() && !owner_residency.borrow().exit_started {
                            let step = left.min(REFUSED_LAUNCH_EXIT_CHECK);
                            thread::sleep(step);
                            left -= step;
                        }
                        wait = (wait * 2).min(REFUSED_LAUNCH_SETTLEMENT_RETRY_CAP);
                    }
                }
                if let Some(launch) = launch.filter(|_| {
                    !input.physical_spawn_started
                        || unspawned_runtime_retired
                        || durable_candidate_removed
                }) {
                    let no_delivery_target = input.failure_session.as_ref()
                        .filter(|_| launch.feedback.scheduler_delivery_id.is_none()
                            && launch.feedback.scheduler_autonomous_handoff.is_some())
                        .and_then(|(_, snapshot)| {
                            let issue = launch.feedback.scheduler_launch_binding_issue_number()?;
                            super::installation::autonomous_handoff_delivery_target_for_session(
                                snapshot, issue, &launch.id, None, &launch.materializer_id,
                            ).inspect_err(|error| {
                                tracing::warn!(%error, "unspawned answer target proof is unavailable");
                            }).ok()
                        });
                    match launch.commit_unspawned_failure(
                        &error.detail,
                        error.retryable,
                        no_delivery_target.as_ref(),
                    ) {
                        Ok(true) => {
                            let cleanup = (|| -> Result<(), String> {
                                if let Some((_, snapshot)) = input
                                    .failure_session
                                    .as_ref()
                                    .filter(|_| !durable_candidate_removed)
                                {
                                    if !crate::session_finalizer::remove_restored_stopped_view(
                                        &sessions_dir,
                                        snapshot,
                                    )
                                    .map_err(|error| error.to_string())?
                                    {
                                        return Err(
                                            "failed Monitor Session changed before exact cleanup"
                                                .into(),
                                        );
                                    }
                                }
                                cleanup_monitor_window_record()?;
                                if let Some(pending) = input.pending_fresh_execution.as_ref() {
                                    crate::session_launch::recovery::clear_durable_launch_recovery(
                                        &sessions_dir,
                                        &pending.binding.session_id,
                                    )
                                    .map_err(|error| error.to_string())?;
                                }
                                Ok(())
                            })();
                            match cleanup {
                                Ok(()) => monitor_failure_committed = true,
                                Err(error) => {
                                    tracing::warn!(%error, "failed Monitor admission cleanup remains unconfirmed")
                                }
                            }
                        }
                        Ok(false) => {}
                        Err(error) => {
                            tracing::warn!(%error, "failed Monitor admission remains unconfirmed")
                        }
                    }
                }
            }
            let launch_failure = match (&result, input.failure_session.clone()) {
                (Err(error), Some((active, snapshot)))
                    if input.origin != gwt_agent::SessionLaunchOrigin::AutomaticRestore
                        && input.failed_launch.is_none()
                        && input.pending_continue_work.is_none()
                        && input.pending_fresh_execution.is_none()
                        && unspawned_runtime_retired
                        && !monitor_failure_committed
                        && input.current.load(Ordering::Acquire) =>
                {
                    let publication = (|| -> Result<gwt_agent::Session, String> {
                        let registry = owner_registry.as_ref().map_err(Clone::clone)?;
                        let expected = expected_registry_row.as_ref().map_err(Clone::clone)?;
                        match gwt_agent::update_session_if_matches_with(
                            &sessions_dir, &snapshot,
                            |current, expected| Ok(serde_json::to_value(current)? == serde_json::to_value(expected)?),
                            |current| {
                                let mut row = super::agent_dispatch::owned_process_window_state(
                                    &root, &id, Some(current), Some(&active), purpose_title.clone(), expected.as_ref(),
                                ).map_err(std::io::Error::other)?;
                                row.status = crate::WindowProcessStatus::Error;
                                row.dynamic_title_detail = Some(super::launch::sanitize_launch_log_error(&error.detail));
                                super::agent_dispatch::publish_owned_process_window(
                                    registry, &root, &id, expected.as_ref(), row, &input.current,
                                ).map_err(|failure| std::io::Error::other(failure.detail))?;
                                Ok(current.clone())
                            },
                        ).map_err(|error| error.to_string())? {
                            gwt_agent::SessionSnapshotUpdateOutcome::Updated(snapshot) => Ok(snapshot),
                            _ => Err("failed manual launch Session changed before diagnostic publication".into()),
                        }
                    })();
                    match publication {
                        Ok(published) => {
                            let session_fingerprint =
                                super::events::launch_failure_session_fingerprint(&published)
                                    .expect(
                                    "a persisted Session has a serializable diagnostic fingerprint",
                                );
                            input.failure_session = Some((active, published));
                            Some(super::events::OwnerLaunchFailure {
                                id: id.clone(),
                                incarnation,
                                host_pid: std::process::id(),
                                host_instance_id: input.materializer_id.clone(),
                                session_id: snapshot.id.clone(),
                                session_fingerprint,
                                detail: error.detail.clone(),
                                error_code: error.error_code.into(),
                                retryable: error.retryable,
                            })
                        }
                        Err(error) => {
                            tracing::warn!(%error, "failed manual launch diagnostic remains unpublished");
                            None
                        }
                    }
                }
                _ => None,
            };
            if let Some(restore) = restore.as_mut().filter(|restore| {
                restore
                    .refusal
                    .as_ref()
                    .is_some_and(|refusal| refusal.remove_placeholder)
            }) {
                restore.registry_after = Some(
                    restore
                        .registry
                        .lock()
                        .map(|registry| registry.persisted().clone())
                        .map_err(|error| error.to_string()),
                );
            }
            let completion = AgentPrepared {
                monitor_failure_committed,
                launch_withdrawn,
                launch_failure,
                restore,
                retirement_reason,
                registry_cleanup,
                cancelled_cleanup,
                stale_monitor_cleanup,
                durable_candidate_removed,
                purpose_title,
                operation_id,
                input,
                result,
            };
            #[cfg(any(test, feature = "test-gh-guard"))]
            if let Some(checkpoint) = launch_checkpoint.filter(|checkpoint| {
                checkpoint.stage == super::test_support::OwnerLaunchStage::PreparedBeforeMailbox
            }) {
                let success = completion
                    .result
                    .as_ref()
                    .ok()
                    .or(completion.input.failed_launch.as_deref());
                checkpoint.pause(super::test_support::OwnerLaunchEvidence {
                    id: completion.input.window_id.clone(),
                    incarnation,
                    operation_id: completion.operation_id.clone(),
                    session_id: completion
                        .result
                        .as_ref()
                        .ok()
                        .map(|success| success.active_session.session_id.clone())
                        .or_else(|| {
                            completion
                                .input
                                .failed_launch
                                .as_ref()
                                .map(|success| success.active_session.session_id.clone())
                        }),
                    current: completion.input.current.clone(),
                    session: success.and_then(|success| {
                        success
                            .session_snapshot
                            .clone()
                            .or_else(|| success.cached_session.clone())
                    }),
                    pty: success.map(|success| success.pane.shared_pty()),
                    issuer: issuer.clone(),
                    pending_continue_work: completion.input.pending_continue_work.clone(),
                    pending_fresh_execution: completion.input.pending_fresh_execution.clone(),
                    grant: success
                        .and_then(|success| success.capability_token.as_deref())
                        .and_then(|token| issuer.grant_for_test(token)),
                });
            }
            if completion.result.is_ok() {
                owner_phase.finish();
            } else {
                drop(owner_phase);
            }
            if let Err(error) = sender.send(OwnerMessage::AgentPrepared(Box::new(completion))) {
                if let OwnerMessage::AgentPrepared(mut prepared) = error.0 {
                    let captured = match prepared.result {
                        Ok(success) => Some(Box::new(success)),
                        Err(_) => prepared.input.failed_launch.take(),
                    };
                    if let Some(success) = captured {
                        if let Err(error) = abandon_agent_launch(
                            &success,
                            &prepared.input.sessions_dir,
                            &issuer,
                            prepared.durable_candidate_removed,
                            prepared.registry_cleanup.as_ref(),
                        ) {
                            tracing::error!(%error, "lost owner launch completion retained exact recovery evidence");
                        }
                    }
                }
            }
        });
    }
    pub(crate) fn failed_launch_diagnostic_snapshot(
        &self,
        id: &str,
        session_id: &str,
    ) -> Option<(u64, gwt_agent::Session, Vec<u8>)> {
        let raw = id.strip_prefix(&format!("{}::", self.project_key))?;
        let row = self.registry_projection.windows.iter().find(|row| {
            row.id == raw
                && row.session_id.as_deref() == Some(session_id)
                && row.status == crate::WindowProcessStatus::Error
        })?;
        self.agent_operations.values().find_map(|operation| {
            let session = operation.failed_session.as_ref()?;
            if operation.id != id
                || session.id != session_id
                || !operation.current.load(Ordering::Acquire)
                || row.agent_id.as_deref() != Some(session.agent_id.command())
            {
                return None;
            }
            let receipt = operation.result.as_ref()?.as_ref().ok()?;
            let failure: super::events::OwnerLaunchFailure =
                serde_json::from_value(receipt.get("launch_failure")?.clone()).ok()?;
            if failure.id != id
                || failure.incarnation != operation.incarnation
                || failure.host_pid != std::process::id()
                || failure.host_instance_id != self.host_instance_id
                || failure.session_id != session.id
                || super::events::launch_failure_session_fingerprint(session)
                    .ok()
                    .as_deref()
                    != Some(failure.session_fingerprint.as_str())
            {
                return None;
            }
            Some((
                operation.incarnation,
                session.clone(),
                super::agent_dispatch::launch_error_terminal_bytes(&failure.detail),
            ))
        })
    }

    fn close_failed_manual_launch(&mut self, operation_id: &str) {
        let Some(expected) = self
            .agent_operations
            .get(operation_id)
            .and_then(|operation| operation.failed_session.clone())
        else {
            return;
        };
        let (reply, cleanup) = oneshot::channel();
        self.close_stopped_owner_session(expected.id.clone(), Box::new(expected), reply);
        self.agent_dispatch_jobs += 1;
        let sender = self.sender.clone();
        let operation_id = operation_id.to_string();
        spawn_owner_worker(move || {
            let cleanup = cleanup.blocking_recv().unwrap_or_else(|_| {
                Err("owner stopped before failed manual launch cleanup".into())
            });
            let _ = sender.send(OwnerMessage::ProcessLaunchFailed {
                operation_id,
                detail: "manual launch cancelled before GUI installation".into(),
                cleanup,
            });
        });
    }

    fn finish_agent_operation(&mut self, operation_id: &str, mut result: OwnerReply) {
        if let Some(operation) = self.agent_operations.get_mut(operation_id) {
            drop(operation.pane_create_timer.take());
            // Exact compensation is immutable readback even if a later
            // physical/registry cleanup attempt still needs reconciliation.
            if let Some(Ok(captured)) = operation.result.as_ref().filter(|cached| {
                cached
                    .as_ref()
                    .is_ok_and(|value| value.get("compensated_launch_failure").is_some())
            }) {
                let mut captured = captured.clone();
                if let Err(error) = &result {
                    captured["compensated_launch_failure"]["error"] = json!(error);
                }
                result = Ok(captured);
            }
            operation.result = Some(result.clone());
            let wire_result = match (&result, operation.retained_manual_failure.as_ref()) {
                (Err(_), Some(failure)) if operation.current.load(Ordering::Acquire) => {
                    Ok(json!({"retained_manual_failure": failure}))
                }
                _ => result.clone(),
            };
            for reply in operation.replies.drain(..) {
                let _ = reply.send(wire_result.clone());
            }
            let cancellation = if operation.cancellation_cleaned {
                Ok(json!({"cancelled":true,"id":operation.id,"operation_id":operation_id}))
            } else {
                Err("cancelled launch cleanup requires exact reconciliation".to_string())
            };
            for reply in operation.cancel_replies.drain(..) {
                let _ = reply.send(cancellation.clone());
            }
            if result.is_err()
                || result
                    .as_ref()
                    .is_ok_and(|value| value.get("compensated_launch_failure").is_some())
            {
                for event in operation.early_events.drain(..) {
                    if let TransportEvent::FreshExecutionReadyResend { reply, .. } = event {
                        Self::refuse_readiness(
                            &reply,
                            "the exact launch failed before readiness installation",
                        );
                    }
                }
            }
        }
    }
    fn agent_prepared(&mut self, prepared: AgentPrepared) {
        let AgentPrepared {
            monitor_failure_committed,
            launch_withdrawn,
            launch_failure,
            restore,
            retirement_reason,
            registry_cleanup,
            cancelled_cleanup,
            stale_monitor_cleanup,
            durable_candidate_removed,
            purpose_title,
            operation_id,
            mut input,
            result,
        } = prepared;
        let id = input.window_id;
        let incarnation = input.incarnation;
        let current = self
            .agent_operations
            .get(&operation_id)
            .is_some_and(|operation| operation.id == id && operation.incarnation == incarnation)
            && self.pending.get(&id) == Some(&incarnation)
            && !self.stopping
            && input.current.load(Ordering::Acquire)
            && !self.runtimes.contains_key(&id)
            && !self.closing.contains_key(&id)
            && !self
                .retirements
                .keys()
                .any(|(candidate, _)| candidate == &id);
        let success = match result {
            Err(error) => {
                if restore
                    .as_ref()
                    .is_some_and(|restore| restore.account_switch.is_some())
                {
                    self.discard_account_switch(&id);
                }
                if monitor_failure_committed {
                    if self.pending.get(&id) == Some(&incarnation) {
                        self.pending.remove(&id);
                    }
                    if let Some(operation) = self.agent_operations.get_mut(&operation_id) {
                        operation.cancellation_cleaned = true;
                    }
                    self.refresh_registry_projection();
                    let review_deferred = super::installation::review_start_waits(&error.detail)
                        && input
                            .launch_feedback_context
                            .as_ref()
                            .is_some_and(|feedback| feedback.scheduler_review_dispatch);
                    // A pending review only exists in the requesting GUI.
                    // Its exact RPC receipt identifies the launch operation.
                    if !review_deferred {
                        if !launch_withdrawn {
                            let _ = self.events.send(OwnerEvent::LaunchFailed {
                                id: id.clone(),
                                incarnation,
                                detail: super::monitor::launch_failure_message(&error.detail),
                            });
                        }
                        let _ = self.events.send(OwnerEvent::WindowRemoved {
                            id: id.clone(),
                            incarnation,
                            session_id: None,
                        });
                    }
                    self.finish_agent_operation(
                        &operation_id,
                        Ok(json!({
                            "id": id, "incarnation": incarnation, "host_pid": std::process::id(),
                            "host_instance_id": self.host_instance_id,
                            "monitor_failure_closed": {
                                "detail": error.detail, "withdrawn": launch_withdrawn,
                            },
                        })),
                    );
                    return;
                }

                if let Some(removed_genesis_session) = input.removed_genesis_session.take() {
                    let failure = super::events::OwnerCompensatedLaunchFailure {
                        error: error.detail.clone(),
                        removed_genesis_session,
                    };
                    if let Some(operation) = self.agent_operations.get_mut(&operation_id) {
                        operation.result = Some(Ok(json!({
                            "id": id, "incarnation": incarnation, "host_pid": std::process::id(),
                            "host_instance_id": self.host_instance_id,
                            "compensated_launch_failure": failure,
                        })));
                    }
                }
                if let Some(failure) = launch_failure {
                    if self.pending.get(&id) == Some(&incarnation) {
                        self.pending.remove(&id);
                    }
                    if let Some(operation) = self.agent_operations.get_mut(&operation_id) {
                        operation.failed_session = input
                            .failure_session
                            .as_ref()
                            .map(|(_, snapshot)| snapshot.clone());
                        operation.result = Some(Ok(json!({
                            "id":failure.id, "incarnation":failure.incarnation,
                            "host_pid":failure.host_pid, "host_instance_id":failure.host_instance_id,
                            "session_id":failure.session_id, "launch_failure":failure,
                        })));
                    }
                    self.refresh_registry_projection();
                    if !current {
                        self.close_failed_manual_launch(&operation_id);
                    } else {
                        let receipt = self
                            .agent_operations
                            .get(&operation_id)
                            .and_then(|operation| operation.result.clone())
                            .expect("captured failed launch operation");
                        self.finish_agent_operation(&operation_id, receipt);
                    }
                    return;
                }
                if let Some(failed) = input.failed_launch.take() {
                    self.start_retirement(
                        id,
                        incarnation,
                        Retirement::Agent {
                            restore: restore.map(Box::new),
                            success: failed,
                            sessions_dir: input.sessions_dir,
                            operation_id,
                            durable_candidate_removed,
                            registry_cleanup,
                        },
                        None,
                        Some(error.detail),
                    );
                    return;
                }
                if let Some(pending) = input.pending_continue_work.as_ref() {
                    if durable_candidate_removed {
                        self.continue_work_outcome(
                            pending,
                            super::continuation::CachedContinueWorkOutcome {
                                work_id: pending.work_id.clone(),
                                outcome: crate::ContinueWorkOutcomeKind::Failed,
                                message: Some(format!(
                                    "Continue work launch failed before activation: {}",
                                    error.detail
                                )),
                                error_code: Some(error.error_code.into()),
                                retryable: error.retryable,
                            },
                            true,
                        );
                    } else if super::launch_finalization::pending_execution_activation_status(
                        pending,
                    ) != Some(true)
                    {
                        self.continue_work_outcome(pending, super::continuation::CachedContinueWorkOutcome {
                            work_id: pending.work_id.clone(), outcome: crate::ContinueWorkOutcomeKind::Failed,
                            message: Some("The failed continuation could not commit its exact cleanup; retry reconciliation.".into()),
                            error_code: Some("continuation_reconciliation_required".into()), retryable: true,
                        }, false);
                    }
                }
                if self.pending.get(&id) == Some(&incarnation) {
                    self.pending.remove(&id);
                }
                let retained = current
                    && !input.physical_spawn_started
                    && input.failed_launch.is_none()
                    && self
                        .agent_operations
                        .get(&operation_id)
                        .and_then(|operation| operation.manual_predecessor_stopped.as_ref())
                        .is_some_and(|stopped| {
                            Self::manual_retry_preparation_is_exact(
                                &input.sessions_dir,
                                stopped,
                                &operation_id,
                            )
                            .is_ok()
                        });
                if let Some(operation) = self.agent_operations.get_mut(&operation_id) {
                    operation.cancellation_cleaned = cancelled_cleanup;
                    operation.stale_monitor_cleanup = stale_monitor_cleanup;
                    if retained {
                        operation.retained_manual_failure =
                            Some(super::events::OwnerRetainedManualLaunchFailure {
                                id: id.clone(),
                                operation_id: operation_id.clone(),
                                incarnation,
                                host_pid: std::process::id(),
                                host_instance_id: self.host_instance_id.clone(),
                                detail: error.detail.clone(),
                            });
                    }
                }
                let result = restore
                    .as_ref()
                    .map(|restore| Ok(restore.outcome(&error.detail)))
                    .unwrap_or_else(|| Err(error.detail));
                if let Some(restore) = restore
                    .as_ref()
                    .filter(|restore| restore.registry_after.is_some())
                {
                    match restore
                        .registry_after
                        .as_ref()
                        .expect("captured restore readback")
                    {
                        Ok(snapshot) => {
                            // A sibling worker may have published newer rows. Apply only
                            // this exact source's committed deletions, never an older layout.
                            self.registry_projection.windows.retain(|row| {
                                row.session_id.as_deref() != Some(restore.source.id.as_str())
                                    || !restore
                                        .placeholders
                                        .iter()
                                        .any(|expected| expected.id == row.id)
                                    || snapshot
                                        .windows
                                        .iter()
                                        .any(|remaining| remaining.id == row.id)
                            });
                        }
                        Err(error) => {
                            self.finish_agent_operation(
                                &operation_id,
                                Err(format!(
                                    "restore registry readback requires reconciliation: {error}"
                                )),
                            );
                            return;
                        }
                    }
                } else {
                    self.refresh_registry_projection();
                }
                self.finish_agent_operation(&operation_id, result);
                return;
            }
            Ok(success) => success,
        };
        if !current || success.session_snapshot.is_none() || retirement_reason.is_some() {
            self.start_retirement(
                id,
                incarnation,
                Retirement::Agent {
                    restore: restore.map(Box::new),
                    success: Box::new(success),
                    sessions_dir: input.sessions_dir,
                    operation_id,
                    durable_candidate_removed: false,
                    registry_cleanup,
                },
                None,
                Some(
                    retirement_reason
                        .unwrap_or_else(|| "agent launch cancelled before installation".into()),
                ),
            );
            return;
        }
        self.pending.remove(&id);
        if let Some(operation) = self.agent_operations.get_mut(&operation_id) {
            operation.pending_continue = None;
        }
        let snapshot = success.session_snapshot.expect("validated durable Session");
        let member_cleanup = success
            .member_reservation
            .clone()
            .map(|reservation| (snapshot.clone(), reservation));
        let named_assignment = snapshot.clone();
        let predecessor_session_id = success.predecessor_session_id.clone();
        let session_id = success.active_session.session_id.clone();
        let awaiting_readiness =
            success.pending_fresh_execution.is_some() || success.pending_continue_work.is_some();
        let initial_prompt_file = success.initial_prompt_file;
        let readiness_deadline = success
            .pending_fresh_execution
            .as_ref()
            .map(|pending| &pending.operation_id)
            .or_else(|| {
                success
                    .pending_continue_work
                    .as_ref()
                    .map(|pending| &pending.operation_id)
            })
            .map(|operation_id| {
                let watch =
                    super::launch_readiness::ContinueWorkReadinessWatch::new(operation_id.clone());
                let at = std::time::Instant::now() + watch.delay();
                ReadinessDeadline { watch, at }
            });
        let record = AgentRuntimeRecord {
            feedback: input.launch_feedback_context.clone(),
            monitor_owner: Some((input.project_root.clone(), input.materializer_id.clone())),
            monitor_terminal_failure: None,
            monitor_answer_inflight: false,
            binding_repair_inflight: false,
            monitor_source: None,
            monitor_ack_replies: Vec::new(),
            monitor_adopt_claim: false,
            monitor_commit_inflight: false,
            monitor_ready: !awaiting_readiness,
            monitor_retry_at: None,
            monitor_startup_reported: false,
            monitor_startup_at: input
                .launch_feedback_context
                .as_ref()
                .filter(|feedback| {
                    !feedback.scheduler_review_dispatch
                        && feedback.scheduler_autonomous_handoff.is_none()
                        && feedback.scheduler_launch_binding_issue_number().is_some()
                        && feedback
                            .scheduler_session_mode
                            .unwrap_or(gwt_agent::SessionMode::Normal)
                            == gwt_agent::SessionMode::Normal
                })
                .map(|_| std::time::Instant::now() + std::time::Duration::from_secs(180)),
            current: input.current.clone(),
            active: success.active_session,
            snapshot,
            capability_token: success.capability_token,
            issuer: self.issuer.clone(),
            pending_fresh: success.pending_fresh_execution,
            pending_fresh_activation_poll_at: None,
            pending_continue: success.pending_continue_work,
            purpose_title,
            readiness_deadline,
        };
        let result =
            self.install_pane(id.clone(), incarnation, success.pane, input.current.clone());
        // A failed writer-index publication must not turn a bound Session into
        // an unbound physical-only cleanup. Install its captured metadata first.
        if let Some(runtime) = self
            .runtimes
            .get_mut(&id)
            .filter(|runtime| runtime.incarnation == incarnation)
        {
            runtime._initial_prompt_file = initial_prompt_file;
            runtime.registry_cleanup = registry_cleanup;
            runtime.member_cleanup = member_cleanup;
            runtime.agent = Some(record);
            // A newly installed physical Session has not yet reported a
            // provider hook. Preserve the existing launch Starting state.
            runtime.hook_status = Some(crate::WindowProcessStatus::Starting);
        }
        let result = result.and_then(|mut receipt| {
            self.register_owner_writer(&id)?;
            receipt["session_id"] = json!(session_id);
            receipt["operation_id"] = json!(operation_id);
            receipt["awaiting_readiness"] = json!(awaiting_readiness);
            Ok(receipt)
        });
        if result.is_ok() && awaiting_readiness {
            let status = Self::runtime_status(&self.runtimes[&id]);
            self.publish_status(
                id.clone(),
                incarnation,
                status,
                Some("Waiting for authenticated SessionStart...".into()),
                false,
            );
        }
        if result.is_ok()
            && restore
                .as_ref()
                .is_some_and(|restore| restore.account_switch.is_some())
        {
            self.carry_scheduled_launch(&id);
            self.runtime_monitor_heartbeat(&id, Some("ExecutionAccountSwitch"), None);
            let _ = self.events.send(OwnerEvent::Notice {
                level: "info".into(),
                message: "Resumed after an execution account switch.".into(),
                issue_number: named_assignment.linked_issue_number,
            });
        }
        if result.is_err()
            && self
                .runtimes
                .get(&id)
                .is_some_and(|runtime| runtime.incarnation == incarnation)
        {
            let runtime = self
                .runtimes
                .remove(&id)
                .expect("exact failed agent insertion");
            let (reply, _) = oneshot::channel();
            self.start_close(id.clone(), runtime, CloseCause::ExplicitClose, reply);
        }
        if let Some(restore) = restore.as_ref().filter(|_| result.is_ok()) {
            if restore.account_switch.is_some() {
                self.arm_account_input_replay(&id, incarnation);
            } else {
                self.go_on_with_opened_conversation(&restore.source.id, &id, incarnation);
            }
            // gwt can end before the new pane has heard what it goes on with.
            if self.stands_at_a_limit(&id) {
                let status = Self::runtime_status(&self.runtimes[&id]);
                if let Err(error) = self.persist_registry_status(&id, Some(&session_id), status) {
                    tracing::warn!(%error, window_id = %id, "the wait of a moved agent was not saved");
                }
            }
            if let Err(error) = super::installation::retire_same_session_restore_placeholders(
                &self.root,
                restore,
                &session_id,
                |canonical| self.runtimes.contains_key(canonical),
            ) {
                tracing::warn!(%session_id, %error, "same-Session restore placeholder retirement failed");
            }
        }
        self.refresh_registry_projection();
        if result.is_ok()
            && named_assignment.linked_issue_number.is_some()
            && !named_assignment.review_dispatch
        {
            self.input_jobs += 1;
            let sender = self.sender.clone();
            let factory = self.issue_client_factory.clone();
            spawn_owner_worker(move || {
                let result = super::launch::record_named_launch_assignment(
                    &named_assignment,
                    predecessor_session_id.as_deref(),
                    &gwt_core::paths::gwt_sessions_dir(),
                    &factory,
                );
                let _ = sender.send(OwnerMessage::NamedAssignmentFinished(result));
            });
        }
        self.finish_agent_operation(&operation_id, result);
        self.commit_monitor_launch(&id);
        let early_events = self
            .agent_operations
            .get_mut(&operation_id)
            .map(|operation| std::mem::take(&mut operation.early_events))
            .unwrap_or_default();
        // Replay directly before consuming the next mailbox item. A re-enqueue
        // would let a later close overtake an already authenticated SessionStart.
        for event in early_events {
            self.handle_transport_event(event);
        }
        let _ = self.events.send(OwnerEvent::AgentStarted {
            id,
            incarnation,
            session_id,
            awaiting_readiness,
        });
        let _ = self.events.send(OwnerEvent::Invalidated);
    }

    fn owner_monitor_window_snapshot(&self, excluded_id: &str) -> crate::SchedulerWindowSnapshot {
        let now = gwt_core::timestamp::UtcTimestamp::now();
        let observed_at = now.to_rfc3339();
        let now_ms = u64::try_from(now.timestamp_millis()).unwrap_or(0);
        let windows = self
            .runtimes
            .iter()
            .filter_map(|(id, runtime)| {
                let agent = runtime.agent.as_ref()?;
                let status = Self::runtime_status(runtime);
                let works = matches!(
                    status,
                    WindowProcessStatus::Running
                        | WindowProcessStatus::Starting
                        | WindowProcessStatus::Waiting
                );
                // An agent that rests writes nothing any more.
                let last = (runtime.last_output_at.as_deref())
                    .and_then(gwt_core::timestamp::UtcTimestamp::parse_rfc3339)
                    .and_then(|at| u64::try_from(at.timestamp_millis()).ok());
                let last = last.max(Some(runtime.started_at_ms));
                let live = runtime.pending_exit.is_none() && !runtime.pty.tree_exit_confirmed();
                Some(crate::SchedulerWindowObservation {
                    monitor_owned: crate::cli::execution_state::session_launch_route_from_session(
                        &agent.snapshot,
                    ) == gwt_agent::LaunchRoute::Autonomous,
                    window_id: id.clone(),
                    issue_number: agent.snapshot.linked_issue_number,
                    status,
                    review_dispatch: agent.snapshot.review_dispatch,
                    hold_reason: None,
                    last_output_at: None,
                    session_id: Some(agent.active.session_id.clone()),
                    task_agent: Some(
                        crate::task_state::TaskAgent::new(
                            status,
                            live,
                            live && works || crate::task_state::is_recent(last, now_ms),
                            runtime.told.as_deref(),
                        )
                        .into_owned(),
                    ),
                })
            })
            .chain(
                self.account_switch_observations()
                    .filter(|row| row.window_id != excluded_id),
            )
            .chain(
                self.agent_operations
                    .values()
                    .filter(|operation| {
                        // Before materialization the Monitor's delivery already
                        // reserves this slot; there is no physical pane yet.
                        let preparing_monitor = operation.session_id.is_none()
                            && operation
                                .request
                                .pointer(
                                    "/metadata/launch_feedback_context/issue_monitor_issue_number",
                                )
                                .is_some_and(serde_json::Value::is_u64);
                        let preparing_review = operation
                            .request
                            .pointer(
                                "/metadata/launch_feedback_context/issue_monitor_review_dispatch",
                            )
                            .and_then(serde_json::Value::as_bool)
                            == Some(true);
                        operation.result.is_none()
                            && !preparing_review
                            && operation.id != excluded_id
                            && !self.is_account_switch_waiting(&operation.id)
                            && operation.request["type"] != "check_launch_permission"
                            && !preparing_monitor
                    })
                    .map(|operation| {
                        let metadata = operation
                            .request
                            .get("metadata")
                            .and_then(|value| value.get("launch_feedback_context"));
                        crate::SchedulerWindowObservation {
                            monitor_owned: metadata
                                .and_then(|feedback| feedback.get("issue_monitor_issue_number"))
                                .is_some_and(|number| number.is_u64()),
                            window_id: operation.id.clone(),
                            issue_number: operation
                                .request
                                .get("config")
                                .and_then(|config| config.get("linked_issue_number"))
                                .and_then(serde_json::Value::as_u64),
                            status: crate::WindowProcessStatus::Starting,
                            review_dispatch: metadata
                                .and_then(|feedback| feedback.get("issue_monitor_review_dispatch"))
                                .and_then(serde_json::Value::as_bool)
                                .unwrap_or(false),
                            hold_reason: None,
                            last_output_at: None,
                            session_id: operation.session_id.clone(),
                            task_agent: Some(crate::task_state::TaskAgent::new(
                                crate::WindowProcessStatus::Starting,
                                true,
                                true,
                                None,
                            )),
                        }
                    }),
            )
            .collect();
        crate::SchedulerWindowSnapshot {
            project_tab_id: self.project_key.clone(),
            observed_at,
            windows,
        }
    }

    fn capture_close_monitor_snapshot(&self, id: &str, runtime: &mut WindowRuntime) {
        let monitor_owned = runtime.rollback_monitor_failure.is_some()
            || runtime
                .agent
                .as_ref()
                .and_then(|agent| agent.feedback.as_ref())
                .is_some_and(|feedback| feedback.scheduler_issue_number.is_some());
        runtime.close_monitor_snapshot =
            monitor_owned.then(|| self.owner_monitor_window_snapshot(id));
    }

    fn start_close(
        &mut self,
        id: String,
        runtime: WindowRuntime,
        cause: CloseCause,
        reply: oneshot::Sender<OwnerReply>,
    ) {
        if !matches!(cause, CloseCause::AccountSwitch) {
            self.discard_account_switch(&id);
        }
        self.pm_wake_permits.cancel_mobile_for_pane(Some(&id));
        let incarnation = runtime.incarnation;
        self.close_replies
            .entry((id.clone(), incarnation))
            .or_default()
            .push(reply);
        let mut runtime = runtime;
        if runtime.registry_cleanup.is_none() {
            if let Ok(registry) = &self.agent_registry {
                if let Some(raw) = id.strip_prefix(&format!("{}::", self.project_key)) {
                    let expected_session_id = runtime
                        .agent
                        .as_ref()
                        .map(|agent| agent.snapshot.id.clone());
                    let row = self
                        .registry_projection
                        .windows
                        .iter()
                        .find(|row| row.id == raw);
                    if row.is_none_or(|row| row.session_id == expected_session_id) {
                        runtime.registry_cleanup =
                            Some(super::agent_dispatch::OwnedWindowRecordCleanup {
                                registry: registry.clone(),
                                registry_path: crate::persistence::workspace_state_path(&self.root),
                                root: self.root.clone(),
                                project_key: self.project_key.clone(),
                                canonical_id: id.clone(),
                                expected_session_id,
                            });
                    }
                }
            }
        }
        if runtime
            .agent
            .as_ref()
            .is_some_and(|agent| agent.binding_repair_inflight)
        {
            runtime.pty.revoke_input_generation();
            self.closing.insert(
                id.clone(),
                ClosingRuntime {
                    incarnation,
                    pm_worktree: runtime_uses_pm_worktree(&runtime),
                    held_exit: Vec::new(),
                    may_return: false,
                    held_results: Vec::new(),
                },
            );
            let deferred = self
                .deferred_readiness_closes
                .entry(id.clone())
                .or_insert(DeferredReadinessClose { incarnation, cause });
            if matches!(cause, CloseCause::ExplicitClose) {
                deferred.cause = cause;
            }
            self.runtimes.insert(id, runtime);
            return;
        }
        runtime.current.store(false, Ordering::Release);
        runtime.pty.revoke_input_generation();
        if let Some(agent) = &runtime.agent {
            agent.current.store(false, Ordering::Release);
        }
        self.closing.insert(
            id.clone(),
            ClosingRuntime {
                incarnation,
                pm_worktree: runtime_uses_pm_worktree(&runtime),
                held_exit: Vec::new(),
                may_return: false,
                held_results: Vec::new(),
            },
        );
        let readiness_inflight = self.readiness_inflight(&id, incarnation);
        if readiness_inflight {
            let job = self.readiness.get(&id).expect("exact readiness job");
            job.current.store(false, Ordering::Release);
        }
        if readiness_inflight
            || runtime
                .agent
                .as_ref()
                .is_some_and(|agent| agent.monitor_commit_inflight || agent.monitor_answer_inflight)
        {
            let deferred = self
                .deferred_readiness_closes
                .entry(id.clone())
                .or_insert(DeferredReadinessClose { incarnation, cause });
            if matches!(cause, CloseCause::ExplicitClose) {
                deferred.cause = cause;
            }
            self.runtimes.insert(id, runtime);
            return;
        }
        self.spawn_close(id, runtime, cause);
    }
    fn resume_deferred_close(&mut self, id: &str, incarnation: u64) {
        if self.readiness_inflight(id, incarnation)
            || self.runtimes.get(id).is_some_and(|runtime| {
                runtime.incarnation == incarnation
                    && runtime.agent.as_ref().is_some_and(|agent| {
                        agent.monitor_commit_inflight
                            || agent.monitor_answer_inflight
                            || agent.binding_repair_inflight
                    })
            })
        {
            return;
        }
        if self
            .deferred_readiness_closes
            .get(id)
            .is_some_and(|deferred| deferred.incarnation == incarnation)
        {
            let deferred = self
                .deferred_readiness_closes
                .remove(id)
                .expect("exact deferred close");
            if let Some(runtime) = self.runtimes.remove(id) {
                runtime.current.store(false, Ordering::Release);
                runtime.pty.revoke_input_generation();
                if let Some(agent) = runtime.agent.as_ref() {
                    agent.current.store(false, Ordering::Release);
                }
                self.spawn_close(id.into(), runtime, deferred.cause);
            }
        }
    }
    fn spawn_close(&self, id: String, mut runtime: WindowRuntime, cause: CloseCause) {
        // A released seat has no Issue of the scheduler, and its row stays.
        if !matches!(cause, CloseCause::SeatRelease)
            && (cause.restore_policy() == Some(false) || cause.is_diagnostic())
        {
            self.capture_close_monitor_snapshot(&id, &mut runtime);
        } else {
            runtime.close_monitor_snapshot = None;
        }
        let incarnation = runtime.incarnation;
        let sender = self.sender.clone();
        let writers = self.pty_writers.clone();
        let monitor_runtime_scan = Arc::clone(&self.monitor_runtime_scan);
        spawn_owner_worker(move || {
            let registry_result =
                super::agent_dispatch::forget_owner_writer(&writers, &id, &runtime.current);
            // Issue #7676: logical requeue does not clear a census published
            // while this child was alive. Publish that absence before the ACK,
            // or active_count keeps the stale physical slot.
            let result = close_runtime(&id, &mut runtime, cause)
                .and(registry_result)
                .and_then(|()| publish_closed_monitor_census(&monitor_runtime_scan, &runtime));
            if result.is_ok() {
                keep_final_output(&runtime);
            }
            let _ = sender.send(OwnerMessage::Closed {
                id,
                incarnation,
                runtime: Box::new(runtime),
                cause,
                result,
            });
        });
    }
    /// Say what became of a pane that ended, and keep it for a GUI that is not
    /// connected right now. Without it such a window looks alive for good.
    fn tell_the_end(&mut self, id: &str, incarnation: u64, said: Vec<OwnerEvent>, ended: bool) {
        if ended {
            // The screen is only for those that watch now.
            let events = said.iter().cloned().map(|event| match event {
                OwnerEvent::Closed {
                    id,
                    incarnation,
                    error,
                    explicit_stop,
                    released,
                    ..
                } => OwnerEvent::Closed {
                    id,
                    incarnation,
                    error,
                    explicit_stop,
                    released,
                    final_screen: None,
                },
                event => event,
            });
            self.ended.push_back(super::events::OwnerEndedPane {
                id: id.to_owned(),
                incarnation,
                events: events.collect(),
            });
            let extra = self.ended.len().saturating_sub(KEPT_ENDS);
            self.ended.drain(..extra);
        }
        for event in said {
            let _ = self.events.send(event);
        }
    }

    fn closed(
        &mut self,
        id: String,
        incarnation: u64,
        mut runtime: Box<WindowRuntime>,
        cause: CloseCause,
        result: Result<(), String>,
    ) {
        let retained_window = cause.permits_retained_row_close(&runtime);
        let result = if self
            .closing
            .get(&id)
            .is_none_or(|closing| closing.incarnation != incarnation)
        {
            self.retirements.insert(
                (id.clone(), incarnation),
                Some(Retirement::Runtime { runtime, cause }),
            );
            Err("close incarnation replaced".into())
        } else {
            self.finish_closing(&id);
            let result = result.and_then(|()| {
                if cause.is_diagnostic() {
                    self.persist_registry_status(
                        &id,
                        runtime
                            .agent
                            .as_ref()
                            .map(|agent| agent.snapshot.id.as_str()),
                        Self::runtime_status(&runtime),
                    )?;
                }
                Ok(())
            });

            if result.is_ok() && runtime.launched_by != std::process::id() {
                if let Some(agent) = &runtime.agent {
                    if let Err(error) = gwt_agent::runtime_takeover::forget_moved_runtime_state(
                        &gwt_core::paths::gwt_sessions_dir(),
                        &agent.snapshot.id,
                    ) {
                        tracing::warn!(%error, window_id = %id, "moved runtime state kept its redirect");
                    }
                }
            }

            let mut said = Vec::new();
            // close_runtime joined the reader before this exact successful
            // ACK. Its last Output may have arrived after retirement and been
            // rejected; carry the authoritative parsed screen with the ACK.
            let final_screen = result.is_ok().then(|| {
                let pane = runtime
                    .pane
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                super::events::OwnerFinalScreen {
                    screen: pane.screen().contents(),
                    screen_ansi: pane.final_snapshot_bytes(),
                    screen_seq: pane.output_seq(),
                }
            });
            if matches!(cause, CloseCause::DiagnosticExit)
                && runtime.pty_status == crate::WindowProcessStatus::Error
                && Self::runtime_status(&runtime) == crate::WindowProcessStatus::Error
            {
                if let (Some(frame), Some(agent), Some(context)) = (
                    final_screen.as_ref(),
                    runtime.agent.as_ref(),
                    runtime.ordinary_error_detail.as_ref(),
                ) {
                    if let Some(detail) = context.promote(
                        &frame.screen,
                        Some(&agent.active.agent_id),
                        runtime.policy.released_quota_notice.as_ref(),
                    ) {
                        runtime.detail = Some(detail);
                    }
                }
            }
            if let Some(frame) = final_screen.as_ref() {
                use base64::Engine;
                self.dispatch_project(
                    crate::BackendEvent::TerminalSnapshot {
                        id: id.clone(),
                        data_base64: base64::engine::general_purpose::STANDARD
                            .encode(&frame.screen_ansi),
                    },
                    Some(frame.screen_seq),
                );
            }
            let natural_terminal = (matches!(cause, CloseCause::NaturalExit)
                || cause.is_diagnostic())
                && result.is_ok();
            if natural_terminal {
                let diagnostic_exit = cause.is_diagnostic();
                let status = Self::runtime_status(&runtime);
                // Capture this proof while the successful finalizer still owns
                // the exact reaped PTY. Later historical cleanup must not fill
                // missing process identities from a newer sidecar.
                let diagnostic_runtime = diagnostic_exit
                    .then(|| {
                        if !runtime.pty.tree_exit_confirmed()
                            || runtime.pty.try_wait().ok()?.is_none()
                        {
                            return None;
                        }
                        let agent = runtime.agent.as_ref()?;
                        let identity =
                            gwt_agent::SessionExecutionIdentity::from_session(&agent.snapshot)
                                .ok()
                                .flatten()?;
                        Some(crate::scheduler::SchedulerRuntimeStopRequest {
                            issue_number: agent.snapshot.linked_issue_number?,
                            window_id: id.clone(),
                            session_id: agent.snapshot.id.clone(),
                            execution_identity: identity,
                            host_pid: std::process::id(),
                            host_started_at: crate::process::host_process_start_time(
                                std::process::id(),
                            )
                            .filter(|birth| *birth > 0)?,
                            runtime_incarnation: incarnation,
                            child_pid: runtime.pty.process_id().filter(|pid| *pid > 0)?,
                            child_started_at: runtime
                                .child_started_at
                                .filter(|birth| *birth > 0)?,
                            requested_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
                        })
                    })
                    .flatten();
                // Replaying the accepted operation must carry its completed
                // lifecycle even when the GUI missed the initial reply/event.
                for operation in self
                    .agent_operations
                    .values_mut()
                    .filter(|operation| operation.id == id && operation.incarnation == incarnation)
                {
                    let diagnostic_runtime = diagnostic_runtime.as_ref().filter(|proof| {
                        operation.session_id.as_deref() == Some(proof.session_id.as_str())
                    });
                    if let Some(Ok(receipt)) = operation.result.as_mut() {
                        receipt["closed"] = json!(true);
                        receipt["natural_exit"] = json!(!diagnostic_exit);
                        receipt["diagnostic_exit"] = json!(diagnostic_exit);
                        receipt["retained_window"] = json!(retained_window);
                        receipt["status"] = json!(status);
                        receipt["detail"] = json!(runtime.detail);
                        if let Some(proof) = diagnostic_runtime {
                            receipt["diagnostic_close_runtime"] = json!(proof);
                        }
                    }
                }
                self.dispatch_project(
                    crate::BackendEvent::TerminalStatus {
                        id: id.clone(),
                        status,
                        detail: runtime.detail.clone(),
                        error_code: None,
                        retryable: None,
                    },
                    None,
                );
                said.push(OwnerEvent::Status {
                    id: id.clone(),
                    incarnation,
                    status,
                    detail: runtime.detail.clone(),
                    exit_confirmed: true,
                    raw_status: runtime.pty_status,
                    exit_code: runtime
                        .pane
                        .lock()
                        .ok()
                        .and_then(|pane| pane.last_exit().map(|exit| exit.exit_code)),
                    hook_status: runtime.hook_status,
                    stopped_by: None,
                });
            }
            let pm_lifecycle = runtime
                .pm_lifecycle
                .as_ref()
                .and_then(super::pm_delivery::PmLifecycleCommit::outcome)
                .cloned();
            if result.is_ok() {
                if matches!(cause, CloseCause::AccountSwitch) {
                    said.push(OwnerEvent::Status {
                        id: id.clone(),
                        incarnation,
                        status: WindowProcessStatus::Waiting,
                        detail: runtime.detail.clone(),
                        exit_confirmed: true,
                        raw_status: WindowProcessStatus::Stopped,
                        exit_code: None,
                        hook_status: None,
                        stopped_by: None,
                    });
                }
                if let Some(outcome) = pm_lifecycle.as_ref() {
                    said.push(OwnerEvent::PmLifecycle {
                        id: id.clone(),
                        incarnation,
                        outcome: outcome.clone(),
                    });
                }
                if matches!(cause, CloseCause::ExplicitClose | CloseCause::NaturalExit) {
                    said.push(OwnerEvent::WindowRemoved {
                        id: id.clone(),
                        incarnation,
                        session_id: runtime
                            .agent
                            .as_ref()
                            .map(|agent| agent.snapshot.id.clone()),
                    });
                }
            }
            said.push(OwnerEvent::Closed {
                id: id.clone(),
                incarnation,
                error: result.as_ref().err().cloned(),
                explicit_stop: matches!(cause, CloseCause::ExplicitStop),
                released: matches!(cause, CloseCause::SeatRelease),
                final_screen,
            });
            self.tell_the_end(&id, incarnation, said, result.is_ok());
            if result.is_err() {
                tracing::warn!(target: "gwt.owner.recovery", project_key = %self.project_key,
                    window_id = %id, incarnation, error = ?result.as_ref().err(), "exact owner close requires reconciliation");
                self.retirements.insert(
                    (id.clone(), incarnation),
                    Some(Retirement::Runtime { runtime, cause }),
                );
            } else {
                self.retirements.remove(&(id.clone(), incarnation));
                if matches!(cause, CloseCause::AccountSwitch) && !self.stopping {
                    self.account_switch_retired(&id, &runtime);
                }
            }
            if result.is_ok()
                && matches!(
                    cause,
                    CloseCause::ExplicitStop | CloseCause::SeatRelease | CloseCause::AccountSwitch
                )
            {
                for operation in self
                    .agent_operations
                    .values_mut()
                    .filter(|operation| operation.id == id && operation.incarnation == incarnation)
                {
                    if let Some(Ok(receipt)) = operation.result.as_mut() {
                        receipt["closed"] = json!(true);
                        receipt["explicit_stop"] = json!(matches!(cause, CloseCause::ExplicitStop));
                        receipt["retained_window"] = json!(true);
                        receipt["status"] = json!(if matches!(cause, CloseCause::AccountSwitch) {
                            crate::WindowProcessStatus::Waiting
                        } else {
                            crate::WindowProcessStatus::Stopped
                        });
                    }
                }
            }
            result.map(|_| json!({
                "closed": true, "id": id, "incarnation": incarnation, "pm_lifecycle": pm_lifecycle,
                "explicit_stop": matches!(cause, CloseCause::ExplicitStop),
                "retained_window": retained_window,
            }))
        };
        for reply in self
            .close_replies
            .remove(&(id, incarnation))
            .unwrap_or_default()
        {
            let _ = reply.send(result.clone());
        }
        self.refresh_registry_projection();
        self.resume_agent_transport();
    }
    fn finish_process_launch(
        &mut self,
        operation_id: Option<&str>,
        reply: Option<oneshot::Sender<OwnerReply>>,
        result: OwnerReply,
        cleaned: bool,
    ) {
        if let Some(operation_id) = operation_id {
            if let Some(operation) = self.agent_operations.get_mut(operation_id) {
                operation.cancellation_cleaned = cleaned;
            }
            self.finish_agent_operation(operation_id, result.clone());
        }
        if let Some(reply) = reply {
            let _ = reply.send(result);
        }
    }

    fn close_failed_process_launch(
        &mut self,
        id: String,
        runtime: WindowRuntime,
        operation_id: Option<String>,
        reply: Option<oneshot::Sender<OwnerReply>>,
        detail: String,
    ) {
        let (closed, receive) = oneshot::channel();
        self.start_close(id, runtime, CloseCause::ExplicitClose, closed);
        if let Some(operation_id) = operation_id {
            self.agent_dispatch_jobs += 1;
            let sender = self.sender.clone();
            spawn_owner_worker(move || {
                let cleanup = receive.blocking_recv().unwrap_or_else(|_| {
                    Err("owner stopped before failed process cleanup acknowledgement".into())
                });
                let _ = sender.send(OwnerMessage::ProcessLaunchFailed {
                    operation_id,
                    detail,
                    cleanup,
                });
            });
        } else if let Some(reply) = reply {
            let _ = reply.send(Err(detail));
        }
    }

    fn process_prepared(
        &mut self,
        id: String,
        incarnation: u64,
        pane: Result<Pane, String>,
        shell: PreparedShell,
        operation_id: Option<String>,
        reply: Option<oneshot::Sender<OwnerReply>>,
    ) {
        let PreparedShell {
            initial_prompt_file,
            work,
        } = shell;
        let current = operation_id.as_ref().and_then(|operation_id| {
            self.agent_operations
                .get(operation_id)
                .filter(|operation| operation.id == id && operation.incarnation == incarnation)
                .map(|operation| operation.current.clone())
        });
        let cancelled = self.stopping
            || self.pending.get(&id) != Some(&incarnation)
            || (operation_id.is_some()
                && current
                    .as_ref()
                    .is_none_or(|current| !current.load(Ordering::Acquire)));
        if cancelled {
            match pane {
                Ok(pane) => self.start_retirement(
                    id,
                    incarnation,
                    Retirement::Pane {
                        pane: Box::new(pane),
                        operation_id,
                        _initial_prompt_file: initial_prompt_file,
                    },
                    reply,
                    Some("launch was cancelled before installation".into()),
                ),
                Err(error) => {
                    if self.pending.get(&id) == Some(&incarnation) {
                        self.pending.remove(&id);
                    }
                    self.finish_process_launch(operation_id.as_deref(), reply, Err(error), true);
                }
            }
            return;
        }
        self.pending.remove(&id);
        let current = current.unwrap_or_else(|| Arc::new(AtomicBool::new(true)));
        let result =
            pane.and_then(|pane| self.install_pane(id.clone(), incarnation, pane, current));
        match result {
            Ok(mut receipt) => {
                let runtime = self.runtimes.get_mut(&id).expect("installed exact process");
                runtime._initial_prompt_file = initial_prompt_file;
                receipt["session_id"] = serde_json::Value::Null;
                if let Err(error) = self.register_owner_writer(&id) {
                    let runtime = self
                        .runtimes
                        .remove(&id)
                        .expect("failed process writer registration");
                    self.close_failed_process_launch(id, runtime, operation_id, reply, error);
                    return;
                }
                self.publish_shell_registry(id, incarnation, receipt, reply, operation_id, work);
            }
            Err(error) => {
                if self
                    .runtimes
                    .get(&id)
                    .is_some_and(|runtime| runtime.incarnation == incarnation)
                {
                    let runtime = self
                        .runtimes
                        .remove(&id)
                        .expect("exact failed shell insertion");
                    self.close_failed_process_launch(id, runtime, operation_id, reply, error);
                } else {
                    self.finish_process_launch(operation_id.as_deref(), reply, Err(error), true);
                }
            }
        }
    }

    fn retire_uninstalled(
        &mut self,
        id: String,
        incarnation: u64,
        pane: Result<Pane, String>,
        reply: Option<oneshot::Sender<OwnerReply>>,
        reason: &str,
    ) {
        match pane {
            Ok(pane) => self.start_retirement(
                id,
                incarnation,
                Retirement::Pane {
                    pane: Box::new(pane),
                    operation_id: None,
                    _initial_prompt_file: None,
                },
                reply,
                Some(reason.into()),
            ),
            Err(error) => {
                if self.pending.get(&id) == Some(&incarnation) {
                    self.pending.remove(&id);
                }
                if let Some(reply) = reply {
                    let _ = reply.send(Err(format!("{reason}: {error}")));
                }
            }
        }
    }
    fn start_retirement(
        &mut self,
        id: String,
        incarnation: u64,
        captured: Retirement,
        reply: Option<oneshot::Sender<OwnerReply>>,
        cancellation: Option<String>,
    ) {
        self.retiring += 1;
        self.retirements.insert((id.clone(), incarnation), None);
        let sender = self.sender.clone();
        let issuer = self.issuer.clone();
        spawn_owner_worker(move || {
            let mut captured = captured;
            let result = match &mut captured {
                Retirement::Agent {
                    success,
                    sessions_dir,
                    durable_candidate_removed,
                    registry_cleanup,
                    restore,
                    ..
                } => abandon_agent_launch(
                    success,
                    sessions_dir,
                    &issuer,
                    *durable_candidate_removed,
                    registry_cleanup.as_ref(),
                )
                .and_then(|()| {
                    restore.as_mut().map_or(Ok(()), |restore| {
                        super::installation::finish_owner_restore_failure(
                            &success.project_root,
                            sessions_dir,
                            restore,
                            cancellation
                                .as_deref()
                                .unwrap_or("agent launch cancelled before installation"),
                        )
                    })
                }),
                Retirement::StoppedWindow(capture) => capture.finish(),
                Retirement::SwitchStoppedWindow {
                    proof,
                    exit,
                    cleanup,
                } => (|| {
                    let sessions = gwt_core::paths::gwt_sessions_dir();
                    crate::cli::execution_state::with_exact_owned_runtime_cleanup_lease(
                        &sessions,
                        &proof.execution_identity,
                        gwt_agent::ManualLaunchRuntimeProof {
                            host_pid: proof.host_pid,
                            runtime_incarnation: proof.runtime_incarnation,
                        },
                        || {
                            let snapshot = gwt_agent::Session::load(
                                &sessions.join(format!("{}.toml", proof.session_id)),
                            )?;
                            let runtime = gwt_agent::SessionRuntimeState::load(
                                &gwt_agent::runtime_state_path_for_pid(
                                    &sessions,
                                    proof.host_pid,
                                    &proof.session_id,
                                ),
                            )?;
                            let exact_exit = match exit {
                                StoppedOwnerWindowExit::CapturedPty(pty) => {
                                    pty.tree_exit_confirmed()
                                        && pty.process_id() == Some(proof.child_pid)
                                }
                                StoppedOwnerWindowExit::DiagnosticClosed(expected) => {
                                    serde_json::to_value(&snapshot)?
                                        == serde_json::to_value(expected)?
                                }
                            };
                            if !exact_exit
                                || proof.host_pid != std::process::id()
                                || proof.host_started_at == 0
                                || crate::process::host_process_start_time(proof.host_pid)
                                    != Some(proof.host_started_at)
                                || proof.child_pid == 0
                                || proof.child_started_at == 0
                                || gwt_agent::SessionExecutionIdentity::from_session(&snapshot)
                                    .map_err(std::io::Error::other)?
                                    .as_ref()
                                    != Some(&proof.execution_identity)
                                || !matches!(
                                    snapshot.status,
                                    gwt_agent::AgentStatus::Stopped
                                        | gwt_agent::AgentStatus::Interrupted
                                )
                                || snapshot.restore_window_on_startup
                                || runtime.status != snapshot.status
                                || !proof.matches_runtime(&snapshot.id, proof.host_pid, &runtime)
                            {
                                return Err(std::io::Error::other(
                                    "Switch source terminal identity or tree exit changed",
                                ));
                            }
                            if matches!(&*exit, StoppedOwnerWindowExit::DiagnosticClosed(_)) {
                                let observations =
                                    crate::session_inventory::observe_session(&snapshot, &sessions);
                                if !observations.sessions.is_empty()
                                    || !observations.uncertainties.is_empty()
                                {
                                    return Err(std::io::Error::other(
                                        "stopped diagnostic has live or uncertain runtime evidence",
                                    ));
                                }
                            }
                            // Exact physical close already committed the Session.
                            // Keep its terminal sidecar; remove only its exact
                            // canvas record under the same cleanup authority.
                            cleanup.finish().map_err(std::io::Error::other)
                        },
                    )
                    .map_err(|error| error.to_string())?
                    .ok_or_else(|| "Switch source cleanup authority changed".into())
                })(),
                Retirement::Pane { pane, .. } => {
                    crate::session_finalizer::kill_and_reap(&pane.shared_pty(), &id)
                        .map_err(|error| error.to_string())
                        .and_then(|reaped| {
                            if reaped {
                                pane.pty().invalidate_input_generation();
                                Ok(())
                            } else {
                                Err("owned process tree did not exit".into())
                            }
                        })
                }
                Retirement::Runtime { .. } => {
                    unreachable!("installed runtime retries use its exact close finalizer")
                }
            };
            let _ = sender.send(OwnerMessage::Retired {
                id,
                incarnation,
                captured,
                result,
                reply,
                cancellation,
            });
        });
    }
    fn exact(&self, id: &str, incarnation: u64) -> Result<&WindowRuntime, String> {
        self.runtimes
            .get(id)
            .filter(|runtime| runtime.incarnation == incarnation && !self.closing.contains_key(id))
            .ok_or_else(|| "pane incarnation mismatch".into())
    }
    fn refuse_readiness(reply: &mpsc::Sender<FreshReadinessResult>, reason: &str) {
        let _ = reply.send(Err(crate::AgentWorkspaceUpdateError::new(
            crate::AgentWorkspaceUpdateErrorCode::ExecutionBindingMismatch,
            reason,
        )));
    }
    fn resend_fresh_readiness(
        &mut self,
        grant: crate::agent_capability::AgentCapabilityGrant,
        request: crate::AgentExecutionContinuationRequest,
        reply: mpsc::Sender<FreshReadinessResult>,
    ) {
        if let Err(error) = request.validate() {
            let _ = reply.send(Err(error));
            return;
        }
        let principal = grant.principal();
        let Some(binding) = principal.execution_binding() else {
            Self::refuse_readiness(
                &reply,
                "readiness resend requires an exact bound Host capability",
            );
            return;
        };
        if self.stopping
            || !principal.authorizes_project_root(&self.root)
            || !self.issuer.grant_is_current(&grant)
        {
            Self::refuse_readiness(
                &reply,
                "project readiness owner or capability is no longer current",
            );
            return;
        }
        if let Some(operation) = self.agent_operations.values_mut().find(|operation| {
            operation.result.is_none()
                && operation.session_id.as_deref() == Some(principal.session_id())
        }) {
            operation
                .early_events
                .push_back(TransportEvent::FreshExecutionReadyResend {
                    grant,
                    request,
                    reply,
                });
            return;
        }
        let prepared = principal.prepared_execution_binding().is_some();
        let candidate = self.runtimes.iter().find_map(|(id, runtime)| {
            let agent = runtime.agent.as_ref()?;
            let pending = agent.pending_fresh.as_ref()?;
            (pending.binding == *binding
                && pending.binding.session_id == principal.session_id()
                && super::launch_finalization::path_matches(
                    &pending.project_root,
                    principal.canonical_project_root(),
                ))
            .then(|| (id.clone(), pending.clone(), agent.capability_token.clone()))
        });
        let Some((id, pending, token)) = candidate else {
            if prepared {
                Self::refuse_readiness(
                    &reply,
                    "the matching fresh launch is no longer pending; run execution.status",
                );
            } else {
                let _ = reply.send(Ok(None));
            }
            return;
        };
        if prepared && request.readiness_nonce.as_deref() != Some(pending.readiness_nonce.as_str())
        {
            Self::refuse_readiness(
                &reply,
                "execution.continue requires the original authenticated launch readiness nonce",
            );
            return;
        }
        let Some(token) = token.filter(|token| grant.matches_token(token)) else {
            Self::refuse_readiness(
                &reply,
                "Prepared Host capability changed before readiness resend",
            );
            return;
        };
        if self.closing.contains_key(&id) {
            Self::refuse_readiness(&reply, "the exact fresh launch is closing");
            return;
        }
        if let Some(job) = self.readiness.get_mut(&id) {
            if job.fence.binding == pending.binding
                && job.fence.token.as_deref() == Some(token.as_str())
            {
                job.replies.push((request.operation_id, reply));
                return;
            }
            Self::refuse_readiness(&reply, "a different exact readiness completion is pending");
            return;
        }
        if !prepared
            && super::launch_finalization::pending_fresh_execution_activation_status(&pending)
                != Some(true)
        {
            Self::refuse_readiness(
                &reply,
                "Active capability has no authenticated activation for this pending fresh launch",
            );
            return;
        }
        if self.begin_readiness(&id, request.readiness_nonce, !prepared, None) {
            self.readiness
                .get_mut(&id)
                .expect("accepted readiness job")
                .replies
                .push((request.operation_id, reply));
        } else {
            Self::refuse_readiness(&reply, "the exact fresh launch cannot accept readiness");
        }
    }
    fn readiness_inflight(&self, id: &str, incarnation: u64) -> bool {
        self.readiness
            .get(id)
            .is_some_and(|job| job.fence.incarnation == incarnation)
    }
    fn next_readiness_deadline(&self) -> Option<std::time::Instant> {
        if self.stopping {
            return None;
        }
        self.runtimes
            .iter()
            .filter(|(id, _)| !self.closing.contains_key(*id) && !self.readiness.contains_key(*id))
            .filter_map(|(_, runtime)| {
                runtime
                    .agent
                    .as_ref()?
                    .readiness_deadline
                    .as_ref()
                    .map(|deadline| deadline.at)
            })
            .min()
    }
    fn check_readiness_deadlines(&mut self, now: std::time::Instant) {
        use super::launch_readiness::{
            continue_work_readiness_decision, ReadinessDeadlineDecision, ReadinessPaneEvidence,
        };
        if self.stopping {
            return;
        }
        let due: Vec<String> = self
            .runtimes
            .iter()
            .filter(|(id, _)| !self.closing.contains_key(*id) && !self.readiness.contains_key(*id))
            .filter_map(|(id, runtime)| {
                runtime
                    .agent
                    .as_ref()?
                    .readiness_deadline
                    .as_ref()
                    .filter(|deadline| deadline.at <= now)
                    .map(|_| id.clone())
            })
            .collect();
        for id in due {
            let runtime = &self.runtimes[&id];
            let agent = runtime.agent.as_ref().expect("deadline agent");
            let deadline = agent.readiness_deadline.as_ref().expect("due deadline");
            let pending = agent
                .pending_fresh
                .as_ref()
                .map(|pending| (&pending.operation_id, &pending.binding.session_id))
                .or_else(|| {
                    agent
                        .pending_continue
                        .as_ref()
                        .map(|pending| (&pending.operation_id, &pending.binding.session_id))
                });
            let Some((operation_id, session_id)) =
                pending.filter(|(operation_id, _)| **operation_id == deadline.watch.operation_id)
            else {
                self.runtimes
                    .get_mut(&id)
                    .unwrap()
                    .agent
                    .as_mut()
                    .unwrap()
                    .readiness_deadline = None;
                continue;
            };
            let evidence = if agent.active.session_id != *session_id {
                ReadinessPaneEvidence::Foreign
            } else if runtime.pty_status == crate::WindowProcessStatus::Running {
                ReadinessPaneEvidence::Live
            } else {
                ReadinessPaneEvidence::Dead
            };
            let decision =
                continue_work_readiness_decision(&deadline.watch, evidence, runtime.output_bytes);
            let _ = operation_id;
            match decision {
                ReadinessDeadlineDecision::Extend(watch) => {
                    let at = now + watch.delay();
                    self.runtimes
                        .get_mut(&id)
                        .unwrap()
                        .agent
                        .as_mut()
                        .unwrap()
                        .readiness_deadline = Some(ReadinessDeadline { watch, at });
                }
                ReadinessDeadlineDecision::HandOff { watch, detail } => {
                    let at = now + watch.delay();
                    let runtime = self.runtimes.get_mut(&id).unwrap();
                    runtime.agent.as_mut().unwrap().readiness_deadline =
                        Some(ReadinessDeadline { watch, at });
                    // A question in its terminal says already what it waits for.
                    let asks = runtime
                        .policy
                        .approval
                        .is_some_and(|prompt| prompt.at_start);
                    if let Some(detail) = detail.filter(|_| !asks) {
                        let agent = runtime.agent.as_ref().unwrap();
                        let owner_root = agent
                            .pending_fresh
                            .as_ref()
                            .map(|pending| (pending.owner, pending.project_root.as_path()))
                            .or_else(|| {
                                agent
                                    .pending_continue
                                    .as_ref()
                                    .map(|pending| (pending.owner, pending.project_root.as_path()))
                            });
                        let detail = super::launch_readiness::record_readiness_handoff(
                            &id,
                            &detail,
                            Some(&agent.active),
                            owner_root,
                        );
                        let incarnation = runtime.incarnation;
                        let status = Self::runtime_status(runtime);
                        self.publish_status(id.clone(), incarnation, status, Some(detail), false);
                    }
                }
                ReadinessDeadlineDecision::Abort { detail, pane } => {
                    self.begin_readiness(&id, None, false, Some((detail, pane)));
                }
            }
        }
    }
    fn begin_readiness(
        &mut self,
        id: &str,
        nonce: Option<String>,
        repair: bool,
        abort: Option<(String, super::launch_readiness::LaunchPaneDisposition)>,
    ) -> bool {
        if self.stopping || self.closing.contains_key(id) {
            return false;
        }
        let Some(runtime) = self.runtimes.get(id) else {
            return false;
        };
        let Some(agent) = runtime.agent.as_ref() else {
            return false;
        };
        let pending = if let Some(pending) = agent.pending_fresh.clone() {
            ReadinessPending::Fresh(Box::new(pending))
        } else if let Some(pending) = agent.pending_continue.clone() {
            ReadinessPending::Continue(Box::new(pending))
        } else {
            return false;
        };
        let fence = ReadinessFence {
            id: id.into(),
            incarnation: runtime.incarnation,
            operation_id: pending.operation_id().into(),
            binding: pending.binding().clone(),
            token: agent.capability_token.clone(),
        };
        if let Some(existing) = self.readiness.get(id) {
            return existing.fence == fence;
        }
        let current = agent.current.clone();
        let active = agent.active.clone();
        let active_is_live = !matches!(
            Self::runtime_status(runtime),
            crate::WindowProcessStatus::Stopped | crate::WindowProcessStatus::Error
        );
        // Match the original active_agent_sessions set, including stopped records.
        let live_sessions = self
            .runtimes
            .values()
            .filter_map(|runtime| {
                runtime
                    .agent
                    .as_ref()
                    .map(|agent| agent.active.session_id.clone())
            })
            .collect();
        let teardown_after_rollback = abort.as_ref().is_none_or(|(_, pane)| {
            *pane == super::launch_readiness::LaunchPaneDisposition::Teardown
        });
        self.readiness.insert(
            id.into(),
            ReadinessJob {
                fence: fence.clone(),
                pending: pending.clone(),
                current: current.clone(),
                replies: Vec::new(),
                teardown_after_rollback,
            },
        );
        let issuer = agent.issuer.clone();
        let sender = self.sender.clone();
        spawn_owner_worker(move || {
            let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
                gwt_core::operation_deadline::now() + std::time::Duration::from_secs(120),
            );
            let sessions = gwt_core::paths::gwt_sessions_dir();
            let cache = gwt_core::paths::gwt_cache_dir();
            let outcome = match &pending {
                ReadinessPending::Fresh(pending) => {
                    use super::continuation::FreshExecutionFinalizationOutcome::{
                        Retained, RolledBack,
                    };
                    let outcome = if !current.load(Ordering::Acquire) {
                        Retained
                    } else if let Some((detail, _)) = abort {
                        match super::launch_finalization::rollback_worker_fresh_execution(&sessions, pending) {
                            Ok(true) => RolledBack(detail),
                            _ if super::launch_finalization::pending_fresh_execution_activation_status(pending) == Some(true) =>
                                repair_fresh_readiness(pending, &active, &fence, &issuer, &sessions, &cache, &current),
                            _ => Retained,
                        }
                    } else if repair {
                        repair_fresh_readiness(
                            pending, &active, &fence, &issuer, &sessions, &cache, &current,
                        )
                    } else {
                        super::continuation::finalize_fresh_execution_launch(
                            pending,
                            Some(&active),
                            fence.token.as_deref(),
                            Some(&issuer),
                            nonce.as_deref(),
                            &sessions,
                            &cache,
                            &live_sessions,
                            || current.load(Ordering::Acquire),
                        )
                    };
                    ReadinessOutcome::Fresh(outcome)
                }
                ReadinessPending::Continue(pending) => {
                    use super::continuation::ContinueWorkFinalizationOutcome::{
                        Retained, RolledBack,
                    };
                    let outcome = if let Some((detail, _)) = abort {
                        if !current.load(Ordering::Acquire) {
                            Retained { failure: None }
                        } else {
                            match super::launch_finalization::rollback_worker_continue_work(&sessions, pending) {
                                Ok(true) => RolledBack { detail },
                                Ok(false) => super::continuation::finalize_continue_work_launch(
                                    pending, Some(&active), fence.token.as_deref(), Some(&issuer), Some(&pending.readiness_nonce),
                                    &sessions, &live_sessions, active_is_live, || current.load(Ordering::Acquire)),
                                Err(_) if super::launch_finalization::pending_execution_activation_status(pending) == Some(true) =>
                                    super::continuation::finalize_continue_work_launch(
                                        pending, Some(&active), fence.token.as_deref(), Some(&issuer), Some(&pending.readiness_nonce),
                                        &sessions, &live_sessions, active_is_live, || current.load(Ordering::Acquire)),
                                Err(error) => Retained { failure: Some(if error == "continuation candidate Session changed before exact rollback" {
                                    super::continuation::ContinueWorkFailure::conflict("The failed continuation candidate no longer matches its exact Agent identity.")
                                } else {
                                    super::continuation::ContinueWorkFailure::failed("continuation_reconciliation_required", "The failed continuation could not commit its exact cleanup; retry reconciliation.", true)
                                }) },
                            }
                        }
                    } else {
                        super::continuation::finalize_continue_work_launch(
                            pending,
                            Some(&active),
                            fence.token.as_deref(),
                            Some(&issuer),
                            nonce.as_deref(),
                            &sessions,
                            &live_sessions,
                            active_is_live,
                            || current.load(Ordering::Acquire),
                        )
                    };
                    ReadinessOutcome::Continue(outcome)
                }
            };
            let snapshot = pending.identity().and_then(|identity| {
                gwt_agent::Session::load(&sessions.join(format!("{}.toml", identity.session_id)))
                    .ok()
                    .filter(|snapshot| {
                        gwt_agent::SessionExecutionIdentity::from_session(snapshot)
                            .ok()
                            .flatten()
                            .as_ref()
                            == Some(&identity)
                    })
            });
            let _ = sender.send(OwnerMessage::ReadinessFinalized {
                fence,
                outcome,
                snapshot: snapshot.map(Box::new),
            });
        });
        true
    }
    fn readiness_finalized(
        &mut self,
        fence: ReadinessFence,
        outcome: ReadinessOutcome,
        snapshot: Option<gwt_agent::Session>,
    ) {
        if !self
            .readiness
            .get(&fence.id)
            .is_some_and(|job| job.fence == fence)
        {
            return;
        }
        let job = self
            .readiness
            .remove(&fence.id)
            .expect("checked exact readiness job");
        let exact = self.runtimes.get(&fence.id).is_some_and(|runtime| {
            runtime.incarnation == fence.incarnation
                && runtime.agent.as_ref().is_some_and(|agent| {
                    agent.capability_token == fence.token && job.pending.matches_agent(agent)
                })
        });
        let closing = self.stopping
            || self
                .closing
                .get(&fence.id)
                .is_some_and(|closing| closing.incarnation == fence.incarnation);
        if exact {
            if let Some(deadline) = self
                .runtimes
                .get_mut(&fence.id)
                .unwrap()
                .agent
                .as_mut()
                .unwrap()
                .readiness_deadline
                .as_mut()
            {
                let now = std::time::Instant::now();
                if deadline.at <= now {
                    deadline.at = now + deadline.watch.delay();
                }
            }
        }
        // Even Retained may follow an irreversible activation. Refresh only the
        // captured exact identity before an explicit deferred close uses it.
        let mut snapshot_current = false;
        if exact {
            if let Some(snapshot) = snapshot.filter(|snapshot| {
                gwt_agent::SessionExecutionIdentity::from_session(snapshot)
                    .ok()
                    .flatten()
                    == job.pending.identity()
            }) {
                self.runtimes
                    .get_mut(&fence.id)
                    .unwrap()
                    .agent
                    .as_mut()
                    .unwrap()
                    .snapshot = snapshot;
                snapshot_current = true;
            }
        }
        let readback = match &job.pending {
            ReadinessPending::Fresh(pending) => {
                super::continuation::fresh_execution_commit_readback_matches(
                    &pending.worktree_path,
                    pending.owner,
                    &pending.session_identity,
                )
            }
            ReadinessPending::Continue(pending) => {
                super::continuation::continue_work_commit_readback_matches(pending)
            }
        };
        let committed = exact
            && outcome.committed()
            && snapshot_current
            && readback
            && fence
                .token
                .as_deref()
                .is_some_and(|token| self.issuer.active_token_is_current(token, &fence.binding));
        #[cfg(any(test, feature = "test-gh-guard"))]
        if !committed || closing {
            let token_current = fence
                .token
                .as_deref()
                .is_some_and(|token| self.issuer.active_token_is_current(token, &fence.binding));
            eprintln!("owner readiness finalization refused: outcome_committed={}, exact={exact}, snapshot_current={snapshot_current}, readback={readback}, token_current={token_current}, closing={closing}",
                outcome.committed());
        }
        self.trace_monitor_stage(
            &fence.id,
            "readiness",
            if !exact {
                "session_changed"
            } else if !outcome.committed() {
                "commit_failed"
            } else if !snapshot_current {
                "snapshot_changed"
            } else if !readback {
                "readback_failed"
            } else if !committed {
                "grant_changed"
            } else {
                "committed"
            },
        );
        if committed {
            if let Some(agent) = self
                .runtimes
                .get_mut(&fence.id)
                .and_then(|runtime| runtime.agent.as_mut())
            {
                agent.monitor_ready = true;
            }
            self.commit_monitor_launch(&fence.id);
            let agent = self
                .runtimes
                .get_mut(&fence.id)
                .unwrap()
                .agent
                .as_mut()
                .unwrap();
            agent.readiness_deadline = None;
            let runtime = self.runtimes.get_mut(&fence.id).unwrap();
            // The page was told that the agent had not reported its start.
            let reported_late = runtime.detail.take().is_some_and(|detail| {
                detail.starts_with(crate::scheduler::SESSION_START_READINESS_PENDING_PREFIX)
            });
            if reported_late {
                let (incarnation, status) = (runtime.incarnation, Self::runtime_status(runtime));
                self.publish_status(fence.id.clone(), incarnation, status, None, false);
            }
            let agent = self
                .runtimes
                .get_mut(&fence.id)
                .unwrap()
                .agent
                .as_mut()
                .unwrap();
            match &job.pending {
                ReadinessPending::Fresh(_) => agent.pending_fresh = None,
                ReadinessPending::Continue(_) => agent.pending_continue = None,
            }
        }
        for (operation_id, reply) in job.replies {
            let result = if committed && !closing {
                match &job.pending {
                    ReadinessPending::Fresh(pending) => {
                        super::continuation::fresh_execution_readiness_receipt(
                            pending,
                            operation_id,
                        )
                        .map(Some)
                    }
                    ReadinessPending::Continue(_) => {
                        Err(super::continuation::fresh_execution_readiness_conflict())
                    }
                }
            } else {
                Err(super::continuation::fresh_execution_readiness_conflict())
            };
            let _ = reply.send(result);
        }
        if exact {
            if let ReadinessPending::Continue(pending) = &job.pending {
                if committed {
                    self.continue_work_outcome(
                        pending,
                        super::continuation::CachedContinueWorkOutcome {
                            work_id: pending.work_id.clone(),
                            outcome: pending.outcome,
                            message: None,
                            error_code: None,
                            retryable: false,
                        },
                        true,
                    );
                } else if let Some(detail) = outcome.rolled_back_detail() {
                    self.continue_work_outcome(
                        pending,
                        super::continuation::CachedContinueWorkOutcome {
                            work_id: pending.work_id.clone(),
                            outcome: crate::ContinueWorkOutcomeKind::Failed,
                            message: Some(format!(
                                "Continue work launch failed before activation: {detail}"
                            )),
                            error_code: Some("launch_failed".into()),
                            retryable: true,
                        },
                        true,
                    );
                } else if let ReadinessOutcome::Continue(
                    super::continuation::ContinueWorkFinalizationOutcome::Retained {
                        failure: Some(failure),
                    },
                ) = &outcome
                {
                    self.continue_work_outcome(
                        pending,
                        super::continuation::CachedContinueWorkOutcome {
                            work_id: pending.work_id.clone(),
                            outcome: failure.outcome,
                            message: Some(failure.message.clone()),
                            error_code: Some(failure.code.into()),
                            retryable: failure.retryable,
                        },
                        false,
                    );
                }
            }
            if let Some(detail) = outcome.rolled_back_detail() {
                // The exact candidate is already rolled back. Preserve its
                // actual Monitor source until physical cleanup can settle it.
                let monitor_failure = self
                    .monitor_launch(&fence.id)
                    .map(|launch| (launch, detail.to_string()));
                let runtime = self.runtimes.get_mut(&fence.id).unwrap();
                runtime.rollback_monitor_failure = monitor_failure;
                if let Some(agent) = runtime.agent.take() {
                    if let Some(token) = agent.capability_token {
                        agent.issuer.revoke_token(&token);
                    }
                }
                let _ = self.events.send(OwnerEvent::LaunchFailed {
                    id: fence.id.clone(),
                    incarnation: fence.incarnation,
                    detail: detail.into(),
                });
                if job.teardown_after_rollback
                    && !self.deferred_readiness_closes.contains_key(&fence.id)
                {
                    if let Some(runtime) = self.runtimes.remove(&fence.id) {
                        let (reply, _) = oneshot::channel();
                        self.start_close(
                            fence.id.clone(),
                            runtime,
                            CloseCause::ExplicitClose,
                            reply,
                        );
                    }
                }
            }
            let _ = self.events.send(OwnerEvent::Invalidated);
        }
        self.resume_deferred_agent_frontend(&fence.id, fence.incarnation);
        self.resume_deferred_close(&fence.id, fence.incarnation);
    }
    fn continue_work_outcome(
        &mut self,
        pending: &super::launch_payload::PendingContinueWork,
        outcome: super::continuation::CachedContinueWorkOutcome,
        cacheable: bool,
    ) {
        self.publish_continue_outcome(
            &pending.client_id,
            &pending.operation_id,
            outcome,
            cacheable,
            true,
        );
    }

    fn refresh_registry_projection(&mut self) {
        if let Ok(registry) = &self.agent_registry {
            match registry.try_lock() {
                Ok(registry) => self.registry_projection = registry.persisted().clone(),
                // This thread must not wait for a save. Read again once the
                // holder is done, or a close would be judged by the old rows.
                Err(std::sync::TryLockError::WouldBlock) if !self.registry_refresh_waiting => {
                    self.registry_refresh_waiting = true;
                    let registry = registry.clone();
                    let sender = self.sender.clone();
                    spawn_owner_worker(move || {
                        drop(registry.lock());
                        let _ = sender.send(OwnerMessage::RegistryReleased);
                    });
                }
                Err(_) => {}
            }
        }
    }
    fn resume_agent_transport(&mut self) {
        let events = std::mem::take(&mut self.pending_transport);
        for event in events {
            self.handle_transport_event(event);
        }
    }
    fn dispatch_agent_frontend(
        &mut self,
        client_id: String,
        grant: crate::agent_capability::AgentCapabilityGrant,
        request: crate::agent_capability::AgentFrontendRequest,
    ) {
        use super::agent_dispatch::{
            AgentCloseCompletion, AgentDispatchCapture, FleetPhysicalProof, PaneProjection,
            PaneSnapshotInput,
        };
        use crate::agent_capability::AgentFrontendRequest;
        if self.stopping {
            self.clients.unregister_with_close_frame(
                &client_id,
                Some(crate::project_transport::AGENT_AUTHORITY_UNAVAILABLE_CLOSE),
            );
            return;
        }
        if let AgentFrontendRequest::Name { request_id, .. } = &request {
            if let Err(error) = self.initialize_shared_registry() {
                self.clients
                    .dispatch(vec![crate::project_transport::OutboundEvent::reply(
                        client_id,
                        crate::BackendEvent::PaneNameResult {
                            request_id: request_id.clone(),
                            ok: false,
                            agent_name: None,
                            error: Some(error),
                        },
                    )]);
                return;
            }
        }
        let target = match &request {
            AgentFrontendRequest::CloseWindow { id, .. }
            | AgentFrontendRequest::CloseFleetPane { id, .. }
            | AgentFrontendRequest::RecoverRestoredWindow { id, .. } => Some(id.clone()),
            _ => None,
        };
        if let Some((id, incarnation)) = target.as_ref().and_then(|id| {
            self.runtimes
                .get(id)
                .map(|runtime| (id.clone(), runtime.incarnation))
        }) {
            if self.readiness_inflight(&id, incarnation)
                || self
                    .runtimes
                    .get(&id)
                    .and_then(|runtime| runtime.agent.as_ref())
                    .is_some_and(|agent| agent.binding_repair_inflight)
            {
                self.deferred_agent_frontend
                    .entry((id, incarnation))
                    .or_default()
                    .push((client_id, grant, request));
                return;
            }
        }
        let registry = match &self.agent_registry {
            Ok(registry) => registry.clone(),
            Err(_) => {
                self.clients.unregister_with_close_frame(
                    &client_id,
                    Some(crate::project_transport::AGENT_AUTHORITY_UNAVAILABLE_CLOSE),
                );
                return;
            }
        };
        let rows = match registry.try_lock() {
            Ok(registry) => registry.persisted().clone(),
            Err(std::sync::TryLockError::WouldBlock) => {
                self.pending_transport
                    .push_back(TransportEvent::AgentFrontend {
                        client_id,
                        grant,
                        request,
                    });
                return;
            }
            Err(std::sync::TryLockError::Poisoned(_)) => {
                self.clients.unregister_with_close_frame(
                    &client_id,
                    Some(crate::project_transport::AGENT_AUTHORITY_UNAVAILABLE_CLOSE),
                );
                return;
            }
        };
        let mut physical = HashMap::new();
        let mut generations = HashMap::new();
        let mut snapshots = Vec::new();
        let mut panes = Vec::new();
        let mut wire_rows = Vec::new();
        for row in rows.windows {
            let id = format!("{}::{}", self.project_key, row.id);
            let runtime = self.runtimes.get(&id);
            let mut wire = row.clone();
            if let Some(runtime) = runtime {
                wire.status = Self::runtime_status(runtime);
                wire.runtime_started_at_ms = Some(runtime.started_at_ms);
                if let Some(agent) = &runtime.agent {
                    wire.agent_name = agent.snapshot.agent_name.clone().or(wire.agent_name);
                    wire.session_id = Some(agent.snapshot.id.clone());
                }
                physical.insert(
                    id.clone(),
                    FleetPhysicalProof {
                        runtime_present: true,
                        child_pid: runtime.pty.process_id(),
                        child_started_at: runtime
                            .pty
                            .process_id()
                            .and_then(crate::process::host_process_start_time),
                    },
                );
                generations.insert(id.clone(), runtime.incarnation);
            }
            wire.is_pm = wire.session_id.as_deref().is_some_and(|session| {
                crate::pm_registry::session_is_registered_pm(
                    &crate::pm_registry::pm_prefs_path_for_repo_path(&self.root),
                    session,
                )
            });
            wire.pm_activity = wire.is_pm.then(|| {
                crate::pm_registry::load_pm_prefs(&crate::pm_registry::pm_prefs_path_for_repo_path(
                    &self.root,
                ))
                .ok()
                .and_then(|prefs| {
                    crate::pm_activity::for_window(
                        &prefs,
                        wire.session_id.as_deref(),
                        wire.runtime_started_at_ms,
                        crate::pm_activity::pm_wake_stalled(&self.root),
                    )
                })
                .unwrap_or(crate::pm_activity::PmActivity::Starting)
            });
            let failed_diagnostic = wire
                .session_id
                .as_deref()
                .and_then(|session| self.failed_launch_diagnostic_snapshot(&id, session));
            snapshots.push(PaneSnapshotInput {
                id: id.clone(),
                pane: runtime.map(|runtime| runtime.pane.clone()),
                cached_snapshot: None,
                launch_error_snapshot: failed_diagnostic
                    .as_ref()
                    .map(|(_, _, bytes)| bytes.clone()),
                launch_error_source: failed_diagnostic.map(|(_, session, _)| session),
            });
            super::agent_dispatch::qualify_window_projection(&mut wire, &self.project_key);
            wire_rows.push(wire.clone());
            panes.push(PaneProjection {
                project_root: self.root.clone(),
                tab_id: self.project_key.clone(),
                window: wire,
                active: runtime
                    .and_then(|runtime| runtime.agent.as_ref())
                    .map(|agent| agent.active.clone()),
            });
        }
        let close = target.and_then(|id| {
            // Correlated self-close transfers the runtime at its exact Owner
            // commit. A stalled acceptance worker must leave the pane available.
            if matches!(
                request,
                AgentFrontendRequest::CloseWindow {
                    request_id: Some(_),
                    ..
                }
            ) || self.closing.contains_key(&id)
            {
                return None;
            }
            let row_exists = panes.iter().any(|pane| pane.window.id == id);
            if !row_exists {
                return None;
            }
            let runtime = self.runtimes.remove(&id);
            let incarnation = runtime.as_ref().map_or(0, |runtime| runtime.incarnation);
            self.closing.insert(
                id.clone(),
                ClosingRuntime {
                    incarnation,
                    pm_worktree: runtime.as_ref().is_some_and(runtime_uses_pm_worktree),
                    held_exit: Vec::new(),
                    may_return: true,
                    held_results: Vec::new(),
                },
            );
            let expected_session_id = panes
                .iter()
                .find(|pane| pane.window.id == id)
                .and_then(|pane| pane.window.session_id.clone());
            let mut runtime = runtime;
            if let Some(runtime) = runtime.as_mut() {
                self.capture_close_monitor_snapshot(&id, runtime);
                runtime.registry_cleanup = Some(super::agent_dispatch::OwnedWindowRecordCleanup {
                    registry: registry.clone(),
                    registry_path: crate::persistence::workspace_state_path(&self.root),
                    root: self.root.clone(),
                    project_key: self.project_key.clone(),
                    canonical_id: id.clone(),
                    expected_session_id: expected_session_id.clone(),
                });
            }
            Some(AgentCloseCompletion {
                id,
                runtime,
                accepted: false,
                result: Ok(()),
                expected_session_id,
                husk: None,
            })
        });
        let kind = if gwt_git::worktree::main_worktree_root(&self.root).is_ok() {
            crate::ProjectKind::Git
        } else {
            crate::ProjectKind::NonRepo
        };
        let running_agents = super::agent_dispatch::collect_running_agents(&wire_rows);
        let capture = AgentDispatchCapture {
            root: self.root.clone(),
            registry_path: crate::persistence::workspace_state_path(&self.root),
            sessions_dir: gwt_core::paths::gwt_sessions_dir(),
            issuer: self.issuer.clone(),
            clients: self.clients.clone(),
            panes,
            snapshots,
            workspace: crate::ProjectTabView {
                id: self.project_key.clone(),
                project_key: self.project_key.clone(),
                title: self
                    .root
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into(),
                project_root: self.root.display().to_string(),
                place_names: crate::home_path::names(),
                project_scope: self.project_key.clone(),
                kind,
                workspace: crate::WorkspaceView {
                    windows: wire_rows,
                    work_items: Vec::new(),
                    launches: Vec::new(),
                    not_resumed: Vec::new(),
                },
                running_agent_count: running_agents.len() as u32,
                running_agents,
                execution: Some(crate::project_execution_policy::local_status(
                    &self.root, None,
                )),
            },
            physical,
            generations,
            writers: self.pty_writers.clone(),
            registry,
        };
        self.agent_dispatch_jobs += 1;
        let sender = self.sender.clone();
        spawn_owner_worker(move || {
            let completion = capture.run(client_id, grant, request, close);
            if let Err(error) =
                sender.send(OwnerMessage::AgentDispatchFinished(Box::new(completion)))
            {
                if let OwnerMessage::AgentDispatchFinished(mut completion) = error.0 {
                    if let Some(close) = completion.close.as_mut() {
                        if let Some(runtime) = close.runtime.as_mut() {
                            let _ = close_runtime(&close.id, runtime, CloseCause::ExplicitClose);
                        }
                    }
                }
            }
        });
    }
    fn agent_dispatch_finished(
        &mut self,
        mut completion: super::agent_dispatch::AgentDispatchCompletion,
    ) {
        self.agent_dispatch_jobs -= 1;
        if let Some(close) = completion.close.take() {
            let incarnation = close
                .runtime
                .as_ref()
                .map_or(0, |runtime| runtime.incarnation);
            if close.accepted {
                if let Some(runtime) = close.runtime {
                    self.closed(
                        close.id,
                        incarnation,
                        Box::new(runtime),
                        CloseCause::ExplicitClose,
                        close.result,
                    );
                } else if close.result.is_ok() {
                    self.finish_closing(&close.id);
                } else if let Some(husk) = close.husk {
                    self.finish_closing(&close.id);
                    self.retirements.insert(
                        (close.id, 0),
                        Some(Retirement::StoppedWindow(Box::new(husk))),
                    );
                }
            } else if self
                .closing
                .get(&close.id)
                .is_some_and(|closing| closing.incarnation == incarnation)
            {
                let (held_exit, held_results) = self
                    .closing
                    .remove(&close.id)
                    .map(|closing| (closing.held_exit, closing.held_results))
                    .unwrap_or_default();
                if let Some(runtime) = close.runtime {
                    if self.stopping {
                        let (reply, _) = oneshot::channel();
                        self.start_close(close.id, runtime, CloseCause::GuiLifetime, reply);
                    } else {
                        self.runtimes.insert(close.id, runtime);
                        // The Owner has the same incarnation back: finish the
                        // natural exit the rejected close interrupted.
                        for message in held_exit {
                            let _ = self.sender.send(message);
                        }
                    }
                }
                // Each result also settles the job it finishes, whether or not
                // the runtime came back for it.
                for message in held_results {
                    let _ = self.sender.send(message);
                }
            }
        }
        if let Some(acceptance) = completion.acceptance.take() {
            let pending = acceptance.pending;
            let valid = self
                .runtimes
                .get(&pending.window_id)
                .is_some_and(|runtime| {
                    runtime.incarnation == pending.window_lifecycle_generation
                        && runtime
                            .agent
                            .as_ref()
                            .is_some_and(|agent| agent.snapshot.id == pending.session_id)
                });
            if valid {
                let ticket = pending.ticket.clone();
                let sender = self.sender.clone();
                let direct = crate::agent_capability::AgentSelfCloseDirectAcceptance::new(
                    acceptance.request_id,
                    pending.window_id.clone(),
                    ticket.clone(),
                    Arc::new(move |ticket| {
                        let _ = sender.send(OwnerMessage::CommitAgentSelfClose(ticket));
                    }),
                );
                self.pending_agent_self_closes
                    .insert(ticket.id().into(), pending);
                if let Err(direct) = acceptance.responder.send(direct) {
                    let ticket = direct.disarm();
                    self.pending_agent_self_closes.remove(ticket.id());
                    self.issuer.rollback_self_close(&ticket);
                }
            } else {
                self.issuer.rollback_self_close(&pending.ticket);
                acceptance.responder.refuse(
                    pending.window_id,
                    "pane changed before self-close acceptance".into(),
                );
            }
        }
        super::agent_dispatch::apply_dispatch_outcome(
            &self.clients,
            &completion.client_id,
            completion.outcome,
        );
        self.refresh_registry_projection();
        if completion.invalidated {
            let _ = self.events.send(OwnerEvent::Invalidated);
        }
        self.resume_agent_transport();
    }
    fn resume_deferred_agent_frontend(&mut self, id: &str, incarnation: u64) {
        for (client, grant, request) in self
            .deferred_agent_frontend
            .remove(&(id.into(), incarnation))
            .unwrap_or_default()
        {
            self.dispatch_agent_frontend(client, grant, request);
        }
    }
    fn commit_owner_agent_self_close(
        &mut self,
        ticket: crate::agent_capability::AgentSelfCloseCapabilityTicket,
    ) {
        let Some(pending) = self.pending_agent_self_closes.get(ticket.id()).cloned() else {
            return;
        };
        let valid = self
            .runtimes
            .get(&pending.window_id)
            .is_some_and(|runtime| {
                runtime.incarnation == pending.window_lifecycle_generation
                    && runtime
                        .agent
                        .as_ref()
                        .is_some_and(|agent| agent.snapshot.id == pending.session_id)
            });
        if !valid {
            self.pending_agent_self_closes.remove(ticket.id());
            self.issuer.finish_self_close(&ticket);
            return;
        }
        let mut runtime = self
            .runtimes
            .remove(&pending.window_id)
            .expect("exact accepted self-close");
        runtime.self_close = Some(ticket.clone());
        if let Ok(registry) = &self.agent_registry {
            runtime.registry_cleanup = Some(super::agent_dispatch::OwnedWindowRecordCleanup {
                registry: registry.clone(),
                registry_path: crate::persistence::workspace_state_path(&self.root),
                root: self.root.clone(),
                project_key: self.project_key.clone(),
                canonical_id: pending.window_id.clone(),
                expected_session_id: Some(pending.session_id),
            });
        }
        let (reply, receive) = oneshot::channel();
        self.start_close(pending.window_id, runtime, CloseCause::ExplicitClose, reply);
        let sender = self.sender.clone();
        spawn_owner_worker(move || {
            let _ = receive.blocking_recv();
            let _ = sender.send(OwnerMessage::AgentSelfCloseFinished(ticket));
        });
    }
    fn notify_board_decision(
        &mut self,
        entry_id: String,
        session_id: String,
        reply: oneshot::Sender<OwnerReply>,
    ) {
        let mut candidates = self.runtimes.iter().filter(|(_, runtime)| {
            Self::runtime_status(runtime) == crate::WindowProcessStatus::Idle
                && runtime.current.load(Ordering::Acquire)
                && runtime
                    .agent
                    .as_ref()
                    .is_some_and(|agent| agent.active.session_id == session_id)
        });
        let Some((id, runtime)) = candidates.next() else {
            let _ = reply.send(Ok(
                json!({"ok":false,"reason":"Session is not idle at this owner"}),
            ));
            return;
        };
        if candidates.next().is_some() {
            let _ = reply.send(Err(
                "Board notification Session has multiple runtimes".into()
            ));
            return;
        }
        let id = id.clone();
        let expected = self
            .pty_writers
            .read()
            .ok()
            .and_then(|writers| writers.get(&id).cloned())
            .filter(|entry| {
                Arc::ptr_eq(&entry.handle, &runtime.pty)
                    && Arc::ptr_eq(&entry.current, &runtime.current)
                    && entry.current.load(Ordering::Acquire)
            });
        let Some(expected) = expected else {
            let _ = reply.send(Err("Board notification has no exact current writer".into()));
            return;
        };
        let Some(ordinary_revision) = expected
            .handle
            .ordinary_input_revision()
            .filter(|_| !expected.handle.has_unsent_user_input())
        else {
            let _ = reply.send(Ok(
                json!({"ok":false,"reason":"Session has unsent user input"}),
            ));
            return;
        };
        let max_submit_attempts = if matches!(
            runtime.agent.as_ref().unwrap().active.agent_id.as_str(),
            "claude" | "codex"
        ) {
            2
        } else {
            1
        };
        let root = self.root.clone();
        let writers = self.pty_writers.clone();
        let sender = self.sender.clone();
        self.input_jobs += 1;
        spawn_owner_worker(move || {
            let result = super::pm_delivery::deliver_board_notification(
                &root,
                id,
                super::pm_delivery::BoardDecisionNotice {
                    entry_id,
                    session_id,
                },
                max_submit_attempts,
                expected,
                writers,
                ordinary_revision,
            );
            let _ = sender.send(OwnerMessage::BoardNotificationFinished { result, reply });
        });
    }

    fn update_owner_layout(
        &mut self,
        layout: crate::persistence::PersistedWindowRegistry,
        reply: oneshot::Sender<OwnerReply>,
    ) {
        let registry = match &self.agent_registry {
            Ok(registry) => registry.clone(),
            Err(error) => {
                let _ = reply.send(Err(error.clone()));
                return;
            }
        };
        self.agent_dispatch_jobs += 1;
        let sender = self.sender.clone();
        let root = self.root.clone();
        spawn_owner_worker(move || {
            let result = (|| {
                {
                    let mut registry = registry.lock().map_err(|error| error.to_string())?;
                    registry.merge_owner_layout(&layout);
                    crate::persistence::save_workspace_state_durable(
                        &crate::persistence::workspace_state_path(&root),
                        &registry.persistable_state(),
                    )
                    .map_err(|error| error.to_string())?;
                }
                super::agent_dispatch::backfill_owner_pane_names(
                    &root,
                    &gwt_core::paths::gwt_sessions_dir(),
                    &registry,
                )
            })();
            let _ = sender.send(OwnerMessage::OwnerLayoutCommitted { result, reply });
        });
    }
    fn stopped_window_close_capture(
        &self,
        id: &str,
        incarnation: u64,
    ) -> Option<super::agent_dispatch::StoppedWindowRetirement> {
        if self.runtimes.contains_key(id)
            || self.pending.contains_key(id)
            || self.closing.contains_key(id)
            || self
                .retirements
                .keys()
                .any(|(candidate, _)| candidate == id)
            || self
                .agent_operations
                .values()
                .any(|operation| operation.id == id && operation.incarnation > incarnation)
        {
            return None;
        }
        let (operation, receipt) = self.agent_operations.values().find_map(|operation| {
            if operation.id != id
                || operation.incarnation != incarnation
                || operation.current.load(Ordering::Acquire)
            {
                return None;
            }
            let receipt = operation.result.as_ref()?.as_ref().ok()?;
            (receipt["closed"] == true && receipt["retained_window"] == true)
                .then_some((operation, receipt))
        })?;
        let session_id = operation.session_id.as_ref()?;
        let raw = id.strip_prefix(&format!("{}::", self.project_key))?;
        let row = self
            .registry_projection
            .windows
            .iter()
            .find(|row| row.id == raw)?;
        if row.session_id.as_ref() != Some(session_id)
            || receipt["status"] != json!(row.status)
            || (receipt["explicit_stop"] == true && row.persist)
        {
            return None;
        }
        Some(super::agent_dispatch::StoppedWindowRetirement {
            sessions_dir: gwt_core::paths::gwt_sessions_dir(),
            // The exact finalizer already committed Session/Work and reaped
            // its tree. This retirement removes only that retained row.
            expected: None,
            cleanup: super::agent_dispatch::OwnedWindowRecordCleanup {
                registry: self.agent_registry.as_ref().ok()?.clone(),
                registry_path: crate::persistence::workspace_state_path(&self.root),
                root: self.root.clone(),
                project_key: self.project_key.clone(),
                canonical_id: id.into(),
                expected_session_id: Some(session_id.clone()),
            },
        })
    }

    fn close_stopped_owner_session(
        &mut self,
        session_id: String,
        expected: Box<gwt_agent::Session>,
        reply: oneshot::Sender<OwnerReply>,
    ) {
        if expected.id != session_id
            || self.runtimes.values().any(|runtime| {
                runtime
                    .agent
                    .as_ref()
                    .is_some_and(|agent| agent.snapshot.id == session_id)
            })
            || self.agent_operations.values().any(|operation| {
                operation.result.is_none() && operation.session_id.as_deref() == Some(&session_id)
            })
        {
            let _ = reply.send(Err("stopped Session identity is active or changed".into()));
            return;
        }
        let rows = self
            .registry_projection
            .windows
            .iter()
            .filter(|row| row.session_id.as_deref() == Some(&session_id))
            .collect::<Vec<_>>();
        if rows.len() != 1 {
            let _ = reply.send(Err(
                "stopped Session has no unique owner window record".into()
            ));
            return;
        }
        let id = format!("{}::{}", self.project_key, rows[0].id);
        if self.closing.contains_key(&id)
            || self
                .retirements
                .keys()
                .any(|(candidate, _)| candidate == &id)
        {
            let _ = reply.send(Err("stopped Session cleanup is already pending".into()));
            return;
        }
        let registry = match &self.agent_registry {
            Ok(registry) => registry.clone(),
            Err(error) => {
                let _ = reply.send(Err(error.clone()));
                return;
            }
        };
        let diagnostic_runtime = self
            .agent_operations
            .values()
            .filter(|operation| {
                operation.id == id
                    && operation.session_id.as_deref() == Some(session_id.as_str())
                    && !operation.current.load(Ordering::Acquire)
            })
            .filter_map(|operation| {
                let receipt = operation.result.as_ref()?.as_ref().ok()?;
                if receipt["closed"] != true
                    || receipt["diagnostic_exit"] != true
                    || receipt["id"].as_str() != Some(id.as_str())
                    || receipt["session_id"].as_str() != Some(session_id.as_str())
                    || receipt["incarnation"].as_u64() != Some(operation.incarnation)
                {
                    return None;
                }
                let proof =
                    serde_json::from_value::<crate::scheduler::SchedulerRuntimeStopRequest>(
                        receipt.get("diagnostic_close_runtime")?.clone(),
                    )
                    .ok()?;
                (proof.window_id == id
                    && proof.session_id == session_id
                    && proof.runtime_incarnation == operation.incarnation
                    && receipt["child_pid"].as_u64() == Some(u64::from(proof.child_pid))
                    && receipt["host_pid"].as_u64() == Some(u64::from(proof.host_pid))
                    && proof.host_pid == std::process::id()
                    && crate::process::host_process_start_time(proof.host_pid)
                        == Some(proof.host_started_at)
                    && gwt_agent::SessionExecutionIdentity::from_session(&expected)
                        .ok()
                        .flatten()
                        .as_ref()
                        == Some(&proof.execution_identity))
                .then_some(proof)
            })
            .max_by_key(|proof| proof.runtime_incarnation);
        if let Some(proof) = diagnostic_runtime {
            if self.runtimes.contains_key(&id)
                || self.pending.contains_key(&id)
                || self.agent_operations.values().any(|operation| {
                    operation.id == id
                        && (operation.result.is_none()
                            || operation.incarnation > proof.runtime_incarnation)
                })
            {
                let _ = reply.send(Err("stopped diagnostic has a replacement owner".into()));
                return;
            }
            let cleanup = super::agent_dispatch::OwnedWindowRecordCleanup {
                registry,
                registry_path: crate::persistence::workspace_state_path(&self.root),
                root: self.root.clone(),
                project_key: self.project_key.clone(),
                canonical_id: id.clone(),
                expected_session_id: Some(session_id),
            };
            self.start_retirement(
                id,
                proof.runtime_incarnation,
                Retirement::SwitchStoppedWindow {
                    proof: Box::new(proof),
                    exit: StoppedOwnerWindowExit::DiagnosticClosed(expected),
                    cleanup: Box::new(cleanup),
                },
                Some(reply),
                None,
            );
            return;
        }
        let capture = super::agent_dispatch::StoppedWindowRetirement {
            sessions_dir: gwt_core::paths::gwt_sessions_dir(),
            expected: Some(*expected),
            cleanup: super::agent_dispatch::OwnedWindowRecordCleanup {
                registry,
                registry_path: crate::persistence::workspace_state_path(&self.root),
                root: self.root.clone(),
                project_key: self.project_key.clone(),
                canonical_id: id.clone(),
                expected_session_id: Some(session_id),
            },
        };
        self.start_retirement(
            id,
            0,
            Retirement::StoppedWindow(Box::new(capture)),
            Some(reply),
            None,
        );
    }
    fn register_owner_writer(&self, id: &str) -> Result<(), String> {
        let Some(runtime) = self.runtimes.get(id) else {
            return Err("pane disappeared before writer registration".into());
        };
        let project_key = gwt_core::repo_hash::ProjectKey::parse(&self.project_key)
            .map_err(|error| error.to_string())?;
        let monitor_runtime = runtime.agent.as_ref().and_then(|agent| {
            let snapshot = &agent.snapshot;
            if snapshot.launch_route != gwt_agent::LaunchRoute::Autonomous
                && !snapshot
                    .launch_args
                    .iter()
                    .any(|arg| crate::scheduler::has_scheduler_launch_provenance(arg))
            {
                return None;
            }
            Some(
                crate::monitor_duplicate_runtime::MonitorRuntimeRegistration {
                    window_id: id.into(),
                    session_id: snapshot.id.clone(),
                    issue_number: snapshot.linked_issue_number?,
                    worktree_path: agent.active.worktree_path.clone(),
                    project_root: self.root.clone(),
                    sessions_dir: gwt_core::paths::gwt_sessions_dir(),
                    incarnation: runtime.incarnation,
                    review_dispatch: snapshot.review_dispatch,
                },
            )
        });
        let entry = Arc::new(super::agent_dispatch::PtyWriterEntry {
            project_key,
            handle: runtime.pty.clone(),
            current: runtime.current.clone(),
            monitor_runtime,
            pm_delivery_replay: Mutex::new(None),
        });
        let mut writers = self
            .pty_writers
            .write()
            .map_err(|error| error.to_string())?;
        writers.insert(id.into(), entry);
        Ok(())
    }
    fn publish_shell_registry(
        &mut self,
        id: String,
        incarnation: u64,
        receipt: serde_json::Value,
        reply: Option<oneshot::Sender<OwnerReply>>,
        operation_id: Option<String>,
        work: Option<ShellWorkRegistration>,
    ) {
        if !id.starts_with(&format!("{}::", self.project_key)) {
            self.finish_process_launch(operation_id.as_deref(), reply, Ok(receipt), false);
            return;
        }
        let Some(runtime) = self
            .runtimes
            .get(&id)
            .filter(|runtime| runtime.incarnation == incarnation)
        else {
            self.finish_process_launch(
                operation_id.as_deref(),
                reply,
                Err("shell changed before registry publication".into()),
                false,
            );
            return;
        };
        let registry = match &self.agent_registry {
            Ok(registry) => registry.clone(),
            Err(error) => {
                let detail = error.clone();
                let runtime = self
                    .runtimes
                    .remove(&id)
                    .expect("captured failed shell publication");
                self.close_failed_process_launch(id, runtime, operation_id, reply, detail);
                return;
            }
        };
        self.agent_dispatch_jobs += 1;
        let root = self.root.clone();
        let registry_path = crate::persistence::workspace_state_path(&self.root);
        let cleanup_project_key = self.project_key.clone();
        let current = runtime.current.clone();
        let sender = self.sender.clone();
        spawn_owner_worker(move || {
            let mut cleanup = None;
            let result = (|| {
                let raw = id
                    .strip_prefix(&format!(
                        "{}::",
                        gwt_core::paths::resolve_project_scope(&root).hash.as_str()
                    ))
                    .filter(|raw| !raw.is_empty())
                    .ok_or("shell is outside fixed project identity")?;
                let expected = registry
                    .lock()
                    .map_err(|error| error.to_string())?
                    .window(raw)
                    .cloned();
                if expected.as_ref().is_some_and(|row| {
                    row.session_id.is_some() || row.preset != crate::WindowPreset::Shell
                }) {
                    return Err("shell cannot replace an existing owner Session".into());
                }
                let row = super::agent_dispatch::owned_process_window_state(
                    &root,
                    &id,
                    None,
                    None,
                    None,
                    expected.as_ref(),
                )?;
                let capture = super::agent_dispatch::OwnedWindowRecordCleanup {
                    registry: registry.clone(),
                    registry_path: registry_path.clone(),
                    root: root.clone(),
                    project_key: cleanup_project_key.clone(),
                    canonical_id: id.clone(),
                    expected_session_id: None,
                };
                match super::agent_dispatch::publish_owned_process_window(
                    &registry,
                    &root,
                    &id,
                    expected.as_ref(),
                    row,
                    &current,
                ) {
                    Ok(()) => {
                        cleanup = Some(capture);
                        Ok(())
                    }
                    Err(error) => {
                        if error.record_changed {
                            cleanup = Some(capture);
                        }
                        Err(error.detail)
                    }
                }
            })();
            let _ = sender.send(OwnerMessage::ShellRegistryPublished(Box::new(
                ShellRegistryPublication {
                    work,
                    id,
                    incarnation,
                    cleanup,
                    result,
                    receipt,
                    reply,
                    operation_id,
                },
            )));
        });
    }
    fn register_accepted_shell_work(
        &mut self,
        id: String,
        operation_id: String,
        work: ShellWorkRegistration,
        receipt: serde_json::Value,
        reply: Option<oneshot::Sender<OwnerReply>>,
    ) {
        let root = self.root.clone();
        let sender = self.sender.clone();
        self.agent_dispatch_jobs += 1;
        spawn_owner_worker(move || {
            if let Err(error) =
                super::workspace::save_shell_work_projection(&root, &id, work.worktree, work.branch)
            {
                tracing::warn!(project_root = %root.display(), window_id = %id, %error,
                    "shell Work projection registration skipped");
            }
            let _ = sender.send(OwnerMessage::ShellWorkRegistered {
                id,
                operation_id,
                receipt,
                reply,
            });
        });
    }

    fn shell_registry_published(&mut self, publication: ShellRegistryPublication) {
        let ShellRegistryPublication {
            work,
            id,
            incarnation,
            cleanup,
            result,
            receipt,
            reply,
            operation_id,
        } = publication;
        self.agent_dispatch_jobs -= 1;
        if let Some(runtime) = self
            .runtimes
            .get_mut(&id)
            .filter(|runtime| runtime.incarnation == incarnation)
        {
            if let Some(cleanup) = cleanup {
                runtime.registry_cleanup = Some(cleanup);
            }
            match result {
                Ok(()) if !self.stopping && runtime.current.load(Ordering::Acquire) => {
                    if let (Some(work), Some(operation)) = (work, operation_id.as_ref()) {
                        self.register_accepted_shell_work(
                            id,
                            operation.clone(),
                            work,
                            receipt,
                            reply,
                        );
                    } else {
                        self.finish_process_launch(
                            operation_id.as_deref(),
                            reply,
                            Ok(receipt),
                            false,
                        );
                    }
                }
                result => {
                    let runtime = self
                        .runtimes
                        .remove(&id)
                        .expect("exact shell registry completion");
                    self.close_failed_process_launch(
                        id,
                        runtime,
                        operation_id,
                        reply,
                        result
                            .err()
                            .unwrap_or_else(|| "owner stopped before shell registry commit".into()),
                    );
                }
            }
        } else {
            self.finish_process_launch(
                operation_id.as_deref(),
                reply,
                Err("shell closed before registry publication acknowledgement".into()),
                false,
            );
        }
        self.refresh_registry_projection();
        self.resume_agent_transport();
    }

    fn handle_transport_event(&mut self, event: TransportEvent) {
        match event {
            TransportEvent::BrowserDisconnected { .. } => {}
            TransportEvent::AgentFrontend {
                client_id,
                grant,
                request,
            } => {
                // A delayed initial sync has no recipient once its socket ends.
                if matches!(
                    request,
                    crate::agent_capability::AgentFrontendRequest::Ready
                ) && self.clients.scope(&client_id).is_none()
                {
                    return;
                }
                self.dispatch_agent_frontend(client_id, grant, request);
            }
            TransportEvent::ClientPaneSnapshotRepair {
                client_id,
                pane_ids,
            } => {
                let inputs = pane_ids
                    .into_iter()
                    .filter_map(|id| {
                        self.runtimes.get(&id).map(|runtime| {
                            super::agent_dispatch::PaneSnapshotInput {
                                id,
                                pane: Some(runtime.pane.clone()),
                                cached_snapshot: None,
                                launch_error_snapshot: None,
                                launch_error_source: None,
                            }
                        })
                    })
                    .collect();
                self.agent_dispatch_jobs += 1;
                let sender = self.sender.clone();
                spawn_owner_worker(move || {
                    let events =
                        super::agent_dispatch::pane_snapshot_repair_events(&client_id, inputs);
                    let _ = sender.send(OwnerMessage::AgentDispatchFinished(Box::new(
                        super::agent_dispatch::AgentDispatchCompletion {
                            client_id,
                            outcome:
                                super::agent_frontend::AgentFrontendDispatchOutcome::Dispatched(
                                    events,
                                ),
                            close: None,
                            acceptance: None,
                            invalidated: false,
                        },
                    )));
                });
            }
            TransportEvent::FreshExecutionReadyResend {
                grant,
                request,
                reply,
            } => self.resend_fresh_readiness(grant, request, reply),
            TransportEvent::ExecutionMoved { grant, reply } => {
                self.execution_moved(&grant, reply);
            }
            TransportEvent::RuntimeHook(event) => self.runtime_hook(event, None),
            TransportEvent::AuthenticatedRuntimeHook { grant, event } => {
                self.runtime_hook(event, Some(grant));
            }
            TransportEvent::WorkspaceProjectionChanged { project_root } => {
                if self.is_own_project(&project_root) {
                    let _ = self.events.send(OwnerEvent::Invalidated);
                }
            }
            event => self.pending_transport.push_back(event),
        }
    }
    /// Hooks of the working seats name this root many times a minute, and this
    /// owner already stands for it.
    fn is_own_project(&self, root: &std::path::Path) -> bool {
        root == self.root
            || gwt_core::paths::resolve_project_scope(root).hash.as_str() == self.project_key
    }

    fn runtime_hook(
        &mut self,
        mut event: crate::RuntimeHookEvent,
        grant: Option<crate::agent_capability::AgentCapabilityGrant>,
    ) {
        if grant
            .as_ref()
            .is_some_and(|grant| !self.issuer.hook_grant_is_current(grant))
        {
            return;
        }
        if self.stopping {
            return;
        }
        if event
            .project_root
            .as_deref()
            .is_some_and(|root| !self.is_own_project(std::path::Path::new(root)))
        {
            return;
        }
        let session_start = event.source_event.as_deref() == Some("SessionStart");
        if session_start && event.gwt_session_id.is_none() {
            return;
        }
        if let Some(operation) = self.agent_operations.values_mut().find(|operation| {
            operation.result.is_none()
                && operation
                    .session_id
                    .as_deref()
                    .is_some_and(|session| event.gwt_session_id.as_deref() == Some(session))
        }) {
            operation.early_events.push_back(match grant {
                Some(grant) => TransportEvent::AuthenticatedRuntimeHook { grant, event },
                None => TransportEvent::RuntimeHook(event),
            });
            return;
        }
        let id = [
            event.gwt_session_id.as_deref(),
            event.agent_session_id.as_deref().filter(|_| !session_start),
        ]
        .into_iter()
        .flatten()
        .find_map(|session| {
            self.runtimes.iter().find_map(|(id, runtime)| {
                runtime
                    .agent
                    .as_ref()
                    .filter(|agent| agent.active.session_id == session)
                    .map(|_| id.clone())
            })
        });
        let readiness_nonce = event.continuation_readiness_nonce.take();
        let native_prompt_id = event
            .native_prompt_id
            .take()
            .filter(|id| !id.trim().is_empty());
        if event.kind != crate::RuntimeHookEventKind::RuntimeState {
            self.dispatch_project(
                crate::BackendEvent::RuntimeHookEvent {
                    event: event.clone(),
                },
                None,
            );
            let _ = self.events.send(OwnerEvent::Hook {
                event: event.clone(),
            });
        }
        let Some(id) = id else {
            return;
        };
        if self.stopping || self.closing.contains_key(&id) {
            return;
        }
        if matches!(
            event.source_event.as_deref(),
            Some("UserPromptSubmit" | "Stop")
        ) {
            let captured = self.runtimes.get(&id).and_then(|runtime| {
                let session = runtime.agent.as_ref()?.active.session_id.clone();
                let entry = self.pty_writers.read().ok()?.get(&id).cloned()?;
                (Arc::ptr_eq(&entry.current, &runtime.current)
                    && Arc::ptr_eq(&entry.handle, &runtime.pty))
                .then_some((session, entry))
            });
            if let Some((session, entry)) = captured {
                self.input_jobs += 1;
                let root = self.root.clone();
                let sender = self.sender.clone();
                let window_id = id.clone();
                spawn_owner_worker(move || {
                    let result = super::pm_delivery::release_wake_at_turn_boundary(
                        &root, &window_id, &session, &entry,
                    );
                    let _ = sender.send(OwnerMessage::PmWakeAcknowledged { result });
                });
            }
        }
        if session_start {
            self.begin_readiness(&id, readiness_nonce, false, None);
        }
        if event.source_event.as_deref() == Some(crate::daemon_runtime::TURN_REFUSED_SOURCE_EVENT) {
            if let Some(runtime) = self.runtimes.get_mut(&id) {
                // A hook gives up on an answer that comes late, and tells it
                // again later. The agent may work again by then.
                let at = gwt_core::timestamp::UtcTimestamp::parse_rfc3339(&event.occurred_at);
                let policy = &runtime.policy;
                let known = policy.refusal_heard_of == at;
                if at.is_some() && (known || policy.state_heard_of > at) {
                    return;
                }
                runtime.policy.refusal_heard_of = at;
                // A gwtd that names no cause asked for this one only.
                runtime.policy.quota_refusal_reported = event
                    .turn_failure
                    .as_ref()
                    .is_none_or(|failure| failure.cause == "rate_limit");
                runtime.policy.turn_failure = event.turn_failure.as_ref().map(|failure| {
                    gwt_core::usage::TurnFailure::new(&failure.cause, failure.said.as_deref())
                });
                runtime.policy.released_api_error = None;
                runtime.policy.heard_of_model = true;
                if let Some(notice) = runtime.policy.sign_in_notice.as_mut() {
                    // It asks again. With the time of the request before, this
                    // end of the sign-in would count as the one that a person
                    // has already put the task back from.
                    if notice.answered.take().is_some() {
                        notice.since = at.unwrap_or_else(gwt_core::timestamp::UtcTimestamp::now);
                    }
                }
            }
            // The notice may be painted already, or arrive with later output.
            self.observe_owner_screen_policy(
                &id,
                gwt_core::timestamp::UtcTimestamp::now(),
                std::time::Instant::now(),
                None,
            );
            // Its words can stand on the screen before the report comes, and then
            // the report alone changes neither the status nor the text.
            self.arm_policy_capacity_resume(&id);
            if let Some(runtime) = self.runtimes.get(&id) {
                let (incarnation, detail) = (runtime.incarnation, runtime.detail.clone());
                let status = Self::runtime_status(runtime);
                self.publish_status(id, incarnation, status, detail, false);
            }
            return;
        }
        let hook_status = crate::window_state::runtime_hook_window_state(&event);
        let grok = self
            .runtimes
            .get(&id)
            .and_then(|runtime| runtime.agent.as_ref())
            .is_some_and(|agent| agent.snapshot.agent_id == gwt_agent::AgentId::GrokBuild);
        // Grok's pre-submit hook can still be rejected by a later hook.
        // Its session-end Stop has no prompt ID and proves no accepted turn.
        let progress = matches!(
            event.source_event.as_deref(),
            Some("PreToolUse" | "PostToolUse")
        ) || if grok {
            event.source_event.as_deref() == Some("Stop") && native_prompt_id.is_some()
        } else {
            event.source_event.as_deref() == Some("UserPromptSubmit")
        };
        if progress
            && self
                .runtimes
                .get(&id)
                .and_then(|r| r.agent.as_ref())
                .is_some_and(|a| a.monitor_startup_at.is_some())
        {
            self.trace_monitor_stage(&id, "work_start", "confirmed");
        }
        if hook_status.is_none() && !progress {
            return;
        }
        let now = gwt_core::timestamp::UtcTimestamp::now();
        let runtime = self.runtimes.get_mut(&id).expect("matched exact Session");
        let effective_before = Self::runtime_status(runtime);
        if progress {
            if let Some(agent) = runtime.agent.as_mut() {
                agent.monitor_startup_at = None;
            }
        }
        if progress || event.source_event.as_deref() == Some("Stop") {
            self.account_turn_was_heard(&id);
        }
        self.account_input_was_told(&id, event.source_event.as_deref());
        let runtime = self.runtimes.get_mut(&id).expect("matched exact Session");
        let publish_heartbeat = runtime
            .policy
            .last_heartbeat
            .is_none_or(|last| (now - last).whole_seconds() >= 60);
        if publish_heartbeat {
            runtime.policy.last_heartbeat = Some(now);
        }
        if publish_heartbeat {
            self.runtime_monitor_heartbeat(
                &id,
                event.source_event.as_deref(),
                Some(&event.occurred_at),
            );
        }
        let Some(hook_status) = hook_status else {
            return;
        };
        if hook_status == WindowProcessStatus::Idle && event.source_event.as_deref() == Some("Stop")
        {
            self.complete_account_turn(&id, now);
        }
        let runtime = self.runtimes.get_mut(&id).expect("matched exact Session");
        runtime.policy.pending_account_post = None;
        let asks = crate::autonomous_handoff::is_question_tool;
        match event.source_event.as_deref() {
            Some("PreToolUse") if event.tool_name.as_deref().is_some_and(asks) => {
                runtime.policy.asked = true;
            }
            // Its helpers go on with their own tools meanwhile.
            Some("PreToolUse") => {}
            Some("PostToolUse") if !event.tool_name.as_deref().is_some_and(asks) => {}
            _ => runtime.policy.asked = false,
        }
        let question =
            (runtime.policy.approval).filter(|prompt| runtime.policy.asked && prompt.question);
        runtime.policy.approval = question;
        runtime.policy.approval_settle_at = None;
        runtime.policy.start_question_due = None;
        runtime.policy.start_rest_due = None;
        runtime.policy.rests_unheard = false;
        runtime.policy.untold_state_due = None;
        let at = gwt_core::timestamp::UtcTimestamp::parse_rfc3339(&event.occurred_at);
        // The hooks of a Session come in their order, and the clock of the PC
        // can be set back.
        runtime.policy.state_heard_of = at;
        runtime.policy.recoverable_error = false;
        runtime.policy.quota_hold = None;
        runtime.policy.quota_candidate_since = None;
        runtime.policy.quota_candidate_due = None;
        runtime.policy.quota_refusal_reported = false;
        let was_told = runtime.policy.turn_failure.take().is_some();
        runtime.policy.cut_off = event.source_event.as_deref() == Some("Interrupt");
        runtime.policy.released_quota_notice = None;
        // Its model answered, or this is another turn than the one it said had
        // failed. Claude Code also tells when a turn fails, so the words of an
        // earlier error say nothing until then.
        let answered = matches!(
            event.source_event.as_deref(),
            Some("PreToolUse" | "PostToolUse" | "Stop")
        ) && runtime
            .agent
            .as_ref()
            .is_some_and(|agent| agent.snapshot.agent_id == gwt_agent::AgentId::ClaudeCode);
        runtime.policy.heard_of_model |= answered;
        if (answered || was_told) && runtime.policy.api_error.is_some() {
            runtime.policy.released_api_error = runtime.policy.api_error.take();
        }
        runtime.hook_status = Some(hook_status);
        if question.is_some() {
            // It waits on, and says so already.
        } else if crate::window_state::is_live_agent_hook_state(hook_status) {
            let agent_id = runtime
                .agent
                .as_ref()
                .map(|agent| agent.active.agent_id.as_str());
            runtime.detail = super::runtime_events::api_error_detail(&runtime.policy, agent_id);
        } else if event
            .message
            .as_deref()
            .is_some_and(|detail| !detail.trim().is_empty())
        {
            runtime.detail = event.message.clone();
        }
        let incarnation = runtime.incarnation;
        let status = Self::runtime_status(runtime);
        let detail = runtime.detail.clone();
        match event.source_event.as_deref() {
            // The person who cut the turn off says how it goes on.
            Some("Interrupt") => self.cancel_policy_capacity_resume(&id),
            // Claude Code sends no `Stop` for a turn that failed, so the next
            // failure is another one.
            Some("Stop") if answered && hook_status == WindowProcessStatus::Idle => {
                self.policy_capacity_resumes
                    .retain(|_, resume| resume.window_id != id);
            }
            _ => {}
        }
        self.observe_policy_capacity_hook(&id, hook_status);
        if hook_status == WindowProcessStatus::Running {
            self.agent_works_again(&id, incarnation);
        }
        if status == crate::WindowProcessStatus::Error {
            self.runtime_monitor_failure(
                &id,
                detail.as_deref().unwrap_or("Agent entered error state"),
                None,
                false,
            );
        }
        // A hook has no physical incarnation and cannot retire a same-Session replacement.
        if effective_before != status {
            self.publish_status(id, incarnation, status, detail, false);
        }
    }
    fn policy_capacity_target(
        &self,
        window_id: &str,
    ) -> Option<(
        crate::monitor_duplicate_runtime::RegisteredMonitorRuntime,
        gwt_agent::SessionExecutionBinding,
    )> {
        let runtime = self.runtimes.get(window_id)?;
        let agent = runtime.agent.as_ref()?;
        let active = &agent.active;
        let writers = self.pty_writers.read().ok()?;
        let entry = writers.get(window_id)?;
        let registration = entry.monitor_runtime.as_ref()?;
        if !matches!(active.agent_id.as_str(), "codex" | "claude")
            || active.runtime_target != gwt_agent::LaunchRuntimeTarget::Host
            || registration.review_dispatch
            || registration.window_id != window_id
            || registration.session_id != active.session_id
            || registration.incarnation != runtime.incarnation
            || registration.worktree_path != active.worktree_path
            || !Arc::ptr_eq(&entry.handle, &runtime.pty)
        {
            return None;
        }
        let binding = agent
            .issuer
            .active_execution_binding_for_token(agent.capability_token.as_ref()?)?;
        if binding.session_id != active.session_id
            || binding.owner_number != registration.issue_number
        {
            return None;
        }
        Some((
            crate::monitor_duplicate_runtime::RegisteredMonitorRuntime {
                registration: registration.clone(),
                handle: entry.handle.clone(),
            },
            binding,
        ))
    }

    /// An error that gwt itself answers with one more try is no news until that
    /// try failed too. A sign-in goes the way of the sign-ins.
    fn stop_the_pm_hears_of(&self, window_id: &str) -> Option<String> {
        let policy = &self.runtimes.get(window_id)?.policy;
        let reason = super::runtime_events::early_stop(policy)?;
        let tried_again = policy.turn_failure.is_some()
            && super::runtime_events::turn_can_go_on(policy)
            && self
                .policy_capacity_target(window_id)
                .and_then(|(_, binding)| self.policy_capacity_resumes.get(&binding.session_id))
                .is_some_and(|resume| !resume.attempted || resume.until.is_some());
        (!tried_again).then_some(reason)
    }

    fn cancel_policy_capacity_resume(&mut self, window_id: &str) {
        for resume in self
            .policy_capacity_resumes
            .values_mut()
            .filter(|resume| resume.window_id == window_id)
        {
            resume.permit.store(false, Ordering::Release);
            resume.due = None;
            resume.until = None;
        }
    }

    fn policy_capacity_goes_on(&self, window_id: &str, now: std::time::Instant) -> bool {
        self.policy_capacity_resumes.values().any(|resume| {
            resume.window_id == window_id && resume.until.is_some_and(|until| now < until)
        })
    }

    /// The window says whether gwt goes on with its agent, until the agent works
    /// again or did not answer.
    fn tell_policy_capacity_resume(&mut self, window_id: &str, now: std::time::Instant) {
        let goes_on = self.policy_capacity_goes_on(window_id, now);
        let Some(runtime) = self
            .runtimes
            .get_mut(window_id)
            .filter(|runtime| runtime.policy.goes_on != goes_on)
        else {
            return;
        };
        let agent = runtime.agent.as_ref();
        let agent_id = agent.map(|agent| agent.active.agent_id.as_str());
        let before = super::runtime_events::api_error_detail(&runtime.policy, agent_id);
        runtime.policy.goes_on = goes_on;
        let detail = super::runtime_events::api_error_detail(&runtime.policy, agent_id);
        // Other words stand there for another reason.
        if detail.is_none() || runtime.detail != before {
            return;
        }
        let (incarnation, status) = (runtime.incarnation, Self::runtime_status(runtime));
        self.publish_status(window_id.into(), incarnation, status, detail, false);
    }

    fn observe_policy_capacity_hook(&mut self, window_id: &str, state: WindowProcessStatus) {
        // A trailing Stop is Idle, not renewed activity. Keep its pending
        // retry while Waiting and terminal hook states still revoke it.
        if state == WindowProcessStatus::Idle {
            return;
        }
        self.cancel_policy_capacity_resume(window_id);
        if state != WindowProcessStatus::Running {
            return;
        }
        let Some((target, binding)) = self.policy_capacity_target(window_id) else {
            return;
        };
        let resume = self
            .policy_capacity_resumes
            .entry(binding.session_id.clone())
            .or_insert_with(|| super::runtime_events::ProviderCapacityResume {
                window_id: window_id.to_string(),
                incarnation: target.registration.incarnation,
                binding: binding.clone(),
                due: None,
                until: None,
                input_revision: None,
                attempted: false,
                permit: Arc::new(AtomicBool::new(false)),
            });
        resume.window_id = window_id.to_string();
        resume.incarnation = target.registration.incarnation;
        resume.binding = binding;
    }

    fn arm_policy_capacity_resume(&mut self, window_id: &str) {
        if !self
            .runtimes
            .get(window_id)
            .is_some_and(|runtime| super::runtime_events::turn_can_go_on(&runtime.policy))
        {
            return;
        }
        let Some((target, binding)) = self.policy_capacity_target(window_id) else {
            return;
        };
        let Some(resume) = self.policy_capacity_resumes.get_mut(&binding.session_id) else {
            return;
        };
        if resume.attempted
            || resume.incarnation != target.registration.incarnation
            || resume.binding != binding
        {
            return;
        }
        let now = std::time::Instant::now();
        resume.due = Some(now + std::time::Duration::from_secs(60));
        resume.until = Some(now + std::time::Duration::from_secs(120));
        resume.input_revision = target.handle.ordinary_input_revision();
        resume.permit = Arc::new(AtomicBool::new(true));
        self.tell_policy_capacity_resume(window_id, now);
    }

    /// The existing convergence clock schedules a single revocable worker;
    /// no sleep, Session read or execution lease runs on the application loop.
    fn sweep_policy_capacity_resumes(&mut self, now: std::time::Instant) {
        self.start_due_policy_capacity_resumes(now);
        for resume in self.policy_capacity_resumes.values_mut() {
            resume.until = resume.until.filter(|until| now < *until);
        }
        let told: Vec<_> = self
            .runtimes
            .iter()
            .filter(|(_, runtime)| runtime.policy.goes_on)
            .map(|(id, _)| id.clone())
            .collect();
        for id in told {
            self.tell_policy_capacity_resume(&id, now);
        }
    }

    fn start_due_policy_capacity_resumes(&mut self, now: std::time::Instant) {
        let due: Vec<_> = self
            .policy_capacity_resumes
            .iter()
            .filter(|(_, resume)| !resume.attempted && resume.due.is_some_and(|due| now >= due))
            .map(|(session_id, resume)| (session_id.clone(), resume.window_id.clone()))
            .collect();
        for (session_id, window_id) in due {
            let Some((target, binding)) = self.policy_capacity_target(&window_id) else {
                self.cancel_policy_capacity_resume(&window_id);
                continue;
            };
            if session_id != binding.session_id
                || self.runtimes.get(&window_id).map(Self::runtime_status)
                    != Some(WindowProcessStatus::Waiting)
                || !self
                    .runtimes
                    .get(&window_id)
                    .is_some_and(|runtime| super::runtime_events::turn_can_go_on(&runtime.policy))
            {
                self.cancel_policy_capacity_resume(&window_id);
                continue;
            }
            let Some(resume) = self.policy_capacity_resumes.get_mut(&session_id) else {
                continue;
            };
            if resume.incarnation != target.registration.incarnation
                || resume.binding != binding
                || target.handle.has_unsent_user_input()
                || resume.input_revision.is_none()
                || target.handle.ordinary_input_revision() != resume.input_revision
            {
                resume.permit.store(false, Ordering::Release);
                resume.due = None;
                resume.until = None;
                continue;
            }
            // An ambiguous outcome consumes the same budget as a success.
            resume.attempted = true;
            resume.due = None;
            let permit = Arc::clone(&resume.permit);
            let input_revision = resume.input_revision;
            let writers = Arc::clone(&self.pty_writers);
            let Some(agent) = self
                .runtimes
                .get(&window_id)
                .and_then(|runtime| runtime.agent.as_ref())
            else {
                continue;
            };
            let issuer = agent.issuer.clone();
            let Some(token) = agent.capability_token.clone() else {
                continue;
            };
            #[cfg(any(test, feature = "test-gh-guard"))]
            let checkpoint =
                if self
                    .next_capacity_checkpoint
                    .as_ref()
                    .is_some_and(|(id, incarnation, _)| {
                        id == &window_id && *incarnation == target.registration.incarnation
                    })
                {
                    self.next_capacity_checkpoint
                        .take()
                        .map(|(_, _, checkpoint)| checkpoint)
                } else {
                    None
                };
            spawn_owner_worker(move || {
                #[cfg(any(test, feature = "test-gh-guard"))]
                let _checkpoint = checkpoint.map(|checkpoint| checkpoint.pause());
                let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
                    gwt_core::operation_deadline::now() + std::time::Duration::from_secs(5),
                );
                let result = (|| -> Result<(), String> {
                    let registration = &target.registration;
                    let session = gwt_agent::Session::load(
                        &registration
                            .sessions_dir
                            .join(format!("{}.toml", registration.session_id)),
                    )
                    .map_err(|error| error.to_string())?;
                    if session.launch_route != gwt_agent::LaunchRoute::Autonomous
                        || !matches!(
                            session.agent_id,
                            gwt_agent::AgentId::Codex | gwt_agent::AgentId::ClaudeCode
                        )
                        || session.execution_binding.as_ref() != Some(&binding)
                        || session.worktree_path != registration.worktree_path
                        || session.linked_issue_number != Some(registration.issue_number)
                    {
                        return Err("the autonomous Monitor Session changed".into());
                    }
                    let identity = gwt_agent::SessionExecutionIdentity::from_session(&session)?
                        .ok_or("the producing Session is unbound")?;
                    let reservation = Arc::clone(&target.handle)
                        .reserve_input_transaction()
                        .map_err(|error| error.to_string())?;
                    let mut body_attempted = false;
                    // Physical submission is the only evidence here. Provider
                    // recovery and its prompt hook are observed independently.
                    let _unverified = super::agent_dispatch::drive_verified_pane_submit(
                        "[gwt] Automated retry: the provider ended the last turn with an error that passes. Continue the current task within its existing authorization; permission and verification gates still apply.\r",
                        reservation.bracketed_paste_enabled(),
                        1,
                        |bytes| reservation.write_input_authorized(bytes, |commit| {
                            let fail = |details: &str| gwt_terminal::TerminalError::PtyIoError { details: details.into() };
                            gwt_core::operation_deadline::ensure_remaining("capacity retry input").map_err(|error| fail(&error.to_string()))?;
                            if !body_attempted && (!permit.load(Ordering::Acquire) || target.handle.has_unsent_user_input() || target.handle.ordinary_input_revision() != input_revision) {
                                return Err(fail("capacity retry cancelled by newer activity"));
                            }
                            let authorized = crate::cli::execution_state::with_current_active_session_execution_identity_lease(&registration.sessions_dir, &identity, || {
                                let entry = writers.read().map_err(|_| fail("PTY registry unavailable"))?
                                    .get(&registration.window_id).cloned().ok_or_else(|| fail("the Monitor PTY was replaced"))?;
                                if !Arc::ptr_eq(&entry.handle, &target.handle) || !entry.monitor_runtime.as_ref().is_some_and(|current| current.session_id == registration.session_id && current.incarnation == registration.incarnation && current.issue_number == registration.issue_number && current.worktree_path == registration.worktree_path && current.project_root == registration.project_root && !current.review_dispatch) {
                                    return Err(fail("the Monitor PTY was replaced"));
                                }
                                let authorize = || {
                                gwt_core::operation_deadline::ensure_remaining("capacity retry input").map_err(|error| fail(&error.to_string()))?;
                                let prefs = crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(&registration.project_root)).map_err(|error| fail(&error.to_string()))?;
                                if !prefs.enabled || !prefs.autonomous_mode || !issuer.active_token_is_current(&token, &binding) {
                                    return Err(fail("autonomous Monitor authority changed"));
                                }
                                let pm = crate::pm_registry::load_pm_prefs(&crate::pm_registry::pm_prefs_path_for_repo_path(&registration.project_root)).map_err(|error| fail(&error.to_string()))?;
                                if pm.settings.paused || pm.registration.as_ref().is_some_and(|pm| pm.session_id == registration.session_id) {
                                    return Err(fail("PM is paused or owns the target Session"));
                                }
                                Ok(())
                                };
                                authorize()?;
                                super::agent_dispatch::with_current_monitor_prompt_input(&entry, Some(crate::monitor_duplicate_runtime::HeldMonitorPromptSession::Bound(&identity)), || {
                                authorize()?;
                                let current = writers.read().map_err(|_| fail("PTY registry unavailable"))?;
                                if !current.get(&registration.window_id).is_some_and(|current| Arc::ptr_eq(current, &entry)) {
                                    return Err(fail("the Monitor PTY was replaced"));
                                }
                                if body_attempted {
                                    commit(&mut || {})
                                } else {
                                    reservation.with_unchanged_ordinary_input(input_revision.expect("captured ordinary input revision"), || {
                                        if !permit.load(Ordering::Acquire) {
                                            return Err(fail("capacity retry cancelled by newer activity"));
                                        }
                                        commit(&mut || body_attempted = true)
                                    })
                                }
                                })
                            }).map_err(|error| fail(&error.to_string()))?;
                            authorized.ok_or_else(|| fail("the producing execution is no longer Active"))?
                        }).map_err(|error| error.to_string()),
                        thread::sleep,
                        || Ok(false),
                    )?;
                    Ok(())
                })();
                if let Err(error) = result {
                    tracing::warn!(%error, session_id = %binding.session_id, "capacity retry refused; existing waiting state and PM notification retained");
                }
            });
        }
    }

    fn policy_preset(runtime: &WindowRuntime) -> crate::WindowPreset {
        if runtime.agent.is_some() {
            crate::WindowPreset::Agent
        } else {
            crate::WindowPreset::Shell
        }
    }

    /// The write of an input ended: tell whoever sent it.
    fn finish_input(
        &mut self,
        reply: oneshot::Sender<super::events::OwnerReply>,
        result: Result<Option<super::events::OwnerInputObservation>, String>,
        input: Option<accounts::InputCapture>,
    ) {
        let (reply, input) = match (&result, input) {
            (Err(refused), Some(input)) => {
                let id = input.id.clone();
                let Some((reply, input)) = self.keep_words_at_a_menu(reply, refused, input) else {
                    // It is not on its way to the terminal any more, so the
                    // move to another account may begin.
                    self.account_input_finished(&id);
                    return;
                };
                (reply, Some(input))
            }
            (_, input) => (reply, input),
        };
        if let Some(input) = input {
            self.account_input_written(input, result.is_ok());
        }
        let _ = reply.send(result.map(|observation| {
            json!({"ok":true,
                "has_unsent_user_input":observation.map(|value| value.has_unsent_user_input),
                "input_observation":observation})
        }));
    }

    fn choice_is_open(&self, id: &str) -> bool {
        self.question_on_screen(id)()
    }

    /// Looks at the screen of this agent, as it is at each call, for a question.
    fn question_on_screen(&self, id: &str) -> impl Fn() -> bool + Send + 'static {
        let seen = self.runtimes.get(id).and_then(|runtime| {
            let agent = runtime.agent.as_ref()?;
            let provider =
                super::runtime_events::approval_provider(Some(agent.active.agent_id.as_str()));
            Some((provider, runtime.pane.clone()))
        });
        move || {
            seen.as_ref().is_some_and(|(provider, pane)| {
                pane.lock().is_ok_and(|pane| {
                    crate::window_state::choice_is_open(*provider, &pane.screen().contents())
                })
            })
        }
    }

    pub(crate) fn begin_policy_input(&mut self, id: &str, bytes: &[u8]) {
        self.cancel_policy_capacity_resume(id);
        if !bytes.iter().any(|byte| matches!(byte, b'\r' | b'\n')) {
            return;
        }
        if let Some(runtime) = self.runtimes.get_mut(id) {
            if let Some(notice) = runtime.policy.sign_in_notice.as_mut() {
                if let Ok(pane) = runtime.pane.lock() {
                    notice.answer(std::time::Instant::now(), &pane.screen().contents());
                }
            }
            if let Some(latch) = runtime.policy.approval.as_mut() {
                latch.resolving_fingerprint = latch.active_fingerprint;
                latch.resolution_started = true;
                runtime.policy.approval_settle_at = None;
            }
        }
    }

    fn next_policy_deadline(&self) -> Option<std::time::Instant> {
        if self.stopping {
            return None;
        }
        let now = std::time::Instant::now();
        let wall = gwt_core::timestamp::UtcTimestamp::now();
        self.runtimes
            .iter()
            .flat_map(|(id, runtime)| {
                let quota = runtime
                    .policy
                    .quota_candidate_due
                    .map(|due| now + std::time::Duration::try_from(due - wall).unwrap_or_default());
                let asked = runtime
                    .policy
                    .sign_in_notice
                    .and_then(|notice| notice.due());
                let called_off = runtime.policy.goes_on && !self.policy_capacity_goes_on(id, now);
                [
                    runtime.policy.approval_settle_at,
                    runtime.policy.start_question_due,
                    runtime.policy.start_rest_due,
                    runtime.policy.untold_state_due,
                    quota,
                    asked,
                    called_off.then_some(now),
                ]
            })
            .flatten()
            .chain(
                self.policy_capacity_resumes
                    .values()
                    .filter_map(|resume| resume.due.or(resume.until)),
            )
            .chain(self.next_account_switch_deadline(now, wall))
            .min()
    }

    fn tick_runtime_policies(&mut self, now: std::time::Instant) {
        if self.stopping {
            return;
        }
        let wall = gwt_core::timestamp::UtcTimestamp::now();
        let due: Vec<_> = self
            .runtimes
            .iter()
            .filter(|(_, runtime)| {
                [
                    runtime.policy.approval_settle_at,
                    runtime.policy.start_question_due,
                    runtime.policy.start_rest_due,
                ]
                .into_iter()
                .flatten()
                .any(|due| now >= due)
                    || runtime
                        .policy
                        .sign_in_notice
                        .and_then(|notice| notice.due())
                        .is_some_and(|due| now >= due)
                    || runtime
                        .policy
                        .quota_candidate_due
                        .is_some_and(|due| wall >= due)
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in due {
            self.observe_owner_screen_policy(&id, wall, now, None);
        }
        self.sweep_policy_capacity_resumes(now);
        self.drive_account_switches(wall);
        self.look_for_untold_states(now);
    }

    /// hook-forward-bridge FR-012: the news that a turn ended can get lost, and
    /// no later hook sends it again. Without it the agent would look busy for
    /// good, and what waits for it to be free would never reach it.
    fn look_for_untold_states(&mut self, now: std::time::Instant) {
        for runtime in self.runtimes.values_mut() {
            let session = runtime
                .agent
                .as_ref()
                .filter(|_| runtime.hook_status == Some(WindowProcessStatus::Running))
                .map(|agent| agent.active.session_id.clone());
            let Some(session) = session else {
                runtime.policy.untold_state_due = None;
                continue;
            };
            let next = now + super::runtime_events::UNTOLD_STATE_LOOK;
            if now < *runtime.policy.untold_state_due.get_or_insert(next) {
                continue;
            }
            runtime.policy.untold_state_due = Some(next);
            let sender = self.sender.clone();
            let root = self.root.to_string_lossy().into_owned();
            spawn_owner_worker(move || {
                let path =
                    gwt_agent::runtime_state_path(&gwt_core::paths::gwt_sessions_dir(), &session);
                let told = crate::daemon_runtime::tell_untold_state(&path, |news| {
                    // It is shown as working already. Said again now, that
                    // would take back what its screen has shown since: a
                    // permission it asks for, or an error it stopped at. An
                    // error that ended its turn has the screen read again.
                    if let [state] = &news[..] {
                        if crate::window_state::runtime_hook_window_state(state)
                            == Some(WindowProcessStatus::Running)
                        {
                            return;
                        }
                    }
                    for mut event in news {
                        // As for a hook that comes in: the folder it names can
                        // be the PM's own or one in a container.
                        event.project_root = Some(root.clone());
                        tracing::warn!(
                            session_id = %session,
                            source_event = event.source_event.as_deref().unwrap_or("unknown"),
                            occurred_at = %event.occurred_at,
                            "a hook could not tell this; it was picked up from its record"
                        );
                        let _ = sender
                            .send(OwnerMessage::Transport(TransportEvent::RuntimeHook(event)));
                    }
                });
                if let Err(error) = told {
                    tracing::warn!(%error, session_id = %session, "the record of a hook's news could not be read");
                }
            });
        }
    }

    fn observe_owner_screen_policy(
        &mut self,
        id: &str,
        now: gwt_core::timestamp::UtcTimestamp,
        monotonic_now: std::time::Instant,
        captured_screen: Option<String>,
    ) {
        let Some(runtime) = self.runtimes.get_mut(id) else {
            return;
        };
        let queued = runtime.agent.as_ref().is_some_and(|agent| {
            monitor_launch_for_agent(id, runtime.incarnation, agent).is_some()
        });
        let before = Self::runtime_status(runtime);
        let preset = Self::policy_preset(runtime);
        let agent_id = runtime
            .agent
            .as_ref()
            .map(|agent| agent.active.agent_id.clone());
        let rechecking_account = runtime
            .policy
            .approval
            .is_some_and(|p| p.account_dialog_since.is_some())
            && runtime
                .policy
                .approval_settle_at
                .is_some_and(|due| monotonic_now >= due);
        let screen = captured_screen.filter(|_| !rechecking_account).or_else(|| {
            runtime
                .pane
                .lock()
                .ok()
                .map(|pane| pane.screen().contents())
        });
        // A failed managed hook (#7465) or Codex sandbox bootstrap (#7814)
        // can prevent the initial prompt from ever starting. Pull in the
        // original deadline once, leaving the 60s post-report watch alone.
        if let Some(agent) = runtime.agent.as_mut().filter(|agent| {
            agent
                .monitor_startup_at
                .is_some_and(|at| at > monotonic_now + std::time::Duration::from_secs(60))
        }) {
            let screen = screen.as_deref().unwrap_or_default();
            let sandbox_failure =
                super::runtime_events::codex_windows_sandbox_startup_error(screen);
            if sandbox_failure.is_some()
                || super::monitor::startup_hook_failure_line(screen).is_some()
            {
                agent.monitor_startup_at = Some(monotonic_now);
            }
            if let Some(detail) = sandbox_failure {
                agent.report_monitor_startup_failure_once(
                    id,
                    &self.root,
                    &detail,
                    &self.sender,
                    &mut self.input_jobs,
                );
            }
        }
        let approval_settle_due = runtime
            .policy
            .approval_settle_at
            .is_some_and(|due| monotonic_now >= due);
        if approval_settle_due && !rechecking_account {
            runtime.policy.approval_settle_at = None;
            let provider = super::runtime_events::approval_provider(agent_id.as_deref());
            if screen.as_deref().is_some_and(|screen| {
                !crate::window_state::has_approval_prompt_evidence(provider, screen)
            }) {
                runtime.policy.approval = None;
            }
        }
        let api_before = runtime.policy.api_error.clone();
        let readings = runtime.agent.as_ref().map(|agent| {
            super::runtime_events::readings_of_session(&agent.snapshot, &self.policy_usage_accounts)
        });
        let company = (runtime.agent.as_ref()).and_then(|agent| {
            crate::execution_environments::companies::company_of_session(&agent.snapshot)
        });
        let mut outcome = super::runtime_events::observe_screen_policy(
            &mut runtime.policy,
            super::runtime_events::ScreenPolicyInput {
                queued,
                window_id: id,
                preset,
                agent_id: agent_id.as_deref(),
                company,
                hook_state: runtime.hook_status,
                cli: runtime
                    .agent
                    .as_ref()
                    .map(|agent| super::runtime_events::CliTells::of(&agent.snapshot))
                    .unwrap_or_default(),
                screen: screen.as_deref(),
                accounts: readings.as_deref().unwrap_or_default(),
                now,
                monotonic_now,
            },
        );
        // A launch that has to prove its start keeps waiting for the proof, and
        // the queue watches its own.
        let owes_proof = queued
            || runtime.agent.as_ref().is_none_or(|agent| {
                agent.readiness_deadline.is_some() || agent.monitor_startup_at.is_some()
            });
        super::runtime_events::note_rest_before_the_first_hook(
            &mut runtime.policy,
            agent_id.as_deref(),
            runtime.hook_status.filter(|_| !owes_proof),
            screen.as_deref(),
            monotonic_now,
        );
        if approval_settle_due {
            // Partial prompt evidence keeps Waiting until new output or input.
            // Consuming this deadline must not schedule another idle tick.
            runtime.policy.approval_settle_at = None;
        }
        if let Some(detail) = &outcome.detail {
            runtime.detail = Some(detail.clone());
        } else if outcome.clear_detail {
            runtime.detail = None;
        }
        let api_changed = api_before != runtime.policy.api_error;
        let cancel_retry =
            api_changed || runtime.policy.approval.is_some() || runtime.policy.quota_hold.is_some();
        let incarnation = runtime.incarnation;
        let status = Self::runtime_status(runtime);
        let approval_cleared_status = outcome.approval_reentered.then(|| {
            let mut policy = runtime.policy.clone();
            policy.approval = None;
            super::runtime_events::composed_policy_status(
                &policy,
                runtime.pty_status,
                preset,
                runtime.hook_status,
                runtime.agent.is_some(),
            )
        });
        let detail = runtime.detail.clone();
        if let (Some(failure), Some(agent)) = (&mut outcome.failure, runtime.agent.as_ref()) {
            super::runtime_events::record_account_limit(&agent.snapshot, failure, now);
            super::runtime_events::note_lost_sign_in(
                &agent.snapshot,
                failure,
                runtime.policy.sign_in_notice,
                api_changed,
            );
        }
        if let Some(fingerprint) = outcome.permission_prompt {
            self.record_owner_permission_prompt(id, fingerprint);
        }
        if let Some(failure) = outcome.failure {
            // The queue knows this one by its own words, whatever the page shows.
            let message = match &failure {
                crate::SchedulerFailure::CodexDirectoryTrustPrompt => {
                    gwt_core::pane_health::CODEX_DIRECTORY_TRUST_PROMPT_REASON.into()
                }
                _ => detail
                    .clone()
                    .unwrap_or_else(|| "Agent requires provider recovery".into()),
            };
            if !self.request_quota_account_switch(id, &failure, now) {
                self.runtime_monitor_failure(id, &message, Some(failure), false);
            }
        }
        if cancel_retry {
            self.cancel_policy_capacity_resume(id);
        }
        if api_changed {
            self.arm_policy_capacity_resume(id);
        }
        if let Some(cleared) = approval_cleared_status {
            self.publish_status(id.to_string(), incarnation, cleared, detail.clone(), false);
        }
        if before != status
            || outcome.detail.is_some()
            || outcome.clear_detail
            || outcome.approval_reentered
        {
            // Armed by now, the retry stands in it too.
            let detail = self
                .runtimes
                .get(id)
                .and_then(|runtime| runtime.detail.clone());
            self.publish_status(id.to_string(), incarnation, status, detail, false);
        }
        if outcome.recover_account_dialog {
            self.recover_account_dialog(id);
        }
    }

    fn recover_account_dialog(&mut self, id: &str) {
        if self.stopping || self.pending.contains_key(id) || self.closing.contains_key(id) {
            return;
        }
        let Some(runtime) = self.runtimes.get_mut(id) else {
            return;
        };
        let Some(agent) = &runtime.agent else { return };
        if agent.snapshot.id != agent.active.session_id || !agent.current.load(Ordering::Acquire) {
            return;
        }
        if runtime_uses_pm_worktree(runtime) {
            let Some(episode) = runtime.policy.approval.and_then(|p| p.account_dialog_since) else {
                return;
            };
            let incarnation = runtime.incarnation;
            let id = id.to_string();
            let pending = Arc::downgrade(runtime.policy.pending_account_post.insert(Arc::new(())));
            let current = agent.current.clone();
            let session = agent.active.session_id.clone();
            let root = self.root.clone();
            let sender = self.sender.clone();
            self.input_jobs += 1;
            spawn_owner_worker(move || {
                let result = if current.load(Ordering::Acquire) {
                    escalate_pm_account_dialog(&root, &session, || {
                        current.load(Ordering::Acquire) && pending.upgrade().is_some()
                    })
                } else {
                    Ok(())
                };
                let _ = sender.send(OwnerMessage::AccountEscalationFinished {
                    id,
                    incarnation,
                    episode,
                    result,
                });
            });
        } else if !agent.snapshot.launch_route.is_attended()
            && !agent.snapshot.review_dispatch
            && self.monitor_launch(id).is_some()
        {
            let mut runtime = self.runtimes.remove(id).expect("current agent");
            runtime.policy.restart_account_dialog = true;
            let (reply, _) = oneshot::channel();
            self.start_close(id.into(), runtime, CloseCause::ExplicitClose, reply);
        }
    }

    fn record_owner_permission_prompt(&self, id: &str, fingerprint: u64) {
        let Some(agent) = self
            .runtimes
            .get(id)
            .and_then(|runtime| runtime.agent.as_ref())
        else {
            return;
        };
        if agent.snapshot.launch_route.is_attended() {
            return;
        }
        let worktree = agent.active.worktree_path.clone();
        let session_id = agent.active.session_id.clone();
        let agent_id = agent.active.agent_id.clone();
        let current = agent.current.clone();
        {
            if !current.load(Ordering::Acquire) {
                return;
            }
            let Ok(Some(record)) = crate::cli::execution_state::load(&worktree) else {
                return;
            };
            if record.primary_session_id != session_id
                || matches!(
                    crate::cli::permission_readiness::load(&worktree),
                    Ok(Some(_))
                )
            {
                return;
            }
            if let Err(error) = crate::cli::permission_readiness::record_prompt_regression(
                &worktree,
                record.owner_kind.as_str(),
                record.owner_number,
                &session_id,
                &agent_id,
                fingerprint,
            ) {
                tracing::warn!(%error, owner = record.owner_number, "could not record the permission prompt regression");
            }
        }
    }

    fn apply_policy_usage_snapshot(&mut self, accounts: Vec<gwt_core::usage::ProviderUsage>) {
        let now = gwt_core::timestamp::UtcTimestamp::now();
        let mut changed = Vec::new();
        for (id, runtime) in &mut self.runtimes {
            let own = runtime.agent.as_ref().map_or_else(
                || accounts.clone(),
                |agent| super::runtime_events::readings_of_session(&agent.snapshot, &accounts),
            );
            if super::runtime_events::release_policy_quota(&mut runtime.policy, &own, now) {
                runtime.detail = None;
                changed.push((
                    id.clone(),
                    runtime.incarnation,
                    Self::runtime_status(runtime),
                ));
            }
        }
        self.policy_usage_accounts = accounts;
        for (id, incarnation, status) in changed {
            self.publish_status(id, incarnation, status, None, false);
        }
        let ids: Vec<_> = self.runtimes.keys().cloned().collect();
        for id in ids {
            self.observe_owner_screen_policy(&id, now, std::time::Instant::now(), None);
        }
    }

    fn persist_owner_exit_receipt(&self, id: &str) {
        let Some(runtime) = self.runtimes.get(id) else {
            return;
        };
        let Some(agent) = &runtime.agent else {
            return;
        };
        let Some(exit) = runtime
            .pane
            .lock()
            .ok()
            .and_then(|pane| pane.last_exit().cloned())
        else {
            return;
        };
        let expected = agent.snapshot.clone();
        let incarnation = runtime.incarnation;
        let receipt = gwt_agent::SessionExitReceipt {
            exit_code: exit.exit_code,
            signal: exit.signal,
            exited_at: exit.observed_at.into(),
        };
        {
            let sessions = gwt_core::paths::gwt_sessions_dir();
            let result = gwt_agent::update_session_if_matches_with(
                &sessions,
                &expected,
                |current, expected| {
                    Ok(current.id == expected.id
                        && current.created_at == expected.created_at
                        && current.worktree_path == expected.worktree_path
                        && current.agent_id == expected.agent_id
                        && current.execution_binding == expected.execution_binding)
                },
                |session| {
                    let proof = gwt_agent::SessionRuntimeState::load(
                        &gwt_agent::runtime_state_path(&sessions, &session.id),
                    )?;
                    if proof.runtime_incarnation != Some(incarnation) {
                        return Err(std::io::Error::other(
                            "Session runtime changed before exit receipt",
                        ));
                    }
                    session.record_process_exit(&receipt);
                    Ok(())
                },
            );
            if let Err(error) = result {
                tracing::warn!(%error, session_id = %expected.id, "failed to persist exact owner exit receipt");
            }
        }
    }

    fn classify_owner_termination(
        &self,
        id: &str,
        exit_confirmed: bool,
    ) -> crate::SchedulerFailureClass {
        use crate::SchedulerFailureClass::{Agent, Infrastructure, Unknown};
        if !exit_confirmed {
            return Unknown;
        }
        let Some(runtime) = self.runtimes.get(id) else {
            return Unknown;
        };
        let Some(agent) = &runtime.agent else {
            return Unknown;
        };
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let Ok(Some(identity)) = gwt_agent::SessionExecutionIdentity::from_session(&agent.snapshot)
        else {
            return Unknown;
        };
        let path = gwt_agent::runtime_state_path(&sessions, &agent.snapshot.id);
        let Ok(proof) = gwt_agent::SessionRuntimeState::load(&path) else {
            return Unknown;
        };
        if proof.execution_identity.as_ref() != Some(&identity)
            || proof.runtime_incarnation != Some(runtime.incarnation)
        {
            return Unknown;
        }
        match gwt_agent::has_unresolved_host_bridge_fault(&path, &proof) {
            Ok(true) => Infrastructure,
            Ok(false) => Agent,
            Err(_) => Unknown,
        }
    }

    fn owner_status_event(
        &mut self,
        id: String,
        incarnation: u64,
        raw_status: crate::WindowProcessStatus,
        detail: Option<String>,
        exit_confirmed: bool,
    ) {
        if self.exact(&id, incarnation).is_err() {
            return;
        }
        let runtime = self.runtimes.get_mut(&id).expect("exact owner status");
        if !exit_confirmed && raw_status == WindowProcessStatus::Error {
            runtime.worker_error =
                Some(detail.clone().unwrap_or_else(|| "PTY worker failed".into()));
        }
        // Duplicate exit observations and delayed reader errors cannot classify
        // a partial screen or overwrite the final classification.
        if runtime.pending_exit.is_some() || runtime.exit_drained {
            return;
        }
        // The EOF reader can deliver a pre-exit Running snapshot after the
        // independent status worker has recorded the physical exit.
        if raw_status == crate::WindowProcessStatus::Running
            && !exit_confirmed
            && self.runtimes.get(&id).is_some_and(|runtime| {
                runtime
                    .pane
                    .lock()
                    .ok()
                    .is_some_and(|pane| pane.last_exit().is_some())
            })
        {
            return;
        }
        if raw_status == WindowProcessStatus::Running {
            self.runtimes.get_mut(&id).unwrap().worker_error = None;
        }
        // Capture current ownership before terminal status revokes its writer.
        // Only the registered PM's actual nonzero exit can bypass the generic
        // Agent recovery latch; a read error or replacement grants no such cause.
        let pm_crash_candidate = exit_confirmed
            && raw_status == crate::WindowProcessStatus::Error
            && self.runtimes.get(&id).is_some_and(|runtime| {
                runtime.current.load(Ordering::Acquire)
                    && runtime
                        .pty
                        .try_wait()
                        .ok()
                        .flatten()
                        .is_some_and(|exit| exit.exit_code() != 0)
                    && runtime.agent.as_ref().is_some_and(|agent| {
                        crate::pm_registry::registered_pm_worktree_authority(
                            &runtime.project_root,
                            &agent.snapshot.id,
                            &agent.snapshot.worktree_path,
                        )
                    })
            });
        if matches!(
            raw_status,
            crate::WindowProcessStatus::Error | crate::WindowProcessStatus::Stopped
        ) {
            self.cancel_policy_capacity_resume(&id);
            let entry = {
                self.pty_writers
                    .read()
                    .ok()
                    .and_then(|writers| writers.get(&id).cloned())
            };
            if let Some(entry) = entry {
                if let Err(error) =
                    super::agent_dispatch::invalidate_current_writer(&self.pty_writers, &id, &entry)
                {
                    tracing::warn!(%error, window_id = %id, "terminal owner writer invalidation failed");
                }
            }
        }
        if exit_confirmed {
            self.persist_owner_exit_receipt(&id);
            let runtime = self.runtimes.get_mut(&id).expect("exact exiting runtime");
            runtime.pending_exit = Some(PendingExit {
                status: raw_status,
                detail,
                pm_crash_candidate,
            });
            let pty = runtime.pty.clone();
            let sender = self.sender.clone();
            // Keep both reader handles until tree exit is proven. A failed
            // reap must remain recoverable without joining a live slave.
            spawn_owner_worker(move || {
                let result = crate::session_finalizer::kill_and_reap(&pty, &id)
                    .map_err(|error| error.to_string())
                    .and_then(|exited| {
                        exited
                            .then_some(())
                            .ok_or_else(|| "owned process tree did not exit".into())
                    });
                if result.is_ok() {
                    // ConPTY needs descriptor release before reader EOF.
                    pty.release_descriptors();
                }
                let _ = sender.send(OwnerMessage::ExitReaped {
                    id,
                    incarnation,
                    result,
                });
            });
            return;
        }
        self.classify_owner_status(
            id,
            incarnation,
            raw_status,
            detail,
            false,
            pm_crash_candidate,
        );
    }

    fn finish_closing(&mut self, id: &str) {
        if let Some(closing) = self.closing.remove(id) {
            for message in closing.held_results {
                let _ = self.sender.send(message);
            }
        }
    }

    /// Set aside the result of a job whose runtime a peer close holds. Without
    /// that, a rejected close returns a runtime that waits for it forever.
    fn hold_result_for_close(&mut self, message: OwnerMessage) -> Option<OwnerMessage> {
        let (id, incarnation) = match &message {
            OwnerMessage::AutonomousAnswerFinished {
                id, incarnation, ..
            }
            | OwnerMessage::MonitorCommitted {
                id, incarnation, ..
            } => (id, *incarnation),
            OwnerMessage::BindingPublished(publication) => {
                (&publication.id, publication.incarnation)
            }
            _ => return Some(message),
        };
        match self
            .closing
            .get_mut(id)
            .filter(|closing| closing.may_return && closing.incarnation == incarnation)
        {
            Some(closing) => {
                closing.held_results.push(message);
                None
            }
            None => Some(message),
        }
    }

    /// Keep an exit lifecycle message that arrived for the exact incarnation
    /// a close currently holds away from the Owner.
    fn hold_exit_for_close(&mut self, id: &str, incarnation: u64, message: OwnerMessage) {
        if self.runtimes.contains_key(id) {
            return;
        }
        if let Some(closing) = self
            .closing
            .get_mut(id)
            .filter(|closing| closing.incarnation == incarnation)
        {
            closing.held_exit.push(message);
        }
    }

    fn exit_reaped(&mut self, id: String, incarnation: u64, result: Result<(), String>) {
        if self.exact(&id, incarnation).is_err() {
            let held = id.clone();
            self.hold_exit_for_close(
                &held,
                incarnation,
                OwnerMessage::ExitReaped {
                    id,
                    incarnation,
                    result,
                },
            );
            return;
        }
        if let Err(error) = result {
            // The existing exact finalizer owns retry/reconciliation. Retain
            // both original worker handles and never select NaturalExit.
            let mut runtime = self.runtimes.remove(&id).unwrap();
            runtime.pty_status = WindowProcessStatus::Error;
            runtime.detail = Some(error);
            runtime.policy.recoverable_error = true;
            let (reply, _) = oneshot::channel();
            self.start_close(id, runtime, CloseCause::DiagnosticExit, reply);
            return;
        }
        let runtime = self.runtimes.get_mut(&id).unwrap();
        let output = runtime.output_thread.take();
        let status = runtime.status_thread.take();
        let sender = self.sender.clone();
        // Explicit Close, shutdown and Drop still join the same drain before
        // acknowledging cleanup, including when this completion arrives late.
        runtime.output_thread = Some(spawn_owner_worker(move || {
            let mut result = Ok(());
            for (worker, name) in [(output, "output"), (status, "status")] {
                if let Some(worker) = worker {
                    result =
                        result.and(worker.join().map_err(|_| format!("{name} worker panicked")));
                }
            }
            let _ = sender.send(OwnerMessage::ExitDrained {
                id,
                incarnation,
                result,
            });
        }));
    }

    fn exit_drained(&mut self, id: String, incarnation: u64, result: Result<(), String>) {
        if self.exact(&id, incarnation).is_err() {
            // Explicit close/replacement owns the captured wrapper now. It
            // must never resurrect a pane when this completion arrives late;
            // only a close that hands the same incarnation back replays it.
            let held = id.clone();
            self.hold_exit_for_close(
                &held,
                incarnation,
                OwnerMessage::ExitDrained {
                    id,
                    incarnation,
                    result,
                },
            );
            return;
        }
        let runtime = self.runtimes.get_mut(&id).unwrap();
        let Some(exit) = runtime.pending_exit.take() else {
            return;
        };
        runtime.exit_drained = true;
        if result.is_ok() && runtime.pty.stopped_by_finalizer() {
            // The finalizer owns this stop. The natural-exit policy can infer
            // a provider failure from old screen text and notify Issues again.
            runtime.pty_status = WindowProcessStatus::Stopped;
            runtime.hook_status = None;
            runtime.policy = Default::default();
            runtime.detail = None;
            let runtime = self.runtimes.remove(&id).expect("exact stopped runtime");
            let (reply, _) = oneshot::channel();
            self.start_close(id, runtime, CloseCause::NaturalExit, reply);
            return;
        }
        let error = result.err().or_else(|| runtime.worker_error.take());
        if error.is_some() {
            runtime.policy.recoverable_error = true;
        }
        let pm_crash_candidate = exit.pm_crash_candidate && error.is_none();
        let (status, detail) = match error {
            Some(error) => (WindowProcessStatus::Error, Some(error)),
            None => (exit.status, exit.detail),
        };
        self.classify_owner_status(id, incarnation, status, detail, true, pm_crash_candidate);
    }

    fn classify_owner_status(
        &mut self,
        id: String,
        incarnation: u64,
        raw_status: WindowProcessStatus,
        detail: Option<String>,
        exit_confirmed: bool,
        pm_crash_candidate: bool,
    ) {
        let runtime = self.runtimes.get_mut(&id).expect("exact owner status");
        let screen = runtime
            .pane
            .lock()
            .ok()
            .map(|pane| pane.screen().contents());
        let agent_id = runtime
            .agent
            .as_ref()
            .map(|agent| agent.active.agent_id.clone());
        // Preserve explicit recovery policy and provider prompts before the
        // shared classifier clears approval/hook state on terminal output.
        let pm_generic_crash = pm_crash_candidate
            && runtime.policy.approval.is_none()
            && runtime.policy.api_error.is_none()
            && screen.as_deref().is_some_and(|screen| {
                let evidence = format!("{}\n{screen}", detail.as_deref().unwrap_or_default());
                let provider = super::runtime_events::approval_provider(agent_id.as_deref());
                crate::window_state::approval_prompt_fingerprint(provider, &evidence).is_none()
                    && crate::window_state::directory_trust_prompt_fingerprint(provider, &evidence)
                        .is_none()
                    && gwt_core::usage::limit_notice::detect_provider_auth_notice(&evidence)
                        .is_none()
                    && gwt_core::usage::detect_provider_api_error(&evidence).is_none()
            });
        let preset = Self::policy_preset(runtime);
        let is_pm = runtime_uses_pm_worktree(runtime);
        let readings = runtime.agent.as_ref().map(|agent| {
            super::runtime_events::readings_of_session(&agent.snapshot, &self.policy_usage_accounts)
        });
        let company = (runtime.agent.as_ref()).and_then(|agent| {
            crate::execution_environments::companies::company_of_session(&agent.snapshot)
        });
        let outcome = super::runtime_events::classify_exit(
            &mut runtime.policy,
            super::runtime_events::ExitPolicyInput {
                window_id: &id,
                preset,
                agent_id: agent_id.as_deref(),
                company,
                has_agent_session: runtime.agent.is_some(),
                is_pm,
                raw_status,
                hook_state: runtime.hook_status,
                exit_confirmed,
                exact_incarnation: true,
                detail,
                final_screen: screen.as_deref(),
                accounts: readings.as_deref().unwrap_or_default(),
                now: gwt_core::timestamp::UtcTimestamp::now(),
            },
        );
        runtime.pty_status = if outcome.status == WindowProcessStatus::Interrupted {
            outcome.status
        } else {
            raw_status
        };
        if outcome.clear_hook {
            runtime.hook_status = None;
        }
        runtime.detail = outcome.detail.clone();
        runtime.ordinary_error_detail = outcome.ordinary_error_detail;
        if exit_confirmed
            && outcome.quota_hold.as_ref().is_some_and(|failure| {
                self.request_quota_account_switch(
                    &id,
                    failure,
                    gwt_core::timestamp::UtcTimestamp::now(),
                )
            })
        {
            return;
        }
        let runtime = self.runtimes.get_mut(&id).expect("exact owner status");
        // Nobody reads the task any more. A pane that goes on with another
        // account keeps it: a limit can come before the agent has read it.
        if exit_confirmed {
            runtime._initial_prompt_file = None;
            if let Some(switch) = self.account_switches.get_mut(&id) {
                switch.drop_task_files();
            }
        }
        let pm_generic_crash = pm_generic_crash && outcome.quota_hold.is_none();
        let retire = pm_generic_crash
            || outcome.auto_close
            || (exit_confirmed
                && outcome.quota_hold.is_some()
                && matches!(
                    raw_status,
                    crate::WindowProcessStatus::Error | crate::WindowProcessStatus::Stopped
                ))
            || (exit_confirmed
                && !outcome.keep_recovery
                && matches!(
                    raw_status,
                    crate::WindowProcessStatus::Error | crate::WindowProcessStatus::Stopped
                ));
        if let (Some(failure), Some(agent)) = (&outcome.quota_hold, runtime.agent.as_ref()) {
            if exit_confirmed {
                super::runtime_events::record_account_limit(
                    &agent.snapshot,
                    failure,
                    gwt_core::timestamp::UtcTimestamp::now(),
                );
            }
        }
        if exit_confirmed && runtime.agent.is_some() {
            let failure = outcome
                .quota_hold
                .clone()
                .or_else(|| {
                    super::runtime_events::classify_scheduler_failure(
                        outcome.detail.as_deref().unwrap_or_default(),
                        runtime.agent.as_ref().expect("agent").snapshot.session_mode,
                    )
                })
                .or_else(|| {
                    Some(crate::SchedulerFailure::Termination {
                        classification: self.classify_owner_termination(&id, true),
                    })
                });
            let detail = outcome
                .detail
                .as_deref()
                .unwrap_or("Agent exited without completing the work");
            if retire {
                self.runtimes
                    .get_mut(&id)
                    .and_then(|runtime| runtime.agent.as_mut())
                    .expect("exact terminating agent")
                    .monitor_terminal_failure = Some((detail.into(), failure));
            } else {
                self.runtime_monitor_failure(&id, detail, failure, true);
            }
        }
        if exit_confirmed && outcome.status == crate::WindowProcessStatus::Error {
            if let Some(launch) = self.monitor_launch(&id) {
                let _ = self.events.send(OwnerEvent::Notice {
                    level: "error".into(),
                    message: outcome
                        .detail
                        .clone()
                        .unwrap_or_else(|| "Agent exited without completing the work".into()),
                    issue_number: launch.feedback.scheduler_launch_binding_issue_number(),
                });
            }
        }
        if retire {
            let runtime = self
                .runtimes
                .remove(&id)
                .expect("exact terminal owner runtime");
            let (reply, _) = oneshot::channel();
            let cause = if pm_generic_crash {
                CloseCause::PmGenericCrash
            } else if outcome.auto_close {
                CloseCause::NaturalExit
            } else {
                CloseCause::DiagnosticExit
            };
            self.start_close(id, runtime, cause, reply);
        } else {
            self.publish_status(
                id,
                incarnation,
                outcome.status,
                outcome.detail,
                exit_confirmed,
            );
        }
    }

    fn runtime_status(runtime: &WindowRuntime) -> crate::WindowProcessStatus {
        super::runtime_events::composed_policy_status(
            &runtime.policy,
            runtime.pty_status,
            Self::policy_preset(runtime),
            runtime.hook_status,
            runtime.agent.is_some(),
        )
    }
    fn dispatch_project(&self, event: crate::BackendEvent, seq: Option<u64>) {
        if let Ok(key) = gwt_core::repo_hash::ProjectKey::parse(&self.project_key) {
            self.clients
                .dispatch(vec![crate::project_transport::OutboundEvent::project(
                    key, event,
                )
                .with_terminal_stream_seq(seq)]);
        }
    }
    /// The person stopped them, so no later start tells them to go on.
    fn show_agents_stopped_with_the_project(&mut self) {
        let Ok(registry) = &self.agent_registry else {
            return;
        };
        let Ok(mut registry) = registry.lock() else {
            return;
        };
        registry.set_worked_at_end(Default::default());
        let working = registry
            .persisted()
            .windows
            .iter()
            .filter(|row| {
                row.preset.is_agent_terminal()
                    && (row.at_limit || row.status == crate::WindowProcessStatus::Running)
            })
            .map(|row| row.id.clone())
            .collect::<Vec<_>>();
        for id in &working {
            registry.set_status(id, crate::WindowProcessStatus::Stopped);
        }
        if let Err(error) = crate::persistence::save_workspace_state_durable(
            &crate::persistence::workspace_state_path(&self.root),
            &registry.persistable_state(),
        ) {
            tracing::warn!(%error, "the windows of a stopped project were not saved");
        }
        self.registry_projection = registry.persisted().clone();
    }

    fn persist_registry_status(
        &mut self,
        id: &str,
        expected_session: Option<&str>,
        status: crate::WindowProcessStatus,
    ) -> Result<(), String> {
        let ended = matches!(
            status,
            crate::WindowProcessStatus::Stopped | crate::WindowProcessStatus::Error
        );
        let at_limit = !ended && self.stands_at_a_limit(id);
        let Some(raw) = id.strip_prefix(&format!("{}::", self.project_key)) else {
            return Ok(());
        };
        let registry = self.agent_registry.as_ref().map_err(Clone::clone)?;
        let mut registry = registry.lock().map_err(|error| error.to_string())?;
        let Some(row) = registry.window(raw) else {
            return Ok(());
        };
        if row.session_id.as_deref() != expected_session {
            return Err("owner registry Session changed before terminal status".into());
        }
        registry.set_status(raw, status);
        if at_limit {
            registry.set_at_limit(raw);
        }
        crate::persistence::save_workspace_state_durable(
            &crate::persistence::workspace_state_path(&self.root),
            &registry.persistable_state(),
        )
        .map_err(|error| error.to_string())?;
        self.registry_projection = registry.persisted().clone();
        Ok(())
    }

    fn publish_status(
        &mut self,
        id: String,
        incarnation: u64,
        status: crate::WindowProcessStatus,
        detail: Option<String>,
        exit_confirmed: bool,
    ) {
        if let Some(runtime) = self
            .runtimes
            .get_mut(&id)
            .filter(|runtime| runtime.incarnation == incarnation)
        {
            if detail.is_some() {
                runtime.detail = detail.clone();
            }
            runtime.told.clone_from(&detail);
        }
        let expected_session = self
            .runtimes
            .get(&id)
            .filter(|runtime| runtime.incarnation == incarnation)
            .and_then(|runtime| runtime.agent.as_ref())
            .map(|agent| agent.snapshot.id.clone());
        if let Err(error) = self.persist_registry_status(&id, expected_session.as_deref(), status) {
            tracing::warn!(%error, window_id = %id, "owner status registry persistence failed");
        }
        self.dispatch_project(
            crate::BackendEvent::TerminalStatus {
                id: id.clone(),
                status,
                detail: detail.clone(),
                error_code: None,
                retryable: None,
            },
            None,
        );
        let (raw_status, exit_code, hook_status) = self
            .runtimes
            .get(&id)
            .filter(|runtime| runtime.incarnation == incarnation)
            .map(|runtime| {
                (
                    runtime.pty_status,
                    if exit_confirmed {
                        runtime
                            .pane
                            .lock()
                            .ok()
                            .and_then(|pane| pane.last_exit().map(|exit| exit.exit_code))
                    } else {
                        None
                    },
                    runtime.hook_status,
                )
            })
            .unwrap_or((status, None, None));
        let stopped_by = self.stop_the_pm_hears_of(&id);
        let _ = self.events.send(OwnerEvent::Status {
            id,
            incarnation,
            status,
            detail,
            exit_confirmed,
            raw_status,
            exit_code,
            hook_status,
            stopped_by,
        });
    }
    fn pane_event(&mut self, event: PaneRuntimeEvent) {
        let projected = match event {
            PaneRuntimeEvent::Output {
                id,
                incarnation,
                data,
                seq,
                screen,
                screen_ansi,
                screen_seq,
            } if self.exact(&id, incarnation).is_ok() => {
                let previous_seq = {
                    let runtime = self.runtimes.get_mut(&id).expect("exact output pane");
                    // agent-interruption-lifecycle FR-086: the answer to the key
                    // came before the screen could tell.
                    let deleted = runtime.pty.shows_deleted();
                    let is_new = runtime.pty.shows_deleted_anew();
                    if std::mem::replace(&mut runtime.told_deleted, deleted) != deleted || is_new {
                        let _ = self.events.send(OwnerEvent::Invalidated);
                    }
                    runtime.output_bytes = runtime.output_bytes.saturating_add(data.len() as u64);
                    runtime.last_output_at =
                        Some(gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds());
                    std::mem::replace(&mut runtime.last_published_output_seq, seq)
                };
                use base64::Engine;
                self.dispatch_project(
                    crate::BackendEvent::TerminalOutput {
                        id: id.clone(),
                        data_base64: base64::engine::general_purpose::STANDARD.encode(&data),
                    },
                    Some(seq),
                );
                // The reader captured these together with their position.
                // Re-locking its hot Pane here can starve the owner mailbox.
                let (screen, screen_ansi, screen_seq) = match (screen, screen_ansi) {
                    (Some(screen), Some(screen_ansi)) => (screen, screen_ansi, screen_seq),
                    _ => {
                        let pane = self.runtimes[&id]
                            .pane
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        (
                            pane.screen().contents(),
                            pane.screen().contents_formatted(),
                            pane.output_seq(),
                        )
                    }
                };
                self.observe_owner_screen_policy(
                    &id,
                    gwt_core::timestamp::UtcTimestamp::now(),
                    std::time::Instant::now(),
                    Some(screen.clone()),
                );
                OwnerEvent::Output {
                    id,
                    incarnation,
                    data,
                    seq,
                    previous_seq: Some(previous_seq),
                    screen,
                    screen_ansi,
                    screen_seq,
                }
            }
            PaneRuntimeEvent::Status {
                id,
                incarnation,
                status,
                detail,
                exit_confirmed,
            } if self.exact(&id, incarnation).is_ok() => {
                self.owner_status_event(id, incarnation, status, detail, exit_confirmed);
                return;
            }
            PaneRuntimeEvent::Status {
                id,
                incarnation,
                status,
                detail,
                exit_confirmed: true,
            } => {
                let held = id.clone();
                self.hold_exit_for_close(
                    &held,
                    incarnation,
                    OwnerMessage::Pane(PaneRuntimeEvent::Status {
                        id,
                        incarnation,
                        status,
                        detail,
                        exit_confirmed: true,
                    }),
                );
                return;
            }
            _ => return,
        };
        let _ = self.events.send(projected);
    }
}
#[allow(clippy::too_many_arguments)]
impl OwnerState {
    fn monitor_launch(&self, id: &str) -> Option<super::monitor::MonitorLaunch> {
        let runtime = self.runtimes.get(id)?;
        let agent = runtime.agent.as_ref()?;
        monitor_launch_for_agent(id, runtime.incarnation, agent)
    }

    fn is_failed_monitor_runtime(runtime: &WindowRuntime, issue_number: u64) -> bool {
        runtime.agent.as_ref().is_some_and(|agent| {
            agent.snapshot.id == agent.active.session_id
                && agent.snapshot.linked_issue_number == Some(issue_number)
                && !agent.snapshot.review_dispatch
                && agent.feedback.as_ref().is_some_and(|feedback| {
                    feedback.scheduler_launch_binding_issue_number() == Some(issue_number)
                })
                && matches!(
                    Self::runtime_status(runtime),
                    crate::WindowProcessStatus::Error | crate::WindowProcessStatus::Stopped
                )
        })
    }

    fn deliver_owner_answer(
        &mut self,
        id: String,
        incarnation: u64,
        issue_number: u64,
        delivery_id: Option<String>,
        reply: oneshot::Sender<OwnerReply>,
    ) {
        let capture = (|| {
            let runtime = self.exact(&id, incarnation)?;
            let agent = runtime
                .agent
                .as_ref()
                .ok_or("autonomous answer requires an actual owner Agent Session")?;
            if !agent.current.load(Ordering::Acquire)
                || agent.snapshot.linked_issue_number != Some(issue_number)
            {
                return Err("autonomous answer Session/Issue ownership changed".to_string());
            }
            if agent.monitor_answer_inflight {
                return Err("autonomous answer delivery is already in flight".into());
            }
            let writer = self
                .pty_writers
                .read()
                .map_err(|error| error.to_string())?
                .get(&id)
                .filter(|entry| {
                    Arc::ptr_eq(&entry.current, &runtime.current)
                        && Arc::ptr_eq(&entry.handle, &runtime.pty)
                })
                .cloned()
                .ok_or("autonomous answer has no current physical writer")?;
            let mut feedback =
                agent
                    .feedback
                    .clone()
                    .unwrap_or(super::launch_payload::LaunchFeedbackContext {
                        client_id: "__issue_monitor__".into(),
                        title: "Issues".into(),
                        scheduler_issue_number: Some(issue_number),
                        scheduler_delivery_id: delivery_id.clone(),
                        scheduler_project_root: Some(self.root.clone()),
                        scheduler_session_mode: Some(agent.snapshot.session_mode),
                        scheduler_autonomous_handoff: None,
                        scheduler_autonomous_submit_started: false,
                        scheduler_review_dispatch: false,
                        pending_review_dispatch: None,
                    });
            if feedback.scheduler_review_dispatch
                || feedback.scheduler_launch_binding_issue_number() != Some(issue_number)
            {
                return Err("autonomous answer cannot target a review or another Issue".into());
            }
            feedback.scheduler_delivery_id = delivery_id;
            let source = agent.monitor_source.clone().filter(|source| {
                    matches!(source,
                        crate::runtime_daemon_events::SchedulerAgentFailureSource::Bound { identity, .. }
                        if identity.delivery_id == feedback.scheduler_delivery_id)
                });
            Ok((
                super::monitor::MonitorLaunch {
                    root: self.root.clone(),
                    id: id.clone(),
                    incarnation,
                    session_id: agent.active.session_id.clone(),
                    agent_id: agent.active.agent_id.clone(),
                    materializer_id: self.host_instance_id.clone(),
                    feedback,
                    current: agent.current.clone(),
                    source,
                },
                agent.snapshot.clone(),
                agent.issuer.clone(),
                agent.capability_token.clone(),
                writer,
            ))
        })();
        let (launch, session, issuer, token, writer) = match capture {
            Ok(capture) => capture,
            Err(error) => {
                let _ = reply.send(Err(error));
                return;
            }
        };
        let snapshot = self.owner_monitor_window_snapshot(&id);
        self.begin_policy_input(&id, b"\r");
        let agent = self.runtimes.get_mut(&id).unwrap().agent.as_mut().unwrap();
        agent.feedback = Some(launch.feedback.clone());
        agent.monitor_owner = Some((launch.root.clone(), launch.materializer_id.clone()));
        agent.monitor_source = launch.source.clone();
        agent.monitor_answer_inflight = true;
        self.input_jobs += 1;
        let writers = self.pty_writers.clone();
        let sender = self.sender.clone();
        spawn_owner_worker(move || {
            let outcome = super::monitor::deliver_existing_answer(
                launch, session, issuer, token, writers, writer, snapshot,
            );
            let _ = sender.send(OwnerMessage::AutonomousAnswerFinished {
                id,
                incarnation,
                outcome,
                reply,
            });
        });
    }

    fn acknowledge_owner_monitor(
        &mut self,
        command: OwnerCommand,
        reply: oneshot::Sender<OwnerReply>,
    ) {
        let (id, incarnation, issue_number, delivery_id, adopt) = match command {
            OwnerCommand::AcknowledgeMonitorLaunch {
                id,
                incarnation,
                issue_number,
                delivery_id,
            } => (id, incarnation, issue_number, delivery_id, false),
            OwnerCommand::AdoptMonitorLaunch {
                id,
                incarnation,
                issue_number,
                delivery_id,
            } => (id, incarnation, issue_number, delivery_id, true),
            _ => unreachable!(),
        };
        let valid = self.exact(&id, incarnation).and_then(|runtime| {
            let agent = runtime
                .agent
                .as_ref()
                .ok_or("Monitor ACK requires an actual owner Agent Session")?;
            if !agent.current.load(Ordering::Acquire)
                || agent.snapshot.linked_issue_number != Some(issue_number)
            {
                return Err("Monitor ACK Session/Issue ownership changed".into());
            }
            if let Some(feedback) = &agent.feedback {
                if feedback.scheduler_launch_binding_issue_number() != Some(issue_number)
                    || feedback.scheduler_delivery_id != delivery_id
                {
                    return Err("Monitor ACK delivery identity changed".into());
                }
            } else if !adopt {
                return Err("Monitor ACK has no owner launch provenance".into());
            }
            Ok(())
        });
        if let Err(error) = valid {
            let _ = reply.send(Err(error));
            return;
        }
        let agent = self.runtimes.get_mut(&id).unwrap().agent.as_mut().unwrap();
        if agent.feedback.is_none() {
            agent.monitor_owner = Some((self.root.clone(), self.host_instance_id.clone()));
            agent.feedback = Some(super::launch_payload::LaunchFeedbackContext {
                client_id: "__issue_monitor__".into(),
                title: "Issues".into(),
                scheduler_issue_number: Some(issue_number),
                scheduler_delivery_id: delivery_id,
                scheduler_project_root: Some(self.root.clone()),
                scheduler_session_mode: Some(agent.snapshot.session_mode),
                scheduler_autonomous_handoff: None,
                scheduler_autonomous_submit_started: true,
                scheduler_review_dispatch: false,
                pending_review_dispatch: None,
            });
            agent.monitor_adopt_claim = true;
        }
        if agent.monitor_source.is_some() {
            let _ = reply.send(Ok(
                json!({"acknowledged":true,"id":id,"incarnation":incarnation}),
            ));
            return;
        }
        agent.monitor_ack_replies.push(reply);
        self.commit_monitor_launch(&id);
    }

    fn trace_monitor_stage(&self, id: &str, stage: &'static str, outcome: &'static str) {
        let Some(launch) = self.monitor_launch(id) else {
            return;
        };
        if let Some(delivery) = launch.feedback.scheduler_delivery_id.as_deref() {
            crate::launch_trace::mark(delivery, &launch.session_id, stage, outcome);
        }
    }

    fn commit_monitor_launch(&mut self, id: &str) {
        let Some(launch) = self.monitor_launch(id) else {
            return;
        };
        let agent = self.runtimes.get_mut(id).unwrap().agent.as_mut().unwrap();
        if !agent.current.load(Ordering::Acquire)
            || agent.monitor_commit_inflight
            || agent.monitor_source.is_some()
        {
            return;
        }
        let ready = agent.monitor_ready;
        let adopt_claim = agent.monitor_adopt_claim;
        agent.monitor_commit_inflight = true;
        agent.monitor_retry_at = None;
        let stale_runtime =
            crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(&self.root))
                .ok()
                .and_then(|prefs| {
                    prefs
                        .failed_issues
                        .into_iter()
                        .find(|failed| {
                            Some(failed.issue_number)
                                == launch.feedback.scheduler_launch_binding_issue_number()
                        })
                        .and_then(|failed| failed.window_id)
                })
                .filter(|stale| stale != id)
                .and_then(|stale| {
                    let issue_number = launch.feedback.scheduler_launch_binding_issue_number()?;
                    self.runtimes
                        .get(&stale)
                        .filter(|runtime| Self::is_failed_monitor_runtime(runtime, issue_number))
                        .map(|runtime| (stale, runtime.incarnation, issue_number))
                });
        self.input_jobs += 1;
        let sender = self.sender.clone();
        spawn_owner_worker(move || {
            let result = (|| {
                if adopt_claim {
                    if let Some(delivery_id) = &launch.feedback.scheduler_delivery_id {
                        let claim = super::installation::SchedulerLaunchClaimInput {
                            project_root: launch.root.clone(),
                            issue_number: launch
                                .feedback
                                .scheduler_launch_binding_issue_number()
                                .expect("owner issue"),
                            delivery_id: delivery_id.clone(),
                            materializer_window_id: launch.id.clone(),
                            materializer_id: launch.materializer_id.clone(),
                            materializer_pid: std::process::id(),
                            fallback_timeout:
                                super::installation::local_scheduler_fallback_projection_timeout(),
                            snapshot: None,
                            snapshot_tabs: Default::default(),
                        };
                        let claim_span = tracing::info_span!(target: "gwt.launch.timing", "issue_monitor_claim",
                            issue_number = claim.issue_number, delivery_id = %claim.delivery_id,
                            window_id = %claim.materializer_window_id);
                        let _claim_span = claim_span.enter();
                        let phase = super::launch::LaunchPhaseTimer::start("claim");
                        if !claim
                            .claim_from_worker()
                            .map_err(|error| error.to_string())?
                        {
                            return Err(
                                "Monitor adoption claim belongs to another exact materializer"
                                    .into(),
                            );
                        }
                        phase.finish();
                    }
                }
                launch.commit_launch(ready)
            })();
            let expired = result.is_err() && launch.expired_delivery().unwrap_or(false);
            let _ = sender.send(OwnerMessage::MonitorCommitted {
                id: launch.id,
                incarnation: launch.incarnation,
                ready,
                stale_runtime,
                expired,
                result,
            });
        });
    }

    fn runtime_monitor_heartbeat(
        &mut self,
        id: &str,
        source_event: Option<&str>,
        occurred_at: Option<&str>,
    ) {
        let Some(launch) = self.monitor_launch(id) else {
            return;
        };
        self.input_jobs += 1;
        let sender = self.sender.clone();
        let source_event = source_event.map(str::to_string);
        let occurred_at = occurred_at.map(str::to_string);
        spawn_owner_worker(move || {
            let result = launch.heartbeat(occurred_at.as_deref(), source_event.as_deref());
            let _ = sender.send(OwnerMessage::MonitorNotificationFinished { result });
        });
    }

    /// An independent review has no launch of its own. The end of its window
    /// ends it, but one whose tool is signed out stays open and waits, so it is
    /// told here (scheduler FR-105).
    fn report_review_sign_in(
        &self,
        id: &str,
        detail: &str,
        failure: Option<crate::SchedulerFailure>,
    ) {
        let Some(crate::SchedulerFailure::ProviderAuthenticationRequired { .. }) = failure else {
            return;
        };
        let Some(issue) = self
            .runtimes
            .get(id)
            .and_then(|runtime| runtime.agent.as_ref())
            .filter(|agent| agent.snapshot.review_dispatch)
            .and_then(|agent| agent.snapshot.linked_issue_number)
        else {
            return;
        };
        let payload = super::runtime_events::scheduler_agent_failed_payload_with_failure(
            id,
            detail,
            Some(issue),
            failure.as_ref(),
        );
        let (root, id) = (self.root.clone(), id.to_owned());
        spawn_owner_worker(move || {
            if let Err(error) = super::monitor::publish(&root, payload) {
                tracing::warn!(%error, window_id = %id, "the wait of a review for its sign-in was not recorded");
            }
        });
    }

    fn runtime_monitor_failure(
        &mut self,
        id: &str,
        detail: &str,
        failure: Option<crate::SchedulerFailure>,
        terminal: bool,
    ) {
        let Some(launch) = self.monitor_launch(id) else {
            self.report_review_sign_in(id, detail, failure);
            return;
        };
        self.input_jobs += 1;
        let sender = self.sender.clone();
        let detail = detail.to_string();
        spawn_owner_worker(move || {
            let result = if terminal {
                launch.terminal_failure_retry(&detail, failure.as_ref())
            } else {
                launch
                    .failure(&detail, failure.as_ref(), false)
                    .map(|()| None)
            };
            let _ = sender.send(OwnerMessage::MonitorFailureFinished {
                id: launch.id,
                incarnation: launch.incarnation,
                result,
            });
        });
    }

    fn retire_retried_monitor_runtime(&mut self, id: &str, incarnation: u64, issue: u64) {
        if self.pending.contains_key(id)
            || self.closing.contains_key(id)
            || !self.runtimes.get(id).is_some_and(|runtime| {
                runtime.incarnation == incarnation
                    && Self::is_failed_monitor_runtime(runtime, issue)
                    && runtime.pty.try_wait().ok().flatten().is_some()
            })
        {
            return;
        }
        let runtime = self
            .runtimes
            .remove(id)
            .expect("exact exited Monitor runtime");
        let (reply, _) = oneshot::channel();
        self.start_close(id.into(), runtime, CloseCause::ExplicitClose, reply);
    }

    fn next_monitor_deadline(&self) -> Option<std::time::Instant> {
        if self.stopping {
            return None;
        }
        self.runtimes
            .iter()
            .filter_map(|(id, runtime)| {
                let agent = runtime.agent.as_ref()?;
                let poll_at = (agent.pending_fresh.is_some()
                    && agent.feedback.is_some()
                    && !self.closing.contains_key(id)
                    && !self.readiness_inflight(id, runtime.incarnation))
                .then_some(agent.pending_fresh_activation_poll_at)
                .flatten();
                Some([agent.monitor_retry_at, agent.monitor_startup_at, poll_at])
            })
            .flatten()
            .flatten()
            .min()
    }

    fn check_monitor_deadlines(&mut self, now: std::time::Instant) {
        let activated: Vec<_> = self
            .runtimes
            .iter_mut()
            .filter_map(|(id, runtime)| {
                let agent = runtime.agent.as_mut()?;
                let pending = agent.pending_fresh.as_ref()?;
                if self.stopping
                    || agent.feedback.is_none()
                    || self.closing.contains_key(id)
                    || self
                        .readiness
                        .get(id)
                        .is_some_and(|job| job.fence.incarnation == runtime.incarnation)
                {
                    return None;
                }
                probe_fresh_monitor_activation(
                    &mut agent.pending_fresh_activation_poll_at,
                    now,
                    || {
                        super::launch_finalization::pending_fresh_execution_activation_status(
                            pending,
                        )
                    },
                )
                .then(|| id.clone())
            })
            .collect();
        for id in activated {
            self.begin_readiness(&id, None, true, None);
        }
        let due: Vec<_> = self
            .runtimes
            .iter()
            .filter_map(|(id, runtime)| {
                let agent = runtime.agent.as_ref()?;
                let retry = agent.monitor_retry_at.is_some_and(|at| at <= now);
                let startup = agent.monitor_startup_at.is_some_and(|at| at <= now);
                (retry || startup).then_some((id.clone(), retry, startup))
            })
            .collect();
        for (id, retry, startup) in due {
            if retry {
                self.commit_monitor_launch(&id);
            }
            if startup {
                let Some(launch) = self.monitor_launch(&id) else {
                    continue;
                };
                let issue = launch
                    .feedback
                    .scheduler_launch_binding_issue_number()
                    .unwrap();
                let screen = self.runtimes[&id]
                    .pane
                    .lock()
                    .ok()
                    .map(|pane| pane.screen().contents());
                if let Some(delivery) = launch.feedback.scheduler_delivery_id.as_deref() {
                    crate::launch_trace::mark(
                        delivery,
                        &launch.session_id,
                        "startup_timeout",
                        crate::launch_trace::screen_kind(issue, screen.as_deref()),
                    );
                }
                let detail =
                    super::monitor::monitor_startup_failure_detail(issue, screen.as_deref());
                let agent = self.runtimes.get_mut(&id).unwrap().agent.as_mut().unwrap();
                agent.report_monitor_startup_failure_once(
                    &id,
                    &self.root,
                    &detail,
                    &self.sender,
                    &mut self.input_jobs,
                );
                let watch_at = now + std::time::Duration::from_secs(60);
                agent.monitor_startup_at = Some(watch_at);
                if !self.begin_readiness(
                    &id,
                    None,
                    false,
                    Some((
                        detail.clone(),
                        super::launch_readiness::LaunchPaneDisposition::Teardown,
                    )),
                ) {
                    self.input_jobs += 1;
                    let sender = self.sender.clone();
                    spawn_owner_worker(move || {
                        let result = launch.commit_startup_failure(&detail);
                        let _ = sender.send(OwnerMessage::MonitorStartupFailed {
                            id: launch.id,
                            incarnation: launch.incarnation,
                            watch_at,
                            result,
                        });
                    });
                }
            }
        }
    }
}

// Authenticated readiness signals go directly to begin_readiness. This timer
// recovers launches already activated in durable storage, even in a silent pane.
fn probe_fresh_monitor_activation(
    poll_at: &mut Option<std::time::Instant>,
    now: std::time::Instant,
    observe: impl FnOnce() -> Option<bool>,
) -> bool {
    if poll_at.is_some_and(|deadline| deadline > now) {
        return false;
    }
    *poll_at = Some(now + std::time::Duration::from_secs(1));
    observe() == Some(true)
}

fn repair_fresh_readiness(
    pending: &super::launch_payload::PendingFreshExecutionLaunch,
    active: &ActiveAgentSession,
    fence: &ReadinessFence,
    issuer: &AgentCapabilityIssuer,
    sessions: &std::path::Path,
    cache: &std::path::Path,
    current: &AtomicBool,
) -> super::continuation::FreshExecutionFinalizationOutcome {
    use super::continuation::FreshExecutionFinalizationOutcome::{Committed, Retained};

    let exact = current.load(Ordering::Acquire)
        && fence
            .token
            .as_deref()
            .is_some_and(|token| issuer.active_token_is_current(token, &pending.binding));
    let repaired = exact
        && super::continuation::resolve_activated_fresh_execution_commit(
            &pending.project_root,
            &pending.worktree_path,
            pending.owner,
            &pending.operation_id,
            &pending.request,
            sessions,
            &pending.session_identity,
        )
        .is_ok_and(|committed| committed);
    if !repaired {
        return Retained;
    }
    let probe = crate::probe_authenticated_execution_binding(
        &pending.project_root,
        &pending.binding.session_id,
        &pending.binding,
        "fresh-linked-owner-launch-coordinator",
        crate::AgentExecutionBindingProbeRequest {
            schema_version: crate::AGENT_EXECUTION_BINDING_PROBE_SCHEMA_VERSION,
            operation_id: pending.operation_id.clone(),
            nonce: uuid::Uuid::new_v4().to_string(),
        },
    );
    if probe.is_ok_and(|receipt| {
        receipt.execution_binding == pending.binding.identity
            && receipt.capability_generation == pending.binding.capability_generation
    }) && current.load(Ordering::Acquire)
        && fence
            .token
            .as_deref()
            .is_some_and(|token| issuer.active_token_is_current(token, &pending.binding))
        && super::continuation::prepare_fresh_execution_launch_publication(
            pending, active, sessions, cache,
        )
    {
        Committed
    } else {
        Retained
    }
}

fn abandon_agent_launch(
    success: &PreparedAgentLaunchSuccess,
    sessions_dir: &std::path::Path,
    issuer: &AgentCapabilityIssuer,
    durable_candidate_removed: bool,
    registry_cleanup: Option<&super::agent_dispatch::OwnedWindowRecordCleanup>,
) -> Result<(), String> {
    let id = &success.active_session.window_id;
    if !crate::session_finalizer::kill_and_reap(&success.pane.shared_pty(), id)
        .map_err(|error| error.to_string())?
    {
        return Err("cancelled agent process tree has not exited".into());
    }
    success.pane.pty().invalidate_input_generation();
    let mut handled = durable_candidate_removed;
    if !durable_candidate_removed {
        if let Some(pending) = &success.pending_continue_work {
            handled =
                super::launch_finalization::rollback_worker_continue_work(sessions_dir, pending)?;
        }
        if let Some(pending) = &success.pending_fresh_execution {
            handled =
                super::launch_finalization::rollback_worker_fresh_execution(sessions_dir, pending)?
                    || handled;
        }
    }
    if !handled {
        if let Some(genesis) = &success.materialized_genesis {
            super::launch_finalization::rollback_worker_genesis(
                sessions_dir,
                &success.project_root,
                &success.active_session,
                genesis,
                "owner launch cancelled before pane installation",
                &mut None,
            )?;
        } else {
            let snapshot = success
                .session_snapshot
                .as_ref()
                .ok_or("cancelled launch has no exact durable Session snapshot")?;
            finish_agent_session(
                sessions_dir,
                snapshot,
                success.incarnation,
                &success.pane.shared_pty(),
                id,
                gwt_agent::AgentStatus::Stopped,
                Some(false),
                None,
            )?;
        }
    }
    if let Some(token) = &success.capability_token {
        issuer.revoke_token(token);
    }
    if let Some(cleanup) = registry_cleanup {
        cleanup.finish()?;
    }
    if let (Some(snapshot), Some(reservation)) = (
        success
            .session_snapshot
            .as_ref()
            .or(success.cached_session.as_ref()),
        success.member_reservation.as_deref(),
    ) {
        if crate::agent_names::return_unopened_seat(&success.project_root, reservation)? {
            return Ok(());
        }
        crate::agent_names::release_reaped_project_member(
            &success.project_root,
            sessions_dir,
            snapshot,
            reservation,
            &success.pane.shared_pty(),
        )?;
    }
    Ok(())
}

/// Take back the generation of a launch whose spawn was refused after it had
/// been attempted. `Ok(false)` means that it left nothing that a retry removes.
fn retry_refused_launch_cleanup(
    sessions_dir: &std::path::Path,
    project_root: &std::path::Path,
    input: &mut InstallAgentLaunchInput,
) -> Result<bool, String> {
    if let Some(unsettled) = input.unsettled_genesis.as_deref() {
        let rollback = super::launch_finalization::rollback_worker_genesis(
            sessions_dir,
            project_root,
            &unsettled.active,
            &unsettled.genesis,
            unsettled.reason,
            &mut input.removed_genesis_session,
        );
        // The exact Session is gone; its receipt is recovered at the next start.
        return rollback.map(|()| true).or_else(|error| {
            input
                .removed_genesis_session
                .is_some()
                .then_some(true)
                .ok_or(error)
        });
    }
    match input.pending_fresh_execution.as_ref() {
        Some(pending) => {
            super::launch_finalization::rollback_worker_fresh_execution(sessions_dir, pending)
        }
        None => Ok(false),
    }
}

pub(super) fn retire_unspawned_launch_runtime(
    sessions_dir: &std::path::Path,
    expected: &gwt_agent::Session,
    captured_runtime: Option<&Result<Option<Vec<u8>>, String>>,
) -> Result<gwt_agent::Session, String> {
    let outcome = gwt_agent::update_session_if_matches_with(
        sessions_dir,
        expected,
        |current, expected| Ok(serde_json::to_value(current)? == serde_json::to_value(expected)?),
        |current| {
            let path = gwt_agent::runtime_state_path(sessions_dir, &current.id);
            match captured_runtime {
                Some(Ok(Some(expected))) => remove_unspawned_provisional_runtime(&path, expected)?,
                Some(Ok(None)) if !path.try_exists()? => {}
                _ => {
                    return Err(std::io::Error::other(
                        "failed launch provisional runtime is unconfirmed",
                    ))
                }
            }
            current.update_status(gwt_agent::AgentStatus::Stopped);
            Ok(current.clone())
        },
    )
    .map_err(|error| error.to_string())?;
    match outcome {
        gwt_agent::SessionSnapshotUpdateOutcome::Updated(stopped) => Ok(stopped),
        _ => {
            // Issue #7665: the Session moved on, so it is not rewritten here.
            // This launch never spawned a child, though: its own unchanged
            // provisional runtime must not stay `Running` under the live host,
            // where it makes the machine Agent census uncertain for everyone.
            if let Some(Ok(Some(captured))) = captured_runtime {
                let path = gwt_agent::runtime_state_path(sessions_dir, &expected.id);
                if let Err(error) = remove_unspawned_provisional_runtime(&path, captured) {
                    tracing::warn!(%error, session_id = %expected.id, "failed launch provisional runtime remains");
                }
            }
            Err("failed launch Session changed before provisional runtime retirement".into())
        }
    }
}

/// Removes exactly the provisional runtime this launch wrote: the captured
/// bytes, unchanged on disk, carrying no physical child or hook evidence.
fn remove_unspawned_provisional_runtime(
    path: &std::path::Path,
    expected: &[u8],
) -> std::io::Result<()> {
    let _writer = gwt_agent::session::runtime_writer_lease(path)?;
    let _publication = gwt_agent::session::runtime_publication_lease(path)?;
    let captured: gwt_agent::SessionRuntimeState = serde_json::from_slice(expected)?;
    if captured.execution_identity.is_some()
        || captured.runtime_incarnation.is_some()
        || captured.host_started_at.is_some()
        || captured.child_pid.is_some()
        || captured.child_started_at.is_some()
        || captured.source_event.is_some()
        || captured.active_tool_calls.is_some()
        || captured.last_completed_hook_event_at.is_some()
        || captured.last_completed_hook_outcome.is_some()
        || captured.current_hook_event.is_some()
        || captured.pending_discussion.is_some()
        || std::fs::read(path)? != *expected
    {
        return Err(std::io::Error::other(
            "failed launch runtime changed or carries physical evidence",
        ));
    }
    std::fs::remove_file(path)?;
    #[cfg(unix)]
    std::fs::File::open(path.parent().expect("runtime namespace"))?.sync_all()?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn finish_agent_session(
    sessions_dir: &std::path::Path,
    snapshot: &gwt_agent::Session,
    incarnation: u64,
    pty: &PtyHandle,
    id: &str,
    ended: gwt_agent::AgentStatus,
    desired_restore_on_startup: Option<bool>,
    exit_receipt: Option<&gwt_agent::SessionExitReceipt>,
) -> Result<(), String> {
    if let Some(identity) = gwt_agent::SessionExecutionIdentity::from_session(snapshot)? {
        crate::session_finalizer::finalize_exact_close_with_restore_policy(
            sessions_dir,
            &identity,
            incarnation,
            pty,
            id,
            ended,
            desired_restore_on_startup,
            exit_receipt,
        )
        .map_err(|error| error.to_string())?
        .ok_or("bound Session runtime changed before close")?;
    } else {
        let outcome = gwt_agent::update_session_if_matches_with(
            sessions_dir,
            snapshot,
            |current, expected| {
                Ok(current.id == expected.id
                    && current.created_at == expected.created_at
                    && current.worktree_path == expected.worktree_path
                    && current.branch == expected.branch
                    && current.agent_id == expected.agent_id
                    && current.linked_issue_number == expected.linked_issue_number
                    && current.execution_binding.is_none())
            },
            |session| {
                let path = gwt_agent::runtime_state_path(sessions_dir, &session.id);
                let writer = gwt_agent::session::runtime_writer_lease(&path)?;
                let _publication = gwt_agent::session::runtime_publication_lease(&path)?;
                let mut runtime = gwt_agent::SessionRuntimeState::load(&path)?;
                let child_pid = pty
                    .process_id()
                    .ok_or_else(|| std::io::Error::other("captured child PID unavailable"))?;
                let running = pty
                    .try_wait()
                    .map_err(|error| std::io::Error::other(error.to_string()))?
                    .is_none();
                if runtime.runtime_incarnation != Some(incarnation)
                    || runtime.execution_identity.is_some()
                    || runtime.host_started_at
                        != crate::process::host_process_start_time(std::process::id())
                    || runtime.host_started_at.is_none()
                    || runtime.child_pid != Some(child_pid)
                    || runtime.child_started_at.is_none()
                    || (running
                        && runtime.child_started_at
                            != crate::process::host_process_start_time(child_pid))
                {
                    return Err(std::io::Error::other(
                        "unbound Session physical proof changed before close",
                    ));
                }
                drop(_publication);
                drop(writer);
                if !crate::session_finalizer::kill_and_reap(pty, id)
                    .map_err(|error| std::io::Error::other(error.to_string()))?
                {
                    return Err(std::io::Error::other("agent process tree did not exit"));
                }
                let writer = gwt_agent::session::runtime_writer_lease(&path)?;
                let _publication = gwt_agent::session::runtime_publication_lease(&path)?;
                let latest = gwt_agent::SessionRuntimeState::load(&path)?;
                if latest.execution_identity != runtime.execution_identity
                    || latest.runtime_incarnation != runtime.runtime_incarnation
                    || latest.host_started_at != runtime.host_started_at
                    || latest.child_pid != runtime.child_pid
                    || latest.child_started_at != runtime.child_started_at
                {
                    return Err(std::io::Error::other(
                        "unbound runtime changed during close",
                    ));
                }
                runtime = latest;
                runtime.status = ended;
                runtime.updated_at = gwt_core::timestamp::UtcTimestamp::now();
                writer.save(&runtime)?;
                session.update_status(ended);
                if let Some(receipt) = exit_receipt {
                    session.record_process_exit(receipt);
                }
                if let Some(restore) = desired_restore_on_startup {
                    session.restore_window_on_startup = restore;
                }
                Ok(())
            },
        )
        .map_err(|error| error.to_string())?;
        match outcome {
            gwt_agent::SessionSnapshotUpdateOutcome::Updated(()) => {}
            gwt_agent::SessionSnapshotUpdateOutcome::MutationFailed(error)
            | gwt_agent::SessionSnapshotUpdateOutcome::SnapshotUnreadable(error) => {
                return Err(error.to_string())
            }
            gwt_agent::SessionSnapshotUpdateOutcome::SnapshotChanged => {
                return Err("unbound Session identity changed before close".into())
            }
        }
    }
    Ok(())
}

/// Issue #7676: a close ACK is the slot-release receipt. The census worker
/// only republishes on its 5s wake, so a count taken while the child was
/// alive still occupies `active_count` after the logical launch is gone.
fn publish_closed_monitor_census(
    scan: &std::sync::OnceLock<crate::monitor_duplicate_runtime::MonitorRuntimeScan>,
    runtime: &WindowRuntime,
) -> Result<(), String> {
    let monitor_backed = runtime.agent.as_ref().is_some_and(|agent| {
        agent.feedback.as_ref().is_some_and(|feedback| {
            !feedback.scheduler_review_dispatch
                && feedback.scheduler_launch_binding_issue_number().is_some()
        })
    });
    if !monitor_backed {
        return Ok(());
    }
    let Some(scan) = scan.get() else {
        return Ok(());
    };
    scan.publish_current_census()
        .map_err(|error| format!("Monitor census did not release the closed slot: {error}"))
}

impl AgentRuntimeRecord {
    fn report_monitor_startup_failure_once(
        &mut self,
        id: &str,
        root: &Path,
        detail: &str,
        sender: &mpsc::Sender<OwnerMessage>,
        input_jobs: &mut usize,
    ) {
        // Sandbox detection can advance the deadline, and the post-report
        // watch can fire again. Claim the diagnostic on the owner thread
        // before dispatching I/O so these paths cannot race two ledger writes.
        if self.monitor_startup_reported {
            return;
        }
        self.monitor_startup_reported = true;
        let target = gwt_core::error_ledger::ErrorTarget {
            window_id: Some(id.to_owned()),
            session_id: Some(self.active.session_id.clone()),
            project_root: Some(root.display().to_string()),
            issue: self
                .feedback
                .as_ref()
                .and_then(|feedback| feedback.scheduler_launch_binding_issue_number()),
        };
        let sanitized = super::launch::sanitize_launch_log_error(detail);
        tracing::error!(target: "gwt::agent_launch", stage = "monitor_startup_timeout",
            window_id = %id, session_id = %self.active.session_id, agent_id = %self.active.agent_id,
            error = %sanitized, "window launch failed");
        *input_jobs += 1;
        let sender = sender.clone();
        spawn_owner_worker(move || {
            crate::error_report::report_error_and_publish(
                gwt_core::error_ledger::ErrorKind::LaunchFailure,
                sanitized,
                target,
            );
            let _ = sender.send(OwnerMessage::MonitorNotificationFinished { result: Ok(()) });
        });
    }
}

fn monitor_launch_for_agent(
    id: &str,
    incarnation: u64,
    agent: &AgentRuntimeRecord,
) -> Option<super::monitor::MonitorLaunch> {
    let feedback = agent.feedback.as_ref()?;
    feedback.scheduler_launch_binding_issue_number()?;
    if feedback.scheduler_review_dispatch {
        return None;
    }
    let (root, materializer) = agent.monitor_owner.as_ref()?;
    Some(super::monitor::MonitorLaunch {
        root: root.clone(),
        id: id.into(),
        incarnation,
        session_id: agent.active.session_id.clone(),
        agent_id: agent.active.agent_id.clone(),
        materializer_id: materializer.clone(),
        feedback: feedback.clone(),
        current: agent.current.clone(),
        source: agent.monitor_source.clone(),
    })
}

fn same_legacy_session_source(left: &gwt_agent::Session, right: &gwt_agent::Session) -> bool {
    left.id == right.id
        && left.created_at == right.created_at
        && left.worktree_path == right.worktree_path
        && left.branch == right.branch
        && left.agent_id == right.agent_id
        && left.repo_hash == right.repo_hash
        && left.linked_issue_number == right.linked_issue_number
}

fn active_execution_binding(
    agent: &AgentRuntimeRecord,
) -> Option<gwt_agent::SessionExecutionBinding> {
    agent
        .issuer
        .active_execution_binding_for_token(agent.capability_token.as_deref()?)
}

/// The execution this agent's capability holds, when that is not the one its
/// owner last knew.
fn moved_execution_binding(
    agent: &AgentRuntimeRecord,
) -> Option<gwt_agent::SessionExecutionBinding> {
    active_execution_binding(agent)
        .filter(|binding| agent.snapshot.execution_binding.as_ref() != Some(binding))
}

/// What proves that an agent holds its Session's execution.
#[derive(Clone, Copy)]
enum BindingBearer<'a> {
    Token(&'a str),
    /// Its own close already took the token out of use.
    SelfClose(&'a crate::agent_capability::AgentSelfCloseCapabilityTicket),
}

impl BindingBearer<'_> {
    fn binding(self, issuer: &AgentCapabilityIssuer) -> Option<gwt_agent::SessionExecutionBinding> {
        match self {
            Self::Token(token) => issuer.active_execution_binding_for_token(token),
            Self::SelfClose(ticket) => issuer.self_close_active_execution_binding(ticket),
        }
    }

    fn while_current<T>(
        self,
        issuer: &AgentCapabilityIssuer,
        binding: &gwt_agent::SessionExecutionBinding,
        operation: impl FnOnce() -> T,
    ) -> Option<T> {
        match self {
            Self::Token(token) => issuer.with_current_active_token(token, binding, operation),
            // Only the close that holds the ticket can end it.
            Self::SelfClose(_) => (self.binding(issuer).as_ref() == Some(binding)).then(operation),
        }
    }
}

/// Write the execution a Session holds now into the record of the live runtime
/// that carries it. `source` is the Session this owner
/// last knew. Without `live` the child may have ended; its captured identity
/// still counts.
fn publish_current_execution_binding(
    source: &gwt_agent::Session,
    incarnation: u64,
    live: Option<&Arc<AtomicBool>>,
    pty: &PtyHandle,
    child_started_at: Option<u64>,
    issuer: &AgentCapabilityIssuer,
    bearer: BindingBearer<'_>,
) -> Result<PublishedBinding, String> {
    let sessions = gwt_core::paths::gwt_sessions_dir();
    let binding = bearer
        .binding(issuer)
        .ok_or("the pane has no exact Active bearer")?;
    let host_started_at = crate::process::host_process_start_time(std::process::id())
        .ok_or("owning Host birth unavailable")?;
    let child_pid = pty.process_id().ok_or("owned child PID unavailable")?;
    let child_started_at = child_started_at.ok_or("captured child birth unavailable")?;
    let snapshot = gwt_agent::Session::load(&sessions.join(format!("{}.toml", source.id)))
        .map_err(|error| error.to_string())?;
    let mut followed = source.clone();
    // An unbound Session takes its Issue together with its first binding.
    if source.execution_binding.is_none() && source.linked_issue_number.is_none() {
        followed.linked_issue_number = snapshot.linked_issue_number;
    }
    if !same_legacy_session_source(&snapshot, &followed)
        || snapshot.execution_binding.as_ref() != Some(&binding)
    {
        return Err("the durable Session changed before runtime publication".into());
    }
    let source_root = crate::validated_project_state_root_for_session_recovery(source)
        .map_err(|error| error.to_string())?;
    let current_root = crate::validated_project_state_root_for_session_recovery(&snapshot)
        .map_err(|error| error.to_string())?;
    if gwt_core::paths::project_scope_hash(&source_root)
        != gwt_core::paths::project_scope_hash(&current_root)
    {
        return Err("the project scope changed before runtime publication".into());
    }
    let identity = gwt_agent::SessionExecutionIdentity::from_session(&snapshot)?
        .ok_or("the durable Session is unbound")?;
    let path = gwt_agent::runtime_state_path_for_pid(&sessions, std::process::id(), &source.id);
    // Naming the runtime grants nothing, so a generation that settled again
    // meanwhile is followed as well.
    let (record, changed) =
        crate::cli::execution_state::with_current_runtime_cleanup_session_execution_identity_lease(
            &sessions,
            &identity,
            || {
                bearer
                    .while_current(issuer, &binding, || -> Result<_, String> {
                        let writer = gwt_agent::session::runtime_writer_lease(&path)
                            .map_err(|error| error.to_string())?;
                        let _publication = gwt_agent::session::runtime_publication_lease(&path)
                            .map_err(|error| error.to_string())?;
                        let mut proof = gwt_agent::SessionRuntimeState::load(&path)
                            .map_err(|error| error.to_string())?;
                        let ended = match live {
                            Some(current) => {
                                !current.load(Ordering::Acquire)
                                    || pty.try_wait().map_err(|error| error.to_string())?.is_some()
                                    || crate::process::host_process_start_time(child_pid)
                                        != Some(child_started_at)
                                    || matches!(
                                        proof.status,
                                        gwt_agent::AgentStatus::Stopped
                                            | gwt_agent::AgentStatus::Interrupted
                                    )
                            }
                            None => false,
                        };
                        // The Session holds `identity` under this lease, so any
                        // other execution its own process names is a past one.
                        if ended
                            || proof.runtime_incarnation != Some(incarnation)
                            || proof.host_started_at != Some(host_started_at)
                            || proof.child_pid != Some(child_pid)
                            || proof.child_started_at != Some(child_started_at)
                            || proof
                                .execution_identity
                                .as_ref()
                                .is_some_and(|named| named.session_id != identity.session_id)
                        {
                            return Err("the runtime changed before binding publication".into());
                        }
                        let changed = proof.execution_identity.as_ref() != Some(&identity);
                        if changed {
                            proof.execution_identity = Some(identity.clone());
                            writer.save(&proof).map_err(|error| error.to_string())?;
                        }
                        Ok((proof, changed))
                    })
                    .ok_or("the Active bearer changed before runtime publication")?
            },
        )
        .map_err(|error| error.to_string())?
        .ok_or("the execution binding changed before runtime publication")??;
    let stops =
        crate::monitor_duplicate_runtime::carry_stop_requests(&current_root, &identity, &record)
            .map_err(|error| error.to_string());
    Ok(PublishedBinding {
        session: snapshot,
        changed,
        stops,
    })
}

/// Before a runtime closes, let its record name the execution its Session
/// holds. Nobody may have published the generation that the agent went on in,
/// and a close that names another one is refused.
fn follow_before_close(id: &str, runtime: &mut WindowRuntime) {
    let Some(agent) = runtime
        .agent
        .as_mut()
        .filter(|agent| agent.pending_fresh.is_none() && agent.pending_continue.is_none())
    else {
        return;
    };
    let bearer = match (&runtime.self_close, agent.capability_token.as_deref()) {
        (Some(ticket), _) => BindingBearer::SelfClose(ticket),
        (None, Some(token)) => BindingBearer::Token(token),
        (None, None) => return,
    };
    let Some(binding) = bearer.binding(&agent.issuer) else {
        return;
    };
    let names_it = || {
        let path = gwt_agent::runtime_state_path_for_pid(
            &gwt_core::paths::gwt_sessions_dir(),
            std::process::id(),
            &agent.snapshot.id,
        );
        gwt_agent::SessionRuntimeState::load(&path).is_ok_and(|record| {
            record
                .execution_identity
                .is_some_and(|named| named.execution_binding == binding)
        })
    };
    if agent.snapshot.execution_binding.as_ref() == Some(&binding) && names_it() {
        return;
    }
    match publish_current_execution_binding(
        &agent.snapshot,
        runtime.incarnation,
        None,
        &runtime.pty,
        runtime.child_started_at,
        &agent.issuer,
        bearer,
    ) {
        // This runtime ends now, whatever stop waits for it.
        Ok(published) => agent.snapshot = published.session,
        Err(error) => {
            tracing::warn!(%error, window_id = id, "closing with the last known execution binding");
        }
    }
}

fn retire_reaped_missing_session_runtime(
    sessions_dir: &std::path::Path,
    snapshot: &gwt_agent::Session,
    incarnation: u64,
    pty: &PtyHandle,
    child_started_at: Option<u64>,
) -> Result<(), String> {
    if !pty.tree_exit_confirmed() {
        return Err("missing Session cleanup requires the captured process tree exit".into());
    }
    gwt_agent::with_session_path_lease(sessions_dir, &snapshot.id, |state| {
        match state {
            gwt_agent::SessionPathState::Present(_) => return Ok(()),
            gwt_agent::SessionPathState::Error(error) => return Err(error),
            gwt_agent::SessionPathState::Missing => {}
        }
        // This is exclusively the current owner's namespace. A missing
        // Session grants no right to sweep another Host's sidecars.
        let path =
            gwt_agent::runtime_state_path_for_pid(sessions_dir, std::process::id(), &snapshot.id);
        let _writer = gwt_agent::session::runtime_writer_lease(&path)?;
        let _publication = gwt_agent::session::runtime_publication_lease(&path)?;
        let runtime = match gwt_agent::SessionRuntimeState::load(&path) {
            Ok(runtime) => runtime,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        let expected = gwt_agent::SessionExecutionIdentity::from_session(snapshot)
            .map_err(std::io::Error::other)?
            .ok_or_else(|| {
                std::io::Error::other("missing Session has no captured bound identity")
            })?;
        let host_started_at = crate::process::host_process_start_time(std::process::id())
            .filter(|started| *started > 0);
        let child_pid = pty.process_id().filter(|pid| *pid > 0);
        let child_started_at = child_started_at.filter(|started| *started > 0);
        if runtime.execution_identity.as_ref() != Some(&expected)
            || incarnation == 0
            || runtime.runtime_incarnation != Some(incarnation)
            || host_started_at.is_none()
            || runtime.host_started_at != host_started_at
            || child_pid.is_none()
            || runtime.child_pid != child_pid
            || child_started_at.is_none()
            || runtime.child_started_at != child_started_at
        {
            return Err(std::io::Error::other(
                "missing Session runtime changed before exact cleanup",
            ));
        }
        std::fs::remove_file(&path)?;
        #[cfg(unix)]
        std::fs::File::open(path.parent().expect("captured runtime namespace"))?.sync_all()?;
        Ok(())
    })
    .map_err(|error| error.to_string())
}

fn close_agent_runtime(
    id: &str,
    runtime: &WindowRuntime,
    agent: &AgentRuntimeRecord,
    desired_restore_on_startup: Option<bool>,
    preserve_work: bool,
) -> Result<bool, String> {
    let sessions_dir = gwt_core::paths::gwt_sessions_dir();
    let mut handled = false;
    let mut fresh_rolled_back = false;
    if agent.pending_continue.is_some() || agent.pending_fresh.is_some() {
        if !crate::session_finalizer::kill_and_reap(&runtime.pty, id)
            .map_err(|error| error.to_string())?
        {
            return Err("pending agent process tree did not exit".into());
        }
        if let Some(pending) = &agent.pending_continue {
            handled =
                super::launch_finalization::rollback_worker_continue_work(&sessions_dir, pending)?;
        }
        if let Some(pending) = &agent.pending_fresh {
            fresh_rolled_back = super::launch_finalization::rollback_worker_fresh_execution(
                &sessions_dir,
                pending,
            )?;
            handled |= fresh_rolled_back;
        }
    }
    if handled {
        retire_reaped_missing_session_runtime(
            &sessions_dir,
            &agent.snapshot,
            runtime.incarnation,
            &runtime.pty,
            runtime.child_started_at,
        )?;
    }
    if !handled {
        let exit_receipt = runtime
            .pane
            .lock()
            .map_err(|error| error.to_string())?
            .last_exit()
            .map(|exit| gwt_agent::SessionExitReceipt {
                exit_code: exit.exit_code,
                signal: exit.signal.clone(),
                exited_at: exit.observed_at.into(),
            });
        finish_agent_session(
            &sessions_dir,
            &agent.snapshot,
            runtime.incarnation,
            &runtime.pty,
            id,
            if runtime.pty_status == WindowProcessStatus::Interrupted {
                gwt_agent::AgentStatus::Interrupted
            } else {
                gwt_agent::AgentStatus::Stopped
            },
            desired_restore_on_startup,
            exit_receipt.as_ref(),
        )?;
        // The physical owner keeps its captured identity after directory loss.
        // Re-deriving project paths then would write into a new fallback store
        // (or a replacement repository), rather than this owner's Work.
        let project_is_current = runtime.project_root.is_dir()
            && id.split_once("::").is_some_and(|(project, _)| {
                gwt_core::paths::project_scope_hash(&runtime.project_root).as_str() == project
            });
        if !project_is_current {
            tracing::warn!(
                window_id = id,
                "skipping Work cleanup after project identity changed"
            );
        } else if preserve_work {
            // The same window and Work are about to be continued. Do not
            // finalize an ephemeral worktree or mark the Work as stopped.
        } else if runtime.policy.quota_hold.is_none()
            // At its limit too: another tool goes on in this worktree.
            && !matches!(
                agent.monitor_terminal_failure,
                Some((_, Some(crate::SchedulerFailure::ProviderUsageLimit { .. })))
            )
            && super::workspace::session_uses_ephemeral_worktree_for_project(
                Some(&runtime.project_root),
                &agent.active,
            )
        {
            super::workspace::finalize_ephemeral_worktree_for_project(
                Some(&runtime.project_root),
                &agent.active,
            );
        } else {
            if let Some(task) = super::workspace::paused_work_record_task(
                &runtime.project_root,
                &agent.active,
                gwt_core::timestamp::UtcTimestamp::now(),
            ) {
                task();
            }
            gwt_core::workspace_projection::mark_workspace_agent_stopped(
                &runtime.project_root,
                &agent.active.session_id,
                Some(&agent.active.window_id),
            )
            .map_err(|error| error.to_string())?;
        }
    }
    if let Some(token) = &agent.capability_token {
        agent.issuer.revoke_token(token);
    }
    if desired_restore_on_startup == Some(false) {
        if let Some(launch) = monitor_launch_for_agent(id, runtime.incarnation, agent) {
            launch.closed(
                agent.monitor_terminal_failure.as_ref(),
                runtime.policy.restart_account_dialog,
            )?;
        }
    }
    Ok(fresh_rolled_back)
}

/// Preserve the exact saved source while retiring its already-exited child.
/// Bound sources use the same owner-before-Session cleanup lease and temporary
/// durable handoff fence as ordinary close. No terminal persistence is needed.
fn drain_retained_restore_runtime(
    id: &str,
    runtime: &WindowRuntime,
    source: &gwt_agent::Session,
) -> Result<bool, String> {
    let sessions = gwt_core::paths::gwt_sessions_dir();
    let identity = gwt_agent::SessionExecutionIdentity::from_session(source)?;
    let drain = || -> std::io::Result<()> {
        let saved = gwt_agent::Session::load(&sessions.join(format!("{}.toml", source.id)))?;
        let proof = gwt_agent::SessionRuntimeState::load(&gwt_agent::runtime_state_path(
            &sessions, &source.id,
        ))?;
        if serde_json::to_value(&saved)? != serde_json::to_value(source)?
            || runtime
                .agent
                .as_ref()
                .is_none_or(|agent| agent.active.session_id != source.id)
            || proof.execution_identity.as_ref() != identity.as_ref()
            || proof.runtime_incarnation != Some(runtime.incarnation)
            || proof.host_started_at != crate::process::host_process_start_time(std::process::id())
            || proof.host_started_at.is_none()
            || proof.child_pid != runtime.pty.process_id()
            || proof.child_pid.is_none()
            || proof.child_started_at != runtime.child_started_at
            || proof.child_started_at.is_none_or(|birth| birth == 0)
            || runtime
                .pty
                .try_wait()
                .map_err(std::io::Error::other)?
                .is_none()
            || runtime
                .pane
                .lock()
                .map_err(|error| std::io::Error::other(error.to_string()))?
                .last_exit()
                .is_none()
        {
            return Err(std::io::Error::other(
                "The exact saved restart source or physical proof changed",
            ));
        }
        if !crate::session_finalizer::kill_and_reap(&runtime.pty, id)? {
            return Err(std::io::Error::other(
                "The exact restart source tree has not exited",
            ));
        }
        Ok(())
    };
    if let Some(identity) = identity.as_ref() {
        crate::cli::execution_state::with_exact_owned_runtime_cleanup_lease(
            &sessions,
            identity,
            gwt_agent::ManualLaunchRuntimeProof {
                host_pid: std::process::id(),
                runtime_incarnation: runtime.incarnation,
            },
            drain,
        )
        .map_err(|error| error.to_string())?
        .ok_or("The exact restart source cleanup authority changed")?;
    } else {
        gwt_agent::with_session_path_lease(&sessions, &source.id, |_| drain())
            .map_err(|error| error.to_string())?;
    }
    if let Some(agent) = runtime.agent.as_ref() {
        if let Some(token) = agent.capability_token.as_ref() {
            agent.issuer.revoke_token(token);
        }
    }
    Ok(false)
}

pub(crate) fn close_runtime(
    id: &str,
    runtime: &mut WindowRuntime,
    cause: CloseCause,
) -> Result<(), String> {
    close_runtime_inner(id, runtime, cause, None)
}

/// Keep what the ended agent showed, for a reader who comes after its window.
fn keep_final_output(runtime: &WindowRuntime) {
    let Some(agent) = runtime.agent.as_ref() else {
        return;
    };
    let snapshot = runtime
        .pane
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .final_snapshot_bytes();
    if let Err(error) = crate::session_output::save(
        &gwt_core::paths::gwt_sessions_dir(),
        &agent.snapshot.id,
        &snapshot,
    ) {
        tracing::warn!(%error, session_id = %agent.snapshot.id, "the agent's last output was not kept");
    }
}

/// How long a closed shell may take to save its history.
const SHELL_HANG_UP_GRACE: std::time::Duration = std::time::Duration::from_millis(500);

fn close_runtime_inner(
    id: &str,
    runtime: &mut WindowRuntime,
    cause: CloseCause,
    retained_restore_source: Option<&gwt_agent::Session>,
) -> Result<(), String> {
    if retained_restore_source.is_none() {
        follow_before_close(id, runtime);
    }
    if runtime.close_handoff.is_none() {
        if let Some(agent) = runtime.agent.as_ref() {
            if let Some(binding) = agent.snapshot.execution_binding.as_ref() {
                let active_token = agent.capability_token.as_deref().filter(|token| {
                    agent
                        .issuer
                        .active_execution_binding_for_token(token)
                        .as_ref()
                        == Some(binding)
                });
                if active_token.is_some()
                    || (agent.pending_continue.is_none() && agent.pending_fresh.is_none())
                {
                    let reservation = match active_token {
                        Some(token) => agent.issuer.begin_manual_execution_handoff(token, binding),
                        None => agent.issuer.reserve_manual_execution_handoff(binding),
                    }?;
                    runtime.close_handoff =
                        Some(crate::session_finalizer::CloseHandoffReservation::new(
                            agent.issuer.clone(),
                            reservation,
                        ));
                }
            }
        }
    }
    let stopped = if let Some(source) = retained_restore_source {
        drain_retained_restore_runtime(id, runtime, source)
    } else if let Some(agent) = &runtime.agent {
        close_agent_runtime(
            id,
            runtime,
            agent,
            cause.restore_policy(),
            matches!(cause, CloseCause::AccountSwitch),
        )
    } else {
        // A shell keeps its history in memory until it ends by itself.
        runtime.pty.hang_up(SHELL_HANG_UP_GRACE);
        if crate::session_finalizer::kill_and_reap(&runtime.pty, id).map_err(|e| e.to_string())? {
            Ok(false)
        } else {
            Err("owned process tree did not exit".into())
        }
    };
    if let Some(handoff) = runtime.close_handoff.as_mut() {
        if runtime.pty.tree_exit_confirmed() {
            if !handoff.is_committed() && !handoff.commit_and_hold() {
                return Err("exact close capability fence could not be committed".into());
            }
        } else if stopped.is_err() {
            if !handoff.rollback() {
                return Err("exact close capability fence could not be rolled back".into());
            }
            runtime.close_handoff = None;
        }
    }
    let fresh_rolled_back = stopped?;
    if let Some((launch, detail)) = runtime
        .rollback_monitor_failure
        .as_ref()
        .filter(|_| cause.restore_policy() == Some(false))
    {
        launch.closed(Some(&(detail.clone(), None)), false)?;
        crate::session_launch::recovery::clear_durable_launch_recovery(
            &gwt_core::paths::gwt_sessions_dir(),
            &launch.session_id,
        )
        .map_err(|error| error.to_string())?;
        runtime.rollback_monitor_failure = None;
    }

    // The child tree is proven gone above. On Windows, releasing the
    // ConPTY descriptors lets the reader reach EOF before it is joined.
    runtime.pty.release_descriptors();
    if let Some(worker) = runtime.output_thread.take() {
        worker
            .join()
            .map_err(|_| "output worker panicked".to_string())?;
    }
    if let Some(worker) = runtime.status_thread.take() {
        worker
            .join()
            .map_err(|_| "status worker panicked".to_string())?;
    }
    if matches!(cause, CloseCause::ExplicitStop) {
        if let Some(cleanup) = runtime.registry_cleanup.as_ref() {
            cleanup.retain_stopped()?;
            runtime.registry_cleanup = None;
        }
    } else if matches!(cause, CloseCause::SeatRelease) {
        if let Some(cleanup) = runtime.registry_cleanup.as_ref() {
            cleanup.retain_released()?;
            runtime.registry_cleanup = None;
        }
    } else if matches!(cause, CloseCause::ExplicitClose | CloseCause::NaturalExit) {
        if let Some(cleanup) = runtime.registry_cleanup.as_ref() {
            cleanup.finish()?;
            runtime.registry_cleanup = None;
        }
    } else if matches!(cause, CloseCause::GuiLifetime) && fresh_rolled_back {
        if let Some(cleanup) = runtime.registry_cleanup.as_ref() {
            let pending = runtime
                .agent
                .as_ref()
                .and_then(|agent| agent.pending_fresh.as_ref())
                .ok_or("compensated canvas cleanup has no captured fresh attempt")?;
            if cleanup.canonical_id != id
                || cleanup.expected_session_id.as_deref()
                    != Some(pending.binding.session_id.as_str())
            {
                return Err("compensated canvas cleanup identity changed".into());
            }
            // Only the exact rollback above grants this cleanup. Keep the
            // candidate absent through row CAS; a same-SID replacement must
            // not inherit the retired candidate's canvas-removal authority.
            let removed = crate::cli::execution_state::commit_if_session_missing_with_owner_lease(
                &pending.worktree_path,
                pending.owner,
                &gwt_core::paths::gwt_sessions_dir(),
                &pending.binding.session_id,
                || cleanup.finish().map_err(std::io::Error::other),
            )
            .map_err(|error| error.to_string())?;
            if !removed {
                return Err("compensated fresh Session changed before exact canvas cleanup".into());
            }
            runtime.registry_cleanup = None;
        }
    }
    if let Some(snapshot) = runtime.close_monitor_snapshot.as_ref() {
        let publication = crate::daemon_publisher::publish_scheduler_window_snapshot_with_timeout(
            &runtime.project_root,
            snapshot,
            &std::collections::BTreeSet::from([snapshot.project_tab_id.clone()]),
            crate::daemon_publisher::DURABLE_SCHEDULER_CONTROL_BUDGET.resolve(),
        );
        match publication {
            Err(error) if error.allows_local_fallback() => {
                super::installation::try_commit_local_scheduler_control_with_timeout(
                    &runtime.project_root,
                    super::installation::local_scheduler_fallback_projection_timeout(),
                    |monitor| {
                        if !runtime.pty.tree_exit_confirmed()
                            || monitor.launched_window_issue(id).is_some()
                            || monitor
                                .prefs()
                                .pending_launch_deliveries
                                .iter()
                                .any(|pending| {
                                    pending.materializer_window_id.as_deref() == Some(id)
                                })
                        {
                            return Err(std::io::Error::other(
                                "closed runtime or current Monitor source changed before snapshot",
                            ));
                        }
                        let registry = crate::persistence::load_workspace_state(
                            &crate::persistence::workspace_state_path(&runtime.project_root),
                        )?;
                        let same_row =
                            |window: &crate::SchedulerWindowObservation,
                             row: &crate::PersistedWindowState| {
                                window
                                    .window_id
                                    .split_once("::")
                                    .is_some_and(|(project, raw)| {
                                        project == snapshot.project_tab_id && raw == row.id
                                    })
                                    && window.session_id == row.session_id
                            };
                        let rows = registry
                            .windows
                            .iter()
                            .filter(|row| {
                                row.preset == crate::WindowPreset::Agent && row.session_id.is_some()
                            })
                            .collect::<Vec<_>>();
                        if registry
                            .windows
                            .iter()
                            .any(|row| id.split_once("::").is_some_and(|(_, raw)| raw == row.id))
                            || rows.iter().any(|row| {
                                !snapshot.windows.iter().any(|window| same_row(window, row))
                            })
                            || snapshot
                                .windows
                                .iter()
                                .filter(|window| window.session_id.is_some())
                                .any(|window| !rows.iter().any(|row| same_row(window, row)))
                        {
                            return Err(std::io::Error::other(
                                "owner canvas changed after the captured close snapshot",
                            ));
                        }
                        let tabs =
                            std::collections::BTreeSet::from([snapshot.project_tab_id.clone()]);
                        if let Some(started) =
                            crate::process::host_process_start_time(std::process::id())
                        {
                            monitor.record_window_snapshot_from_host(
                                snapshot.clone(),
                                std::process::id(),
                                started,
                                tabs,
                            );
                        } else {
                            monitor.record_window_snapshot_for_tabs(snapshot.clone(), tabs);
                        }
                        Ok(())
                    },
                )
                .map_err(|error| error.to_string())?;
            }
            result => result.map_err(|error| error.to_string())?,
        }
        runtime.close_monitor_snapshot = None;
    }
    if let Some(handoff) = runtime.close_handoff.as_mut() {
        if !handoff.release_committed() {
            return Err("exact close capability fence could not be released".into());
        }
        runtime.close_handoff = None;
    }
    if let Some((snapshot, reservation)) = runtime.member_cleanup.as_ref() {
        let sessions_dir = gwt_core::paths::gwt_sessions_dir();
        // Only the host ends here; the conversation continues at the next start.
        let kept = matches!(cause, CloseCause::GuiLifetime)
            && runtime.project_root.exists()
            && crate::agent_names::keep_seat_for_restore(
                &runtime.project_root,
                &sessions_dir,
                &snapshot.id,
                reservation,
            )?;
        if !kept {
            crate::agent_names::release_reaped_project_member(
                &runtime.project_root,
                &sessions_dir,
                snapshot,
                reservation,
                &runtime.pty,
            )?;
        }
        runtime.member_cleanup = None;
    } else if let Some(agent) = runtime
        .agent
        .as_ref()
        .filter(|agent| crate::pm_registry::is_canonical_pm_worktree(&agent.snapshot.worktree_path))
    {
        crate::agent_names::release_reaped_pm_member(
            &runtime.project_root,
            &gwt_core::paths::gwt_sessions_dir(),
            &agent.snapshot,
            None,
            &runtime.pty,
        )?;
    }
    if let Some(agent) = runtime.agent.as_ref() {
        let is_gone = agent.snapshot.session_mode == gwt_agent::SessionMode::Resume
            && super::runtime_events::conversation_is_gone(runtime.detail.as_deref());
        let pm_cause = match cause {
            CloseCause::PmGenericCrash | CloseCause::DiagnosticExit if is_gone => {
                super::pm_delivery::PmLifecycleCause::ConversationGone
            }
            CloseCause::PmGenericCrash => super::pm_delivery::PmLifecycleCause::Crash,
            CloseCause::ExplicitClose | CloseCause::ExplicitStop | CloseCause::NaturalExit => {
                super::pm_delivery::PmLifecycleCause::Deregister
            }
            CloseCause::DiagnosticExit
                if !runtime.policy.recoverable_error && runtime.policy.quota_hold.is_none() =>
            {
                super::pm_delivery::PmLifecycleCause::Crash
            }
            CloseCause::DiagnosticExit
            | CloseCause::GuiLifetime
            | CloseCause::AccountSwitch
            | CloseCause::SeatRelease => super::pm_delivery::PmLifecycleCause::Preserve,
        };
        super::pm_delivery::finish_pm_lifecycle(
            &runtime.project_root,
            &agent.snapshot.id,
            pm_cause,
            &mut runtime.pm_lifecycle,
        )?;
    }
    tracing::info!(target: "gwt.pane.teardown", window_id = %id, incarnation = runtime.incarnation, stage = "close_finalizer", outcome = "completed", "pane close finalizer completed");
    Ok(())
}

fn is_transient_monitor_capacity_refusal(detail: &str) -> bool {
    crate::scheduler::is_monitor_spawn_hold_refusal(detail)
        || detail == super::installation::SCHEDULER_SPAWN_ADMISSION_STALE
        || detail.starts_with("Machine Agent capacity is occupied;")
        || detail.starts_with("Machine Agent capacity observation is unavailable;")
        || detail.starts_with("Machine Agent census is uncertain;")
}

// A durable failure closes the operation just like a deferral, but still
// needs the normal launch diagnostic, even when a later retry is possible.
#[derive(Clone, Copy)]
enum MonitorAdmissionSettlement {
    Unsettled,
    Deferred,
    Failed,
    /// The queue took the launch back, as when a person stops the project.
    Withdrawn,
}

impl MonitorAdmissionSettlement {
    fn is_committed(self) -> bool {
        !matches!(self, Self::Unsettled)
    }

    fn reports_failure(self) -> bool {
        !matches!(self, Self::Deferred | Self::Withdrawn)
    }
}

fn retry_unclaimed_monitor_capacity(
    root: &Path,
    feedback: Option<&super::launch_payload::LaunchFeedbackContext>,
    current: &AtomicBool,
    detail: &str,
) -> Result<bool, String> {
    if !is_transient_monitor_capacity_refusal(detail) {
        return Ok(false);
    }
    // Capacity may have recovered since rejection.
    settle_exact_unclaimed_monitor_delivery(root, feedback, current, |monitor, issue, _, now| {
        monitor.record_transient_launch_retry(issue, detail.to_string(), now);
        true
    })
}

/// Whether the queue no longer has the delivery that this launch came for.
/// Somebody took it back while the launch was being prepared: nothing failed,
/// and there is nothing left to settle.
fn monitor_launch_was_withdrawn(
    root: &Path,
    feedback: Option<&super::launch_payload::LaunchFeedbackContext>,
    detail: &str,
) -> bool {
    detail == crate::scheduler::MONITOR_DELIVERY_CLAIM_REFUSAL
        && feedback
            .and_then(|feedback| feedback.scheduler_delivery_id.as_deref())
            .is_some_and(|delivery_id| {
                crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(root))
                    .is_ok_and(|prefs| {
                        !prefs
                            .pending_launch_deliveries
                            .iter()
                            .any(|pending| pending.delivery_id == delivery_id)
                    })
            })
}

/// Issue #7274: a non-transient admission failure before any materializer
/// claimed the delivery. Under the same exact-unclaimed authority as the
/// capacity retry, the current owner records the durable `LaunchFailed` and
/// releases the Monitor slot instead of leaving only a local GUI failure.
fn fail_unclaimed_monitor_admission(
    root: &Path,
    feedback: Option<&super::launch_payload::LaunchFeedbackContext>,
    current: &AtomicBool,
    detail: &str,
    retryable: bool,
) -> Result<bool, String> {
    if is_transient_monitor_capacity_refusal(detail) {
        return Ok(false);
    }
    settle_exact_unclaimed_monitor_delivery(
        root,
        feedback,
        current,
        |monitor, issue, delivery_id, now| {
            monitor.record_unclaimed_launch_failed_delivery_at(
                issue,
                delivery_id,
                super::monitor::launch_failure_message(detail),
                retryable,
                now,
            )
        },
    )
}

/// The GUI refused a delivery before any owner claimed it. Record the refusal
/// itself, as a wait or as a failed launch, instead of letting the delivery
/// run into the timeout for a missing window.
fn settle_refused_preparation(
    root: &Path,
    delivery: &crate::scheduler::PendingSchedulerLaunchDelivery,
    current: &AtomicBool,
    refusal: &str,
) -> Result<bool, String> {
    let feedback = super::launch_payload::LaunchFeedbackContext {
        client_id: "__issue_monitor__".into(),
        title: "Issues".into(),
        scheduler_issue_number: Some(delivery.issue_number),
        scheduler_delivery_id: Some(delivery.delivery_id.clone()),
        scheduler_project_root: Some(root.into()),
        scheduler_session_mode: Some(gwt_agent::SessionMode::Normal),
        scheduler_autonomous_handoff: None,
        scheduler_autonomous_submit_started: false,
        scheduler_review_dispatch: false,
        pending_review_dispatch: None,
    };
    Ok(
        retry_unclaimed_monitor_capacity(root, Some(&feedback), current, refusal)?
            || fail_unclaimed_monitor_admission(root, Some(&feedback), current, refusal, true)?,
    )
}

/// Settle only the same unclaimed delivery while this owner is current; never
/// release another materializer's work or an Issue that already has a pane.
fn settle_exact_unclaimed_monitor_delivery(
    root: &Path,
    feedback: Option<&super::launch_payload::LaunchFeedbackContext>,
    current: &AtomicBool,
    settle: impl FnOnce(&mut crate::SchedulerState, u64, &str, &str) -> bool,
) -> Result<bool, String> {
    let Some(feedback) = feedback.filter(|feedback| {
        !feedback.scheduler_review_dispatch
            && feedback.scheduler_autonomous_handoff.is_none()
            && current.load(Ordering::Acquire)
    }) else {
        return Ok(false);
    };
    let (Some(issue), Some(delivery_id)) = (
        feedback.scheduler_issue_number,
        feedback.scheduler_delivery_id.as_deref(),
    ) else {
        return Ok(false);
    };
    let path = crate::scheduler_prefs_path_for_repo_path(root);
    let expected = crate::load_scheduler_prefs(&path)
        .map_err(|error| error.to_string())?
        .pending_launch_deliveries
        .into_iter()
        .find(|delivery| delivery.issue_number == issue && delivery.delivery_id == delivery_id);
    let Some(expected) = expected.filter(|delivery| {
        delivery.materializer_id.is_none()
            && delivery.materializer_pid.is_none()
            && delivery.materializer_window_id.is_none()
            && delivery.materialized_window_id.is_none()
            && delivery.workspace_durable_window_id.is_none()
    }) else {
        return Ok(false);
    };
    let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
    let (_, settled) = crate::try_mutate_scheduler_prefs(&path, |prefs| {
        if !current.load(Ordering::Acquire)
            || !prefs
                .pending_launch_deliveries
                .iter()
                .filter(|delivery| delivery.issue_number == issue)
                .eq(std::iter::once(&expected))
        {
            return Ok(false);
        }
        let mut monitor =
            crate::SchedulerState::with_prefs(crate::SchedulerConfig::default(), prefs.clone());
        if monitor.has_monitor_pane_for_issue(issue)
            || monitor.launch_identity(issue).window_id.is_some()
            || !settle(&mut monitor, issue, delivery_id, &now)
        {
            return Ok(false);
        }
        *prefs = monitor.prefs();
        Ok(true)
    })
    .map_err(|error| error.to_string())?;
    Ok(settled)
}

#[cfg(test)]
fn owner_fixture(
    root: &std::path::Path,
) -> (OwnerState, mpsc::Receiver<OwnerMessage>, OwnerHandle) {
    let capabilities = crate::agent_capability::AgentCapabilityRegistry::default();
    let (sender, receiver) = mpsc::channel();
    let (events, _) = broadcast::channel(16);
    let handle = OwnerHandle {
        sender: sender.clone(),
        events: events.clone(),
        residency: tokio::sync::watch::channel(ResidencySnapshot::default()).1,
        monitor_runtime_scan: Default::default(),
    };
    let state = OwnerState {
        test_continue_before_receive: None,
        issue_client_factory: super::launch::default_issue_client_factory(),
        test_dispatch_barriers: Vec::new(),
        #[cfg(any(test, feature = "test-gh-guard"))]
        test_operation_clock: None,
        #[cfg(any(test, feature = "test-gh-guard"))]
        test_reconciler: None,
        policy_usage_accounts: Vec::new(),
        policy_capacity_resumes: HashMap::new(),
        account_switches: HashMap::new(),
        words_at_a_menu: Vec::new(),
        agent_registry: super::agent_dispatch::load_owner_registry(root),
        shared_registry_initialization: None,
        registry_projection: crate::persistence::empty_workspace_state(),
        registry_refresh_waiting: false,
        pty_writers: Arc::new(std::sync::RwLock::new(HashMap::new())),
        monitor_runtime_scan: Default::default(),
        agent_dispatch_jobs: 0,
        deferred_agent_frontend: HashMap::new(),
        pending_agent_self_closes: HashMap::new(),
        #[cfg(any(test, feature = "test-gh-guard"))]
        next_capacity_checkpoint: None,
        #[cfg(any(test, feature = "test-gh-guard"))]
        next_launch_checkpoint: None,
        #[cfg(any(test, feature = "test-gh-guard"))]
        test_pty_start_gate: None,
        root: root.into(),
        project_key: "0123456789abcdef".into(),
        runtimes: HashMap::new(),
        project_stop_operation: None,
        policy_store: Default::default(),
        clients: ClientHub::default(),
        issuer: AgentCapabilityIssuer::new(
            "http://127.0.0.1/hook".into(),
            "ws://127.0.0.1/pane".into(),
            "ws://127.0.0.1/pane".into(),
            capabilities.clone(),
        ),
        host_instance_id: "host".into(),
        sender,
        events,
        pending: HashMap::new(),
        closing: HashMap::new(),
        next_incarnation: 1,
        pending_transport: VecDeque::new(),
        stopping: false,
        gui_presence: GuiPresence::default(),
        next_gui_presence_id: 0,
        quit_note: crate::project_runtime::quit_note::QuitNote::of("test"),
        residency: tokio::sync::watch::channel(ResidencySnapshot::default()).0,
        shutdown_replies: Vec::new(),
        retiring: 0,
        input_jobs: 0,
        switch_job_inflight: false,
        next_switch_drive: None,
        pm_wake_permits: Default::default(),
        agent_operations: HashMap::new(),
        retirements: HashMap::new(),
        ended: VecDeque::new(),
        reconciliation: ReconciliationRecovery::default(),
        previous_shutdown_retirements: Vec::new(),
        readiness: HashMap::new(),
        close_replies: HashMap::new(),
        continue_work_outcomes: HashMap::new(),
        continue_work_waiters: HashMap::new(),
        first_message: None,
        deferred_readiness_closes: HashMap::new(),
        binding_retries: HashMap::new(),
    };
    (state, receiver, handle)
}

#[cfg(test)]
mod worker_tests {
    use super::*;

    #[test]
    fn account_dialog_escalates_only_for_the_registered_pm() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let root = home.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let path = crate::pm_registry::pm_prefs_path_for_repo_path(&root);
        let mut prefs = crate::pm_registry::PmPrefs {
            registration: Some(crate::pm_registry::PmRegistration {
                session_id: "pm".into(),
                agent_id: "claude".into(),
                worktree_path: crate::pm_registry::pm_worktree_path_for_repo_path(&root)
                    .display()
                    .to_string(),
                created_at: None,
                consecutive_crashes: 0,
                next_not_before: None,
            }),
            ..Default::default()
        };
        crate::pm_registry::save_pm_prefs(&path, &prefs).unwrap();
        let open = || {
            gwt_core::coordination::load_escalation_store(&root)
                .unwrap()
                .open_escalations()
        };
        escalate_pm_account_dialog(&root, "stale", || true).unwrap();
        escalate_pm_account_dialog(&root, "pm", || false).unwrap();
        assert!(open().is_empty());
        escalate_pm_account_dialog(&root, "pm", || true).unwrap();
        assert_eq!(open().len(), 1);
        gwt_core::board_escalation::validate_escalation_body(&open()[0].body).unwrap();
        let earlier_id = open()[0].entry_id.clone();

        // Give the next incident a different session. The Board intentionally
        // treats same-session posts about the same owners as restatements.
        let replacement = "replacement-pm";
        prefs.registration.as_mut().unwrap().session_id = replacement.into();
        crate::pm_registry::save_pm_prefs(&path, &prefs).unwrap();
        // The check observes waiting, then the episode is cancelled before
        // the append proceeds. Any resolution must target only this append.
        let waiting = std::cell::Cell::new(true);
        escalate_pm_account_dialog(&root, replacement, || waiting.replace(false)).unwrap();
        let remaining = open();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].entry_id, earlier_id);
        let store = gwt_core::coordination::load_escalation_store(&root).unwrap();
        assert_eq!(store.escalations.len(), 2);
        assert!(store.escalations.iter().any(
            |escalation| escalation.entry_id != earlier_id && escalation.resolved_at.is_some()
        ));
    }

    /// A GUI that comes back reads the latest ends, not all of them, and not
    /// the screens, which only those that listen get.
    #[test]
    fn only_the_latest_ends_are_kept_and_without_their_screens() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let (mut owner, _, _) = owner_fixture(temp.path());
        let mut heard = owner.events.subscribe();
        let screen_of = |event: &OwnerEvent| match event {
            OwnerEvent::Closed { final_screen, .. } => final_screen.is_some(),
            _ => panic!("only a close was told"),
        };
        for incarnation in 1..=KEPT_ENDS as u64 + 2 {
            let closed = OwnerEvent::Closed {
                id: "pane".into(),
                incarnation,
                error: None,
                explicit_stop: false,
                released: false,
                final_screen: Some(crate::project_runtime::events::OwnerFinalScreen {
                    screen: "last words".into(),
                    screen_ansi: Vec::new(),
                    screen_seq: 1,
                }),
            };
            owner.tell_the_end("pane", incarnation, vec![closed], true);
            assert!(screen_of(&heard.try_recv().unwrap()));
        }
        let kept: Vec<_> = owner.ended.iter().map(|end| end.incarnation).collect();
        assert_eq!(kept, (3..=KEPT_ENDS as u64 + 2).collect::<Vec<_>>());
        let mut kept = owner.ended.iter().flat_map(|end| &end.events);
        assert!(!kept.any(screen_of));
    }

    #[test]
    fn switch_reconciliation_keeps_a_newer_request_after_an_older_terminal_reply() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let (mut owner, _, _) = owner_fixture(temp.path());
        let now = std::time::Instant::now();
        let due = now + std::time::Duration::from_secs(1);
        owner.rearm_agent_switch(Some(std::time::Duration::from_secs(1)), now);
        assert_eq!(owner.next_switch_drive, Some(due));
        owner.rearm_agent_switch(None, due);
        assert_eq!(owner.next_switch_drive, Some(due));
        let backoff = std::time::Duration::from_secs(60);
        owner.rearm_agent_switch(Some(backoff), now);
        owner.rearm_agent_switch(Some(std::time::Duration::from_secs(1)), now);
        assert_eq!(owner.next_switch_drive, Some(now + backoff));
        owner.next_switch_drive = None;
        owner.rearm_agent_switch(None, due);
        assert_eq!(owner.next_switch_drive, None);
    }

    #[test]
    fn switch_reconciliation_defers_an_inflight_driver_and_stops_with_its_owner() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let (mut owner, _, _) = owner_fixture(temp.path());
        let now = std::time::Instant::now();
        let interval = std::time::Duration::from_secs(1);
        owner.rearm_agent_switch(Some(interval), now);
        owner.switch_job_inflight = true;
        owner.tick_agent_switch(now);
        assert_eq!(owner.next_switch_drive, Some(now + interval));
        owner.tick_agent_switch(now + interval);
        assert_eq!(owner.next_switch_drive, Some(now + interval * 2));
        assert_eq!(
            owner.input_jobs, 0,
            "a busy driver must not spawn another job"
        );
        owner.stopping = true;
        owner.tick_agent_switch(now + interval * 2);
        owner.rearm_agent_switch(Some(interval), now + interval * 2);
        assert_eq!(owner.next_switch_drive, None);
    }

    #[test]
    fn quota_release_does_not_count_unmaterialized_operations_twice() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let (mut owner, _, _) = owner_fixture(temp.path());
        owner.agent_operations.insert(
            "preparing".into(),
            AgentOperation {
                pane_create_timer: None,
                session_id: None,
                early_events: VecDeque::new(),
                request: json!({
                    "type": "launch_agent",
                    "config": {"linked_issue_number": 7},
                    "metadata": {"launch_feedback_context": {"issue_monitor_issue_number": 7}}
                }),
                id: format!("{}::preparing", owner.project_key),
                incarnation: 1,
                current: Arc::new(AtomicBool::new(true)),
                replies: Vec::new(),
                cancel_replies: Vec::new(),
                cancellation_cleaned: false,
                stale_monitor_cleanup: None,
                manual_predecessor_stopped: None,
                retained_manual_failure: None,
                pending_continue: None,
                failed_session: None,
                result: None,
            },
        );
        let mut monitor = crate::SchedulerState::with_prefs(
            crate::SchedulerConfig::default(),
            crate::SchedulerPrefs {
                max_active_agents: 8,
                max_active_agents_mode: crate::scheduler::SchedulerMaxActiveMode::Manual,
                launching_issues: (1..=8)
                    .map(|issue_number| crate::scheduler::SchedulerLaunchingIssue {
                        issue_number,
                        claimed_at: None,
                    })
                    .collect(),
                provider_quota_holds: std::collections::BTreeMap::from([(
                    "codex".into(),
                    "2026-11-11T00:00:00Z".into(),
                )]),
                ..Default::default()
            },
        );
        monitor.set_source_repository(Some(("example", "project")));
        monitor.clear_provider_quota_hold("codex", "quota reset", "2026-11-10T00:00:00Z");
        monitor.record_window_snapshot(owner.owner_monitor_window_snapshot("current"));
        assert_eq!(monitor.agent_status().occupied_slot_count, Some(8));
        assert!(monitor.has_capacity_for_monitor_spawn(8, false));

        owner
            .agent_operations
            .get_mut("preparing")
            .unwrap()
            .session_id = Some("session-7".into());
        let snapshot = owner.owner_monitor_window_snapshot("current");
        assert_eq!(
            snapshot.windows.len(),
            1,
            "materialized windows remain visible"
        );
        assert_eq!(snapshot.windows[0].session_id.as_deref(), Some("session-7"));

        let operation = owner.agent_operations.get_mut("preparing").unwrap();
        operation.session_id = None;
        operation.request["metadata"] = json!({});
        assert_eq!(
            owner.owner_monitor_window_snapshot("current").windows.len(),
            1
        );
    }

    #[test]
    fn issue_7817_failed_exact_cleanup_retains_the_unclaimed_delivery() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.join("home"));
        let (owner, _, _) = owner_fixture(root);
        let path = crate::scheduler_prefs_path_for_repo_path(root);
        let mut prefs = crate::SchedulerPrefs::default();
        prefs.pending_launch_deliveries.push(
            serde_json::from_value(json!({
                "delivery_id": "delivery-42", "issue_number": 42,
                "branch_name": "work/issue-42", "linked_issue_kind": "issue",
                "claim_id": "claim-42", "created_at": "2026-11-25T00:00:00Z"
            }))
            .unwrap(),
        );
        crate::save_scheduler_prefs(&path, &prefs).unwrap();
        let blocker = root.join("blocked");
        std::fs::write(&blocker, b"cannot create a registry below a file").unwrap();
        let cleanup = StaleMonitorLaunchCleanup {
            row: super::super::agent_dispatch::OwnedWindowRecordCleanup {
                registry: owner.agent_registry.clone().unwrap(),
                registry_path: blocker.join("registry.json"),
                root: root.into(),
                project_key: owner.project_key.clone(),
                canonical_id: format!("{}::agent-1", owner.project_key),
                expected_session_id: None,
            },
            feedback: serde_json::from_value(json!({
                "client_id": "test", "title": "Issues",
                "issue_monitor_issue_number": 42, "issue_monitor_delivery_id": "delivery-42",
                "issue_monitor_review_dispatch": false
            }))
            .unwrap(),
        };
        let current = AtomicBool::new(true);
        assert!(cleanup.finish(&current).is_err());
        assert_eq!(crate::load_scheduler_prefs(&path).unwrap(), prefs);

        std::fs::remove_file(&blocker).unwrap();
        std::fs::create_dir(&blocker).unwrap();
        assert_eq!(cleanup.finish(&current), Ok(true));
        let after = crate::load_scheduler_prefs(&path).unwrap();
        assert!(after.pending_launch_deliveries.is_empty());
        assert!(after.autonomous_records[0].retry_not_before.is_some());
    }

    #[test]
    fn monitor_admission_suppresses_only_deferred_failures() {
        use MonitorAdmissionSettlement::*;

        assert!(!Unsettled.is_committed());
        assert!(Unsettled.reports_failure());
        // Capacity requeue, stale cleanup and review capacity wait.
        assert!(Deferred.is_committed());
        assert!(!Deferred.reports_failure());
        // A person stopped the project while the launch was being prepared.
        assert!(Withdrawn.is_committed());
        assert!(!Withdrawn.reports_failure());
        assert!(Failed.is_committed());
        assert!(Failed.reports_failure());
    }

    #[test]
    fn capacity_refusal_requeues_only_the_unclaimed_delivery() {
        for message in [
            crate::scheduler::MONITOR_DELIVERY_CLAIM_REFUSAL,
            "Issues max_active reached (8/8) before launching Issue #42",
            "Machine Agent capacity is occupied; wait for an exact slot to be released",
            "Machine Agent capacity observation is unavailable; wait for the next fresh measurement",
            "Machine Agent census is uncertain; wait for its next observation",
            // Issue #8551 decision (c): machine admission is the Monitor's
            // only limit, so its Manual refusal waits like the others.
            "Machine agent Manual limit reached: 1/1 live non-PM workers across projects. Wait for a worker to finish, raise the Manual limit, or switch to Auto.",
            "Machine agent Manual admission cannot verify live workers (census). Wait for a fresh live observation or switch to Auto.",
        ] {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let path = crate::scheduler_prefs_path_for_repo_path(temp.path());
        let mut record = crate::scheduler::AutonomousIssueRecord::new(42);
        record.attempts = 3;
        record.phase = crate::scheduler::AutonomousPhase::Implementing;
        let mut prefs = crate::SchedulerPrefs {
            autonomous_records: vec![record],
            pending_launch_deliveries: vec![serde_json::from_value(json!({
                "delivery_id": "delivery-42", "issue_number": 42,
                "branch_name": "work/issue-42", "linked_issue_kind": "issue",
                "claim_id": "claim-42", "created_at": "2026-11-10T00:47:09Z"
            }))
            .unwrap()],
            ..Default::default()
        };
        let mut monitor =
            crate::SchedulerState::with_prefs(crate::SchedulerConfig::default(), prefs);
        monitor.terminal_queue_push(&[42], "test", "2026-11-10T00:47:09Z");
        prefs = monitor.prefs();
        let feedback = serde_json::from_value(json!({
            "client_id": "test", "title": "capacity",
            "issue_monitor_issue_number": 42, "issue_monitor_delivery_id": "delivery-42",
            "issue_monitor_review_dispatch": false
        }))
        .unwrap();
        let current = AtomicBool::new(false);
        crate::save_scheduler_prefs(&path, &prefs).unwrap();
        assert!(
            !retry_unclaimed_monitor_capacity(temp.path(), Some(&feedback), &current, message)
                .unwrap()
        );

        current.store(true, Ordering::Release);
        prefs.pending_launch_deliveries[0].materializer_id = Some("successor".into());
        crate::save_scheduler_prefs(&path, &prefs).unwrap();
        assert!(
            !retry_unclaimed_monitor_capacity(temp.path(), Some(&feedback), &current, message)
                .unwrap()
        );
        assert_eq!(crate::load_scheduler_prefs(&path).unwrap(), prefs);

        let mut successor = prefs.pending_launch_deliveries[0].clone();
        successor.delivery_id = "successor-delivery".into();
        prefs.pending_launch_deliveries[0].materializer_id = None;
        prefs.pending_launch_deliveries.push(successor);
        crate::save_scheduler_prefs(&path, &prefs).unwrap();
        assert!(
            !retry_unclaimed_monitor_capacity(temp.path(), Some(&feedback), &current, message)
                .unwrap()
        );
        assert_eq!(crate::load_scheduler_prefs(&path).unwrap(), prefs);

        prefs.pending_launch_deliveries.pop();
        crate::save_scheduler_prefs(&path, &prefs).unwrap();
        // The resident daemon can still hold this in-flight reservation when
        // the physical owner's capacity refusal commits through another writer.
        let mut driver = crate::SchedulerState::with_prefs(
            crate::SchedulerConfig::default(),
            prefs.clone(),
        );
        driver.set_source_repository(Some(("example", "project")));
        driver.record_candidate(
            serde_json::from_value(json!({
                "number": 42, "title": "capacity", "labels": ["gwt-queued"], "state": "open"
            }))
            .unwrap(),
        );
        assert!(driver.launch_identity(42).active);
        assert!(
            retry_unclaimed_monitor_capacity(temp.path(), Some(&feedback), &current, message)
                .unwrap()
        );
        driver.rebase_daemon_driver_prefs(&crate::load_scheduler_prefs(&path).unwrap());
        assert!(
            !driver.launch_identity(42).active,
            "a committed capacity retry must revoke the stale daemon's reservation"
        );
        assert!(driver.prefs().pending_launch_deliveries.is_empty());
        assert!(driver.queued_issue_numbers().contains(&42));
        assert_eq!(driver.attempt_count(42), 3);
        assert_eq!(
            driver.autonomous_record(42).unwrap().phase,
            crate::scheduler::AutonomousPhase::Idle
        );
        let mut monitor = crate::SchedulerState::with_prefs(
            crate::SchedulerConfig::default(),
            crate::load_scheduler_prefs(&path).unwrap(),
        );
        monitor.set_source_repository(Some(("example", "project")));
        monitor.record_candidate(
            serde_json::from_value(json!({
                "number": 42, "title": "capacity", "labels": ["gwt-queued"], "state": "open"
            }))
            .unwrap(),
        );
        assert_eq!(monitor.queued_issue_numbers(), vec![42]);
        assert!(monitor.prefs().pending_launch_deliveries.is_empty());
        assert_eq!(monitor.attempt_count(42), 3);
        assert_eq!(
            monitor.autonomous_record(42).unwrap().phase,
            crate::scheduler::AutonomousPhase::Idle
        );
        }
    }

    /// A launch the GUI could not prepare is recorded with its own reason
    /// right away: a wait spends no try, a real failure says what failed.
    #[test]
    fn a_refused_preparation_keeps_its_own_reason() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let path = crate::scheduler_prefs_path_for_repo_path(temp.path());
        let delivery: crate::scheduler::PendingSchedulerLaunchDelivery =
            serde_json::from_value(json!({
                "delivery_id": "delivery-42", "issue_number": 42,
                "branch_name": "work/issue-42", "linked_issue_kind": "issue",
                "claim_id": "claim-42", "created_at": "2026-11-27T00:00:00Z"
            }))
            .unwrap();
        let signed_out = crate::scheduler::provider_unauthenticated_message("codex");
        let broken = "Cannot tell which branch the work starts from";
        let current = AtomicBool::new(true);
        for (refusal, waits) in [(signed_out.as_str(), true), (broken, false)] {
            let mut monitor = crate::SchedulerState::with_prefs(
                crate::SchedulerConfig::default(),
                crate::SchedulerPrefs {
                    pending_launch_deliveries: vec![delivery.clone()],
                    ..Default::default()
                },
            );
            monitor.terminal_queue_push(&[42], "test", "2026-11-27T00:00:00Z");
            let mut claimed = monitor.prefs();
            claimed.pending_launch_deliveries[0].materializer_id = Some("owner".into());
            crate::save_scheduler_prefs(&path, &claimed).unwrap();
            assert_eq!(
                settle_refused_preparation(temp.path(), &delivery, &current, refusal),
                Ok(false),
                "a claimed delivery belongs to its owner"
            );
            crate::save_scheduler_prefs(&path, &monitor.prefs()).unwrap();
            assert_eq!(
                settle_refused_preparation(temp.path(), &delivery, &current, refusal),
                Ok(true)
            );
            let after = crate::load_scheduler_prefs(&path).unwrap();
            assert!(after.pending_launch_deliveries.is_empty());
            let failed = after
                .failed_issues
                .iter()
                .find(|row| row.issue_number == 42);
            let retry = after
                .autonomous_records
                .iter()
                .find(|record| record.issue_number == 42 && record.retry_not_before.is_some());
            if waits {
                assert_eq!(failed, None);
                assert_eq!(
                    retry.and_then(|record| record.last_failure_message.as_deref()),
                    Some(refusal)
                );
            } else {
                assert_eq!(failed.map(|row| row.message.as_str()), Some(refusal));
            }
        }
    }

    /// A pane of another Issue that is opening does not lose the reason.
    #[test]
    fn a_refused_preparation_is_recorded_while_another_pane_opens() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let path = crate::scheduler_prefs_path_for_repo_path(temp.path());
        let delivery: crate::scheduler::PendingSchedulerLaunchDelivery =
            serde_json::from_value(json!({
                "delivery_id": "delivery-42", "issue_number": 42,
                "branch_name": "work/issue-42", "linked_issue_kind": "issue",
                "claim_id": "claim-42", "created_at": "2026-11-27T00:00:00Z"
            }))
            .unwrap();
        let mut monitor = crate::SchedulerState::with_prefs(
            crate::SchedulerConfig::default(),
            crate::SchedulerPrefs {
                pending_launch_deliveries: vec![delivery.clone()],
                ..Default::default()
            },
        );
        monitor.terminal_queue_push(&[42], "test", "2026-11-27T00:00:00Z");
        crate::save_scheduler_prefs(&path, &monitor.prefs()).unwrap();
        let (mut owner, receiver, _handle) = owner_fixture(temp.path());
        owner.pending.insert("project::another".into(), 1);
        let mut reject = |refusal: Option<&str>| {
            let (reply, mut answer) = oneshot::channel();
            owner.reject_monitor_launch(
                OwnerCommand::RejectMonitorLaunch {
                    rejection: Box::new(super::super::events::OwnerMonitorLaunchRejection {
                        operation_id: uuid::Uuid::new_v4().to_string(),
                        preparation_exhausted: refusal.is_none(),
                        refusal: refusal.map(str::to_owned),
                        expected_delivery: Some(Box::new(delivery.clone())),
                        expected_profile: None,
                        expected_profile_readset: None,
                        expected_handoff: None,
                        expected_session: None,
                    }),
                },
                reply,
            );
            answer.try_recv().ok()
        };

        // Every other rejection takes the pane's place, so it still waits.
        assert!(matches!(reject(None), Some(Err(_))));
        let broken = "Cannot tell which branch the work starts from";
        assert!(reject(Some(broken)).is_none(), "it is being recorded");
        let OwnerMessage::MonitorRejectionFinished { result, .. } =
            gwt_core::test_support::recv_event(&receiver, "the refusal is recorded")
        else {
            panic!("another message came first");
        };
        assert_eq!(result.unwrap()["settled"], true);
        let after = crate::load_scheduler_prefs(&path).unwrap();
        assert!(after.pending_launch_deliveries.is_empty());
        assert_eq!(after.failed_issues[0].message, broken);
    }

    /// Issue #7274 AC-1: a non-transient admission failure before any claim
    /// settles the exact unclaimed delivery durably and releases its slot; a
    /// claimed, stale-owner or transient case keeps its existing authority.
    #[test]
    fn non_transient_admission_failure_settles_only_the_unclaimed_delivery() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let path = crate::scheduler_prefs_path_for_repo_path(temp.path());
        let mut monitor = crate::SchedulerState::with_prefs(
            crate::SchedulerConfig::default(),
            crate::SchedulerPrefs {
                pending_launch_deliveries: vec![serde_json::from_value(json!({
                    "delivery_id": "delivery-42", "issue_number": 42,
                    "branch_name": "work/issue-42", "linked_issue_kind": "issue",
                    "claim_id": "claim-42", "created_at": "2026-11-27T00:00:00Z"
                }))
                .unwrap()],
                ..Default::default()
            },
        );
        monitor.terminal_queue_push(&[42], "test", "2026-11-27T00:00:00Z");
        let mut prefs = monitor.prefs();
        let feedback = serde_json::from_value(json!({
            "client_id": "test", "title": "Issues",
            "issue_monitor_issue_number": 42, "issue_monitor_delivery_id": "delivery-42",
            "issue_monitor_review_dispatch": false
        }))
        .unwrap();
        let detail = "worktree materialization failed: branch is checked out elsewhere";
        let current = AtomicBool::new(false);
        crate::save_scheduler_prefs(&path, &prefs).unwrap();
        assert!(
            !fail_unclaimed_monitor_admission(temp.path(), Some(&feedback), &current, detail, true)
                .unwrap(),
            "a superseded owner has no disposition authority"
        );
        assert_eq!(crate::load_scheduler_prefs(&path).unwrap(), prefs);

        current.store(true, Ordering::Release);
        assert!(!fail_unclaimed_monitor_admission(
            temp.path(),
            Some(&feedback),
            &current,
            "Machine Agent capacity is occupied; wait for an exact slot to be released",
            true,
        )
        .unwrap());
        prefs.pending_launch_deliveries[0].materializer_id = Some("successor".into());
        crate::save_scheduler_prefs(&path, &prefs).unwrap();
        assert!(
            !fail_unclaimed_monitor_admission(temp.path(), Some(&feedback), &current, detail, true)
                .unwrap(),
            "a claimed delivery keeps its owner-tuple authority"
        );
        assert_eq!(crate::load_scheduler_prefs(&path).unwrap(), prefs);

        prefs.pending_launch_deliveries[0].materializer_id = None;
        crate::save_scheduler_prefs(&path, &prefs).unwrap();
        assert!(
            crate::SchedulerState::with_prefs(crate::SchedulerConfig::default(), prefs.clone())
                .launch_identity(42)
                .active
        );
        assert!(fail_unclaimed_monitor_admission(
            temp.path(),
            Some(&feedback),
            &current,
            detail,
            true
        )
        .unwrap());
        let after = crate::SchedulerState::with_prefs(
            crate::SchedulerConfig::default(),
            crate::load_scheduler_prefs(&path).unwrap(),
        );
        assert!(after.prefs().pending_launch_deliveries.is_empty());
        assert!(
            !after.launch_identity(42).active,
            "the durable failure releases the Monitor slot"
        );
        assert!(after.prefs().launching_issues.is_empty());
        assert!(after
            .prefs()
            .failed_issues
            .iter()
            .any(|failure| failure.issue_number == 42 && failure.message == detail));
    }

    #[test]
    fn owner_worker_preserves_the_scoped_durable_control_budget() {
        use gwt_core::deadline_budget::{ScopedDeadlineBudget, HANG_GUARD};

        for expected in [std::time::Duration::ZERO, HANG_GUARD] {
            let _budget = ScopedDeadlineBudget::pin(
                &crate::daemon_publisher::DURABLE_SCHEDULER_CONTROL_BUDGET,
                expected,
            );
            let actual = spawn_owner_worker(|| {
                crate::daemon_publisher::DURABLE_SCHEDULER_CONTROL_BUDGET.resolve()
            })
            .join()
            .unwrap();
            assert_eq!(actual, expected);
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// agent-interruption-lifecycle FR-094: a record that stays busy is asked
    /// for less and less often, and a try that works starts over.
    #[test]
    fn following_an_agent_waits_longer_after_each_failure() {
        let now = std::time::Instant::now();
        let mut retry = BindingRetry::due(now);
        let mut pause = |worked| {
            retry.after_a_try(worked, now);
            (retry.at - now).as_secs()
        };
        assert_eq!([(); 5].map(|()| pause(false)), [5, 10, 20, 30, 30]);
        assert_eq!(pause(true), 5);
    }

    /// Issue #7665: a failed launch whose Session moved on left its
    /// provisional `Running` runtime under the live host. One such file makes
    /// the machine Agent census uncertain and refuses every launch.
    #[test]
    fn issue7665_failed_launch_removes_its_unchanged_provisional_runtime_when_the_session_moved() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let root = home.path().join("repo");
        std::fs::create_dir(&root).unwrap();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let provisional = |evidence: bool| {
            let mut session = gwt_agent::Session::new(&root, "main", gwt_agent::AgentId::Codex);
            session.save(&sessions).unwrap();
            let captured_session = session.clone();
            let path = gwt_agent::runtime_state_path(&sessions, &session.id);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let mut runtime = gwt_agent::SessionRuntimeState::new(gwt_agent::AgentStatus::Running);
            if evidence {
                runtime.child_pid = Some(std::process::id());
            }
            let bytes = serde_json::to_vec(&runtime).unwrap();
            std::fs::write(&path, &bytes).unwrap();
            // The Session changes after the launch captured its snapshot.
            session.agent_session_id = Some("moved-on".into());
            session.save(&sessions).unwrap();
            (captured_session, path, Ok(Some(bytes)))
        };

        let (captured, path, runtime) = provisional(false);
        let refusal = retire_unspawned_launch_runtime(&sessions, &captured, Some(&runtime));
        assert!(refusal.is_err(), "the moved Session is never rewritten");
        assert!(
            !path.exists(),
            "this launch's own unchanged provisional runtime is retired"
        );

        let (captured, path, runtime) = provisional(true);
        assert!(retire_unspawned_launch_runtime(&sessions, &captured, Some(&runtime)).is_err());
        assert!(path.exists(), "physical child evidence is never removed");
    }
    use crate::agent_capability::AgentCapabilityRegistry;

    fn run_fixture_owner(state: OwnerState, receiver: mpsc::Receiver<OwnerMessage>) {
        // These direct actor units install no lifetime producers. Complete the
        // same returned shutdown receipts after their actual actor has drained.
        for reply in state.run(receiver) {
            let _ = reply.send(());
        }
    }

    pub(super) fn unbound_fixture(root: &std::path::Path) -> (gwt_agent::Session, Pane) {
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let session = gwt_agent::Session::new(
            root,
            "main",
            gwt_agent::AgentId::Custom("owner-fixture".into()),
        );
        session.save(&sessions).unwrap();
        let pane = super::super::spawn_unbound_pane(
            "pane",
            SpawnConfig {
                command: "/bin/sh".into(),
                args: vec!["-c".into(), "read line".into()],
                cols: 80,
                rows: 24,
                env: Default::default(),
                remove_env: Vec::new(),
                cwd: Some(root.into()),
            },
            None,
            1,
            Some((&sessions, &session.id)),
            true,
        )
        .unwrap();
        (session, pane)
    }
    #[test]
    fn registry_projection_catches_up_when_a_refresh_met_a_busy_registry() {
        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        let (mut state, receiver, _handle) = owner_fixture(root.path());
        state.project_key = gwt_core::paths::project_scope_hash(root.path()).to_string();
        let snapshot = gwt_agent::Session::new(
            root.path(),
            "main",
            gwt_agent::AgentId::Custom("fixture".into()),
        );
        let id = format!("{}::pane", state.project_key);
        let registry = state.agent_registry.as_ref().unwrap().clone();
        let row = super::super::agent_dispatch::owned_process_window_state(
            root.path(),
            &id,
            Some(&snapshot),
            None,
            None,
            None,
        )
        .unwrap();
        super::super::agent_dispatch::publish_owned_process_window(
            &registry,
            root.path(),
            &id,
            None,
            row,
            &AtomicBool::new(true),
        )
        .map_err(|error| error.detail)
        .unwrap();
        let busy = registry.lock().unwrap();
        state.refresh_registry_projection();
        state.refresh_registry_projection();
        assert!(state.registry_projection.windows.is_empty());
        drop(busy);
        // test-hygiene: allow-wall-clock-deadline hang guard; the worker's message is the event waited for.
        let released = receiver.recv_timeout(gwt_core::deadline_budget::HANG_GUARD);
        let released = released.expect("the refresh is taken up again");
        assert!(matches!(released, OwnerMessage::RegistryReleased));
        state.registry_refresh_waiting = false;
        state.refresh_registry_projection();
        assert_eq!(state.registry_projection.windows.len(), 1);
        assert!(receiver.try_recv().is_err(), "one worker per busy spell");
    }

    #[tokio::test]
    async fn dispatch_close_without_writer_tears_down_runtime_and_drains_owner() {
        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        let (snapshot, pane) = unbound_fixture(root.path());
        let (mut state, receiver, handle) = owner_fixture(root.path());
        state.project_key = gwt_core::paths::project_scope_hash(root.path()).to_string();
        let id = format!("{}::pane", state.project_key);
        let registry = state.agent_registry.as_ref().unwrap().clone();
        let row = super::super::agent_dispatch::owned_process_window_state(
            root.path(),
            &id,
            Some(&snapshot),
            None,
            None,
            None,
        )
        .unwrap();
        super::super::agent_dispatch::publish_owned_process_window(
            &registry,
            root.path(),
            &id,
            None,
            row,
            &AtomicBool::new(true),
        )
        .map_err(|error| error.detail)
        .unwrap();
        state.refresh_registry_projection();
        state
            .install_pane(id.clone(), 1, pane, Arc::new(AtomicBool::new(true)))
            .unwrap();
        let pty = state.runtimes[&id].pty.clone();
        assert!(crate::session_finalizer::kill_and_reap(&pty, &id).unwrap());
        // Terminal status handling removes this entry before a later close.
        state.pty_writers.write().unwrap().remove(&id).unwrap();
        let caller = gwt_agent::Session::new(
            root.path(),
            "main",
            gwt_agent::AgentId::Custom("caller".into()),
        );
        caller.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
        let token = state.issuer.issue(root.path(), &caller.id).unwrap().token;
        let grant = state.issuer.grant_for_test(&token).unwrap();
        // The requester stays connected, so acceptance proceeds as before.
        state.clients.register_pane_for_test("origin".into());
        state.dispatch_agent_frontend(
            "origin".into(),
            grant,
            crate::agent_capability::AgentFrontendRequest::CloseWindow {
                id: id.clone(),
                request_id: None,
                responder: None,
            },
        );
        let mut completion = loop {
            match receiver
                // test-hygiene: allow-wall-clock-deadline Hang guard for the real dispatch completion, not an elapsed-time assertion.
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap()
            {
                OwnerMessage::AgentDispatchFinished(completion) => break completion,
                _ => continue,
            }
        };
        let close = completion.close.as_mut().expect("captured close");
        let result = close.result.clone();
        let accepted = close.accepted;
        let runtime = close.runtime.as_mut().unwrap();
        let joined = runtime.output_thread.is_none() && runtime.status_thread.is_none();
        // Keep the regression failure from leaving physical fixture workers behind.
        if !joined {
            close_runtime(&id, runtime, CloseCause::ExplicitClose).unwrap();
            close.result = Ok(());
        }
        state.agent_dispatch_finished(*completion);
        let drained = state.closing.is_empty() && state.retirements.is_empty();
        let actor = spawn_owner_worker(move || run_fixture_owner(state, receiver));
        // test-hygiene: allow-wall-clock-deadline Hang guard for actual owner drain.
        tokio::time::timeout(std::time::Duration::from_secs(10), handle.shutdown())
            .await
            .unwrap();
        actor.join().unwrap();
        assert!(accepted, "close must pass the normal authorization gates");
        assert!(
            result.is_ok(),
            "writer absence must not prevent teardown: {result:?}"
        );
        assert!(joined, "accepted close must join both runtime workers");
        assert!(drained, "accepted close must not leave deferred retirement");
    }

    pub(super) fn active_fixture(
        root: &std::path::Path,
        session: &gwt_agent::Session,
    ) -> ActiveAgentSession {
        ActiveAgentSession {
            window_id: "pane".into(),
            session_id: session.id.clone(),
            agent_id: "owner-fixture".into(),
            branch_name: "main".into(),
            display_name: "fixture".into(),
            worktree_path: root.into(),
            agent_project_root: root.to_string_lossy().into_owned(),
            runtime_target: gwt_agent::LaunchRuntimeTarget::Host,
            tab_id: "project".into(),
        }
    }
    fn set_fixture_incarnation(session: &gwt_agent::Session, incarnation: u64) {
        let path = gwt_agent::runtime_state_path(&gwt_core::paths::gwt_sessions_dir(), &session.id);
        let mut runtime = gwt_agent::SessionRuntimeState::load(&path).unwrap();
        runtime.runtime_incarnation = Some(incarnation);
        runtime.save(&path).unwrap();
    }
    fn request(command: OwnerCommand) -> OwnerRequest {
        OwnerRequest {
            project_key: "0123456789abcdef".into(),
            command,
        }
    }

    fn issue6682_request(
        choice: gwt_core::project_execution_policy::Choice,
    ) -> gwt_core::project_execution_policy::ChoiceRequest {
        gwt_core::project_execution_policy::ChoiceRequest {
            operation_id: uuid::Uuid::new_v4().to_string(),
            expected_revision: 0,
            generation: 7,
            choice,
            consent_source_id: uuid::Uuid::new_v4().to_string(),
            actor: "browser:fixture".into(),
            authorized_work_lineage: Vec::new(),
        }
    }

    fn issue6682_accept_choice(
        root: &Path,
        request: &gwt_core::project_execution_policy::ChoiceRequest,
    ) {
        use crate::project_execution_policy::{
            AcceptedCloseIntent, ActualViewReceipt, RuntimeObservation,
        };
        let receipt = ActualViewReceipt {
            receipt_id: uuid::Uuid::new_v4().to_string(),
            accepted_at: gwt_core::timestamp::UtcTimestamp::now(),
            admitted_policy_revision: gwt_core::project_execution_policy::load(root)
                .map_or(0, |policy| policy.revision),
        };
        crate::project_execution_policy::write_observation(
            root,
            &RuntimeObservation {
                schema_version: 1,
                project_key: gwt_core::paths::resolve_project_scope(root)
                    .hash
                    .to_string(),
                project_root: root.into(),
                generation: 7,
                host_pid: std::process::id(),
                host_started_at: crate::process::host_process_start_time(std::process::id())
                    .unwrap(),
                view_set_revision: 3,
                views: std::collections::BTreeMap::from([("actual-view".into(), receipt.clone())]),
                last_open_receipt: Some(receipt),
                close_intents: std::collections::BTreeMap::from([(
                    request.operation_id.clone(),
                    AcceptedCloseIntent {
                        request: request.clone(),
                        view_set_revision: 3,
                        policy_corruption_digest:
                            crate::project_execution_policy::policy_corruption_digest(root),
                    },
                )]),
                observed_at: gwt_core::timestamp::UtcTimestamp::now(),
            },
        )
        .unwrap();
    }

    #[test]
    fn issue6682_owner_requires_exact_accepted_choice_and_current_view_revision() {
        use gwt_core::project_execution_policy::{self as store, Choice};
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let (mut state, _, _) = owner_fixture(&root);
        state.project_key = gwt_core::paths::resolve_project_scope(&root)
            .hash
            .to_string();
        let request = issue6682_request(Choice::Continue);
        assert!(state
            .choose_project_execution(request.clone(), None, Some(3))
            .is_err());
        issue6682_accept_choice(&root, &request);
        let mut foreign = request.clone();
        foreign.actor = "browser:another-client".into();
        assert!(state
            .choose_project_execution(foreign, None, Some(3))
            .is_err());
        assert!(state
            .choose_project_execution(request.clone(), None, Some(2))
            .is_err());
        assert_eq!(store::load(&root).unwrap().revision, 0);
        state.pending.insert("accepted-launch".into(), 1);
        assert!(state
            .choose_project_execution(request.clone(), None, Some(3))
            .is_err());
        assert!(state.pending.contains_key("accepted-launch"));
        state.pending.clear();
        assert!(state
            .choose_project_execution(request.clone(), None, Some(3))
            .is_ok());
        let policy = store::load(&root).unwrap();
        assert_eq!(policy.revision, 1);
        assert_eq!(policy.choice, Some(Choice::Continue));
        state.pending.insert("accepted-after-choice".into(), 2);
        assert!(
            state
                .choose_project_execution(request, None, Some(3))
                .is_ok(),
            "lost ACK reconciliation returns one receipt"
        );
        assert_eq!(store::load(&root).unwrap().revision, 1);
        assert!(state.pending.contains_key("accepted-after-choice"));
    }

    #[test]
    fn issue6682_stop_waits_for_admitted_producers_and_retains_unknown_cleanup() {
        use gwt_core::project_execution_policy::{self as store, Choice, EffectState};
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let (mut state, _, _) = owner_fixture(&root);
        state.project_key = gwt_core::paths::resolve_project_scope(&root)
            .hash
            .to_string();
        let request = issue6682_request(Choice::Stop);
        issue6682_accept_choice(&root, &request);
        state.pending.insert("admitted-before-stop".into(), 1);
        let first = state
            .choose_project_execution(request.clone(), None, Some(3))
            .unwrap();
        assert_eq!(first["status"]["effective_state"], "stopping");
        state
            .choose_project_execution(request.clone(), None, Some(3))
            .unwrap();
        assert_eq!(store::load(&root).unwrap().revision, 1);
        state.retirements.insert(("failed-cleanup".into(), 1), None);
        state.reconcile_project_execution_stop();
        assert_eq!(
            store::load(&root)
                .unwrap()
                .last_operation()
                .unwrap()
                .effect_state,
            EffectState::Unknown
        );
        assert_eq!(
            state.project_execution_status(None).effective_state,
            "unknown"
        );
        state.pending.clear();
        state.retirements.clear();
        state.reconcile_project_execution_stop();
        assert_eq!(
            state.project_execution_status(None).effective_state,
            "stopped"
        );
        state.closing.insert(
            "reopened-view-drain".into(),
            ClosingRuntime {
                incarnation: 2,
                pm_worktree: false,
                held_exit: Vec::new(),
                may_return: false,
                held_results: Vec::new(),
            },
        );
        let status = state.project_execution_status(None);
        assert_eq!(status.effective_state, "stopping");
        assert_eq!(status.start_reason, "drain_pending");
        state.closing.clear();
        assert_eq!(
            state.project_execution_status(None).effective_state,
            "stopped"
        );
    }

    #[test]
    fn confirmed_exit_rejects_late_running_without_blocking_live_recovery() {
        use crate::WindowState::{Error, Running};

        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let (mut state, _receiver, _handle) = owner_fixture(temp.path());
        let (_, pane) = unbound_fixture(temp.path());
        state
            .install_pane("pane".into(), 1, pane, Arc::new(AtomicBool::new(true)))
            .unwrap();
        let pty = state.runtimes["pane"].pty.clone();

        state.owner_status_event("pane".into(), 1, Error, Some("read error".into()), false);
        state.owner_status_event("pane".into(), 1, Running, None, false);
        assert_eq!(OwnerState::runtime_status(&state.runtimes["pane"]), Running);

        pty.kill().unwrap();
        pty.wait().unwrap();
        state.runtimes["pane"]
            .pane
            .lock()
            .unwrap()
            .check_status()
            .unwrap();
        state.owner_status_event("pane".into(), 1, Error, Some("physical exit".into()), false);
        let mut events = state.events.subscribe();

        // The reader copied Running before the independent exit worker ran,
        // but its delivery reaches the owner after physical exit was recorded.
        state.owner_status_event("pane".into(), 1, Running, None, false);
        let retained = &state.runtimes["pane"];
        assert_eq!(OwnerState::runtime_status(retained), Error);
        assert!(Arc::ptr_eq(&retained.pty, &pty));
        assert_eq!(retained.detail.as_deref(), Some("physical exit"));
        assert!(matches!(
            events.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
    }

    #[test]
    fn issue6682_owner_status_excludes_naturally_exited_retained_runtime() {
        use gwt_core::project_execution_policy::Choice;
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let (mut state, _, _) = owner_fixture(&root);
        let request = issue6682_request(Choice::Continue);
        issue6682_accept_choice(&root, &request);
        state
            .choose_project_execution(request, None, Some(3))
            .unwrap();
        let (_, pane) = unbound_fixture(&root);
        state
            .install_pane("retained".into(), 1, pane, Arc::new(AtomicBool::new(true)))
            .unwrap();
        assert_eq!(
            state.project_execution_status(None).effective_state,
            "running"
        );
        let pty = state.runtimes["retained"].pty.clone();
        pty.write_input(b"done\n").unwrap();
        pty.wait().unwrap();
        assert!(
            !pty.tree_exit_confirmed(),
            "natural exit is distinct from a tree teardown"
        );
        assert_eq!(state.runtimes.len(), 1, "the recovery pane is retained");
        let status = state.project_execution_status(None);
        assert_eq!(status.effective_state, "waiting");
        assert_eq!(status.start_reason, "user_continue");
    }

    /// AC-069 of SPEC core/agent-interruption-lifecycle: what the person
    /// stopped with the project was not cut off by the end of gwt.
    #[test]
    fn stopping_a_project_leaves_no_agent_at_work() {
        use crate::WindowProcessStatus as Status;
        use gwt_core::project_execution_policy::Choice;
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let rows = [("works", Status::Running), ("waits", Status::Waiting)].map(|(id, status)| {
            serde_json::json!({
                "id": id, "title": id, "preset": "agent", "session_id": id, "status": status,
                "geometry": {"x": 0.0, "y": 0.0, "width": 600.0, "height": 400.0}, "z_index": 1,
            })
        });
        let path = crate::persistence::workspace_state_path(&root);
        let rows = serde_json::json!({"windows": rows, "next_z_index": 3});
        let rows = serde_json::from_value(rows).unwrap();
        crate::persistence::save_workspace_state(&path, &rows).unwrap();
        let (mut state, _, _) = owner_fixture(&root);
        state.project_key = gwt_core::paths::resolve_project_scope(&root)
            .hash
            .to_string();
        let registry = state.agent_registry.clone().unwrap();
        super::super::go_on::remember_who_worked(&root, &registry);
        registry.lock().unwrap().replace_rows(rows);
        let request = issue6682_request(Choice::Stop);
        issue6682_accept_choice(&root, &request);
        state
            .choose_project_execution(request, None, Some(3))
            .unwrap();
        let saved = crate::load_workspace_state(&path).unwrap();
        let statuses = saved.windows.iter().map(|row| row.status);
        assert_eq!(
            statuses.collect::<Vec<_>>(),
            [Status::Stopped, Status::Waiting]
        );
        let left = registry.lock().unwrap().take_worked_at_end("works");
        assert_eq!(left, None);
    }

    #[test]
    fn issue6682_choice_failure_before_save_keeps_exact_intent_retryable() {
        use gwt_core::project_execution_policy::{self as store, Choice};
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let (mut state, _, _) = owner_fixture(&root);
        state.project_key = gwt_core::paths::resolve_project_scope(&root)
            .hash
            .to_string();
        let request = issue6682_request(Choice::Stop);
        issue6682_accept_choice(&root, &request);
        std::fs::create_dir(store::policy_path(&root)).unwrap();
        assert!(state
            .choose_project_execution(request.clone(), None, Some(3))
            .is_err());
        assert!(crate::project_execution_policy::observation(&root)
            .unwrap()
            .unwrap()
            .close_intents
            .contains_key(&request.operation_id));
        assert!(state.closing.is_empty());
        std::fs::remove_dir(store::policy_path(&root)).unwrap();
        assert!(state
            .choose_project_execution(request, None, Some(3))
            .is_ok());
        assert_eq!(store::load(&root).unwrap().revision, 1);
    }

    #[test]
    fn issue6682_restarted_owner_cannot_confirm_an_unobserved_stop() {
        use gwt_core::project_execution_policy::{self as store, Choice, EffectState};
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let (mut original, _, _) = owner_fixture(&root);
        original.project_key = gwt_core::paths::resolve_project_scope(&root)
            .hash
            .to_string();
        let request = issue6682_request(Choice::Stop);
        issue6682_accept_choice(&root, &request);
        original.pending.insert("producer-before-crash".into(), 1);
        original
            .choose_project_execution(request, None, Some(3))
            .unwrap();
        let (mut restarted, _, _) = owner_fixture(&root);
        restarted.reconcile_project_execution_stop();
        assert_eq!(
            store::load(&root)
                .unwrap()
                .last_operation()
                .unwrap()
                .effect_state,
            EffectState::Unknown
        );
        assert_eq!(
            restarted.project_execution_status(None).effective_state,
            "unknown"
        );
    }

    #[test]
    fn issue6682_continue_keeps_queued_work_between_generations_and_expires_when_done() {
        use gwt_core::project_execution_policy::Choice;
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let (mut state, _, _) = owner_fixture(&root);
        state.project_key = gwt_core::paths::resolve_project_scope(&root)
            .hash
            .to_string();
        let request = issue6682_request(Choice::Continue);
        issue6682_accept_choice(&root, &request);
        let path = crate::scheduler_prefs_path_for_repo_path(&root);
        let mut monitor = crate::SchedulerState::new(crate::SchedulerConfig::default());
        monitor.terminal_queue_push(&[100], "operator", "2026-11-03T00:00:00Z");
        crate::save_scheduler_prefs(&path, &monitor.prefs()).unwrap();
        state
            .choose_project_execution(request, None, Some(3))
            .unwrap();
        assert!(
            state.has_unfinished_project_continue(),
            "queue intent survives a quiet gap without a PTY"
        );
        monitor.terminal_queue_remove(&[100], "2026-11-03T00:00:00Z");
        crate::save_scheduler_prefs(&path, &monitor.prefs()).unwrap();
        assert!(
            !state.has_unfinished_project_continue(),
            "Continue must not permanently promote an idle daemon"
        );
    }

    #[test]
    fn issue6682_detached_continue_owner_exits_after_queue_finishes_without_more_ipc() {
        use gwt_core::project_execution_policy::Choice;
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let (mut state, receiver, handle) = owner_fixture(&root);
        state.project_key = gwt_core::paths::resolve_project_scope(&root)
            .hash
            .to_string();
        let request = issue6682_request(Choice::Continue);
        issue6682_accept_choice(&root, &request);
        let path = crate::scheduler_prefs_path_for_repo_path(&root);
        let mut monitor = crate::SchedulerState::new(crate::SchedulerConfig::default());
        monitor.terminal_queue_push(&[100], "operator", "2026-11-03T00:00:00Z");
        crate::save_scheduler_prefs(&path, &monitor.prefs()).unwrap();
        state
            .choose_project_execution(request, None, Some(3))
            .unwrap();
        state.gui_presence = GuiPresence::new(
            gwt_core::daemon::DaemonStartIntent::GuiManaged,
            // test-hygiene: allow-wall-clock-deadline Seed an already expired GUI grace; completion is observed through actor events, not elapsed timing.
            std::time::Instant::now() - std::time::Duration::from_secs(60),
        );
        let (ready, waiting) = mpsc::channel();
        let (resume, resumed) = mpsc::channel();
        state.test_continue_before_receive = Some((ready, resumed));
        let (done, completed) = mpsc::channel();
        let owner_home = temp.path().join("home");
        let actor = std::thread::spawn(move || {
            let _home = gwt_core::test_support::ScopedGwtHome::set(owner_home);
            run_fixture_owner(state, receiver);
            let _ = done.send(());
        });
        gwt_core::test_support::recv_event(&waiting, "owner before-receive checkpoint");
        monitor.terminal_queue_remove(&[100], "2026-11-03T00:00:00Z");
        crate::save_scheduler_prefs(&path, &monitor.prefs()).unwrap();
        resume.send(()).unwrap();
        // test-hygiene: allow-wall-clock-deadline Observe actual actor completion after a durable queue change without sending another owner message.
        let exited = completed.recv_timeout(std::time::Duration::from_secs(5));
        if exited.is_err() {
            // Only failure cleanup may wake the actor; it cannot satisfy the assertion.
            handle.stop();
        }
        actor.join().unwrap();
        assert!(
            exited.is_ok(),
            "completed Continue work must release the detached owner without another IPC request"
        );
    }

    #[tokio::test]
    async fn issue6682_unreadable_policy_preserves_admitted_runtime_without_cold_admission() {
        use gwt_core::project_execution_policy::{self as store, Choice};
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let (mut state, receiver, handle) = owner_fixture(&root);
        state.project_key = gwt_core::paths::resolve_project_scope(&root)
            .hash
            .to_string();
        let (_, pane) = unbound_fixture(&root);
        state
            .install_pane("pane".into(), 1, pane, Arc::new(AtomicBool::new(true)))
            .unwrap();
        let request = issue6682_request(Choice::Continue);
        issue6682_accept_choice(&root, &request);
        state
            .choose_project_execution(request, None, Some(3))
            .unwrap();
        std::fs::write(store::policy_path(&root), b"broken policy").unwrap();
        let retained = state.has_unfinished_project_continue();
        let (empty, _, _) = owner_fixture(&root);
        let retained_empty = empty.has_unfinished_project_continue();
        let admission = crate::project_execution_policy::admission_without_actual_view(
            &root,
            &["issue:unrelated".into()],
        );
        let owner_home = temp.path().join("home");
        let actor = std::thread::spawn(move || {
            let _home = gwt_core::test_support::ScopedGwtHome::set(owner_home);
            run_fixture_owner(state, receiver);
        });
        handle.shutdown().await;
        actor.join().unwrap();
        assert!(
            admission.is_err(),
            "unreadable policy cannot grant cold admission"
        );
        assert!(
            !retained_empty,
            "an empty corrupt policy cannot make an owner resident"
        );
        assert!(
            retained,
            "unreadable policy is Unknown and must preserve already admitted live work"
        );
    }

    #[test]
    fn issue6682_continue_cannot_override_an_unfinished_stop_but_old_receipt_replays() {
        use gwt_core::project_execution_policy::{self as store, Choice};
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let (mut state, _, _) = owner_fixture(&root);
        state.project_key = gwt_core::paths::resolve_project_scope(&root)
            .hash
            .to_string();
        let original = issue6682_request(Choice::Continue);
        issue6682_accept_choice(&root, &original);
        state
            .choose_project_execution(original.clone(), None, Some(3))
            .unwrap();
        let mut stop = issue6682_request(Choice::Stop);
        stop.expected_revision = 1;
        issue6682_accept_choice(&root, &stop);
        state.pending.insert("admitted-producer".into(), 1);
        state.choose_project_execution(stop, None, Some(3)).unwrap();
        let replay = state
            .choose_project_execution(original, None, Some(3))
            .unwrap();
        assert_eq!(replay["status"]["effective_state"], "stopping");
        let mut fresh = issue6682_request(Choice::Continue);
        fresh.expected_revision = 2;
        issue6682_accept_choice(&root, &fresh);
        assert!(state
            .choose_project_execution(fresh.clone(), None, Some(3))
            .is_err());
        assert_eq!(store::load(&root).unwrap().choice, Some(Choice::Stop));
        assert_eq!(store::load(&root).unwrap().revision, 2);
        state.pending.clear();
        state.reconcile_project_execution_stop();
        issue6682_accept_choice(&root, &fresh);
        assert!(state.choose_project_execution(fresh, None, Some(3)).is_ok());
        assert_eq!(store::load(&root).unwrap().choice, Some(Choice::Continue));
    }

    #[test]
    fn issue6682_corrupt_policy_recovers_only_with_an_exact_explicit_choice_readset() {
        use gwt_core::project_execution_policy::{self as store, Choice};
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let (mut state, _, _) = owner_fixture(&root);
        state.project_key = gwt_core::paths::resolve_project_scope(&root)
            .hash
            .to_string();
        let path = store::policy_path(&root);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let corrupt = b"{ interrupted policy";
        std::fs::write(&path, corrupt).unwrap();
        assert!(crate::project_execution_policy::admission(&root, &["issue:100".into()]).is_err());
        let request = issue6682_request(Choice::Continue);
        assert!(state
            .choose_project_execution(request.clone(), None, Some(3))
            .is_err());
        assert_eq!(std::fs::read(&path).unwrap(), corrupt);
        issue6682_accept_choice(&root, &request);
        state
            .choose_project_execution(request, None, Some(3))
            .unwrap();
        assert_eq!(store::load(&root).unwrap().choice, Some(Choice::Continue));
        let digest = gwt_core::pm_authorization::digest(corrupt);
        assert_eq!(
            std::fs::read(
                path.parent()
                    .unwrap()
                    .join(format!("project-window-policy.corrupt-{digest}.json"))
            )
            .unwrap(),
            corrupt
        );
    }

    #[tokio::test]
    async fn issue6682_migration_continue_preserves_actual_live_work_without_granting_saved_only_cold_start(
    ) {
        use gwt_core::project_execution_policy::{self as store, Choice};
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let (mut state, receiver, handle) = owner_fixture(&root);
        state.project_key = gwt_core::paths::resolve_project_scope(&root)
            .hash
            .to_string();
        let key = state.project_key.clone();
        let request = issue6682_request(Choice::Continue);
        issue6682_accept_choice(&root, &request);
        let mut observed = crate::project_execution_policy::observation(&root)
            .unwrap()
            .unwrap();
        observed.views.clear();
        observed.last_open_receipt = None;
        crate::project_execution_policy::write_observation(&root, &observed).unwrap();
        let (session, pane) = unbound_fixture(&root);
        assert!(
            state
                .choose_project_execution(request.clone(), None, Some(3))
                .is_err(),
            "saved Session presence alone cannot grant Continue to a cold project"
        );
        assert_eq!(store::load(&root).unwrap().revision, 0);
        state
            .install_pane(
                "previously-admitted-live-pane".into(),
                1,
                pane,
                Arc::new(AtomicBool::new(true)),
            )
            .unwrap();
        assert!(
            state
                .choose_project_execution(request, None, Some(3))
                .is_ok(),
            "explicit migration choice must preserve actually observed old live Work"
        );
        assert_eq!(store::load(&root).unwrap().choice, Some(Choice::Continue));
        assert!(gwt_agent::Session::load(
            &gwt_core::paths::gwt_sessions_dir().join(format!("{}.toml", session.id))
        )
        .is_ok());
        let actor = std::thread::spawn(move || run_fixture_owner(state, receiver));
        let health = handle
            .request(OwnerRequest {
                project_key: key,
                command: OwnerCommand::Health,
            })
            .await
            .unwrap();
        assert_eq!(health["panes"], 1);
        handle.shutdown().await;
        actor.join().unwrap();
    }

    #[tokio::test]
    async fn issue6682_stop_confirms_only_after_real_pty_drain_and_preserves_saved_session() {
        use gwt_core::project_execution_policy::{self as store, Choice};
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let (mut state, receiver, handle) = owner_fixture(&root);
        state.project_key = gwt_core::paths::resolve_project_scope(&root)
            .hash
            .to_string();
        let key = state.project_key.clone();
        let (session, pane) = unbound_fixture(&root);
        let session_path = gwt_core::paths::gwt_sessions_dir().join(format!("{}.toml", session.id));
        let saved = std::fs::read(&session_path).unwrap();
        state
            .install_pane("pane".into(), 1, pane, Arc::new(AtomicBool::new(true)))
            .unwrap();
        let request = issue6682_request(Choice::Stop);
        issue6682_accept_choice(&root, &request);
        let result = state
            .choose_project_execution(request.clone(), None, Some(3))
            .unwrap();
        assert_eq!(result["status"]["effective_state"], "stopping");
        assert_eq!(state.closing.len(), 1);
        state
            .choose_project_execution(request.clone(), None, Some(3))
            .unwrap();
        assert_eq!(
            state.closing.len(),
            1,
            "an ACK replay never submits a second stop"
        );
        let owner_home = gwt_core::test_support::gwt_home_override().expect("isolated owner home");
        let actor = std::thread::spawn(move || {
            let _home = gwt_core::test_support::ScopedGwtHome::set(owner_home);
            run_fixture_owner(state, receiver)
        });
        let mut last_status = serde_json::Value::Null;
        // test-hygiene: allow-wall-clock-deadline Bounds observation of the real PTY tree drain, without asserting scheduling order.
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                let status = handle
                    .request(OwnerRequest {
                        project_key: key.clone(),
                        command: OwnerCommand::ProjectExecutionStatus {
                            operation_id: Some(request.operation_id.clone()),
                        },
                    })
                    .await
                    .unwrap();
                if status["effective_state"] == "stopped" {
                    break;
                }
                assert_ne!(
                    status["effective_state"], "unknown",
                    "drain status: {status}"
                );
                last_status = status;
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("real PTY drain confirmation: {last_status}"));
        assert_eq!(store::load(&root).unwrap().revision, 1);
        assert_eq!(
            std::fs::read(session_path).unwrap(),
            saved,
            "a project Stop preserves saved session/history data"
        );
        handle.shutdown().await;
        actor.join().unwrap();
    }

    #[tokio::test]
    async fn shared_registry_initialization_recovers_on_the_same_owner_before_admission() {
        use futures_util::FutureExt as _;

        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let root = home.path().join("repo");
        std::fs::create_dir(&root).unwrap();
        let project_key = gwt_core::paths::project_scope_hash(&root).to_string();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let mut session = gwt_agent::Session::new(&root, "main", gwt_agent::AgentId::Codex);
        session.agent_name = Some("Retained Cedar".into());
        session.update_status(gwt_agent::AgentStatus::Stopped);
        session.save(&sessions).unwrap();
        let session_path = sessions.join(format!("{}.toml", session.id));
        let original_session = std::fs::read(&session_path).unwrap();
        let mut registry =
            crate::WindowRegistry::from_persisted(crate::persistence::empty_workspace_state());
        let row = registry.add_window(crate::preset::WindowPreset::Agent);
        registry.set_session_id(&row.id, Some(session.id.clone()));
        let workspace_path = crate::persistence::workspace_state_path(&root);
        crate::persistence::save_workspace_state_durable(
            &workspace_path,
            &registry.persistable_state(),
        )
        .unwrap();
        let original_workspace = std::fs::read(&workspace_path).unwrap();
        super::super::test_support::seed_actual_project_view(&root).unwrap();
        let registry_path = crate::agent_registry::path();
        std::fs::create_dir_all(registry_path.parent().unwrap()).unwrap();
        std::fs::write(&registry_path, b"{").unwrap();
        let owner = OwnerState::start(
            root.clone(),
            project_key.clone(),
            ClientHub::default(),
            AgentCapabilityIssuer::new(
                "http://127.0.0.1/hook".into(),
                "ws://127.0.0.1/pane".into(),
                "ws://127.0.0.1/pane".into(),
                AgentCapabilityRegistry::default(),
            ),
            "shared-registry-preflight".into(),
            gwt_core::daemon::DaemonStartIntent::Standalone,
        );
        let request = |command| OwnerRequest {
            project_key: project_key.clone(),
            command,
        };
        let verified =
            std::panic::AssertUnwindSafe(async {
                let health = owner.request(request(OwnerCommand::Health)).await.unwrap();
                assert_eq!(health["reconciliation_required"], true);
                assert!(health["agent_registry_initialization_error"]
                    .as_str()
                    .is_some_and(
                        |error| error.contains("Shared Agent registry initialization failed")
                    ));
                assert_eq!(std::fs::read(&session_path).unwrap(), original_session);
                assert_eq!(std::fs::read(&workspace_path).unwrap(), original_workspace);
                let config = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex).build();
                let refused = owner
                    .request(request(OwnerCommand::LaunchAgent {
                        id: format!("{project_key}::not-admitted"),
                        operation_id: "registry-not-admitted".into(),
                        tab_id: project_key.clone(),
                        config: Box::new(config),
                        metadata: Box::default(),
                        cols: 80,
                        rows: 24,
                    }))
                    .await;
                assert!(refused.is_err_and(|error| {
                    error.contains("Shared Agent registry initialization failed")
                }));
                let panes = owner
                    .request(request(OwnerCommand::ListPanes))
                    .await
                    .unwrap();
                assert_eq!(panes["panes"], json!([]));
                assert_eq!(panes["pending"], json!([]));
                assert_eq!(std::fs::read(&registry_path).unwrap(), b"{");

                // External correction makes the original owner retryable; no actor
                // or daemon replacement is needed to resume its skipped startup.
                std::fs::remove_file(&registry_path).unwrap();
                let ready = owner.request(request(OwnerCommand::Health)).await.unwrap();
                assert_eq!(ready["reconciliation_required"], false);
                assert!(ready["agent_registry_initialization_error"].is_null());
                assert_eq!(
                    crate::agent_registry::status(None).unwrap().phase,
                    crate::agent_registry::RegistryPhase::Active
                );
                let panes = owner
                    .request(request(OwnerCommand::ListPanes))
                    .await
                    .unwrap();
                let retained = panes["canonical_rows"]["windows"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|window| window["id"] == row.id)
                    .unwrap();
                assert_eq!(retained["agent_name"], "Retained Cedar");

                // A ready owner must not rerun startup backfill on later health reads.
                let ready_workspace = std::fs::read(&workspace_path).unwrap();
                session.agent_name = Some("External later name".into());
                session.save(&sessions).unwrap();
                let ready = owner.request(request(OwnerCommand::Health)).await.unwrap();
                assert_eq!(ready["reconciliation_required"], false);
                assert_eq!(std::fs::read(&workspace_path).unwrap(), ready_workspace);
            })
            .catch_unwind()
            .await;
        owner.shutdown().await;
        if let Err(panic) = verified {
            std::panic::resume_unwind(panic);
        }
    }

    #[tokio::test]
    async fn permission_audit_replays_unknown_ack_without_launching_or_trusting_a_claimed_decision()
    {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        for args in [
            vec!["init", "-q", "-b", "work/issue-4544"],
            vec![
                "remote",
                "add",
                "origin",
                "https://example.invalid/audit/project.git",
            ],
        ] {
            assert!(gwt_core::process::hidden_command("git")
                .current_dir(&root)
                .args(args)
                .status()
                .unwrap()
                .success());
        }
        let project_key = gwt_core::paths::project_scope_hash(&root).to_string();
        let (mut state, receiver, handle) = owner_fixture(&root);
        state.project_key = project_key.clone();
        let home = temp.path().to_path_buf();
        let actor = thread::spawn(move || {
            let _home = gwt_core::test_support::ScopedGwtHome::set(home);
            run_fixture_owner(state, receiver);
        });
        let mut config = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::OpenClaw)
            .working_dir(&root)
            .branch("work/issue-4544")
            .linked_issue_number(4544)
            .build();
        // A caller's supported verdict cannot change the actual provider mapping.
        config.permission_decision = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex)
            .build()
            .permission_decision;
        let operation = uuid::Uuid::new_v4().to_string();
        let audit = |operation_id: String, config: gwt_agent::LaunchConfig| OwnerRequest {
            project_key: project_key.clone(),
            command: OwnerCommand::CheckLaunchPermission {
                operation_id,
                config: Box::new(config),
            },
        };
        let (reply, unknown_ack) = oneshot::channel();
        handle
            .sender
            .send(OwnerMessage::Request(
                audit(operation.clone(), config.clone()),
                reply,
            ))
            .unwrap();
        // Lose only this audit's reply; its actual accepted worker still finishes.
        drop(unknown_ack);
        let replay = handle
            .request(audit(operation.clone(), config.clone()))
            .await
            .unwrap();
        assert_eq!(replay["blocked"], true);
        let record = crate::cli::permission_readiness::load(&root)
            .unwrap()
            .unwrap();
        assert_eq!(record.provider, "openclaw");
        assert_eq!(record.session_id, format!("permission-check:{operation}"));
        assert_eq!(replay["record"], serde_json::to_value(&record).unwrap());
        let mut changed = config.clone();
        changed.args.push("changed immutable request".into());
        assert!(handle
            .request(audit(operation, changed))
            .await
            .unwrap_err()
            .contains("operation changed"));
        let mut wrong_owner = config.clone();
        wrong_owner.linked_issue_number = Some(4545);
        assert!(handle
            .request(audit(uuid::Uuid::new_v4().to_string(), wrong_owner))
            .await
            .unwrap_err()
            .contains("owner changed"));
        let foreign = tempfile::tempdir().unwrap();
        let mut wrong_project = config.clone();
        wrong_project.working_dir = Some(foreign.path().into());
        assert!(handle
            .request(audit(uuid::Uuid::new_v4().to_string(), wrong_project))
            .await
            .unwrap_err()
            .contains("another project"));
        let mut wrong_envelope = audit(uuid::Uuid::new_v4().to_string(), config.clone());
        wrong_envelope.project_key = "another project".into();
        assert!(handle
            .request(wrong_envelope)
            .await
            .unwrap_err()
            .contains("project key mismatch"));
        let mut allowed = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex)
            .working_dir(&root)
            .branch("work/issue-4544")
            .linked_issue_number(4544)
            .build();
        // A stale refusal cannot force the audit to launch, or invent a new block.
        allowed.permission_decision =
            gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::OpenClaw)
                .linked_issue_number(4544)
                .build()
                .permission_decision;
        for allowed in [
            allowed,
            {
                let mut review = config.clone();
                review.suppress_execution_control = true;
                review
            },
            {
                let mut continuation = config;
                continuation.session_mode = gwt_agent::SessionMode::Resume;
                continuation
            },
        ] {
            let checked = handle
                .request(audit(uuid::Uuid::new_v4().to_string(), allowed))
                .await
                .unwrap();
            assert_eq!(checked["blocked"], false);
            assert!(checked["record"].is_null());
        }
        let health = handle
            .request(OwnerRequest {
                project_key: project_key.clone(),
                command: OwnerCommand::Health,
            })
            .await
            .unwrap();
        assert_eq!(health["panes"], 0);
        assert_eq!(health["test_pty_writers"], 0);
        let inventory = handle
            .request(OwnerRequest {
                project_key,
                command: OwnerCommand::ListPanes,
            })
            .await
            .unwrap();
        assert!(inventory["panes"].as_array().unwrap().is_empty());
        assert!(inventory["pending"].as_array().unwrap().is_empty());
        assert!(inventory["canonical_rows"]["windows"]
            .as_array()
            .unwrap()
            .is_empty());
        assert!(gwt_agent::Session::load(
            &gwt_core::paths::gwt_sessions_dir().join(format!("{}.toml", record.session_id))
        )
        .is_err());
        handle.shutdown().await;
        actor.join().unwrap();
    }

    /// The error of the turn before is still on the screen when the next one
    /// stops at the same error, so nothing new would tell why the agent waits,
    /// and signing in again would not start it.
    #[tokio::test]
    async fn an_agent_that_stops_twice_at_the_same_error_still_says_why() {
        use crate::WindowState::{Idle, Running, Waiting};
        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        let (snapshot, pane) = unbound_fixture(root.path());
        let (mut state, receiver, handle) = owner_fixture(root.path());
        let id = "pane".to_string();
        state
            .install_pane(id.clone(), 1, pane, Arc::new(AtomicBool::new(true)))
            .unwrap();
        let mut active = active_fixture(root.path(), &snapshot);
        active.agent_id = "claude".into();
        let mut snapshot = snapshot;
        snapshot.agent_id = gwt_agent::AgentId::ClaudeCode;
        let current = state.runtimes[&id].current.clone();
        state.runtimes.get_mut(&id).unwrap().agent = Some(AgentRuntimeRecord {
            feedback: None,
            monitor_owner: None,
            monitor_terminal_failure: None,
            monitor_answer_inflight: false,
            binding_repair_inflight: false,
            monitor_source: None,
            monitor_ack_replies: Vec::new(),
            monitor_adopt_claim: false,
            monitor_commit_inflight: false,
            monitor_ready: false,
            monitor_retry_at: None,
            monitor_startup_reported: false,
            monitor_startup_at: None,
            current,
            active,
            snapshot: snapshot.clone(),
            capability_token: None,
            issuer: state.issuer.clone(),
            pending_fresh: None,
            pending_fresh_activation_poll_at: None,
            pending_continue: None,
            purpose_title: None,
            readiness_deadline: None,
        });
        let look = |state: &mut OwnerState, screen: &str| {
            state.observe_owner_screen_policy(
                &id,
                gwt_core::timestamp::UtcTimestamp::now(),
                std::time::Instant::now(),
                Some(screen.into()),
            );
            let runtime = &state.runtimes[&id];
            (OwnerState::runtime_status(runtime), runtime.detail.clone())
        };
        let tell = |state: &mut OwnerState, source: &str, status: &str, tool: Option<&str>| {
            state.handle_transport_event(TransportEvent::RuntimeHook(crate::RuntimeHookEvent {
                kind: crate::RuntimeHookEventKind::RuntimeState,
                source_event: Some(source.into()),
                gwt_session_id: Some(snapshot.id.clone()),
                continuation_readiness_nonce: None,
                native_prompt_id: None,
                turn_failure: None,
                agent_session_id: None,
                project_root: Some(root.path().display().to_string()),
                branch: None,
                status: Some(status.into()),
                tool_name: tool.map(str::to_string),
                message: None,
                occurred_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
            }));
        };
        let hook = |state: &mut OwnerState, source: &str, status: &str| {
            tell(state, source, status, None);
        };
        let signed_out = "● Please run /login · API Error: 401 OAuth token has expired.\n";
        let why = Some(crate::scheduler::provider_reauthentication_required_message("claude"));
        hook(&mut state, "UserPromptSubmit", "Running");
        assert_eq!(look(&mut state, signed_out), (Waiting, why.clone()));
        hook(&mut state, "UserPromptSubmit", "Running");
        assert_eq!(look(&mut state, signed_out), (Waiting, why.clone()));
        // It went on, and what it said is too short to move the error away.
        let went_on = format!("{signed_out}● Done.\n");
        for (source, status, is) in [
            ("PreToolUse", "Running", Running),
            ("Stop", "Idle", Idle),
            ("UserPromptSubmit", "Running", Running),
        ] {
            hook(&mut state, source, status);
            assert_eq!(look(&mut state, &went_on), (is, None), "{source}");
        }
        let failed = crate::daemon_runtime::TURN_REFUSED_SOURCE_EVENT;
        // The report of a refusal has gwt read the pane itself.
        (state.runtimes[&id].pane.lock().unwrap())
            .process_owner_output(signed_out.replace('\n', "\r\n").as_bytes());
        hook(&mut state, failed, "Idle");
        assert_eq!(look(&mut state, signed_out), (Waiting, why.clone()));
        let since = |state: &OwnerState| state.runtimes[&id].policy.sign_in_notice.unwrap().since;
        let first = since(&state);
        hook(&mut state, failed, "Idle");
        assert_eq!(
            since(&state),
            first,
            "nobody answered it, so it is the same request"
        );
        // scheduler FR-103: told to go on, it is refused again before its screen
        // shows anything new. That is another end of the sign-in.
        state.begin_policy_input(&id, b"\r");
        hook(&mut state, "UserPromptSubmit", "Running");
        hook(&mut state, failed, "Idle");
        assert_eq!(look(&mut state, signed_out), (Waiting, why));
        assert!(since(&state) > first);

        // agent-management FR-255: its own question waits for the person, until
        // the menu is gone.
        let menu = "  Ask · Database\n\n  Which database?\n\n  ❯ 1. PostgreSQL\n    2. SQLite\n    3. Type something else\n\n  ↑/↓ to navigate · enter to select · esc to cancel";
        let asks = Some(super::super::runtime_events::question_detail(Some(
            "claude",
        )));
        let asked = Some("AskUserQuestion");
        hook(&mut state, "PreToolUse", "Running");
        assert_eq!(look(&mut state, menu), (Running, None), "no tool asks");
        tell(&mut state, "PreToolUse", "Running", asked);
        assert_eq!(look(&mut state, "● Looking"), (Running, None));
        assert_eq!(look(&mut state, menu), (Waiting, asks.clone()));
        // A helper of the agent goes on with its own tools.
        for source in ["PreToolUse", "PostToolUse"] {
            tell(&mut state, source, "Running", Some("Read"));
            assert_eq!(look(&mut state, menu), (Waiting, asks.clone()), "{source}");
        }
        assert_eq!(look(&mut state, "● Answered"), (Running, None));
        assert_eq!(look(&mut state, menu), (Waiting, asks));
        tell(&mut state, "PostToolUse", "Running", asked);
        assert_eq!(look(&mut state, menu), (Running, None));

        let actor = spawn_owner_worker(move || run_fixture_owner(state, receiver));
        handle.shutdown().await;
        actor.join().unwrap();
    }

    /// The last hook of a turn could not reach the owner. No later one sends
    /// it again, and the agent must not look busy for good.
    #[tokio::test]
    async fn an_ended_turn_that_no_hook_could_tell_is_picked_up() {
        use crate::WindowState::{Idle, Running, Waiting};
        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        let (mut snapshot, pane) = unbound_fixture(root.path());
        snapshot.agent_id = gwt_agent::AgentId::ClaudeCode;
        let (mut state, receiver, handle) = owner_fixture(root.path());
        let id = "pane".to_string();
        state
            .install_pane(id.clone(), 1, pane, Arc::new(AtomicBool::new(true)))
            .unwrap();
        let mut active = active_fixture(root.path(), &snapshot);
        active.agent_id = "claude".into();
        let current = state.runtimes[&id].current.clone();
        state.runtimes.get_mut(&id).unwrap().agent = Some(AgentRuntimeRecord {
            feedback: None,
            monitor_owner: None,
            monitor_terminal_failure: None,
            monitor_answer_inflight: false,
            binding_repair_inflight: false,
            monitor_source: None,
            monitor_ack_replies: Vec::new(),
            monitor_adopt_claim: false,
            monitor_commit_inflight: false,
            monitor_ready: false,
            monitor_retry_at: None,
            monitor_startup_reported: false,
            monitor_startup_at: None,
            current,
            active,
            snapshot: snapshot.clone(),
            capability_token: None,
            issuer: state.issuer.clone(),
            pending_fresh: None,
            pending_fresh_activation_poll_at: None,
            pending_continue: None,
            purpose_title: None,
            readiness_deadline: None,
        });
        let event = |source: &str, status: &str| crate::RuntimeHookEvent {
            kind: crate::RuntimeHookEventKind::RuntimeState,
            source_event: Some(source.into()),
            gwt_session_id: Some(snapshot.id.clone()),
            continuation_readiness_nonce: None,
            native_prompt_id: None,
            turn_failure: None,
            agent_session_id: None,
            project_root: Some(root.path().display().to_string()),
            branch: None,
            status: Some(status.into()),
            tool_name: None,
            message: None,
            occurred_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
        };
        let shown = |state: &OwnerState| OwnerState::runtime_status(&state.runtimes[&id]);
        let look = super::super::runtime_events::UNTOLD_STATE_LOOK;
        // What the look sends, or `None` when it found nothing.
        let found = || {
            receiver
                .recv_timeout(std::time::Duration::from_secs(1)) // test-hygiene: allow-wall-clock-deadline A look that finds nothing sends nothing; the injected clock decides when it is made.
                .ok()
        };

        let running = event("PostToolUse", "Running");
        state.handle_transport_event(TransportEvent::RuntimeHook(running));
        assert_eq!(shown(&state), Running);
        let began = std::time::Instant::now();
        state.look_for_untold_states(began);
        state.look_for_untold_states(began + look);
        assert!(found().is_none(), "a long tool is still at work");
        assert_eq!(shown(&state), Running);

        let record = gwt_core::paths::gwt_sessions_dir()
            .join("hook-live")
            .join(std::process::id().to_string())
            .join(format!("{}.json", snapshot.id));
        std::fs::create_dir_all(record.parent().unwrap()).unwrap();
        let leave = |event: Option<crate::RuntimeHookEvent>,
                     refused: Option<&crate::RuntimeHookEvent>| {
            std::fs::write(
                &record,
                serde_json::to_vec(&json!({
                    "health": {
                        "consecutive_failures": 2,
                        "last_failure_at": null,
                        "last_error": "hook live event transport timed out",
                        "last_success_at": null,
                        "pending_runtime_state": true,
                    },
                    "pending": event,
                    "refused": refused,
                }))
                .unwrap(),
            )
            .unwrap();
        };

        // The last hook that told of work was not heard either. It is older
        // than what stopped the agent since, and that stands on the screen.
        let mut began = began;
        let mut lost = Vec::new();
        for screen in [
            "Do you want to proceed?\n❯ 1. Yes\n  2. Yes, and don't ask again\n  3. No, and tell Claude what to do differently\n\nEnter to confirm · Esc to cancel",
            "● Please run /login · API Error: 401 OAuth token has expired.",
        ] {
            state.handle_transport_event(TransportEvent::RuntimeHook(event(
                "PostToolUse",
                "Running",
            )));
            assert_eq!(shown(&state), Running);
            state.look_for_untold_states(began);
            leave(Some(event("PreToolUse", "Running")), None);
            state.observe_owner_screen_policy(
                &id,
                gwt_core::timestamp::UtcTimestamp::now(),
                began,
                Some(screen.into()),
            );
            assert_eq!(shown(&state), Waiting, "{screen}");
            let why = state.runtimes[&id].detail.clone();
            began += look;
            state.look_for_untold_states(began);
            if let Some(OwnerMessage::Transport(told)) = found() {
                state.handle_transport_event(told);
            }
            if (shown(&state), &state.runtimes[&id].detail) != (Waiting, &why) {
                lost.push(screen);
            }
        }
        assert!(lost.is_empty(), "no longer seen to wait: {lost:?}");

        // A turn that an error ended: first none of its hooks was heard, then
        // only the one that told the error was not.
        for untold in [2, 1] {
            let worked = event("PostToolUse", "Running");
            state.handle_transport_event(TransportEvent::RuntimeHook(worked));
            assert_eq!(shown(&state), Running);
            state.look_for_untold_states(began);
            let worked = (untold == 2).then(|| event("PreToolUse", "Running"));
            let refused = crate::RuntimeHookEvent {
                kind: crate::RuntimeHookEventKind::Forward,
                status: None,
                turn_failure: Some(Box::new(crate::daemon_runtime::HookTurnFailure {
                    cause: "billing_error".into(),
                    said: Some("Payment required".into()),
                })),
                ..event(crate::daemon_runtime::TURN_REFUSED_SOURCE_EVENT, "")
            };
            leave(worked, Some(&refused));
            began += look;
            state.look_for_untold_states(began);
            for _ in 0..untold {
                let Some(OwnerMessage::Transport(told)) = found() else {
                    panic!("the error is picked up");
                };
                state.handle_transport_event(told);
            }
            assert_eq!(shown(&state), Waiting);
            assert!(state.runtimes[&id]
                .detail
                .as_deref()
                .is_some_and(|detail| detail.contains("Payment required")));
            began += look;
            state.look_for_untold_states(began);
            assert!(found().is_none(), "it is told once");
        }
        let worked = event("PostToolUse", "Running");
        state.handle_transport_event(TransportEvent::RuntimeHook(worked));
        state.look_for_untold_states(began);

        let stop = crate::RuntimeHookEvent {
            // A Project Manager works in a folder of its own.
            project_root: Some("/pm/runtime".into()),
            ..event("Stop", "Idle")
        };
        leave(Some(stop), None);
        state.look_for_untold_states(began + look / 2);
        assert!(found().is_none(), "it does not look all the time");
        state.look_for_untold_states(began + look);
        let Some(OwnerMessage::Transport(told)) = found() else {
            panic!("the ended turn is picked up");
        };
        let mut events = handle.subscribe();
        state.handle_transport_event(told);
        assert_eq!(shown(&state), Idle);
        assert!(
            std::iter::from_fn(|| events.try_recv().ok())
                .any(|event| matches!(event, OwnerEvent::Status { status: Idle, .. })),
            "the app hears that the agent is free"
        );

        // A free agent has nothing untold, so nobody looks.
        state.look_for_untold_states(began + look * 9);
        assert!(state.runtimes[&id].policy.untold_state_due.is_none());

        let actor = spawn_owner_worker(move || run_fixture_owner(state, receiver));
        handle.shutdown().await;
        actor.join().unwrap();
    }

    #[test]
    fn session_start_waits_for_its_materialized_launch_and_never_exposes_nonce() {
        let root = tempfile::tempdir().unwrap();
        let (mut state, _, handle) = owner_fixture(root.path());
        state.project_key = gwt_core::paths::resolve_project_scope(root.path())
            .hash
            .to_string();
        let mut events = handle.subscribe();
        state.agent_operations.insert(
            "launch".into(),
            AgentOperation {
                pane_create_timer: None,
                session_id: Some("materialized-session".into()),
                early_events: VecDeque::new(),
                request: json!({}),
                id: "pane".into(),
                incarnation: 1,
                current: Arc::new(AtomicBool::new(true)),
                replies: Vec::new(),
                cancel_replies: Vec::new(),
                cancellation_cleaned: false,
                stale_monitor_cleanup: None,
                manual_predecessor_stopped: None,
                retained_manual_failure: None,
                pending_continue: None,
                failed_session: None,
                result: None,
            },
        );
        let event = crate::RuntimeHookEvent {
            kind: crate::RuntimeHookEventKind::RuntimeState,
            source_event: Some("SessionStart".into()),
            gwt_session_id: Some("materialized-session".into()),
            continuation_readiness_nonce: Some("private-challenge".into()),
            native_prompt_id: None,
            turn_failure: None,
            agent_session_id: None,
            project_root: Some(root.path().display().to_string()),
            branch: None,
            status: None,
            tool_name: None,
            message: None,
            occurred_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
        };
        let issued = state
            .issuer
            .issue(root.path(), "materialized-session")
            .unwrap();
        let grant = state.issuer.grant_for_test(&issued.token).unwrap();
        state.handle_transport_event(TransportEvent::AuthenticatedRuntimeHook {
            grant: grant.clone(),
            event: event.clone(),
        });
        assert_eq!(
            state.agent_operations["launch"].early_events.len(),
            1,
            "a materialized SessionStart must survive the physical installation gap"
        );
        assert!(matches!(
            state.agent_operations["launch"].early_events.front(),
            Some(TransportEvent::AuthenticatedRuntimeHook { .. })
        ));
        assert!(
            events.try_recv().is_err(),
            "private readiness cannot escape before installation"
        );
        let mut legacy = event;
        legacy.agent_session_id = legacy.gwt_session_id.take();
        state.handle_transport_event(TransportEvent::RuntimeHook(legacy));
        assert_eq!(
            state.agent_operations["launch"].early_events.len(),
            1,
            "SessionStart must identify the exact gwt Session rather than a provider id"
        );
        assert!(
            state.pending_transport.is_empty(),
            "hook traffic must be consumed by the fixed owner"
        );
        assert!(state.issuer.revoke_token(&issued.token));
        let queued = state
            .agent_operations
            .get_mut("launch")
            .unwrap()
            .early_events
            .pop_front()
            .unwrap();
        state.handle_transport_event(queued);
        assert!(
            state.agent_operations["launch"].early_events.is_empty(),
            "a revoked early hook must not re-enter the pending launch"
        );
        assert!(events.try_recv().is_err());
    }

    #[test]
    fn rolled_back_readiness_close_is_physical_only_after_session_removal() {
        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let (snapshot, pane) = unbound_fixture(root.path());
        let (mut state, receiver, _) = owner_fixture(root.path());
        let issuer = state.issuer.clone();
        let token = issuer.issue(root.path(), &snapshot.id).unwrap().token;
        let identity = gwt_agent::ExecutionBindingIdentity {
            generation_id: "generation".into(),
            binding_id: "binding".into(),
            ledger_head_hash: "head".into(),
        };
        let binding = gwt_agent::SessionExecutionBinding {
            schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
            session_id: snapshot.id.clone(),
            repo_hash: "repo".into(),
            owner_kind: "issue".into(),
            owner_number: 4735,
            identity: identity.clone(),
            capability_generation: 1,
        };
        let pending = super::super::launch_payload::PendingFreshExecutionLaunch {
            operation_id: "operation".into(),
            project_root: root.path().into(),
            worktree_path: root.path().into(),
            owner: crate::cli::execution_state::ExecutionOwnerKey {
                kind: crate::cli::execution_state::ExecutionOwnerKind::Issue,
                number: 4735,
            },
            request: crate::cli::execution_state::SuccessorRequest {
                operation_id: "operation".into(),
                principal_id: "principal".into(),
                work_id: None,
                source: "fixture".into(),
                session_binding_id: "binding".into(),
                initial_session_id: snapshot.id.clone(),
                entrypoint: "fixture".into(),
                requested_at: gwt_core::timestamp::UtcTimestamp::now(),
            },
            binding: binding.clone(),
            session_identity: gwt_agent::SessionExecutionIdentity {
                session_id: snapshot.id.clone(),
                worktree_path: snapshot.worktree_path.clone(),
                project_state_root: snapshot.project_state_root.clone(),
                repo_hash: snapshot.repo_hash.clone(),
                branch: snapshot.branch.clone(),
                agent_id: snapshot.agent_id.clone(),
                linked_issue_number: snapshot.linked_issue_number,
                execution_binding: binding.clone(),
            },
            readiness_nonce: "nonce".into(),
            predecessor_binding: identity,
            base_branch: None,
            linked_issue_number: None,
            resume_context: None,
            launch_feedback_context: None,
        };
        let current = Arc::new(AtomicBool::new(true));
        let fence = ReadinessFence {
            id: "pane".into(),
            incarnation: 1,
            operation_id: "operation".into(),
            binding,
            token: Some(token.clone()),
        };
        state
            .install_pane("pane".into(), 1, pane, current.clone())
            .unwrap();
        state.runtimes.get_mut("pane").unwrap().agent = Some(AgentRuntimeRecord {
            feedback: None,
            monitor_owner: None,
            monitor_terminal_failure: None,
            monitor_answer_inflight: false,
            binding_repair_inflight: false,
            monitor_source: None,
            monitor_ack_replies: Vec::new(),
            monitor_adopt_claim: false,
            monitor_commit_inflight: false,
            monitor_ready: false,
            monitor_retry_at: None,
            monitor_startup_reported: false,
            monitor_startup_at: None,
            current: current.clone(),
            active: active_fixture(root.path(), &snapshot),
            snapshot: snapshot.clone(),
            capability_token: Some(token.clone()),
            issuer: issuer.clone(),
            pending_fresh: Some(pending.clone()),
            pending_fresh_activation_poll_at: None,
            pending_continue: None,
            purpose_title: None,
            readiness_deadline: None,
        });
        state.readiness.insert(
            "pane".into(),
            ReadinessJob {
                fence: fence.clone(),
                pending: ReadinessPending::Fresh(Box::new(pending)),
                current: current.clone(),
                replies: Vec::new(),
                teardown_after_rollback: true,
            },
        );
        let (reply, mut completion) = oneshot::channel();
        let runtime = state.runtimes.remove("pane").unwrap();
        state.start_close("pane".into(), runtime, CloseCause::ExplicitClose, reply);
        assert!(!current.load(Ordering::Acquire));
        assert!(
            matches!(
                completion.try_recv(),
                Err(oneshot::error::TryRecvError::Empty)
            ),
            "close must wait for its accepted readiness worker"
        );
        // The canonical finalizer already removed this exact Session before
        // returning RolledBack. The owner must now perform physical teardown only.
        std::fs::remove_file(sessions.join(format!("{}.toml", snapshot.id))).unwrap();
        state.readiness_finalized(
            fence,
            ReadinessOutcome::Fresh(
                super::super::continuation::FreshExecutionFinalizationOutcome::RolledBack(
                    "fixture rollback".into(),
                ),
            ),
            None,
        );
        let (mut runtime, result) = loop {
            if let OwnerMessage::Closed {
                runtime, result, ..
            } = receiver
                .recv_timeout(std::time::Duration::from_secs(10)) // test-hygiene: allow-wall-clock-deadline Bounds the actual rollback worker completion before inspecting exact teardown.
                .unwrap()
            {
                break (runtime, result);
            }
        };
        let _ = crate::session_finalizer::kill_and_reap(&runtime.pty, "pane");
        if let Some(worker) = runtime.output_thread.take() {
            worker.join().unwrap();
        }
        if let Some(worker) = runtime.status_thread.take() {
            worker.join().unwrap();
        }
        assert!(
            result.is_ok(),
            "RolledBack must not repeat durable rollback or reread the deleted Session: {result:?}"
        );
        assert!(
            !issuer.authenticates_token(&token),
            "exact rolled-back capability must be revoked"
        );
    }

    #[test]
    fn pending_fresh_monitor_activation_poll_limits_output_rechecks() {
        let now = std::time::Instant::now();
        let mut poll_at = None;
        let mut reads = 0;
        assert!(!probe_fresh_monitor_activation(&mut poll_at, now, || {
            reads += 1;
            None
        }));

        let storm_at = now + std::time::Duration::from_millis(100);
        for _ in 0..1_000 {
            assert!(!probe_fresh_monitor_activation(
                &mut poll_at,
                storm_at,
                || {
                    reads += 1;
                    Some(false)
                }
            ));
        }
        assert_eq!(reads, 1);
        let wake_at = poll_at.unwrap();
        assert_eq!(wake_at, now + std::time::Duration::from_secs(1));
        assert!(probe_fresh_monitor_activation(
            &mut poll_at,
            wake_at,
            || {
                reads += 1;
                Some(true)
            }
        ));
        assert_eq!(reads, 2);
    }

    #[tokio::test]
    async fn project_transport_invalidates_only_its_fixed_project() {
        let root = tempfile::tempdir().unwrap();
        let foreign = tempfile::tempdir().unwrap();
        let (mut state, receiver, handle) = owner_fixture(root.path());
        let project_key = gwt_core::paths::resolve_project_scope(root.path())
            .hash
            .to_string();
        state.project_key = project_key.clone();
        let mut events = handle.subscribe();
        let actor = thread::spawn(move || run_fixture_owner(state, receiver));
        handle.transport_event(TransportEvent::WorkspaceProjectionChanged {
            project_root: root.path().into(),
        });
        handle
            .request(OwnerRequest {
                project_key: project_key.clone(),
                command: OwnerCommand::Health,
            })
            .await
            .unwrap();
        let own_changed = matches!(events.try_recv(), Ok(OwnerEvent::Invalidated));
        handle.transport_event(TransportEvent::WorkspaceProjectionChanged {
            project_root: foreign.path().into(),
        });
        handle
            .request(OwnerRequest {
                project_key,
                command: OwnerCommand::Health,
            })
            .await
            .unwrap();
        let foreign_changed = events.try_recv().is_ok();
        handle.shutdown().await;
        actor.join().unwrap();
        assert!(
            own_changed,
            "authenticated project transport must dispatch to its owner"
        );
        assert!(
            !foreign_changed,
            "a foreign projection must not invalidate this owner"
        );
    }

    #[tokio::test]
    async fn readiness_transport_refuses_unbound_grant_before_reply_barrier() {
        let root = tempfile::tempdir().unwrap();
        let (mut state, receiver, handle) = owner_fixture(root.path());
        let project_key = gwt_core::paths::resolve_project_scope(root.path())
            .hash
            .to_string();
        state.project_key = project_key.clone();
        let issued = state.issuer.issue(root.path(), "unbound-session").unwrap();
        let grant = state.issuer.grant_for_test(&issued.token).unwrap();
        let actor = thread::spawn(move || run_fixture_owner(state, receiver));
        let (reply, response) = mpsc::channel();
        handle.transport_event(TransportEvent::FreshExecutionReadyResend {
            grant,
            request: crate::AgentExecutionContinuationRequest {
                schema_version: crate::AGENT_EXECUTION_CONTINUATION_SCHEMA_VERSION,
                operation_id: "unbound-readiness".into(),
                readiness_nonce: None,
            },
            reply,
        });
        handle
            .request(OwnerRequest {
                project_key,
                command: OwnerCommand::Health,
            })
            .await
            .unwrap();
        let result = response.try_recv();
        handle.shutdown().await;
        actor.join().unwrap();
        assert!(
            matches!(result, Ok(Err(error)) if error.code == crate::AgentWorkspaceUpdateErrorCode::ExecutionBindingMismatch),
            "an unbound readiness request must receive an explicit owner refusal"
        );
    }

    #[test]
    fn a_pane_that_is_stopping_or_gone_takes_a_resize_without_a_complaint() {
        let root = tempfile::tempdir().unwrap();
        let (mut state, _receiver, _handle) = owner_fixture(root.path());
        state.closing.insert(
            "stopping".into(),
            ClosingRuntime {
                incarnation: 3,
                pm_worktree: false,
                held_exit: Vec::new(),
                may_return: false,
                held_results: Vec::new(),
            },
        );
        let mut answer = |command| {
            let (reply, mut answer) = oneshot::channel();
            state.request(request(command), reply);
            answer.try_recv().expect("answered at once")
        };
        for id in ["stopping", "gone"] {
            let resize = OwnerCommand::Resize {
                id: id.into(),
                incarnation: 3,
                cols: 90,
                rows: 30,
            };
            assert!(answer(resize).is_ok(), "{id}");
        }
        // What a person typed is never dropped in silence.
        let typed = OwnerCommand::Input {
            id: "gone".into(),
            incarnation: 3,
            data: b"x".to_vec(),
        };
        assert!(answer(typed).is_err());
    }

    #[test]
    fn unbound_close_preserves_metadata_and_rejects_replacement_proof() {
        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let (snapshot, pane) = unbound_fixture(root.path());
        let mut edited = snapshot.clone();
        edited.agent_name = Some("renamed while running".into());
        edited.save(&sessions).unwrap();
        set_fixture_incarnation(&snapshot, 2);
        assert!(
            finish_agent_session(
                &sessions,
                &snapshot,
                1,
                &pane.shared_pty(),
                "pane",
                gwt_agent::AgentStatus::Stopped,
                Some(false),
                None
            )
            .is_err(),
            "replacement runtime proof must refuse close"
        );
        set_fixture_incarnation(&snapshot, 1);
        let result = finish_agent_session(
            &sessions,
            &snapshot,
            1,
            &pane.shared_pty(),
            "pane",
            gwt_agent::AgentStatus::Stopped,
            Some(false),
            None,
        );
        let _ = crate::session_finalizer::kill_and_reap(&pane.shared_pty(), "pane");
        assert!(
            result.is_ok(),
            "metadata changes must not permanently block exact close: {result:?}"
        );
        let closed =
            gwt_agent::Session::load(&sessions.join(format!("{}.toml", snapshot.id))).unwrap();
        assert_eq!(closed.agent_name, edited.agent_name);
        assert_eq!(closed.status, gwt_agent::AgentStatus::Stopped);
        assert!(!closed.restore_window_on_startup);
    }

    #[tokio::test]
    async fn initial_gui_attach_grace_starts_when_owner_serves_requests() {
        let root = tempfile::tempdir().unwrap();
        let (mut state, receiver, handle) = owner_fixture(root.path());
        // Model startup recovery consuming the initial grace without waiting.
        state.gui_presence = GuiPresence::new(
            gwt_core::daemon::DaemonStartIntent::GuiManaged,
            // test-hygiene: allow-wall-clock-deadline Injects an expired startup timestamp; no wall-clock wait or elapsed-time verdict.
            std::time::Instant::now() - std::time::Duration::from_secs(60),
        );
        let actor = thread::spawn(move || {
            state.start_initial_gui_attach_grace();
            run_fixture_owner(state, receiver);
        });
        let attached = handle.attach_gui(uuid::Uuid::new_v4()).await;
        handle.shutdown().await;
        actor.join().unwrap();
        assert!(
            attached.is_ok(),
            "startup recovery must not consume the first GUI attachment budget: {attached:?}"
        );
    }

    #[tokio::test]
    async fn stopping_owner_accepts_only_original_exact_launch_cancellation() {
        let root = tempfile::tempdir().unwrap();
        let (mut state, receiver, handle) = owner_fixture(root.path());
        // Keep the real mailbox available until the captured completion arrives.
        state.stopping = true;
        state.input_jobs = 1;
        let id = format!("{}::cancel-before-admission", state.project_key);
        let operation_id = "shutdown-launch-race".to_string();
        let launch = OwnerCommand::LaunchAgent {
            id: id.clone(),
            operation_id: operation_id.clone(),
            tab_id: "project".into(),
            config: Box::new(
                gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Custom("fixture".into()))
                    .working_dir(root.path())
                    .build(),
            ),
            metadata: Box::default(),
            cols: 80,
            rows: 24,
        };
        let expected_request = serde_json::to_value(&launch).unwrap();
        let actor = thread::spawn(move || run_fixture_owner(state, receiver));
        let refused_launch = handle.request(request(launch)).await;
        let invalid = handle
            .request(request(OwnerCommand::PendingCancelExact {
                id: id.clone(),
                operation_id: "another-operation".into(),
                expected_request: expected_request.clone(),
            }))
            .await;
        let cancelled = handle
            .request(request(OwnerCommand::PendingCancelExact {
                id: id.clone(),
                operation_id: operation_id.clone(),
                expected_request,
            }))
            .await;
        let (reply, _) = oneshot::channel();
        handle
            .sender
            .send(OwnerMessage::InputWritten {
                reply,
                result: Ok(None),
                input: None,
            })
            .ok()
            .unwrap();
        actor.join().unwrap();
        assert!(
            refused_launch.is_err(),
            "shutdown cannot admit a new launch"
        );
        assert!(invalid.is_err(), "exact request identity must still match");
        let receipt = cancelled.expect("draining owner must acknowledge exact cleanup");
        assert_eq!(receipt["cancelled"], true);
        assert_eq!(receipt["id"], id);
        assert_eq!(receipt["operation_id"], operation_id);
    }

    #[tokio::test]
    async fn shutdown_retains_failed_close_and_automatically_retries_exact_cleanup() {
        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        let (snapshot, pane) = unbound_fixture(root.path());
        let pty = pane.shared_pty();
        let (mut state, receiver, handle) = owner_fixture(root.path());
        let current = Arc::new(AtomicBool::new(true));
        state
            .install_pane("pane".into(), 1, pane, current.clone())
            .unwrap();
        state.runtimes.get_mut("pane").unwrap().agent = Some(AgentRuntimeRecord {
            feedback: None,
            monitor_owner: None,
            monitor_terminal_failure: None,
            monitor_answer_inflight: false,
            binding_repair_inflight: false,
            monitor_source: None,
            monitor_ack_replies: Vec::new(),
            monitor_adopt_claim: false,
            monitor_commit_inflight: false,
            monitor_ready: false,
            monitor_retry_at: None,
            monitor_startup_reported: false,
            monitor_startup_at: None,
            current,
            active: active_fixture(root.path(), &snapshot),
            snapshot: snapshot.clone(),
            capability_token: None,
            issuer: state.issuer.clone(),
            pending_fresh: None,
            pending_fresh_activation_poll_at: None,
            pending_continue: None,
            purpose_title: None,
            readiness_deadline: None,
        });
        set_fixture_incarnation(&snapshot, 2);
        let owner = spawn_owner_worker(move || run_fixture_owner(state, receiver));
        let (shutdown, mut done) = oneshot::channel();
        handle
            .sender
            .send(OwnerMessage::Shutdown(shutdown))
            .ok()
            .unwrap();
        // test-hygiene: allow-wall-clock-deadline Bounds actual owner reconciliation progress during shutdown; it does not assert elapsed latency.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let health = handle.request(request(OwnerCommand::Health)).await;
            if health.is_err() {
                let _ = crate::session_finalizer::kill_and_reap(&pty, "pane");
                owner.join().unwrap();
                panic!("draining owner must retain failed close and accept reconciliation requests: {health:?}");
            }
            let health = health.unwrap();
            assert_eq!(health["draining"], true);
            if health["reconciliation_required"] == true {
                break;
            }
            // test-hygiene: allow-wall-clock-deadline Bounds actual owner reconciliation progress during shutdown.
            assert!(std::time::Instant::now() < deadline);
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert!(
            matches!(done.try_recv(), Err(oneshot::error::TryRecvError::Empty)),
            "failed close cannot acknowledge shutdown"
        );
        set_fixture_incarnation(&snapshot, 1);
        handle
            .test_tick_reconciliation(
                // test-hygiene: allow-wall-clock-deadline Advances the injected owner tick; no real-time wait or latency verdict.
                std::time::Instant::now() + std::time::Duration::from_secs(31),
            )
            .await
            .unwrap();
        done.await.unwrap();
        owner.join().unwrap();
    }

    #[tokio::test]
    async fn failed_agent_retirement_retains_capability_and_exact_retry() {
        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let (snapshot, pane) = unbound_fixture(root.path());
        let pty = pane.shared_pty();
        let (mut state, receiver, handle) = owner_fixture(root.path());
        let issuer = state.issuer.clone();
        let token = issuer.issue(root.path(), &snapshot.id).unwrap().token;
        let (reply, completion) = oneshot::channel();
        state.pending.insert("pane".into(), 1);
        state.agent_operations.insert(
            "operation".into(),
            AgentOperation {
                pane_create_timer: None,
                session_id: None,
                early_events: VecDeque::new(),
                request: json!(null),
                id: "pane".into(),
                incarnation: 1,
                current: Arc::new(AtomicBool::new(false)),
                replies: vec![reply],
                cancel_replies: Vec::new(),
                cancellation_cleaned: false,
                stale_monitor_cleanup: None,
                manual_predecessor_stopped: None,
                retained_manual_failure: None,
                pending_continue: None,
                failed_session: None,
                result: None,
            },
        );
        set_fixture_incarnation(&snapshot, 2);
        let input = InstallAgentLaunchInput {
            auto_resume_source_session_id: None,
            auto_resume_source_snapshot: None,
            current: Arc::new(AtomicBool::new(false)),
            failure_session: None,
            physical_spawn_started: false,
            failed_launch: None,
            had_window: true,
            is_continue_work: false,
            issue_link_cache_dir: root.path().into(),
            launch_feedback_context: None,
            live_pm_session_ids: Default::default(),
            materializer_id: "host".into(),
            origin: gwt_agent::SessionLaunchOrigin::Launch,
            pending_continue_work: None,
            pending_fresh_execution: None,
            pending_pm_project_root: None,
            project_root: root.path().into(),
            removed_genesis_session: None,
            unsettled_genesis: None,
            sessions_dir: sessions.clone(),
            stage_id: 1,
            tab_id: "project".into(),
            window_id: "pane".into(),
            workspace_resume_context: None,
            incarnation: 1,
        };
        let success = PreparedAgentLaunchSuccess {
            project_root: root.path().into(),
            active_session: active_fixture(root.path(), &snapshot),
            pane,
            incarnation: 1,
            initial_prompt_file: None,
            capability_token: Some(token.clone()),
            member_reservation: None,
            pending_fresh_execution: None,
            pending_continue_work: None,
            workspace_projection_updated: false,
            pm_registration: None,
            cached_session: Some(snapshot.clone()),
            session_snapshot: Some(snapshot.clone()),
            predecessor_session_id: None,
            materialized_genesis: None,
        };
        let owner = spawn_owner_worker(move || run_fixture_owner(state, receiver));
        handle
            .sender
            .send(OwnerMessage::AgentPrepared(Box::new(AgentPrepared {
                monitor_failure_committed: false,
                launch_withdrawn: false,
                launch_failure: None,
                restore: None,
                registry_cleanup: None,
                retirement_reason: None,
                cancelled_cleanup: false,
                stale_monitor_cleanup: None,
                durable_candidate_removed: false,
                purpose_title: None,
                operation_id: "operation".into(),
                input,
                result: Ok(success),
            })))
            .ok()
            .unwrap();
        assert!(completion.await.unwrap().is_err());
        assert!(
            issuer.authenticates_token(&token),
            "failed cleanup must retain exact capability evidence"
        );
        handle
            .test_tick_reconciliation(
                // test-hygiene: allow-wall-clock-deadline Advances the injected owner tick; no real-time wait or latency verdict.
                std::time::Instant::now() + std::time::Duration::from_secs(31),
            )
            .await
            .unwrap();
        // test-hygiene: allow-wall-clock-deadline Bounds actual failed cleanup completion; no elapsed-latency assertion.
        tokio::time::timeout(gwt_core::deadline_budget::HANG_GUARD, async {
            loop {
                let health = handle.request(request(OwnerCommand::Health)).await.unwrap();
                if health["reconciliation_needs_human"] == true {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        })
        .await
        .unwrap();
        handle
            .test_tick_reconciliation(
                // test-hygiene: allow-wall-clock-deadline Advances the injected owner tick to verify deduplication without sleeping.
                std::time::Instant::now() + std::time::Duration::from_secs(62),
            )
            .await
            .unwrap();
        let failures = gwt_core::error_ledger::list_since(None)
            .unwrap()
            .into_iter()
            .filter(|row| {
                row.context
                    .get("operation")
                    .is_some_and(|operation| operation == "project_owner_reconciliation")
            })
            .count();
        assert_eq!(
            failures, 1,
            "an unrecoverable exact cleanup needs only one durable diagnostic"
        );
        assert!(
            issuer.authenticates_token(&token),
            "automatic retry must keep failed cleanup authority intact"
        );
        set_fixture_incarnation(&snapshot, 1);
        let result = handle
            .request(request(OwnerCommand::Close {
                id: "pane".into(),
                incarnation: 1,
            }))
            .await;
        let _ = crate::session_finalizer::kill_and_reap(&pty, "pane");
        handle.shutdown().await;
        owner.join().unwrap();
        assert!(
            result.is_ok(),
            "failed retirement lost captured launch instead of allowing exact retry: {result:?}"
        );
        assert!(!issuer.authenticates_token(&token));
    }

    /// Issue #8128: the descriptor counts below are process-wide, and the
    /// other PTY tests of this binary open and close terminals concurrently
    /// under an in-process `cargo test`. Each counting test therefore
    /// re-executes itself alone in a child process. Returns `true` only
    /// inside that child, where the body may measure the fd table.
    #[cfg(unix)]
    fn runs_alone_for_tty_fd_count(test: &str) -> bool {
        const ISOLATED_ENV: &str = "GWT_OWNER_TTY_FD_TEST_ISOLATED";
        if std::env::var_os(ISOLATED_ENV).is_some() {
            return true;
        }
        let output = gwt_core::process::resolved_command(
            gwt_core::process::ProcessPlanRequest::new(std::env::current_exe().unwrap()),
        )
        .unwrap()
        .args(["--exact", test, "--nocapture"])
        .env(ISOLATED_ENV, "1")
        .output()
        .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{test} must run and pass alone\nstdout:\n{stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        false
    }

    #[cfg(unix)]
    fn open_tty_fds() -> usize {
        gwt_core::fd_limit::open_tty_fd_count().expect("unix exposes an fd table")
    }

    /// Let background reaper threads finish before measuring the fd table.
    #[cfg(unix)]
    fn settle_tty_fds() {
        std::thread::sleep(std::time::Duration::from_millis(300));
    }

    /// Kill a fixture child whose termination authority was deliberately
    /// disarmed, then reap it through its own handle.
    #[cfg(unix)]
    fn kill_disarmed_test_child(pty: &PtyHandle) {
        if let Some(pid) = pty.process_id() {
            // SAFETY: pid is this test's own PTY session leader; its group
            // holds only the fixture shell and its children.
            unsafe {
                libc::kill(-(pid as libc::pid_t), libc::SIGKILL);
                libc::kill(pid as libc::pid_t, libc::SIGKILL);
            }
        }
        // test-hygiene: allow-wall-clock-deadline Bounds reaping the killed fixture child; the exit status is the completion proof.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while pty.try_wait().unwrap().is_none() {
            // test-hygiene: allow-wall-clock-deadline Expiry check of the reap bound above; the exit status is the completion proof.
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }

    /// Poll Health until the owner's failed cleanup is exhausted.
    #[cfg(unix)]
    async fn await_needs_human(handle: &OwnerHandle) {
        // test-hygiene: allow-wall-clock-deadline Bounds the real reconcile retry; needs_human is the completion proof, not a latency verdict.
        tokio::time::timeout(gwt_core::deadline_budget::HANG_GUARD, async {
            loop {
                let health = handle.request(request(OwnerCommand::Health)).await.unwrap();
                if health["reconciliation_needs_human"] == true {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        })
        .await
        .unwrap();
    }

    /// Issue #8121/#8128 regression: a pane whose retirement fails is kept
    /// for reconcile retries, but it must not keep its PTY descriptors.
    /// Before the fix, every failed capture held master+writer forever and
    /// the process-wide /dev/ptmx count grew without bound.
    #[cfg(unix)]
    #[tokio::test]
    async fn failed_pane_retirement_releases_descriptors_while_retained() {
        if !runs_alone_for_tty_fd_count(
            "project_runtime::owner::tests::failed_pane_retirement_releases_descriptors_while_retained",
        ) {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        let (state, receiver, handle) = owner_fixture(root.path());
        let owner = spawn_owner_worker(move || run_fixture_owner(state, receiver));
        settle_tty_fds();
        let baseline = open_tty_fds();

        // An uninstalled pane: it produced output and stays alive, but no
        // output thread will ever drain it.
        let id = "fd-retirement".to_string();
        let pane = Pane::new(
            id.clone(),
            "/bin/sh".into(),
            vec!["-c".into(), "echo gwt-8128-probe-output; sleep 120".into()],
            80,
            24,
            HashMap::new(),
            Some(root.path().to_path_buf()),
        )
        .unwrap();
        let pty = pane.shared_pty();
        // Termination authority was relinquished (the shutdown-handoff
        // state), so the finalizer can never prove exit: kill_and_reap
        // errors while the child stays alive. This is the deterministic
        // form of the macOS output_unconsumed retirement failure.
        pty.disarm_termination().unwrap();
        settle_tty_fds();
        assert_eq!(
            open_tty_fds(),
            baseline + 2,
            "a live pane holds its master and writer descriptors"
        );

        let (reply, completion) = oneshot::channel();
        handle
            .sender
            .send(OwnerMessage::Prepared {
                id: id.clone(),
                incarnation: 1,
                pane: Ok(Box::new(pane)),
                reply: Some(reply),
                operation_id: None,
                shell: PreparedShell::default(),
            })
            .ok()
            .unwrap();
        let result = completion.await.unwrap();
        assert!(
            result.is_err(),
            "a cancelled preinstall pane must report its failed cleanup: {result:?}"
        );
        let health = handle.request(request(OwnerCommand::Health)).await.unwrap();
        assert_eq!(health["reconciliation_required"], true);
        assert!(
            health["reconciliation"]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["id"] == id && entry["incarnation"] == 1),
            "the failed retirement stays captured for reconciliation"
        );
        assert!(
            !pty.tree_exit_confirmed(),
            "descriptor release must not kill or reap the captured child"
        );
        settle_tty_fds();
        assert_eq!(
            open_tty_fds(),
            baseline,
            "a retained failed retirement must not hold PTY descriptors"
        );

        // The scheduled reconcile retry fails the same way and exhausts to
        // needs_human; the descriptor count must not move.
        handle
            .test_tick_reconciliation(
                // test-hygiene: allow-wall-clock-deadline Advances the injected owner tick; the retry outcome is observed through Health.
                std::time::Instant::now() + std::time::Duration::from_secs(31),
            )
            .await
            .unwrap();
        await_needs_human(&handle).await;
        settle_tty_fds();
        assert_eq!(
            open_tty_fds(),
            baseline,
            "repeated failed retirements must not accumulate PTY descriptors"
        );

        // Lifecycle contrast: a second pane whose retirement succeeds
        // drains back to the same baseline and is not retained.
        let ok_id = "fd-retirement-ok".to_string();
        let ok_pane = Pane::new(
            ok_id.clone(),
            "/bin/cat".into(),
            Vec::new(),
            80,
            24,
            HashMap::new(),
            Some(root.path().to_path_buf()),
        )
        .unwrap();
        let ok_pty = ok_pane.shared_pty();
        let (reply, completion) = oneshot::channel();
        handle
            .sender
            .send(OwnerMessage::Prepared {
                id: ok_id.clone(),
                incarnation: 1,
                pane: Ok(Box::new(ok_pane)),
                reply: Some(reply),
                operation_id: None,
                shell: PreparedShell::default(),
            })
            .ok()
            .unwrap();
        let _ = completion.await.unwrap();
        assert!(ok_pty.tree_exit_confirmed());
        let health = handle.request(request(OwnerCommand::Health)).await.unwrap();
        assert_eq!(
            health["reconciliation"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|entry| entry["id"] == ok_id)
                .count(),
            0,
            "a successful retirement is not retained"
        );
        // The success path releases descriptors by dropping the handle;
        // this test's own Arc is the last reference keeping them open.
        drop(ok_pty);
        settle_tty_fds();
        assert_eq!(
            open_tty_fds(),
            baseline,
            "a successful retirement returns the fd table to baseline"
        );

        kill_disarmed_test_child(&pty);
        handle.shutdown().await;
        owner.join().unwrap();
    }

    /// Issue #8128: a failed agent abandon re-stores its prepared pane the
    /// same way as a failed pane retirement; its descriptors must be
    /// released while the capture is retained for reconciliation.
    #[cfg(unix)]
    #[tokio::test]
    async fn failed_agent_retirement_releases_descriptors_while_retained() {
        if !runs_alone_for_tty_fd_count(
            "project_runtime::owner::tests::failed_agent_retirement_releases_descriptors_while_retained",
        ) {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let (mut state, receiver, handle) = owner_fixture(root.path());
        settle_tty_fds();
        let baseline = open_tty_fds();
        let (snapshot, pane) = unbound_fixture(root.path());
        let pty = pane.shared_pty();
        // Force abandon_agent_launch to fail at its first step: with
        // termination authority relinquished, kill_and_reap errors while
        // the prepared child stays alive.
        pty.disarm_termination().unwrap();
        let issuer = state.issuer.clone();
        let token = issuer.issue(root.path(), &snapshot.id).unwrap().token;
        let (reply, completion) = oneshot::channel();
        state.pending.insert("pane".into(), 1);
        state.agent_operations.insert(
            "operation".into(),
            AgentOperation {
                pane_create_timer: None,
                session_id: None,
                early_events: VecDeque::new(),
                request: json!(null),
                id: "pane".into(),
                incarnation: 1,
                current: Arc::new(AtomicBool::new(false)),
                replies: vec![reply],
                cancel_replies: Vec::new(),
                cancellation_cleaned: false,
                stale_monitor_cleanup: None,
                manual_predecessor_stopped: None,
                retained_manual_failure: None,
                pending_continue: None,
                failed_session: None,
                result: None,
            },
        );
        let input = InstallAgentLaunchInput {
            auto_resume_source_session_id: None,
            auto_resume_source_snapshot: None,
            current: Arc::new(AtomicBool::new(false)),
            failure_session: None,
            physical_spawn_started: false,
            failed_launch: None,
            had_window: true,
            is_continue_work: false,
            issue_link_cache_dir: root.path().into(),
            launch_feedback_context: None,
            live_pm_session_ids: Default::default(),
            materializer_id: "host".into(),
            origin: gwt_agent::SessionLaunchOrigin::Launch,
            pending_continue_work: None,
            pending_fresh_execution: None,
            pending_pm_project_root: None,
            project_root: root.path().into(),
            removed_genesis_session: None,
            unsettled_genesis: None,
            sessions_dir: sessions.clone(),
            stage_id: 1,
            tab_id: "project".into(),
            window_id: "pane".into(),
            workspace_resume_context: None,
            incarnation: 1,
        };
        let success = PreparedAgentLaunchSuccess {
            project_root: root.path().into(),
            active_session: active_fixture(root.path(), &snapshot),
            pane,
            incarnation: 1,
            initial_prompt_file: None,
            capability_token: Some(token.clone()),
            member_reservation: None,
            pending_fresh_execution: None,
            pending_continue_work: None,
            workspace_projection_updated: false,
            pm_registration: None,
            cached_session: Some(snapshot.clone()),
            session_snapshot: Some(snapshot.clone()),
            predecessor_session_id: None,
            materialized_genesis: None,
        };
        let owner = spawn_owner_worker(move || run_fixture_owner(state, receiver));
        handle
            .sender
            .send(OwnerMessage::AgentPrepared(Box::new(AgentPrepared {
                monitor_failure_committed: false,
                launch_withdrawn: false,
                launch_failure: None,
                restore: None,
                registry_cleanup: None,
                retirement_reason: None,
                cancelled_cleanup: false,
                stale_monitor_cleanup: None,
                durable_candidate_removed: false,
                purpose_title: None,
                operation_id: "operation".into(),
                input,
                result: Ok(success),
            })))
            .ok()
            .unwrap();
        assert!(completion.await.unwrap().is_err());
        assert!(
            issuer.authenticates_token(&token),
            "failed cleanup must retain exact capability evidence"
        );
        let health = handle.request(request(OwnerCommand::Health)).await.unwrap();
        assert_eq!(health["reconciliation_required"], true);
        settle_tty_fds();
        assert_eq!(
            open_tty_fds(),
            baseline,
            "a retained failed agent retirement must not hold PTY descriptors"
        );
        handle
            .test_tick_reconciliation(
                // test-hygiene: allow-wall-clock-deadline Advances the injected owner tick; the retry outcome is observed through Health.
                std::time::Instant::now() + std::time::Duration::from_secs(31),
            )
            .await
            .unwrap();
        await_needs_human(&handle).await;
        settle_tty_fds();
        assert_eq!(
            open_tty_fds(),
            baseline,
            "repeated failed agent retirements must not accumulate PTY descriptors"
        );
        kill_disarmed_test_child(&pty);
        handle.shutdown().await;
        owner.join().unwrap();
    }

    /// Issue #8129: an installed runtime whose close fails is retained for
    /// an exact retry. Its status thread observes the child exit on its own
    /// and releases the master and writer (Issue #4142), so retention holds
    /// descriptors only while the child is alive, whatever the close returns.
    #[cfg(unix)]
    #[tokio::test]
    async fn failed_runtime_close_holds_descriptors_only_while_child_is_alive() {
        if !runs_alone_for_tty_fd_count(
            "project_runtime::owner::tests::failed_runtime_close_holds_descriptors_only_while_child_is_alive",
        ) {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let (mut state, receiver, handle) = owner_fixture(root.path());
        settle_tty_fds();
        let baseline = open_tty_fds();
        let snapshot = gwt_agent::Session::new(
            root.path(),
            "main",
            gwt_agent::AgentId::Custom("owner-fixture".into()),
        );
        snapshot.save(&sessions).unwrap();
        let pane = super::super::spawn_unbound_pane(
            "pane",
            SpawnConfig {
                command: "/bin/sh".into(),
                args: vec!["-c".into(), "echo gwt-8129-final-output; read line".into()],
                cols: 80,
                rows: 24,
                env: Default::default(),
                remove_env: Vec::new(),
                cwd: Some(root.path().into()),
            },
            None,
            1,
            Some((&sessions, &snapshot.id)),
            true,
        )
        .unwrap();
        let pty = pane.shared_pty();
        let current = Arc::new(AtomicBool::new(true));
        state
            .install_pane("pane".into(), 1, pane, current.clone())
            .unwrap();
        let screen = state.runtimes["pane"].pane.clone();
        state.runtimes.get_mut("pane").unwrap().agent = Some(AgentRuntimeRecord {
            feedback: None,
            monitor_owner: None,
            monitor_terminal_failure: None,
            monitor_answer_inflight: false,
            binding_repair_inflight: false,
            monitor_source: None,
            monitor_ack_replies: Vec::new(),
            monitor_adopt_claim: false,
            monitor_commit_inflight: false,
            monitor_ready: false,
            monitor_retry_at: None,
            monitor_startup_reported: false,
            monitor_startup_at: None,
            current,
            active: active_fixture(root.path(), &snapshot),
            snapshot: snapshot.clone(),
            capability_token: None,
            issuer: state.issuer.clone(),
            pending_fresh: None,
            pending_fresh_activation_poll_at: None,
            pending_continue: None,
            purpose_title: None,
            readiness_deadline: None,
        });
        // test-hygiene: allow-wall-clock-deadline Bounds the fixture's first output; the parsed screen is the completion proof.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !screen
            .lock()
            .unwrap()
            .screen()
            .contents()
            .contains("gwt-8129-final-output")
        {
            // test-hygiene: allow-wall-clock-deadline Expiry check of the output bound above.
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let live = open_tty_fds();
        assert!(live >= baseline + 2, "a live runtime holds its descriptors");

        // A changed durable proof fails the close before the kill.
        set_fixture_incarnation(&snapshot, 2);
        let mut events = handle.events.subscribe();
        let owner = spawn_owner_worker(move || run_fixture_owner(state, receiver));
        let close = || {
            handle.request(request(OwnerCommand::Close {
                id: "pane".into(),
                incarnation: 1,
            }))
        };
        assert!(close().await.is_err());
        assert!(
            pty.try_wait().unwrap().is_none(),
            "the child is still alive"
        );
        settle_tty_fds();
        assert_eq!(
            open_tty_fds(),
            live,
            "a failed close must not take the PTY away from a live child"
        );

        // The tree exits, but the retry still cannot commit its Session.
        assert!(crate::session_finalizer::kill_and_reap(&pty, "pane").unwrap());
        for _ in 0..2 {
            assert!(close().await.is_err());
            // test-hygiene: allow-wall-clock-deadline Bounds the status thread's release; the descriptor count is the completion proof.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while open_tty_fds() != baseline {
                // test-hygiene: allow-wall-clock-deadline Expiry check of the release bound above.
                let expired = std::time::Instant::now() >= deadline;
                assert!(
                    !expired,
                    "a retained runtime with an exited child must not hold PTY descriptors"
                );
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        }
        let health = handle.request(request(OwnerCommand::Health)).await.unwrap();
        assert_eq!(health["reconciliation_required"], true);

        // The released runtime still completes its exact close with the
        // final screen, which lives in the parser, not the descriptors.
        set_fixture_incarnation(&snapshot, 1);
        close().await.unwrap();
        let final_screen = loop {
            if let OwnerEvent::Closed {
                error: None,
                final_screen,
                ..
            } = events.recv().await.unwrap()
            {
                break final_screen.expect("a successful close carries its final screen");
            }
        };
        assert!(final_screen.screen.contains("gwt-8129-final-output"));
        let health = handle.request(request(OwnerCommand::Health)).await.unwrap();
        assert_eq!(health["reconciliation_required"], false);
        handle.shutdown().await;
        owner.join().unwrap();
        settle_tty_fds();
        assert_eq!(open_tty_fds(), baseline);
    }

    /// Issue #8128: an unproven pane retirement that survives an owner
    /// shutdown is handed off as a durable record only. The next owner
    /// observes it without allocating a PTY or respawning the pane, no
    /// matter how often reconciliation ticks.
    #[cfg(unix)]
    #[tokio::test]
    async fn shutdown_handoff_records_unproven_pane_retirement_without_reallocating_on_restart() {
        if !runs_alone_for_tty_fd_count(
            "project_runtime::owner::tests::shutdown_handoff_records_unproven_pane_retirement_without_reallocating_on_restart",
        ) {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        settle_tty_fds();
        let baseline = open_tty_fds();
        let id = "fd-restore".to_string();
        let pane = Pane::new(
            id.clone(),
            "/bin/sh".into(),
            vec!["-c".into(), "echo gwt-8128-probe-output; sleep 120".into()],
            80,
            24,
            HashMap::new(),
            Some(root.path().to_path_buf()),
        )
        .unwrap();
        let pty = pane.shared_pty();
        pty.disarm_termination().unwrap();
        let pid = pty.process_id().unwrap();

        let (mut state, receiver, handle) = owner_fixture(root.path());
        state.retirements.insert(
            (id.clone(), 1),
            Some(Retirement::Pane {
                pane: Box::new(pane),
                operation_id: None,
                _initial_prompt_file: None,
            }),
        );
        state.reconciliation.attempts.insert(
            ReconciliationTarget::Retirement(id.clone(), 1),
            ReconciliationAttempt::Attempted,
        );
        let owner = spawn_owner_worker(move || run_fixture_owner(state, receiver));
        await_needs_human(&handle).await;
        handle.shutdown().await;
        owner.join().unwrap();
        // The last handle is gone: the first owner's teardown released the
        // descriptors even though the disarmed child could not be proven
        // exited and may still be alive.
        drop(pty);
        settle_tty_fds();
        assert_eq!(
            open_tty_fds(),
            baseline,
            "owner teardown must not leave the unproven pane's descriptors behind"
        );

        let (mut state, receiver, restarted) = owner_fixture(root.path());
        state.host_instance_id = "replacement-host".into();
        let owner = spawn_owner_worker(move || run_fixture_owner(state, receiver));
        let health = restarted
            .request(request(OwnerCommand::Health))
            .await
            .unwrap();
        assert_eq!(health["panes"], 0);
        assert_eq!(health["reconciliation_required"], false);
        let batch = &health["previous_shutdown_retirements"][0];
        assert_eq!(batch["host_instance_id"], "host");
        let record = &batch["retirements"][0];
        assert_eq!(record["id"], id);
        assert_eq!(record["incarnation"], 1);
        assert_eq!(record["kind"], "pane");
        assert_eq!(record["child_pid"], pid);
        assert_eq!(record["observation"], "unconfirmed");
        restarted
            .test_tick_reconciliation(
                // test-hygiene: allow-wall-clock-deadline Advances the injected owner tick; restore must stay observation-only.
                std::time::Instant::now() + std::time::Duration::from_secs(31),
            )
            .await
            .unwrap();
        restarted
            .test_tick_reconciliation(
                // test-hygiene: allow-wall-clock-deadline Advances the injected owner tick again; restore must stay observation-only.
                std::time::Instant::now() + std::time::Duration::from_secs(62),
            )
            .await
            .unwrap();
        settle_tty_fds();
        assert_eq!(
            open_tty_fds(),
            baseline,
            "restart observation must not allocate or respawn a PTY for the unproven record"
        );
        // SAFETY: pid is this test's own PTY session leader; its group
        // holds only the fixture shell and its children. The child was
        // disarmed before handoff, so signal it directly.
        unsafe {
            libc::kill(-(pid as libc::pid_t), libc::SIGKILL);
            libc::kill(pid as libc::pid_t, libc::SIGKILL);
        }
        restarted.shutdown().await;
        owner.join().unwrap();
    }
    #[tokio::test]
    async fn issue7619_shutdown_preserves_live_child_and_restarts_observation() {
        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path().join("home"));
        let (_, pane) = unbound_fixture(root.path());
        let pty = pane.shared_pty();
        let pid = pty.process_id().unwrap();
        let (mut state, receiver, handle) = owner_fixture(root.path());
        state
            .install_pane("pane".into(), 1, pane, Arc::new(AtomicBool::new(true)))
            .unwrap();
        let mut runtime = state.runtimes.remove("pane").unwrap();
        let started_at = runtime.child_started_at.unwrap();
        // On startup, this recorded birth names a different process than the live PID.
        let recorded_birth = started_at + 1;
        runtime.child_started_at = Some(recorded_birth);
        state.retirements.insert(
            ("pane".into(), 1),
            Some(Retirement::Runtime {
                runtime: Box::new(runtime),
                cause: CloseCause::ExplicitClose,
            }),
        );
        state.reconciliation.attempts.insert(
            ReconciliationTarget::Retirement("pane".into(), 1),
            ReconciliationAttempt::Attempted,
        );
        let owner = spawn_owner_worker(move || run_fixture_owner(state, receiver));
        let health = handle.request(request(OwnerCommand::Health)).await.unwrap();
        assert_eq!(health["reconciliation_needs_human"], true);
        let guard = std::time::Duration::from_secs(10);
        // test-hygiene: allow-wall-clock-deadline Hang guard for an exhausted owner that previously never completed shutdown.
        let shutdown = tokio::time::timeout(guard, handle.shutdown()).await;
        if shutdown.is_err() {
            let _ = crate::session_finalizer::kill_and_reap(&pty, "pane");
            let _ = handle
                .request(request(OwnerCommand::Close {
                    id: "pane".into(),
                    incarnation: 1,
                }))
                .await;
        }
        shutdown.expect("exhausted retirement must acknowledge shutdown");
        owner.join().unwrap();

        let (mut state, receiver, restarted) = owner_fixture(root.path());
        state.host_instance_id = "replacement-host".into();
        let owner = spawn_owner_worker(move || run_fixture_owner(state, receiver));
        let health = restarted
            .request(request(OwnerCommand::Health))
            .await
            .unwrap();
        restarted.shutdown().await;
        owner.join().unwrap();
        let alive = crate::process::host_process_start_time(pid) == Some(started_at)
            && pty.try_wait().unwrap().is_none();
        if alive && pty.termination_disarmed() {
            // SAFETY: this is the test's live PTY child and its exact birth matches.
            assert_eq!(unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) }, 0);
            pty.wait().unwrap();
        } else {
            let _ = crate::session_finalizer::kill_and_reap(&pty, "pane");
        }
        assert!(
            alive,
            "retirement handoff and reconciliation must leave the fixture child unsignaled"
        );
        assert!(pty.termination_disarmed());
        let batch = &health["previous_shutdown_retirements"][0];
        assert_eq!(batch["host_instance_id"], "host");
        let record = &batch["retirements"][0];
        assert_eq!(record["id"], "pane");
        assert_eq!(record["incarnation"], 1);
        assert_eq!(record["child_pid"], pid);
        assert_eq!(record["child_started_at"], recorded_birth);
        assert_eq!(record["observation"], "child_identity_changed");
    }

    #[tokio::test]
    async fn shutdown_waits_for_an_already_running_close_finalizer() {
        let root = tempfile::tempdir().unwrap();
        let capabilities = AgentCapabilityRegistry::default();
        let (sender, receiver) = mpsc::channel();
        let (events, _) = broadcast::channel(16);
        let handle = OwnerHandle {
            sender: sender.clone(),
            events: events.clone(),
            residency: tokio::sync::watch::channel(ResidencySnapshot::default()).1,
            monitor_runtime_scan: Default::default(),
        };
        let pane = super::super::spawn_unbound_pane(
            "pane",
            SpawnConfig {
                command: "/bin/sh".into(),
                args: vec!["-c".into(), "read line".into()],
                cols: 80,
                rows: 24,
                env: Default::default(),
                remove_env: Vec::new(),
                cwd: Some(root.path().to_path_buf()),
            },
            None,
            1,
            None,
            false,
        )
        .unwrap();
        let child_pid = pane.pty().process_id().unwrap();
        let (entered, wait_entered) = oneshot::channel();
        let (release, wait_release) = mpsc::channel();
        let finalizer = thread::spawn(move || {
            let _ = entered.send(());
            wait_release.recv().unwrap();
        });
        let runtime = WindowRuntime {
            project_root: root.path().into(),
            policy: Default::default(),
            _initial_prompt_file: None,
            registry_cleanup: None,
            close_handoff: None,
            self_close: None,
            close_monitor_snapshot: None,
            pm_lifecycle: None,
            rollback_monitor_failure: None,
            member_cleanup: None,
            started_at_ms: 0,
            child_started_at: None,
            current: Arc::new(AtomicBool::new(true)),
            detail: None,
            told: None,
            ordinary_error_detail: None,
            last_output_at: None,
            last_published_output_seq: 0,
            told_deleted: false,
            pty: pane.shared_pty(),
            incarnation: 1,
            pane: Arc::new(Mutex::new(pane)),
            output_thread: None,
            status_thread: Some(finalizer),
            pending_exit: None,
            exit_drained: false,
            worker_error: None,
            pty_status: crate::WindowProcessStatus::Running,
            hook_status: None,
            output_bytes: 0,
            launched_by: std::process::id(),
            seat_note: None,
            agent: None,
        };
        let state = OwnerState {
            test_continue_before_receive: None,
            issue_client_factory: super::super::launch::default_issue_client_factory(),
            test_dispatch_barriers: Vec::new(),
            #[cfg(any(test, feature = "test-gh-guard"))]
            test_operation_clock: None,
            #[cfg(any(test, feature = "test-gh-guard"))]
            test_reconciler: None,
            policy_usage_accounts: Vec::new(),
            policy_capacity_resumes: HashMap::new(),
            account_switches: HashMap::new(),
            words_at_a_menu: Vec::new(),
            agent_registry: super::super::agent_dispatch::load_owner_registry(root.path()),
            shared_registry_initialization: None,
            registry_projection: crate::persistence::empty_workspace_state(),
            registry_refresh_waiting: false,
            pty_writers: Arc::new(std::sync::RwLock::new(HashMap::new())),
            monitor_runtime_scan: Default::default(),
            agent_dispatch_jobs: 0,
            deferred_agent_frontend: HashMap::new(),
            pending_agent_self_closes: HashMap::new(),
            #[cfg(any(test, feature = "test-gh-guard"))]
            next_capacity_checkpoint: None,
            #[cfg(any(test, feature = "test-gh-guard"))]
            next_launch_checkpoint: None,
            #[cfg(any(test, feature = "test-gh-guard"))]
            test_pty_start_gate: None,
            root: root.path().to_path_buf(),
            project_key: "0123456789abcdef".into(),
            runtimes: HashMap::from([("pane".into(), runtime)]),
            project_stop_operation: None,
            policy_store: Default::default(),
            clients: ClientHub::default(),
            issuer: AgentCapabilityIssuer::new(
                "http://127.0.0.1/hook".into(),
                "ws://127.0.0.1/pane".into(),
                "ws://127.0.0.1/pane".into(),
                capabilities.clone(),
            ),
            host_instance_id: "host".into(),
            sender,
            events,
            pending: HashMap::new(),
            closing: HashMap::new(),
            next_incarnation: 1,
            pending_transport: VecDeque::new(),
            stopping: false,
            gui_presence: GuiPresence::default(),
            next_gui_presence_id: 0,
            quit_note: crate::project_runtime::quit_note::QuitNote::of("test"),
            residency: tokio::sync::watch::channel(ResidencySnapshot::default()).0,
            shutdown_replies: Vec::new(),
            retiring: 0,
            input_jobs: 0,
            switch_job_inflight: false,
            next_switch_drive: None,
            pm_wake_permits: Default::default(),
            agent_operations: HashMap::new(),
            retirements: HashMap::new(),
            ended: VecDeque::new(),
            reconciliation: ReconciliationRecovery::default(),
            previous_shutdown_retirements: Vec::new(),
            readiness: HashMap::new(),
            close_replies: HashMap::new(),
            continue_work_outcomes: HashMap::new(),
            continue_work_waiters: HashMap::new(),
            first_message: None,
            deferred_readiness_closes: HashMap::new(),
            binding_retries: HashMap::new(),
        };
        let owner_thread = thread::spawn(move || run_fixture_owner(state, receiver));
        let (close_reply, close) = oneshot::channel();
        assert!(handle
            .sender
            .send(OwnerMessage::Request(
                OwnerRequest {
                    project_key: "0123456789abcdef".into(),
                    command: OwnerCommand::Close {
                        id: "pane".into(),
                        incarnation: 1
                    },
                },
                close_reply
            ))
            .is_ok());
        assert!(handle
            .request(OwnerRequest {
                project_key: "0123456789abcdef".into(),
                command: OwnerCommand::Health
            })
            .await
            .is_ok());
        wait_entered.await.unwrap();
        let (shutdown, mut shutdown_done) = oneshot::channel();
        assert!(handle.sender.send(OwnerMessage::Shutdown(shutdown)).is_ok());
        // A rejected launch is a mailbox barrier after shutdown was received.
        let health = handle
            .request(OwnerRequest {
                project_key: "0123456789abcdef".into(),
                command: OwnerCommand::LaunchShell {
                    id: "rejected".into(),
                    command: "/bin/sh".into(),
                    args: vec![],
                    cols: 80,
                    rows: 24,
                },
            })
            .await;
        assert!(health.is_err(), "a draining owner must reject new requests");
        let premature = shutdown_done.try_recv().is_ok();
        release.send(()).unwrap();
        assert!(
            !premature,
            "shutdown acknowledged before the captured reader/status workers joined"
        );
        shutdown_done.await.unwrap();
        assert!(close.await.unwrap().is_ok());
        owner_thread.join().unwrap();
        assert!(
            !crate::process::is_process_alive(child_pid),
            "shutdown must reap the captured PTY child"
        );
    }
    #[tokio::test]
    async fn committed_monitor_retry_removes_only_its_exact_exited_runtime() {
        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        let (mut state, receiver, handle) = owner_fixture(root.path());
        let (mut snapshot, pane) = unbound_fixture(root.path());
        snapshot.linked_issue_number = Some(4131);
        snapshot.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
        let current = Arc::new(AtomicBool::new(true));
        state
            .install_pane("pane".into(), 1, pane, current.clone())
            .unwrap();
        let runtime = state.runtimes.get_mut("pane").unwrap();
        runtime.pty_status = WindowProcessStatus::Error;
        runtime.policy.recoverable_error = true;
        runtime.agent = Some(AgentRuntimeRecord {
            feedback: Some(super::super::launch_payload::LaunchFeedbackContext {
                client_id: "fixture".into(),
                title: "Issues".into(),
                scheduler_issue_number: Some(4131),
                scheduler_delivery_id: None,
                scheduler_project_root: Some(root.path().into()),
                scheduler_session_mode: Some(gwt_agent::SessionMode::Normal),
                scheduler_autonomous_handoff: None,
                scheduler_autonomous_submit_started: false,
                scheduler_review_dispatch: false,
                pending_review_dispatch: None,
            }),
            monitor_owner: None,
            monitor_terminal_failure: None,
            monitor_answer_inflight: false,
            binding_repair_inflight: false,
            monitor_source: None,
            monitor_commit_inflight: false,
            monitor_ready: false,
            monitor_retry_at: None,
            monitor_startup_reported: false,
            monitor_startup_at: None,
            monitor_adopt_claim: false,
            monitor_ack_replies: Vec::new(),
            current,
            active: active_fixture(root.path(), &snapshot),
            snapshot,
            capability_token: None,
            issuer: state.issuer.clone(),
            pending_fresh: None,
            pending_fresh_activation_poll_at: None,
            pending_continue: None,
            purpose_title: None,
            readiness_deadline: None,
        });
        state.retire_retried_monitor_runtime("pane", 1, 4131);
        assert!(
            state.runtimes.contains_key("pane"),
            "a live quota/trust pane stays"
        );
        assert!(
            crate::session_finalizer::kill_and_reap(&state.runtimes["pane"].pty, "pane").unwrap()
        );
        state.retire_retried_monitor_runtime("pane", 2, 4131);
        state.retire_retried_monitor_runtime("pane", 1, 4132);
        assert!(
            state.runtimes.contains_key("pane"),
            "replacement or foreign ownership stays"
        );
        state.retire_retried_monitor_runtime("pane", 1, 4131);
        assert!(
            !state.runtimes.contains_key("pane"),
            "the retried dead pane must not block admission"
        );
        let actor = spawn_owner_worker(move || run_fixture_owner(state, receiver));
        handle.shutdown().await;
        actor.join().unwrap();
    }

    #[tokio::test]
    async fn legacy_pm_owner_reap_releases_its_original_member_after_selection_changes() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let root = home.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let worktree = crate::pm_registry::pm_worktree_path_for_repo_path(&root);
        std::fs::create_dir_all(&worktree).unwrap();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let (mut snapshot, pane) = unbound_fixture(&worktree);
        let pty = pane.shared_pty();
        struct PmChildGuard(Arc<PtyHandle>);
        impl Drop for PmChildGuard {
            fn drop(&mut self) {
                let _ = crate::session_finalizer::kill_and_reap(&self.0, "pane");
            }
        }
        let _cleanup = PmChildGuard(pty.clone());
        snapshot.agent_id = gwt_agent::AgentId::ClaudeCode;
        snapshot.repo_hash = Some(gwt_core::paths::project_scope_hash(&root).to_string());
        snapshot.project_state_root = Some(root.clone());
        snapshot.agent_name = Some("Legacy PM".into());
        snapshot.model = Some("old-conversation-model".into());
        snapshot.agent_session_id = Some("legacy-pm-conversation".into());
        snapshot.update_status(gwt_agent::AgentStatus::Running);
        snapshot.save(&sessions).unwrap();
        let pm_path = crate::pm_registry::pm_prefs_path_for_repo_path(&root);
        let mut prefs = crate::pm_registry::PmPrefs {
            registration: Some(crate::pm_registry::PmRegistration {
                session_id: snapshot.id.clone(),
                agent_id: "claude".into(),
                worktree_path: worktree.to_string_lossy().into_owned(),
                created_at: Some(snapshot.created_at.to_rfc3339()),
                consecutive_crashes: 0,
                next_not_before: None,
            }),
            ..Default::default()
        };
        prefs.settings.launch_profile = Some(crate::pm_registry::PmLaunchProfile {
            agent_id: "codex".into(),
            model: Some("next-new-model".into()),
            reasoning: None,
            version: None,
            codex_speed: None,
            fast_mode: None,
        });
        crate::pm_registry::save_pm_prefs(&pm_path, &prefs).unwrap();
        let imported = crate::agent_names::read_project_roster(&root, &sessions).unwrap();
        let old_id = imported.members[0].agent_member_id.clone();
        let added = crate::agent_names::mutate_project_roster(
            &root,
            &sessions,
            crate::agent_names::AgentRosterAction::Add {
                model: None,
                reasoning: None,
                agent_id: Some("codex".into()),
                name: Some("Successor PM".into()),
                pm_eligible: true,
            },
            Some(imported.revision),
        )
        .unwrap();
        let successor_id = added.members.last().unwrap().agent_member_id.clone();
        let selected = crate::agent_names::mutate_project_roster(
            &root,
            &sessions,
            crate::agent_names::AgentRosterAction::SelectPm {
                member_id: successor_id.clone(),
            },
            Some(added.revision),
        )
        .unwrap();
        assert!(
            selected
                .members
                .iter()
                .find(|member| member.agent_member_id == old_id)
                .unwrap()
                .assignment
                .is_some(),
            "selection keeps the live old PM reservation"
        );
        let (mut state, receiver, handle) = owner_fixture(&root);
        let current = Arc::new(AtomicBool::new(true));
        state
            .install_pane("pane".into(), 1, pane, current.clone())
            .unwrap();
        let runtime = state.runtimes.get_mut("pane").unwrap();
        assert!(runtime.member_cleanup.is_none());
        runtime.agent = Some(AgentRuntimeRecord {
            feedback: None,
            monitor_owner: None,
            monitor_terminal_failure: None,
            monitor_answer_inflight: false,
            binding_repair_inflight: false,
            monitor_source: None,
            monitor_ack_replies: Vec::new(),
            monitor_adopt_claim: false,
            monitor_commit_inflight: false,
            monitor_ready: false,
            monitor_retry_at: None,
            monitor_startup_reported: false,
            monitor_startup_at: None,
            current,
            active: active_fixture(&worktree, &snapshot),
            snapshot: snapshot.clone(),
            capability_token: None,
            issuer: state.issuer.clone(),
            pending_fresh: None,
            pending_fresh_activation_poll_at: None,
            pending_continue: None,
            purpose_title: None,
            readiness_deadline: None,
        });
        let mut events = handle.subscribe();
        let actor_home = home.path().to_path_buf();
        let actor = thread::spawn(move || {
            let _home = gwt_core::test_support::ScopedGwtHome::set(actor_home);
            run_fixture_owner(state, receiver);
        });
        handle
            .request(request(OwnerCommand::Input {
                id: "pane".into(),
                incarnation: 1,
                data: b"finish\n".to_vec(),
            }))
            .await
            .unwrap();
        // test-hygiene: allow-wall-clock-deadline Bounds the actual owned PTY completion; exact durable assertions determine success.
        let terminal = tokio::time::timeout(gwt_core::deadline_budget::HANG_GUARD, async {
            loop {
                if matches!(events.recv().await.unwrap(), OwnerEvent::Status { ref id, incarnation: 1, exit_confirmed: true, .. } if id == "pane") { break; }
            }
        }).await;
        handle.request(request(OwnerCommand::Health)).await.unwrap();
        handle.shutdown().await;
        actor.join().unwrap();
        assert!(terminal.is_ok());
        assert!(pty.tree_exit_confirmed());
        let after = crate::agent_names::read_project_roster(&root, &sessions).unwrap();
        assert!(
            after
                .members
                .iter()
                .find(|member| member.agent_member_id == old_id)
                .unwrap()
                .assignment
                .is_none(),
            "the actual legacy owner reap must release only its original assignment"
        );
        assert_eq!(
            after
                .members
                .iter()
                .find(|member| member.agent_member_id == successor_id)
                .unwrap()
                .pm_project_key,
            snapshot.repo_hash
        );
        let historical =
            gwt_agent::Session::load(&sessions.join(format!("{}.toml", snapshot.id))).unwrap();
        assert_eq!(historical.agent_member_id, None);
        assert_eq!(historical.agent_name, snapshot.agent_name);
        assert_eq!(historical.model, snapshot.model);
        assert_eq!(historical.agent_session_id, snapshot.agent_session_id);
        assert_eq!(
            crate::pm_registry::load_pm_prefs(&pm_path)
                .unwrap()
                .settings,
            prefs.settings
        );
        assert!(!crate::scheduler_prefs_path_for_repo_path(&root).exists());
    }

    #[test]
    fn reaped_member_release_uses_stored_project_after_root_disappears() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let root = home.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let member = crate::agent_names::reserve_project_member(
            &root, &sessions, "reaped", None, None, None, None,
        )
        .unwrap();
        let (mut snapshot, pane) = unbound_fixture(&root);
        snapshot.agent_member_id = Some(member.agent_member_id.clone());
        snapshot.agent_id = gwt_agent::AgentId::Codex;
        snapshot.repo_hash = None;
        snapshot.save(&sessions).unwrap();
        crate::agent_names::bind_project_member_session(
            &root,
            &member.agent_member_id,
            "reaped",
            &snapshot.id,
        )
        .unwrap();
        let pty = pane.shared_pty();
        assert!(pty.process_id().is_some_and(|pid| pid != 0));
        crate::session_finalizer::kill_and_reap(&pty, "pane").unwrap();
        assert!(pty.tree_exit_confirmed());
        snapshot.update_status(gwt_agent::AgentStatus::Stopped);
        snapshot.save(&sessions).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        assert!(crate::agent_names::release_reaped_project_member(
            &root, &sessions, &snapshot, "wrong", &pty
        )
        .is_err());
        let mut other_session = snapshot.clone();
        other_session.id = "different-session".into();
        assert!(crate::agent_names::release_reaped_project_member(
            &root,
            &sessions,
            &other_session,
            "reaped",
            &pty
        )
        .is_err());
        assert!(!crate::agent_registry::SessionMemberSnapshot::load()
            .unwrap()
            .assignments_for_member(&member.agent_member_id)
            .unwrap()
            .is_empty());
        crate::agent_names::release_reaped_project_member(
            &root, &sessions, &snapshot, "reaped", &pty,
        )
        .unwrap();
        let saved = crate::agent_registry::SessionMemberSnapshot::load()
            .unwrap()
            .assignments_for_member(&member.agent_member_id)
            .unwrap();
        assert!(saved.is_empty(), "exact reaped member must be released");
    }

    #[tokio::test]
    async fn natural_exit_commits_session_receipt_and_stopped_state_before_terminal_projection() {
        check_exit_after_reader_drain(false, false, None).await;
    }

    /// AC-016 of SPEC core/agent-interruption-lifecycle.
    #[tokio::test]
    async fn clean_exit_in_the_middle_of_a_turn_is_kept_as_interrupted() {
        check_exit_after_reader_drain(false, false, Some(WindowProcessStatus::Running)).await;
    }

    #[tokio::test]
    async fn reader_failure_before_clean_exit_retains_diagnostics_after_drain() {
        check_exit_after_reader_drain(true, false, None).await;
    }

    #[tokio::test]
    async fn finalizer_killed_pty_is_published_as_stopped() {
        // Even in the middle of a turn: gwt itself ended this one.
        check_exit_after_reader_drain(false, true, Some(WindowProcessStatus::Running)).await;
    }

    async fn check_exit_after_reader_drain(
        reader_error: bool,
        finalized: bool,
        hook_status: Option<WindowProcessStatus>,
    ) {
        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let (mut state, receiver, handle) = owner_fixture(root.path());
        let (mut snapshot, pane) = unbound_fixture(root.path());
        snapshot.update_status(gwt_agent::AgentStatus::Running);
        snapshot.restore_window_on_startup = true;
        snapshot.save(&sessions).unwrap();
        let child_pid = pane.pty().process_id().unwrap();
        let issued = state.issuer.issue(root.path(), &snapshot.id).unwrap();
        let current = Arc::new(AtomicBool::new(true));
        state
            .install_pane("pane".into(), 1, pane, current.clone())
            .unwrap();
        state.runtimes.get_mut("pane").unwrap().agent = Some(AgentRuntimeRecord {
            feedback: None,
            monitor_owner: None,
            monitor_terminal_failure: None,
            monitor_answer_inflight: false,
            binding_repair_inflight: false,
            monitor_source: None,
            monitor_ack_replies: Vec::new(),
            monitor_adopt_claim: false,
            monitor_commit_inflight: false,
            monitor_ready: false,
            monitor_retry_at: None,
            monitor_startup_reported: false,
            monitor_startup_at: None,
            current,
            active: active_fixture(root.path(), &snapshot),
            snapshot: snapshot.clone(),
            capability_token: Some(issued.token),
            issuer: state.issuer.clone(),
            pending_fresh: None,
            pending_fresh_activation_poll_at: None,
            pending_continue: None,
            purpose_title: None,
            readiness_deadline: None,
        });
        state.runtimes.get_mut("pane").unwrap().hook_status = hook_status;
        let mut events = handle.subscribe();
        if reader_error {
            // Queue a real exit 0, then deliver the reader failure before the
            // actor consumes either worker's terminal observation.
            state.runtimes["pane"]
                .pty
                .write_machine_input(b"finish\n")
                .unwrap();
            state.runtimes["pane"].pty.wait().unwrap();
            state.runtimes["pane"]
                .pane
                .lock()
                .unwrap()
                .check_status()
                .unwrap();
            state.owner_status_event(
                "pane".into(),
                1,
                WindowProcessStatus::Error,
                Some("reader failed before EOF".into()),
                false,
            );
        }
        if finalized {
            state.runtimes["pane"].pty.record_finalizer_stop();
            assert!(
                crate::session_finalizer::kill_and_reap(&state.runtimes["pane"].pty, "pane")
                    .unwrap()
            );
        }
        let actor = spawn_owner_worker(move || run_fixture_owner(state, receiver));
        if !reader_error && !finalized {
            handle
                .request(request(OwnerCommand::Input {
                    id: "pane".into(),
                    incarnation: 1,
                    data: b"finish\n".to_vec(),
                }))
                .await
                .unwrap();
        }
        // test-hygiene: allow-wall-clock-deadline Bounds the actual terminal owner event; durable/process assertions determine success.
        let terminal = tokio::time::timeout(gwt_core::deadline_budget::HANG_GUARD, async {
            loop {
                if let OwnerEvent::Status {
                    ref id,
                    incarnation: 1,
                    exit_confirmed: true,
                    status,
                    ref detail,
                    ..
                } = events.recv().await.unwrap()
                {
                    if id == "pane" {
                        break (status, detail.clone());
                    }
                }
            }
        })
        .await;
        handle.request(request(OwnerCommand::Health)).await.unwrap();
        let (status, detail) = terminal.unwrap();
        if reader_error {
            assert_eq!(status, WindowProcessStatus::Error);
            let inventory = handle
                .request(request(OwnerCommand::ListPanes))
                .await
                .unwrap();
            assert_eq!(
                inventory["panes"].as_array().unwrap().len(),
                1,
                "reader failure must not become a clean natural close after drain"
            );
            assert!(!std::iter::from_fn(|| events.try_recv().ok())
                .any(|event| matches!(event, OwnerEvent::WindowRemoved { .. })));
            handle.shutdown().await;
            actor.join().unwrap();
            return;
        }
        let observed =
            gwt_agent::Session::load(&sessions.join(format!("{}.toml", snapshot.id))).unwrap();
        let child_gone = !crate::process::is_process_alive(child_pid);
        let cut_off = !finalized && hook_status.is_some();
        let removed = std::iter::from_fn(|| events.try_recv().ok())
            .any(|event| matches!(event, OwnerEvent::WindowRemoved { .. }));
        handle.shutdown().await;
        actor.join().unwrap();
        assert_eq!(
            removed, !cut_off,
            "only an agent that finished its turn closes its window"
        );
        if cut_off {
            assert_eq!(status, WindowProcessStatus::Interrupted);
            assert!(detail
                .unwrap()
                .starts_with("The agent ended before it finished its turn"));
        } else {
            assert_eq!(status, WindowProcessStatus::Stopped);
        }
        assert_eq!(
            observed.status,
            if cut_off {
                gwt_agent::AgentStatus::Interrupted
            } else {
                gwt_agent::AgentStatus::Stopped
            },
            "natural exit must be finalized by its physical project owner"
        );
        assert_eq!(
            observed.last_exit_code,
            Some(u32::from(finalized)),
            "Session must retain the physical exit receipt"
        );
        assert!(
            !observed.restore_window_on_startup,
            "an Agent that ended by itself does not start again at the next launch"
        );
        assert!(
            child_gone,
            "terminal projection must follow owned child exit"
        );
    }
    #[tokio::test]
    async fn cached_completed_launch_does_not_block_exact_stopped_husk_close() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let root = home.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let mut snapshot = gwt_agent::Session::new(
            &root,
            "main",
            gwt_agent::AgentId::Custom("owner-fixture".into()),
        );
        snapshot.status = gwt_agent::AgentStatus::Stopped;
        snapshot.restore_window_on_startup = true;
        snapshot.save(&sessions).unwrap();
        let (mut state, receiver, handle) = owner_fixture(&root);
        state.project_key = gwt_core::paths::project_scope_hash(&root).to_string();
        let key = state.project_key.clone();
        let id = format!("{key}::stopped");
        let registry = state.agent_registry.as_ref().unwrap().clone();
        let row = super::super::agent_dispatch::owned_process_window_state(
            &root,
            &id,
            Some(&snapshot),
            None,
            None,
            None,
        )
        .unwrap();
        super::super::agent_dispatch::publish_owned_process_window(
            &registry,
            &root,
            &id,
            None,
            row,
            &AtomicBool::new(true),
        )
        .map_err(|error| error.detail)
        .unwrap();
        state.refresh_registry_projection();
        let launch_request = serde_json::to_value(OwnerCommand::LaunchAgent {
            id: id.clone(),
            operation_id: "completed".into(),
            tab_id: key.clone(),
            config: Box::new(gwt_agent::AgentLaunchBuilder::new(snapshot.agent_id.clone()).build()),
            metadata: Box::default(),
            cols: 80,
            rows: 24,
        })
        .unwrap();
        state.agent_operations.insert(
            "completed".into(),
            AgentOperation {
                pane_create_timer: None,
                session_id: Some(snapshot.id.clone()),
                early_events: VecDeque::new(),
                request: launch_request.clone(),
                id: id.clone(),
                incarnation: 1,
                current: Arc::new(AtomicBool::new(false)),
                replies: Vec::new(),
                cancel_replies: Vec::new(),
                cancellation_cleaned: false,
                stale_monitor_cleanup: None,
                manual_predecessor_stopped: None,
                retained_manual_failure: None,
                pending_continue: None,
                failed_session: None,
                result: Some(Ok(json!({"id":id}))),
            },
        );
        state.continue_work_outcomes.insert(
            "continued".into(),
            super::super::continuation::CachedContinueWorkOutcome {
                work_id: "work/fixture".into(),
                outcome: crate::ContinueWorkOutcomeKind::FocusedExisting,
                message: None,
                error_code: None,
                retryable: false,
            },
        );
        gwt_core::project_execution_policy::choose(
            &root,
            &issue6682_request(gwt_core::project_execution_policy::Choice::Stop),
        )
        .unwrap();
        let owner_home = home.path().to_path_buf();
        let actor = thread::spawn(move || {
            let _home = gwt_core::test_support::ScopedGwtHome::set(owner_home);
            run_fixture_owner(state, receiver);
        });
        let replayed = handle
            .request(OwnerRequest {
                project_key: key.clone(),
                command: serde_json::from_value(launch_request.clone()).unwrap(),
            })
            .await
            .unwrap();
        assert_eq!(replayed, json!({"id":id}));
        let mut changed = launch_request.clone();
        changed["rows"] = json!(25);
        assert!(handle
            .request(OwnerRequest {
                project_key: key.clone(),
                command: serde_json::from_value(changed).unwrap(),
            })
            .await
            .unwrap_err()
            .contains("different launch"));
        let mut fresh = launch_request;
        fresh["operation_id"] = json!("new-operation");
        assert!(handle
            .request(OwnerRequest {
                project_key: key.clone(),
                command: serde_json::from_value(fresh).unwrap(),
            })
            .await
            .unwrap_err()
            .contains("user_stop"));
        let continued = handle
            .request(OwnerRequest {
                project_key: key.clone(),
                command: OwnerCommand::ContinueWork {
                    client_id: "client".into(),
                    operation_id: "continued".into(),
                    work_id: "work/fixture".into(),
                },
            })
            .await
            .unwrap();
        assert_eq!(continued["accepted"], true);
        let result = handle
            .request(OwnerRequest {
                project_key: key,
                command: OwnerCommand::CloseStoppedSession {
                    session_id: snapshot.id.clone(),
                    expected: Box::new(snapshot.clone()),
                },
            })
            .await;
        // test-hygiene: allow-wall-clock-deadline Hang guard for the actual owner mailbox drain, not an elapsed-time assertion.
        tokio::time::timeout(std::time::Duration::from_secs(10), handle.shutdown())
            .await
            .expect("stopped husk cleanup must let the owner drain");
        actor.join().unwrap();
        assert!(
            result.is_ok(),
            "cached completed receipt is not an active/pending Session: {result:?}"
        );
        assert!(
            !gwt_agent::Session::load(&sessions.join(format!("{}.toml", snapshot.id)))
                .unwrap()
                .restore_window_on_startup
        );
        assert!(!crate::persistence::load_workspace_state(
            &crate::persistence::workspace_state_path(&root)
        )
        .unwrap()
        .windows
        .iter()
        .any(|row| row.id == "stopped"));
    }
    #[tokio::test]
    async fn queued_pane_sync_skips_disconnected_client_and_serves_reconnect() {
        use crate::agent_capability::AgentFrontendRequest;
        use crate::project_transport::DrainStep;

        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        let (session, _) = unbound_fixture(root.path());
        let (mut state, receiver, handle) = owner_fixture(root.path());
        let token = state.issuer.issue(root.path(), &session.id).unwrap().token;
        let grant = state.issuer.grant_for_test(&token).unwrap();
        let old_client = "expired-pane-sync";
        let new_client = "reconnected-pane-sync";
        state.clients.register_pane_for_test(old_client.into());
        state
            .pending_transport
            .push_back(TransportEvent::AgentFrontend {
                client_id: old_client.into(),
                grant: grant.clone(),
                request: AgentFrontendRequest::Ready,
            });
        state.clients.unregister(old_client);

        state.resume_agent_transport();
        let expired_jobs = state.agent_dispatch_jobs;
        let queue = state.clients.register_pane_for_test(new_client.into());
        state.handle_transport_event(TransportEvent::AgentFrontend {
            client_id: new_client.into(),
            grant,
            request: AgentFrontendRequest::Ready,
        });
        let owner = spawn_owner_worker(move || run_fixture_owner(state, receiver));
        // test-hygiene: allow-wall-clock-deadline Bound fixture I/O while a new client waits for its sync completion.
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while let DrainStep::Message { kind, .. } = queue.next().await {
                if kind == "pane_sync_complete" {
                    return;
                }
            }
            panic!("reconnected client closed before sync completion");
        })
        .await
        .expect("reconnected client sync completion");
        // test-hygiene: allow-wall-clock-deadline Bound fixture shutdown after dispatch has drained.
        tokio::time::timeout(std::time::Duration::from_secs(10), handle.shutdown())
            .await
            .unwrap();
        owner.join().unwrap();
        assert_eq!(expired_jobs, 0, "closed client still started a worker");
    }

    #[tokio::test]
    async fn stalled_self_close_worker_leaves_the_runtime_with_the_owner() {
        use super::super::agent_frontend::{
            set_owner_agent_dispatch_test_hook, OwnerAgentDispatchTestStage,
        };

        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        let (snapshot, pane) = unbound_fixture(root.path());
        let (mut state, receiver, handle) = owner_fixture(root.path());
        state.project_key = gwt_core::paths::project_scope_hash(root.path()).to_string();
        let id = format!("{}::pane", state.project_key);
        let registry = state.agent_registry.as_ref().unwrap();
        let row = super::super::agent_dispatch::owned_process_window_state(
            root.path(),
            &id,
            Some(&snapshot),
            None,
            None,
            None,
        )
        .unwrap();
        super::super::agent_dispatch::publish_owned_process_window(
            registry,
            root.path(),
            &id,
            None,
            row,
            &AtomicBool::new(true),
        )
        .map_err(|error| error.detail)
        .unwrap();
        state
            .install_pane(id.clone(), 1, pane, Arc::new(AtomicBool::new(true)))
            .unwrap();
        let token = state.issuer.issue(root.path(), &snapshot.id).unwrap().token;
        let grant = state.issuer.grant_for_test(&token).unwrap();
        let (entered, wait_for_worker) = mpsc::channel();
        let (release, wait_for_release) = mpsc::channel::<()>();
        let _hook = set_owner_agent_dispatch_test_hook(
            &grant,
            OwnerAgentDispatchTestStage::BeforeDispatch,
            move || {
                let _ = entered.send(());
                let _ = wait_for_release.recv();
            },
        );
        let (responder, acceptance) = crate::agent_capability::AgentSelfCloseResponder::channel();
        state.dispatch_agent_frontend(
            "origin".into(),
            grant,
            crate::agent_capability::AgentFrontendRequest::CloseWindow {
                id: id.clone(),
                request_id: Some(uuid::Uuid::new_v4().to_string()),
                responder: Some(responder),
            },
        );
        gwt_core::test_support::recv_event(&wait_for_worker, "self-close worker entered");
        let owner_retained_pane =
            state.runtimes.contains_key(&id) && !state.closing.contains_key(&id);
        drop(acceptance);
        drop(release);
        let actor = spawn_owner_worker(move || run_fixture_owner(state, receiver));
        // test-hygiene: allow-wall-clock-deadline Bound fixture shutdown after releasing the worker.
        tokio::time::timeout(std::time::Duration::from_secs(10), handle.shutdown())
            .await
            .unwrap();
        actor.join().unwrap();
        assert!(
            owner_retained_pane,
            "unaccepted self-close transferred the live pane"
        );
    }

    /// Run a peer close whose requester disconnects while its worker is
    /// stalled before acceptance, so the Owner gets the pane back unaccepted.
    /// `before_close` runs on the installed pane, `while_held` during the
    /// stall. Returns whether the close was accepted.
    fn reject_stalled_peer_close(
        root: &std::path::Path,
        before_close: impl FnOnce(&mut OwnerState, &str),
        while_held: impl FnOnce(&mut OwnerState, &str),
    ) -> (
        OwnerState,
        mpsc::Receiver<OwnerMessage>,
        OwnerHandle,
        String,
        bool,
    ) {
        use super::super::agent_frontend::{
            set_owner_agent_dispatch_test_hook, OwnerAgentDispatchTestStage,
        };

        let (snapshot, pane) = unbound_fixture(root);
        let (mut state, receiver, handle) = owner_fixture(root);
        state.project_key = gwt_core::paths::project_scope_hash(root).to_string();
        let id = format!("{}::pane", state.project_key);
        let registry = state.agent_registry.as_ref().unwrap();
        let row = super::super::agent_dispatch::owned_process_window_state(
            root,
            &id,
            Some(&snapshot),
            None,
            None,
            None,
        )
        .unwrap();
        super::super::agent_dispatch::publish_owned_process_window(
            registry,
            root,
            &id,
            None,
            row,
            &AtomicBool::new(true),
        )
        .map_err(|error| error.detail)
        .unwrap();
        state.refresh_registry_projection();
        state
            .install_pane(id.clone(), 1, pane, Arc::new(AtomicBool::new(true)))
            .unwrap();
        before_close(&mut state, &id);
        let caller =
            gwt_agent::Session::new(root, "main", gwt_agent::AgentId::Custom("caller".into()));
        caller.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
        let token = state.issuer.issue(root, &caller.id).unwrap().token;
        let grant = state.issuer.grant_for_test(&token).unwrap();
        let requester = "expired-peer-close";
        state.clients.register_pane_for_test(requester.into());
        let (entered, wait_for_worker) = mpsc::channel();
        let (release, wait_for_release) = mpsc::channel::<()>();
        let _hook = set_owner_agent_dispatch_test_hook(
            &grant,
            OwnerAgentDispatchTestStage::BeforeDispatch,
            move || {
                let _ = entered.send(());
                let _ = wait_for_release.recv();
            },
        );
        state.dispatch_agent_frontend(
            requester.into(),
            grant,
            crate::agent_capability::AgentFrontendRequest::CloseWindow {
                id: id.clone(),
                request_id: None,
                responder: None,
            },
        );
        gwt_core::test_support::recv_event(&wait_for_worker, "peer close worker entered");
        while_held(&mut state, &id);
        // The requester gave up while the worker was stalled before acceptance.
        state.clients.unregister(requester);
        drop(release);
        let completion = loop {
            match receiver
                // test-hygiene: allow-wall-clock-deadline Hang guard for the real dispatch completion, not an elapsed-time assertion.
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap()
            {
                OwnerMessage::AgentDispatchFinished(completion) => break completion,
                _ => continue,
            }
        };
        let accepted = completion
            .close
            .as_ref()
            .is_some_and(|close| close.accepted);
        state.agent_dispatch_finished(*completion);
        (state, receiver, handle, id, accepted)
    }

    #[tokio::test]
    async fn stalled_peer_close_is_not_run_after_its_requester_disconnects() {
        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        let (state, receiver, handle, id, accepted) =
            reject_stalled_peer_close(root.path(), |_, _| {}, |_, _| {});
        let owner_retained_pane =
            state.runtimes.contains_key(&id) && !state.closing.contains_key(&id);
        let actor = spawn_owner_worker(move || run_fixture_owner(state, receiver));
        // test-hygiene: allow-wall-clock-deadline Bound fixture shutdown after releasing the worker.
        tokio::time::timeout(std::time::Duration::from_secs(10), handle.shutdown())
            .await
            .unwrap();
        actor.join().unwrap();
        assert!(!accepted, "abandoned peer close ran after its deadline");
        assert!(
            owner_retained_pane,
            "abandoned peer close took the live pane from the Owner"
        );
    }

    #[tokio::test]
    async fn rejected_close_replays_the_exit_completion_it_held() {
        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        // The pane exits naturally, and its reap completes while the close
        // holds the runtime away from the Owner.
        let (state, receiver, handle, id, accepted) = reject_stalled_peer_close(
            root.path(),
            |state, id| {
                state.runtimes.get_mut(id).unwrap().pending_exit = Some(PendingExit {
                    status: WindowProcessStatus::Stopped,
                    detail: None,
                    pm_crash_candidate: false,
                });
            },
            |state, id| state.exit_reaped(id.to_string(), 1, Ok(())),
        );
        let replayed = receiver.try_iter().any(|message| {
            matches!(
                message,
                OwnerMessage::ExitReaped { id: reaped, incarnation: 1, result: Ok(()) } if reaped == id
            )
        });
        let actor = spawn_owner_worker(move || run_fixture_owner(state, receiver));
        // test-hygiene: allow-wall-clock-deadline Bound fixture shutdown after releasing the worker.
        tokio::time::timeout(std::time::Duration::from_secs(10), handle.shutdown())
            .await
            .unwrap();
        actor.join().unwrap();
        assert!(!accepted, "abandoned peer close ran after its deadline");
        assert!(
            replayed,
            "the exit completion dropped during the held close was never replayed"
        );
    }

    #[tokio::test]
    async fn rejected_close_hands_over_the_job_result_that_arrived_meanwhile() {
        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        // A launch commit started before the close, and ends while the close
        // holds the runtime away from the Owner.
        let committed = |id: &str| OwnerMessage::MonitorCommitted {
            id: id.to_string(),
            incarnation: 1,
            ready: true,
            stale_runtime: None,
            expired: false,
            result: Ok(None),
        };
        let (state, receiver, handle, id, accepted) = reject_stalled_peer_close(
            root.path(),
            |state, _| state.input_jobs += 1,
            |state, id| {
                assert!(
                    state.hold_result_for_close(committed(id)).is_none(),
                    "nobody has the runtime this result belongs to"
                );
                let mut other = committed(id);
                if let OwnerMessage::MonitorCommitted { incarnation, .. } = &mut other {
                    *incarnation = 2;
                }
                assert!(state.hold_result_for_close(other).is_some());
            },
        );
        assert!(!accepted, "abandoned peer close ran after its deadline");
        let replayed = receiver
            .try_iter()
            .find(|message| matches!(message, OwnerMessage::MonitorCommitted { .. }))
            .expect("the commit result dropped during the held close was never replayed");
        assert!(state.runtimes.contains_key(&id));
        // The Owner still counts the job, so it stops only after the result.
        state.sender.send(replayed).unwrap();
        let actor = spawn_owner_worker(move || run_fixture_owner(state, receiver));
        // test-hygiene: allow-wall-clock-deadline Bound fixture shutdown after releasing the worker.
        tokio::time::timeout(std::time::Duration::from_secs(10), handle.shutdown())
            .await
            .unwrap();
        actor.join().unwrap();
    }

    #[tokio::test]
    async fn shutdown_keeps_accepted_self_close_explicit_before_origin_commit() {
        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        let (mut snapshot, pane) = unbound_fixture(root.path());
        let sessions = gwt_core::paths::gwt_sessions_dir();
        snapshot.restore_window_on_startup = true;
        snapshot.save(&sessions).unwrap();
        let (mut state, receiver, handle) = owner_fixture(root.path());
        state.project_key = gwt_core::paths::project_scope_hash(root.path()).to_string();
        let id = format!("{}::pane", state.project_key);
        let registry = state.agent_registry.as_ref().unwrap().clone();
        let row = super::super::agent_dispatch::owned_process_window_state(
            root.path(),
            &id,
            Some(&snapshot),
            None,
            None,
            None,
        )
        .unwrap();
        super::super::agent_dispatch::publish_owned_process_window(
            &registry,
            root.path(),
            &id,
            None,
            row,
            &AtomicBool::new(true),
        )
        .map_err(|error| error.detail)
        .unwrap();
        state.refresh_registry_projection();
        state
            .install_pane(id.clone(), 1, pane, Arc::new(AtomicBool::new(true)))
            .unwrap();
        let token = state.issuer.issue(root.path(), &snapshot.id).unwrap().token;
        let grant = state.issuer.grant_for_test(&token).unwrap();
        let ticket = state.issuer.begin_self_close_if_current(&grant).unwrap();
        let current = state.runtimes[&id].current.clone();
        let mut active = active_fixture(root.path(), &snapshot);
        active.window_id = id.clone();
        state.runtimes.get_mut(&id).unwrap().agent = Some(AgentRuntimeRecord {
            feedback: None,
            monitor_owner: None,
            monitor_terminal_failure: None,
            monitor_answer_inflight: false,
            binding_repair_inflight: false,
            monitor_source: None,
            monitor_ack_replies: Vec::new(),
            monitor_adopt_claim: false,
            monitor_commit_inflight: false,
            monitor_ready: false,
            monitor_retry_at: None,
            monitor_startup_reported: false,
            monitor_startup_at: None,
            current,
            active,
            snapshot: snapshot.clone(),
            capability_token: Some(token),
            issuer: state.issuer.clone(),
            pending_fresh: None,
            pending_fresh_activation_poll_at: None,
            pending_continue: None,
            purpose_title: None,
            readiness_deadline: None,
        });
        let (responder, mut direct_response) =
            crate::agent_capability::AgentSelfCloseResponder::channel();
        state.agent_dispatch_jobs = 1;
        state.agent_dispatch_finished(super::super::agent_dispatch::AgentDispatchCompletion {
            client_id: "origin".into(),
            outcome: super::super::agent_frontend::AgentFrontendDispatchOutcome::Dispatched(
                Vec::new(),
            ),
            close: None,
            acceptance: Some(super::super::agent_dispatch::AgentSelfCloseAcceptance {
                pending: super::super::agent_dispatch::PendingAgentSelfClose {
                    ticket,
                    window_id: id.clone(),
                    tab_id: state.project_key.clone(),
                    raw_id: "pane".into(),
                    session_id: snapshot.id.clone(),
                    window_lifecycle_generation: 1,
                },
                responder,
                request_id: uuid::Uuid::new_v4().to_string(),
            }),
            invalidated: false,
        });
        let accepted = direct_response.try_recv().unwrap().unwrap();
        assert!(!state.issuer.grant_is_current(&grant));
        assert!(state.runtimes.contains_key(&id));
        // The direct response attempt has not completed. Its completion must
        // choose the exact explicit close even if shutdown is already queued.
        state.begin_shutdown(None);
        drop(accepted);
        let actor = spawn_owner_worker(move || run_fixture_owner(state, receiver));
        // test-hygiene: allow-wall-clock-deadline Hang guard for actual physical owner drain, not an elapsed-time assertion.
        tokio::time::timeout(std::time::Duration::from_secs(10), handle.shutdown())
            .await
            .unwrap();
        actor.join().unwrap();
        let stopped =
            gwt_agent::Session::load(&sessions.join(format!("{}.toml", snapshot.id))).unwrap();
        assert_eq!(stopped.status, gwt_agent::AgentStatus::Stopped);
        assert!(
            !stopped.restore_window_on_startup,
            "accepted explicit self-close must survive a lifetime drain before origin commit"
        );
        assert!(
            !crate::persistence::load_workspace_state(&crate::persistence::workspace_state_path(
                root.path()
            ))
            .unwrap()
            .windows
            .iter()
            .any(|row| row.id == "pane"),
            "accepted self-close must durably retire its exact row"
        );
    }

    #[tokio::test]
    async fn self_close_origin_disconnect_before_acceptance_keeps_lifetime_restore_intent() {
        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        let (mut snapshot, pane) = unbound_fixture(root.path());
        let sessions = gwt_core::paths::gwt_sessions_dir();
        snapshot.restore_window_on_startup = true;
        snapshot.save(&sessions).unwrap();
        let (mut state, receiver, handle) = owner_fixture(root.path());
        let mut events = handle.subscribe();
        let id = "pane".to_string();
        state
            .install_pane(id.clone(), 1, pane, Arc::new(AtomicBool::new(true)))
            .unwrap();
        let token = state.issuer.issue(root.path(), &snapshot.id).unwrap().token;
        let grant = state.issuer.grant_for_test(&token).unwrap();
        let ticket = state.issuer.begin_self_close_if_current(&grant).unwrap();
        let current = state.runtimes[&id].current.clone();
        state.runtimes.get_mut(&id).unwrap().agent = Some(AgentRuntimeRecord {
            feedback: None,
            monitor_owner: None,
            monitor_terminal_failure: None,
            monitor_answer_inflight: false,
            binding_repair_inflight: false,
            monitor_source: None,
            monitor_ack_replies: Vec::new(),
            monitor_adopt_claim: false,
            monitor_commit_inflight: false,
            monitor_ready: false,
            monitor_retry_at: None,
            monitor_startup_reported: false,
            monitor_startup_at: None,
            current,
            active: active_fixture(root.path(), &snapshot),
            snapshot: snapshot.clone(),
            capability_token: Some(token),
            issuer: state.issuer.clone(),
            pending_fresh: None,
            pending_fresh_activation_poll_at: None,
            pending_continue: None,
            purpose_title: None,
            readiness_deadline: None,
        });
        let (responder, direct_response) =
            crate::agent_capability::AgentSelfCloseResponder::channel();
        drop(direct_response);
        state.agent_dispatch_jobs = 1;
        state.agent_dispatch_finished(super::super::agent_dispatch::AgentDispatchCompletion {
            client_id: "disconnected-origin".into(),
            outcome: super::super::agent_frontend::AgentFrontendDispatchOutcome::Dispatched(
                Vec::new(),
            ),
            close: None,
            acceptance: Some(super::super::agent_dispatch::AgentSelfCloseAcceptance {
                pending: super::super::agent_dispatch::PendingAgentSelfClose {
                    ticket,
                    window_id: id.clone(),
                    tab_id: state.project_key.clone(),
                    raw_id: id.clone(),
                    session_id: snapshot.id.clone(),
                    window_lifecycle_generation: 1,
                },
                responder,
                request_id: uuid::Uuid::new_v4().to_string(),
            }),
            invalidated: false,
        });
        assert!(state.issuer.grant_is_current(&grant));
        assert!(state.runtimes.contains_key(&id));
        assert!(state.pending_agent_self_closes.is_empty());
        assert!(events.try_recv().is_err());
        let actor = spawn_owner_worker(move || run_fixture_owner(state, receiver));
        // test-hygiene: allow-wall-clock-deadline Hang guard for actual physical owner drain, not an elapsed-time assertion.
        tokio::time::timeout(std::time::Duration::from_secs(10), handle.shutdown())
            .await
            .unwrap();
        actor.join().unwrap();
        let stopped =
            gwt_agent::Session::load(&sessions.join(format!("{}.toml", snapshot.id))).unwrap();
        assert_eq!(stopped.status, gwt_agent::AgentStatus::Stopped);
        assert!(stopped.restore_window_on_startup);
    }
}

#[cfg(test)]
mod drop_tests {
    use super::*;
    use std::time::Duration;

    /// Issue #7670: a launch that spent its whole deadline still has to
    /// report the failure to the Monitor, which reads under the deadline.
    #[test]
    fn failed_launch_settlement_gets_a_budget_after_the_launch_deadline_expired() {
        let now = std::time::Instant::now();
        let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(now);
        let mut launch_deadline =
            Some(gwt_core::operation_deadline::ScopedOperationDeadline::enter(now));
        gwt_core::operation_deadline::ensure_remaining("launch")
            .expect_err("the launch deadline is spent");

        let _settlement = enter_failed_launch_settlement_deadline(&mut launch_deadline);

        assert!(launch_deadline.is_none());
        assert_eq!(
            gwt_core::operation_deadline::ensure_remaining("settlement")
                .expect("failure settlement must not inherit the spent launch deadline"),
            Some(now + FAILED_LAUNCH_SETTLEMENT_BUDGET)
        );
    }

    #[test]
    fn later_failed_cleanup_gets_its_own_recovery_budget() {
        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        let (mut state, _receiver, _handle) = owner_fixture(root.path());
        let first = ReconciliationTarget::Retirement("first".into(), 1);
        let later = ReconciliationTarget::Retirement("later".into(), 2);
        state.retirements.insert(("first".into(), 1), None);
        state
            .reconciliation
            .attempts
            .insert(first.clone(), ReconciliationAttempt::Attempted);
        let registry = state.agent_registry.as_ref().unwrap().clone();
        let project_key = state.project_key.clone();
        let capture = |id: &str| {
            Some(Retirement::StoppedWindow(Box::new(
                super::super::agent_dispatch::StoppedWindowRetirement {
                    sessions_dir: root.path().into(),
                    expected: None,
                    cleanup: super::super::agent_dispatch::OwnedWindowRecordCleanup {
                        registry: registry.clone(),
                        registry_path: root.path().join("workspace.json"),
                        root: root.path().into(),
                        project_key: project_key.clone(),
                        canonical_id: id.into(),
                        expected_session_id: None,
                    },
                },
            )))
        };
        state
            .retirements
            .insert(("later".into(), 2), capture("later"));
        let now = std::time::Instant::now();
        let tick = |seconds| {
            // test-hygiene: allow-wall-clock-deadline Advances only the injected recovery clock; no real-time wait or latency assertion.
            now + Duration::from_secs(seconds)
        };

        state.reconcile_failed_retirements(tick(31));

        assert_eq!(state.reconciliation.retry_at, Some(tick(61)));
        assert!(!state.reconciliation.needs_human);
        state
            .retirements
            .insert(("first".into(), 1), capture("first"));
        state.reconcile_failed_retirements(tick(32));
        assert!(state.reconciliation.needs_human);
        assert_eq!(state.reconciliation.retry_at, Some(tick(61)));

        // Observe the real scheduling decision without starting another finalizer.
        // The existing PTY regression covers dispatch and physical completion.
        let retained = HashSet::from([first.clone(), later.clone()]);
        assert_eq!(
            state.reconciliation.advance(tick(60), &retained, &retained),
            (vec![], vec![])
        );
        assert_eq!(
            state.reconciliation.advance(tick(61), &retained, &retained),
            (vec![later.clone()], vec![]),
            "the later identity gets its own retry while the first is exhausted"
        );
        state.reconcile_failed_retirements(tick(62));
        state.reconcile_failed_retirements(tick(100));
        let records = gwt_core::error_ledger::list_since(None)
            .unwrap()
            .into_iter()
            .filter(|row| {
                row.context.get("operation").map(String::as_str)
                    == Some("project_owner_reconciliation")
            })
            .collect::<Vec<_>>();
        assert_eq!(
            records.len(),
            2,
            "each newly exhausted cohort is recorded once"
        );
        assert_eq!(
            records
                .iter()
                .map(|row| row.context["identities"].clone())
                .collect::<HashSet<_>>(),
            HashSet::from([
                format!("{:?}", std::slice::from_ref(&first)),
                format!("{:?}", std::slice::from_ref(&later)),
            ]),
            "a diagnostic includes only identities whose own retry failed"
        );

        state.agent_registry = Err("registry temporarily unavailable".into());
        state.reconcile_failed_retirements(tick(101));
        assert_eq!(
            state.reconciliation.retry_at,
            Some(tick(131)),
            "registry recovery is independent"
        );
        state.agent_registry = Ok(registry);
        state.retirements.clear();
        state.closing.insert(
            "first".into(),
            ClosingRuntime {
                incarnation: 1,
                pm_worktree: false,
                held_exit: Vec::new(),
                may_return: false,
                held_results: Vec::new(),
            },
        );
        state.reconcile_failed_retirements(tick(102));
        assert_eq!(state.reconciliation.attempts.len(), 1);
        assert!(matches!(
            state.reconciliation.attempts.get(&first),
            Some(ReconciliationAttempt::NeedsHuman)
        ));
        assert!(state.reconciliation.retry_at.is_none());
        state.closing.get_mut("first").unwrap().incarnation = 2;
        state.reconcile_failed_retirements(tick(103));
        assert!(state.reconciliation.attempts.is_empty());
        assert!(!state.reconciliation.needs_human);
    }

    #[test]
    fn inflight_retirement_clears_scheduled_reconciliation_deadline() {
        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        let (mut state, _receiver, _handle) = owner_fixture(root.path());
        let now = std::time::Instant::now();
        state.retirements.insert(("pane".into(), 1), None);
        state.reconciliation.retry_at = Some(now);

        state.reconcile_failed_retirements(now);

        assert!(state.reconciliation.retry_at.is_none());
        assert!(state.reconciliation.attempts.is_empty());
    }

    struct TestPtyGuard(Arc<PtyHandle>);
    impl Drop for TestPtyGuard {
        fn drop(&mut self) {
            let _ = crate::session_finalizer::kill_and_reap(&self.0, "drop-runtime");
            self.0.release_descriptors();
        }
    }

    #[tokio::test]
    async fn failed_retirement_recovers_after_timeout_without_closing_live_panes() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let root = home.path().join("repo");
        std::fs::create_dir(&root).unwrap();
        super::super::test_support::seed_actual_project_view(&root).unwrap();
        let key = gwt_core::paths::project_scope_hash(&root).to_string();
        let owner = OwnerState::start(
            root.clone(),
            key.clone(),
            ClientHub::default(),
            AgentCapabilityIssuer::new(
                "http://127.0.0.1/hook".into(),
                "ws://127.0.0.1/pane".into(),
                "ws://127.0.0.1/pane".into(),
                crate::agent_capability::AgentCapabilityRegistry::default(),
            ),
            "recovery-proof".into(),
            gwt_core::daemon::DaemonStartIntent::Standalone,
        );
        let (command, args) = if cfg!(windows) {
            ("cmd", vec!["/d", "/q", "/k"])
        } else {
            ("/bin/cat", vec![])
        };
        let live_id = format!("{key}::survivor");
        owner
            .request(OwnerRequest {
                project_key: key.clone(),
                command: OwnerCommand::LaunchShell {
                    id: live_id.clone(),
                    command: command.into(),
                    args: args.iter().map(|s| s.to_string()).collect(),
                    cols: 80,
                    rows: 24,
                },
            })
            .await
            .unwrap();
        let failed_id = format!("{key}::failed-close");
        let pane = Pane::new(
            failed_id.clone(),
            command.into(),
            args.iter().map(|s| s.to_string()).collect(),
            80,
            24,
            HashMap::new(),
            Some(root),
        )
        .unwrap();
        let pty = pane.shared_pty();
        let _cleanup = TestPtyGuard(pty.clone());
        let (reply, receive) = oneshot::channel();
        owner
            .sender
            .send(OwnerMessage::RetainFailedRetirement {
                id: failed_id,
                incarnation: 2,
                captured: Retirement::Pane {
                    pane: Box::new(pane),
                    operation_id: None,
                    _initial_prompt_file: None,
                },
                reply,
            })
            .ok()
            .unwrap();
        receive.await.unwrap();
        let request_health = || OwnerRequest {
            project_key: key.clone(),
            command: OwnerCommand::Health,
        };
        use futures_util::FutureExt as _;
        let verified = std::panic::AssertUnwindSafe(async {
            let before = owner.request(request_health()).await.unwrap();
            assert_eq!(before["reconciliation_required"], true);
            assert_eq!(
                before["reconciliation_retry_pending"], true,
                "a failed exact retirement must expose its scheduled automatic recovery"
            );
            assert!(
                !pty.tree_exit_confirmed(),
                "captured failed retirement must still own the process"
            );
            owner
                // test-hygiene: allow-wall-clock-deadline Advances the injected owner tick; actual cleanup is observed separately.
                .test_tick_reconciliation(std::time::Instant::now() + Duration::from_secs(31))
                .await
                .unwrap();
            // test-hygiene: allow-wall-clock-deadline Hang guard for the real exact finalizer, not an elapsed-latency assertion.
            let result = tokio::time::timeout(gwt_core::deadline_budget::HANG_GUARD, async {
                loop {
                    let health = owner.request(request_health()).await.unwrap();
                    if health["reconciliation_required"] == false && pty.tree_exit_confirmed() {
                        return health;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            })
            .await;
            let survivor = owner
                .request(OwnerRequest {
                    project_key: key.clone(),
                    command: OwnerCommand::ListPanes,
                })
                .await
                .unwrap();
            let health = result.expect(
                "failed retirement must recover automatically without an explicit Close request",
            );
            assert_eq!(health["draining"], false);
            assert_eq!(health["panes"], 1);
            assert!(survivor["panes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|pane| pane["id"] == live_id));
        })
        .catch_unwind()
        .await;
        // RED and later fixture failures still release the exact captured tree.
        let (reply, receive) = oneshot::channel();
        owner
            .sender
            .send(OwnerMessage::Request(
                OwnerRequest {
                    project_key: key,
                    command: OwnerCommand::Close {
                        id: format!(
                            "{}::failed-close",
                            gwt_core::paths::project_scope_hash(&home.path().join("repo"))
                        ),
                        incarnation: 2,
                    },
                },
                reply,
            ))
            .ok()
            .unwrap();
        let _ = receive.await;
        owner.shutdown().await;
        if let Err(error) = verified {
            std::panic::resume_unwind(error);
        }
    }

    #[tokio::test]
    async fn cancelled_preinstall_pane_retires_its_captured_writer_generation() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let root = home.path().join("repo");
        std::fs::create_dir(&root).unwrap();
        let project_key = gwt_core::repo_hash::compute_path_hash(&root).to_string();
        let id = format!("{project_key}::cancelled-pane");
        let (command, args) = if cfg!(windows) {
            ("cmd", vec!["/d", "/s", "/c", "set /p input="])
        } else {
            ("/bin/cat", vec![])
        };
        let mut pane = Pane::new(
            id.clone(),
            command.into(),
            args.into_iter().map(str::to_owned).collect(),
            80,
            24,
            HashMap::new(),
            Some(root.clone()),
        )
        .unwrap();
        // Source-level writer reconciliation: this parser-fed report is not
        // evidence of a native startup-query ordering or counterexample.
        let report = pane.process_owner_output(b"\x1b[6n").replies[0];
        let pty = pane.shared_pty();
        let _cleanup = TestPtyGuard(pty.clone());
        let owner = OwnerState::start(
            root,
            project_key,
            ClientHub::default(),
            AgentCapabilityIssuer::new(
                "http://127.0.0.1/hook".into(),
                "ws://127.0.0.1/pane".into(),
                "ws://127.0.0.1/pane".into(),
                crate::agent_capability::AgentCapabilityRegistry::default(),
            ),
            "retirement-proof".into(),
            gwt_core::daemon::DaemonStartIntent::Standalone,
        );
        let (reply, completion) = oneshot::channel();
        // The physical worker completed after its pending launch disappeared.
        // Let the production owner perform its normal captured retirement.
        owner
            .sender
            .send(OwnerMessage::Prepared {
                id,
                incarnation: 1,
                pane: Ok(Box::new(pane)),
                reply: Some(reply),
                operation_id: None,
                shell: PreparedShell::default(),
            })
            .ok()
            .unwrap();
        let result = completion.await.unwrap();
        // Exercise the physical generation fence independently of the expired
        // operation's logical current flag; no runtime authority is restored.
        let response = pty.write_terminal_reply(report, &AtomicBool::new(true));
        owner.shutdown().await;
        assert!(result.is_err_and(|error| error.contains("cancelled before installation")));
        assert!(pty.tree_exit_confirmed());
        assert!(
            response.is_err_and(|error| error.to_string().contains("generation")),
            "successful captured retirement must invalidate its physical writer"
        );

        // Keep logical cancellation independent from that physical fence. A
        // real configured launch substitutes its operation's current flag
        // after installation; its output reader must observe the same flag.
        use futures_util::FutureExt as _;
        use tracing_subscriber::layer::SubscriberExt as _;
        struct CursorLayer {
            id: String,
            entered: mpsc::Sender<u64>,
            release: Mutex<mpsc::Receiver<()>>,
            reader: Mutex<Option<thread::ThreadId>>,
            writes: Arc<std::sync::atomic::AtomicUsize>,
            all_writes: Arc<std::sync::atomic::AtomicUsize>,
        }
        impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for CursorLayer {
            fn on_event(
                &self,
                event: &tracing::Event<'_>,
                _context: tracing_subscriber::layer::Context<'_, S>,
            ) {
                #[derive(Default)]
                struct Fields {
                    stage: String,
                    id: String,
                    seq: u64,
                    reports: u64,
                }
                impl tracing::field::Visit for Fields {
                    fn record_debug(
                        &mut self,
                        _field: &tracing::field::Field,
                        _value: &dyn std::fmt::Debug,
                    ) {
                    }
                    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
                        match field.name() {
                            "stage" => self.stage = value.into(),
                            "window_id" => self.id = value.into(),
                            _ => {}
                        }
                    }
                    fn record_u64(&mut self, field: &tracing::field::Field, value: u64) {
                        match field.name() {
                            "seq" => self.seq = value,
                            "report_count" => self.reports = value,
                            _ => {}
                        }
                    }
                }
                if !matches!(
                    event.metadata().target(),
                    "gwt_input_trace" | "gwt_terminal_protocol"
                ) {
                    return;
                }
                let mut fields = Fields::default();
                event.record(&mut fields);
                if fields.stage == "owner_cursor_response"
                    && fields.id == self.id
                    && fields.reports > 0
                {
                    let first = {
                        let mut reader = self.reader.lock().unwrap();
                        if reader.is_some() {
                            false
                        } else {
                            *reader = Some(thread::current().id());
                            true
                        }
                    };
                    if first {
                        self.entered.send(fields.seq).unwrap();
                        self.release.lock().unwrap().recv().unwrap();
                    }
                } else if fields.stage == "pty_writer" {
                    self.all_writes.fetch_add(1, Ordering::AcqRel);
                    if self.reader.lock().unwrap().as_ref() == Some(&thread::current().id()) {
                        self.writes.fetch_add(1, Ordering::AcqRel);
                    }
                }
            }
        }
        let root = home.path().join("repo");
        super::super::test_support::seed_actual_project_view(&root).unwrap();
        let project_key = gwt_core::paths::project_scope_hash(&root).to_string();
        let id = format!("{project_key}::logical-cursor-fence");
        let (entered, observed_query) = mpsc::channel();
        let (release, resume_query) = mpsc::channel();
        let writes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let all_writes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        // Register both scoped and unscoped contexts so a parallel cold callsite
        // cannot cache the singleton thread's subscriber instead of this collector.
        let _unscoped_dispatch =
            tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
        let dispatch = tracing::Dispatch::new(tracing_subscriber::registry().with(CursorLayer {
            id: id.clone(),
            entered,
            release: Mutex::new(resume_query),
            reader: Mutex::new(None),
            writes: writes.clone(),
            all_writes: all_writes.clone(),
        }));
        let owner = tracing::dispatcher::with_default(&dispatch, || {
            OwnerState::start(
                root.clone(),
                project_key.clone(),
                ClientHub::default(),
                AgentCapabilityIssuer::new(
                    "http://127.0.0.1/hook".into(),
                    "ws://127.0.0.1/pane".into(),
                    "ws://127.0.0.1/pane".into(),
                    crate::agent_capability::AgentCapabilityRegistry::default(),
                ),
                "logical-cursor-proof".into(),
                gwt_core::daemon::DaemonStartIntent::Standalone,
            )
        });
        let mut events = owner.subscribe();
        let verified = std::panic::AssertUnwindSafe(async {
            let (command, args) = if cfg!(windows) {
                // ConPTY emits its real initial query before this direct Shell
                // reaches its input loop; no gate preanswer is involved.
                ("cmd", vec!["/d", "/s", "/c", "set /p input="])
            } else {
                ("/bin/sh", vec!["-c", "printf '\\033[6n'; read line"])
            };
            let receipt = owner.request(OwnerRequest {
                project_key: project_key.clone(),
                command: OwnerCommand::LaunchConfiguredShell {
                    terminal_window_only: false,
                    id: id.clone(), operation_id: "logical-cursor-operation".into(),
                    config: Box::new(crate::launch_wizard::ShellLaunchConfig {
                        working_dir: Some(root.clone()), branch: None, base_branch: None,
                        display_name: "Shell".into(), runtime_target: gwt_agent::LaunchRuntimeTarget::Host,
                        docker_service: None, docker_lifecycle_intent: Default::default(),
                        windows_shell: None, env_vars: Default::default(), remove_env: Vec::new(),
                        command_override: Some(command.into()),
                        command_args_override: Some(args.into_iter().map(str::to_owned).collect()),
                    }), cols: 80, rows: 24,
                },
            }).await.unwrap();
            // test-hygiene: allow-wall-clock-deadline The channel proves that the real reader parsed a query outside the Pane lock before logical cancellation.
            let query_seq = observed_query.recv_timeout(gwt_core::deadline_budget::HANG_GUARD).unwrap();
            let pane = owner.test_probe_runtime(&id, receipt["incarnation"].as_u64().unwrap()).await.unwrap();
            pane.current.store(false, Ordering::Release);
            // A scoped positive control proves physical-writer events reach
            // this collector and that physical generation is still active.
            tracing::dispatcher::with_default(&dispatch, || pane.pty.write_machine_input(b"")).unwrap();
            assert!(all_writes.load(Ordering::Acquire) > 0);
            let reservation = pane.pty.reserve_input_transaction().unwrap();
            let transaction = reservation.transaction_revision();
            let ordinary = pane.pty.ordinary_input_observation();
            release.send(()).unwrap();
            let mut previous_output_seq = None;
            // test-hygiene: allow-wall-clock-deadline The exact Output seq follows all responses for this parsed query; elapsed time is not the ordering proof.
            tokio::time::timeout(gwt_core::deadline_budget::HANG_GUARD, async {
                loop {
                    match events.recv().await.unwrap() {
                        OwnerEvent::Output { id: ref observed, incarnation, seq, previous_seq, .. }
                            if observed == &id && incarnation == pane.incarnation => {
                            if let Some(previous) = previous_output_seq {
                                assert_eq!(previous_seq, Some(previous),
                                    "the owner must link its actual published output");
                            }
                            previous_output_seq = Some(seq);
                            if seq == query_seq { break; }
                        }
                        _ => {}
                    }
                }
            }).await.unwrap();
            assert_eq!(writes.load(Ordering::Acquire), 0,
                "the actual reader must reject CPR after its operation loses current, even while physical generation remains active");
            assert_eq!(pane.pty.ordinary_input_observation(), ordinary);
            assert!(pane.pty.reserve_input_transaction().is_err());
            drop(reservation);
            let next = pane.pty.reserve_input_transaction().unwrap();
            assert_eq!(next.previous_transaction_revision(), transaction);
        }).catch_unwind().await;
        // Always release the local observation gate before the genuine owner
        // drains, including a RED assertion or a fixture-stage failure.
        let _ = release.send(());
        owner.shutdown().await;
        if let Err(error) = verified {
            std::panic::resume_unwind(error);
        }
    }

    /// agent-interruption-lifecycle FR-086: only the screen tells that Backspace
    /// left nothing of a text that gwt typed, and the GUI asks no one.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_screen_tells_the_gui_that_a_draft_is_gone() {
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let root = home.path().join("repo");
        super::super::test_support::seed_actual_project_view(&root).unwrap();
        let project_key = gwt_core::paths::project_scope_hash(&root).to_string();
        let id = format!("{project_key}::deleted-draft");
        let owner = OwnerState::start(
            root.clone(),
            project_key.clone(),
            ClientHub::default(),
            AgentCapabilityIssuer::new(
                "http://127.0.0.1/hook".into(),
                "ws://127.0.0.1/pane".into(),
                "ws://127.0.0.1/pane".into(),
                crate::agent_capability::AgentCapabilityRegistry::default(),
            ),
            "deleted-draft".into(),
            gwt_core::daemon::DaemonStartIntent::Standalone,
        );
        // It draws its empty input line for every key.
        let tool = "stty raw -echo; while :; do printf '\\033[2J\\033[H❯ \\r\\n────────────\\r\\n  ? for shortcuts'; dd bs=1 count=1 >/dev/null 2>&1; done";
        let receipt = owner
            .request(OwnerRequest {
                project_key: project_key.clone(),
                command: OwnerCommand::LaunchShell {
                    id: id.clone(),
                    command: "/bin/sh".into(),
                    args: vec!["-c".into(), tool.into()],
                    cols: 80,
                    rows: 24,
                },
            })
            .await
            .unwrap();
        let incarnation = receipt["incarnation"].as_u64().unwrap();
        let pane = owner.test_probe_runtime(&id, incarnation).await.unwrap();
        gwt_core::test_support::wait_until("the input line", || {
            pane.pane
                .lock()
                .unwrap()
                .screen()
                .contents()
                .contains('\u{276f}')
        });
        let mut events = owner.subscribe();
        let reservation = pane.pty.reserve_input_transaction().unwrap();
        reservation.write_input(b"go on").unwrap();
        drop(reservation);
        pane.pty.write_input(b"\x7f").unwrap();
        // test-hygiene: allow-wall-clock-deadline Only a hang ends this wait; the event is the proof.
        tokio::time::timeout(gwt_core::deadline_budget::HANG_GUARD, async {
            while !matches!(events.recv().await.unwrap(), OwnerEvent::Invalidated) {}
        })
        .await
        .expect("the GUI hears of it");
        assert!(!pane.pty.has_unsent_user_input());
        owner.shutdown().await;
    }

    #[test]
    fn dropping_window_runtime_reclaims_worker_owned_pty_without_the_pane_lock() {
        let _lock = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let (command, args) = if cfg!(windows) {
            ("cmd", vec!["/d", "/s", "/c", "exit /b 0"])
        } else {
            ("/bin/cat", vec![])
        };
        // No frontend answers ConPTY's startup query: even this exit command
        // remains alive until its owning runtime explicitly tears it down.
        let pane = Arc::new(Mutex::new(
            Pane::new(
                "drop-runtime".into(),
                command.into(),
                args.into_iter().map(str::to_owned).collect(),
                80,
                24,
                HashMap::new(),
                Some(temp.path().to_owned()),
            )
            .unwrap(),
        ));
        let pty = pane.lock().unwrap().shared_pty();
        let _cleanup = TestPtyGuard(pty.clone());
        let (exit_tx, exit_rx) = mpsc::channel();
        let output_tx = exit_tx.clone();
        let mut runtime = WindowRuntime {
            project_root: temp.path().into(),
            policy: Default::default(),
            _initial_prompt_file: None,
            started_at_ms: 0,
            child_started_at: None,
            current: Arc::new(AtomicBool::new(true)),
            registry_cleanup: None,
            close_handoff: None,
            self_close: None,
            close_monitor_snapshot: None,
            pm_lifecycle: None,
            rollback_monitor_failure: None,
            member_cleanup: None,
            detail: None,
            told: None,
            ordinary_error_detail: None,
            last_output_at: None,
            last_published_output_seq: 0,
            told_deleted: false,
            pty: pty.clone(),
            incarnation: 1,
            pane: pane.clone(),
            output_thread: None,
            status_thread: None,
            pending_exit: None,
            exit_drained: false,
            worker_error: None,
            pty_status: crate::WindowProcessStatus::Running,
            hook_status: None,
            output_bytes: 0,
            launched_by: std::process::id(),
            seat_note: None,
            agent: None,
        };
        runtime.output_thread = Some(crate::pane_runtime::spawn_output_thread(
            "drop-runtime".into(),
            1,
            pane.clone(),
            runtime.current.clone(),
            move |event| {
                if matches!(event, crate::pane_runtime::PaneRuntimeEvent::Status { .. }) {
                    let _ = output_tx.send("output");
                }
            },
        ));
        runtime.status_thread = Some(crate::pane_runtime::spawn_status_thread(
            "drop-runtime".into(),
            1,
            pane.clone(),
            move |_| {
                let _ = exit_tx.send("status");
            },
        ));
        let pane_lock = pane.lock().unwrap();
        let (dropped_tx, dropped_rx) = mpsc::channel();
        let dropper = thread::spawn(move || {
            drop(runtime);
            let _ = dropped_tx.send(());
        });
        // test-hygiene: allow-wall-clock-deadline Bound a regressed pane mutex wait; the channel establishes Drop completion.
        let dropped_without_pane_lock = dropped_rx.recv_timeout(Duration::from_secs(5)).is_ok();
        drop(pane_lock);
        dropper.join().unwrap();
        assert!(
            dropped_without_pane_lock,
            "runtime Drop must dispatch cleanup without taking the pane lock"
        );
        let mut exited = [
            exit_rx
                // test-hygiene: allow-wall-clock-deadline Bound actual OS child exit; this event establishes completion.
                .recv_timeout(Duration::from_secs(5))
                .expect("runtime Drop must stop its owned child"),
            exit_rx
                // test-hygiene: allow-wall-clock-deadline Bound actual PTY reader exit; this event establishes completion.
                .recv_timeout(Duration::from_secs(5))
                .expect("runtime Drop must release its PTY reader"),
        ];
        exited.sort_unstable();
        assert_eq!(exited, ["output", "status"]);
        assert!(
            pty.try_wait().unwrap().is_some(),
            "owned child must be reaped before verification ends"
        );
    }
}
