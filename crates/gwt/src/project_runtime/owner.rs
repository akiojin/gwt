//! The existing daemon's single physical pane store and enqueue-only mailbox.
use super::events::{OwnerCommand, OwnerEvent, OwnerReply, OwnerRequest};
use super::presence::{GuiPresence, ResidencySnapshot};
use super::{
    installation::{InstallAgentLaunchInput, PreparedAgentLaunchSuccess},
    launch_payload::{ActiveAgentSession, AgentLaunchError},
};
use crate::{
    agent_capability::{AgentCapabilityIssuer, AgentCapabilityRegistry},
    pane_runtime::{self, PaneRuntimeEvent},
    project_transport::{ClientHub, TransportEvent},
};
use gwt_terminal::{pty::SpawnConfig, Pane, PtyHandle};
use serde_json::json;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    thread,
};
use tokio::sync::{broadcast, oneshot};

pub(crate) struct WindowRuntime {
    pub(crate) _initial_prompt_file: Option<Arc<tempfile::TempPath>>,
    pub(crate) started_at_ms: u64,
    pub(crate) current: Arc<AtomicBool>,
    pub(crate) registry_cleanup: Option<super::agent_dispatch::OwnedWindowRecordCleanup>,
    detail: Option<String>,
    last_output_at: Option<String>,
    pub(crate) pty: Arc<PtyHandle>,
    pub(crate) incarnation: u64,
    pub(crate) pane: Arc<Mutex<Pane>>,
    pub(crate) output_thread: Option<thread::JoinHandle<()>>,
    pub(crate) status_thread: Option<thread::JoinHandle<()>>,
    pty_status: crate::WindowProcessStatus,
    hook_status: Option<crate::WindowProcessStatus>,
    output_bytes: u64,
    pub(crate) agent: Option<AgentRuntimeRecord>,
}

pub(crate) struct AgentRuntimeRecord {
    pub(crate) current: Arc<AtomicBool>,
    pub(crate) active: ActiveAgentSession,
    pub(crate) snapshot: gwt_agent::Session,
    pub(crate) capability_token: Option<String>,
    pub(crate) issuer: AgentCapabilityIssuer,
    pub(crate) pending_fresh: Option<super::launch_payload::PendingFreshExecutionLaunch>,
    pub(crate) pending_continue: Option<super::launch_payload::PendingContinueWork>,
    purpose_title: Option<String>,
    readiness_deadline: Option<ReadinessDeadline>,
}

struct AgentOperation {
    session_id: Option<String>,
    early_events: VecDeque<TransportEvent>,
    request: serde_json::Value,
    id: String,
    incarnation: u64,
    current: Arc<AtomicBool>,
    replies: Vec<oneshot::Sender<OwnerReply>>,
    cancel_replies: Vec<oneshot::Sender<OwnerReply>>,
    cancellation_cleaned: bool,
    pending_continue: Option<super::launch_payload::PendingContinueWork>,
    result: Option<OwnerReply>,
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
    Fresh(super::launch_payload::PendingFreshExecutionLaunch),
    Continue(super::launch_payload::PendingContinueWork),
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
    restore: Option<super::installation::OwnerSavedSessionRestore>,
    retirement_reason: Option<String>,
    registry_cleanup: Option<super::agent_dispatch::OwnedWindowRecordCleanup>,
    cancelled_cleanup: bool,
    durable_candidate_removed: bool,
    purpose_title: Option<String>,
    operation_id: String,
    input: InstallAgentLaunchInput,
    result: Result<PreparedAgentLaunchSuccess, AgentLaunchError>,
}

#[derive(Clone, Copy)]
pub(crate) enum CloseCause {
    ExplicitClose,
    NaturalExit,
    GuiLifetime,
}
impl CloseCause {
    fn restore_policy(self) -> Option<bool> {
        match self {
            Self::ExplicitClose | Self::NaturalExit => Some(false),
            Self::GuiLifetime => None,
        }
    }
}

/// Exact cleanup evidence stays in the existing owner until teardown commits.
pub(crate) enum Retirement {
    StoppedWindow(super::agent_dispatch::StoppedWindowRetirement),
    Runtime {
        runtime: WindowRuntime,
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
        restore: Option<super::installation::OwnerSavedSessionRestore>,
    },
}

pub(crate) enum OwnerMessage {
    #[cfg(any(test, feature = "test-gh-guard"))]
    PauseNextAgentLaunch {
        checkpoint: Arc<super::test_support::OwnerLaunchCheckpoint>,
        reply: oneshot::Sender<()>,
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
    AgentDispatchFinished(Box<super::agent_dispatch::AgentDispatchCompletion>),
    ShellRegistryPublished {
        id: String,
        incarnation: u64,
        cleanup: Option<super::agent_dispatch::OwnedWindowRecordCleanup>,
        result: Result<(), String>,
        receipt: serde_json::Value,
        reply: Option<oneshot::Sender<OwnerReply>>,
        operation_id: Option<String>,
    },
    ProcessLaunchFailed {
        operation_id: String,
        detail: String,
        cleanup: OwnerReply,
    },
    CommitAgentSelfClose(crate::agent_capability::AgentSelfCloseCapabilityTicket),
    AgentSelfCloseFinished(crate::agent_capability::AgentSelfCloseCapabilityTicket),
    OwnerLayoutCommitted {
        result: Result<crate::persistence::PersistedWindowRegistry, String>,
        reply: oneshot::Sender<OwnerReply>,
    },
    Request(OwnerRequest, oneshot::Sender<OwnerReply>),
    Prepared {
        id: String,
        incarnation: u64,
        pane: Result<Pane, String>,
        reply: Option<oneshot::Sender<OwnerReply>>,
        operation_id: Option<String>,
        initial_prompt_file: Option<Arc<tempfile::TempPath>>,
    },
    Closed {
        id: String,
        incarnation: u64,
        runtime: WindowRuntime,
        cause: CloseCause,
        result: Result<(), String>,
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
        snapshot: Option<gwt_agent::Session>,
    },
    AgentPrepared(Box<AgentPrepared>),
    ManualPredecessorStopped {
        id: String,
        incarnation: u64,
        runtime: WindowRuntime,
        result: Result<(), String>,
        ack: mpsc::Sender<()>,
    },
    InputWritten {
        reply: oneshot::Sender<OwnerReply>,
        result: Result<(), String>,
    },
    Pane(PaneRuntimeEvent),
    Transport(TransportEvent),
    GuiAttached(oneshot::Sender<Result<u64, String>>),
    GuiDetached(u64),
    Shutdown(oneshot::Sender<()>),
}

#[derive(Clone)]
pub struct OwnerHandle {
    pub(crate) sender: mpsc::Sender<OwnerMessage>,
    events: broadcast::Sender<OwnerEvent>,
    residency: tokio::sync::watch::Receiver<ResidencySnapshot>,
}
impl OwnerHandle {
    pub(crate) fn residency(&self) -> tokio::sync::watch::Receiver<ResidencySnapshot> {
        self.residency.clone()
    }
    pub(crate) async fn attach_gui(&self) -> Result<u64, String> {
        let (send, receive) = oneshot::channel();
        self.sender
            .send(OwnerMessage::GuiAttached(send))
            .map_err(|_| "project owner unavailable".to_string())?;
        receive
            .await
            .map_err(|_| "project owner stopped before GUI attachment".to_string())?
    }
    pub(crate) fn detach_gui(&self, id: u64) {
        let _ = self.sender.send(OwnerMessage::GuiDetached(id));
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
    #[doc(hidden)]
    pub async fn test_pause_next_agent_launch(&self, checkpoint: Arc<super::test_support::OwnerLaunchCheckpoint>) -> Result<(), String> {
        let (reply, receive) = oneshot::channel();
        self.sender.send(OwnerMessage::PauseNextAgentLaunch { checkpoint, reply }).map_err(|_| "project owner unavailable".to_string())?;
        receive.await.map_err(|_| "project owner stopped before launch checkpoint setup".into())
    }
    #[cfg(any(test, feature = "test-gh-guard"))]
    #[doc(hidden)]
    pub async fn test_set_pty_start_gate(&self, gate: super::test_support::OwnerTestGate) -> Result<(), String> {
        let (reply, receive) = oneshot::channel();
        self.sender.send(OwnerMessage::SetPtyStartGate { gate, reply }).map_err(|_| "project owner unavailable".to_string())?;
        receive.await.map_err(|_| "project owner stopped before PTY gate setup".into())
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

pub(crate) struct OwnerState {
    #[cfg(any(test, feature = "test-gh-guard"))]
    next_launch_checkpoint: Option<Arc<super::test_support::OwnerLaunchCheckpoint>>,
    #[cfg(any(test, feature = "test-gh-guard"))]
    test_pty_start_gate: Option<super::test_support::OwnerTestGate>,
    agent_registry: Result<super::agent_dispatch::OwnerWindowRegistry, String>,
    registry_projection: crate::persistence::PersistedWindowRegistry,
    pty_writers: super::agent_dispatch::PtyWriterRegistry,
    agent_dispatch_jobs: usize,
    deferred_agent_frontend: HashMap<
        (String, u64),
        Vec<(
            String,
            crate::agent_capability::AgentCapabilityGrant,
            crate::agent_capability::AgentFrontendRequest,
        )>,
    >,
    pending_agent_self_closes: HashMap<String, super::agent_dispatch::PendingAgentSelfClose>,
    pub(crate) root: PathBuf,
    pub(crate) project_key: String,
    pub(crate) runtimes: HashMap<String, WindowRuntime>,
    pub(crate) clients: ClientHub,
    pub(crate) capabilities: AgentCapabilityRegistry,
    pub(crate) issuer: AgentCapabilityIssuer,
    pub(crate) host_instance_id: String,
    pub(crate) sender: mpsc::Sender<OwnerMessage>,
    pub(crate) pending_transport: VecDeque<TransportEvent>,
    pub(crate) pending: HashMap<String, u64>,
    pub(crate) closing: HashMap<String, u64>,
    pub(crate) next_incarnation: u64,
    pub(crate) events: broadcast::Sender<OwnerEvent>,
    stopping: bool,
    gui_presence: GuiPresence,
    next_gui_presence_id: u64,
    residency: tokio::sync::watch::Sender<ResidencySnapshot>,
    shutdown_replies: Vec<oneshot::Sender<()>>,
    retiring: usize,
    input_jobs: usize,
    agent_operations: HashMap<String, AgentOperation>,
    retirements: HashMap<(String, u64), Option<Retirement>>,
    readiness: HashMap<String, ReadinessJob>,
    close_replies: HashMap<(String, u64), Vec<oneshot::Sender<OwnerReply>>>,
    pub(crate) continue_work_outcomes:
        HashMap<String, super::continuation::CachedContinueWorkOutcome>,
    pub(crate) continue_work_waiters: HashMap<String, HashSet<String>>,
    deferred_readiness_closes: HashMap<String, DeferredReadinessClose>,
}
impl OwnerState {
    pub(crate) fn start(
        root: PathBuf,
        project_key: String,
        clients: ClientHub,
        capabilities: AgentCapabilityRegistry,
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
        };
        let agent_registry = super::agent_dispatch::load_owner_registry(&root);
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
        let state = Self {
            agent_registry,
            registry_projection,
            pty_writers: Arc::new(std::sync::RwLock::new(HashMap::new())),
            agent_dispatch_jobs: 0,
            deferred_agent_frontend: HashMap::new(),
            pending_agent_self_closes: HashMap::new(),
            #[cfg(any(test, feature = "test-gh-guard"))]
            next_launch_checkpoint: None,
            #[cfg(any(test, feature = "test-gh-guard"))]
            test_pty_start_gate: None,
            root,
            project_key,
            runtimes: HashMap::new(),
            clients,
            capabilities,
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
            next_gui_presence_id: 0,
            residency,
            shutdown_replies: Vec::new(),
            retiring: 0,
            input_jobs: 0,
            agent_operations: HashMap::new(),
            retirements: HashMap::new(),
            readiness: HashMap::new(),
            close_replies: HashMap::new(),
            continue_work_outcomes: HashMap::new(),
            continue_work_waiters: HashMap::new(),
            deferred_readiness_closes: HashMap::new(),
        };
        thread::spawn(move || state.run(receiver));
        handle
    }
    fn run(mut self, receiver: mpsc::Receiver<OwnerMessage>) {
        loop {
            if !self.stopping && self.gui_presence.expired(std::time::Instant::now()) {
                self.begin_shutdown(None);
            }
            if self.finish_shutdown_if_drained() {
                break;
            }
            self.check_readiness_deadlines(std::time::Instant::now());
            let deadline = self
                .next_readiness_deadline()
                .into_iter()
                .chain(
                    (!self.stopping)
                        .then(|| self.gui_presence.deadline())
                        .flatten(),
                )
                .min();
            let message = if let Some(deadline) = deadline {
                match receiver
                    .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
                {
                    Ok(message) => message,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            } else {
                match receiver.recv() {
                    Ok(message) => message,
                    Err(_) => break,
                }
            };
            match message {
                #[cfg(any(test, feature = "test-gh-guard"))]
                OwnerMessage::PauseNextAgentLaunch { checkpoint, reply } => {
                    self.next_launch_checkpoint = Some(checkpoint);
                    let _ = reply.send(());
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
                        if !runtime.current.load(Ordering::Acquire) {
                            return Err("pane incarnation is no longer current".into());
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
                            .cloned();
                        Ok(super::test_support::OwnerRuntimeProbe {
                            id: id.clone(),
                            incarnation,
                            pane: runtime.pane.clone(),
                            pty: runtime.pty.clone(),
                            current: runtime.current.clone(),
                            writer,
                            issuer: self.issuer.clone(),
                            session: runtime.agent.as_ref().map(|agent| agent.snapshot.clone()),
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
                OwnerMessage::AgentDispatchFinished(completion) => {
                    self.agent_dispatch_finished(*completion)
                }
                OwnerMessage::ShellRegistryPublished {
                    id,
                    incarnation,
                    cleanup,
                    result,
                    receipt,
                    reply,
                    operation_id,
                } => self.shell_registry_published(
                    id,
                    incarnation,
                    cleanup,
                    result,
                    receipt,
                    reply,
                    operation_id,
                ),
                OwnerMessage::ProcessLaunchFailed {
                    operation_id,
                    detail,
                    cleanup,
                } => {
                    self.agent_dispatch_jobs -= 1;
                    if let Some(operation) = self.agent_operations.get_mut(&operation_id) {
                        operation.cancellation_cleaned = cleanup.is_ok();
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
                OwnerMessage::OwnerLayoutCommitted { result, reply } => {
                    self.agent_dispatch_jobs -= 1;
                    if let Ok(snapshot) = &result {
                        self.registry_projection = snapshot.clone();
                    }
                    let _ = reply.send(result.map(|_| json!({"updated":true})));
                    self.resume_agent_transport();
                }
                OwnerMessage::GuiAttached(reply) => {
                    if self.stopping {
                        let _ = reply.send(Err("project owner is shutting down".into()));
                    } else {
                        self.next_gui_presence_id += 1;
                        let id = self.next_gui_presence_id;
                        self.gui_presence.attach(id);
                        if reply.send(Ok(id)).is_err() {
                            self.gui_presence.detach(id, std::time::Instant::now());
                        }
                    }
                }
                OwnerMessage::GuiDetached(id) => {
                    self.gui_presence.detach(id, std::time::Instant::now())
                }
                OwnerMessage::Request(ref request, _)
                    if self.stopping
                        && matches!(
                            request.command,
                            OwnerCommand::Health | OwnerCommand::Close { .. }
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
                OwnerMessage::Prepared {
                    id,
                    incarnation,
                    pane,
                    reply,
                    operation_id,
                    initial_prompt_file,
                } => {
                    self.process_prepared(
                        id,
                        incarnation,
                        pane,
                        initial_prompt_file,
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
                    if result.is_err() {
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
                } => self.readiness_finalized(fence, outcome, snapshot),
                OwnerMessage::ManualPredecessorStopped {
                    id,
                    incarnation,
                    runtime,
                    result,
                    ack,
                } => {
                    self.retiring -= 1;
                    if result.is_ok() {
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
                OwnerMessage::InputWritten { reply, result } => {
                    self.input_jobs -= 1;
                    let _ = reply.send(result.map(|_| json!({"ok":true})));
                }
                OwnerMessage::Pane(event) => self.pane_event(event),
                OwnerMessage::Transport(event) => self.handle_transport_event(event),
                OwnerMessage::Shutdown(reply) => self.begin_shutdown(Some(reply)),
            }
        }
    }
    fn begin_shutdown(&mut self, reply: Option<oneshot::Sender<()>>) {
        self.stopping = true;
        self.residency.send_replace(ResidencySnapshot {
            startup_intent: self.gui_presence.intent(),
            exit_started: true,
        });
        for operation in self.agent_operations.values() {
            operation.current.store(false, Ordering::Release);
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
    fn finish_shutdown_if_drained(&mut self) -> bool {
        if self.stopping
            && self.pending.is_empty()
            && self.closing.is_empty()
            && self.retiring == 0
            && self.input_jobs == 0
            && self.agent_dispatch_jobs == 0
            && self.deferred_agent_frontend.is_empty()
            && self.pending_agent_self_closes.is_empty()
            && self.runtimes.is_empty()
            && self.retirements.is_empty()
            && self.readiness.is_empty()
            && self.close_replies.is_empty()
            && self.deferred_readiness_closes.is_empty()
        {
            for reply in self.shutdown_replies.drain(..) {
                let _ = reply.send(());
            }
            true
        } else {
            false
        }
    }
    pub(crate) fn install_pane(&mut self, id: String, incarnation: u64, pane: Pane) -> OwnerReply {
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
        let started_at_ms = chrono::Utc::now().timestamp_millis().max(0) as u64;
        let pty = pane.shared_pty();
        let pane = Arc::new(Mutex::new(pane));
        let send = self.sender.clone();
        let output_thread = pane_runtime::spawn_output_thread(
            id.clone(),
            incarnation,
            pane.clone(),
            move |event| {
                let _ = send.send(OwnerMessage::Pane(event));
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
                incarnation,
                _initial_prompt_file: None,
                registry_cleanup: None,
                started_at_ms,
                current: Arc::new(AtomicBool::new(true)),
                detail: None,
                last_output_at: None,
                pty,
                pane,
                output_thread: Some(output_thread),
                status_thread: Some(status_thread),
                pty_status: crate::WindowProcessStatus::Running,
                hook_status: None,
                output_bytes: 0,
                agent: None,
            },
        );
        self.register_owner_writer(&id)?;
        Ok(
            json!({"id":id,"incarnation":incarnation,"child_pid":child_pid,"host_pid":std::process::id(),"host_instance_id":self.host_instance_id,"started_at_ms":started_at_ms}),
        )
    }
    fn request(&mut self, request: OwnerRequest, reply: oneshot::Sender<OwnerReply>) {
        if request.project_key != self.project_key {
            let _ = reply.send(Err("project key mismatch".into()));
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
            self.cancel_pending(id, operation_id, reply);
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
            thread::spawn(move || {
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
                    pane,
                    reply: Some(reply),
                    operation_id: None,
                    initial_prompt_file: None,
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
            let entry = self.exact(&id, incarnation).and_then(|runtime| {
                let writers = self.pty_writers.read().map_err(|error| error.to_string())?;
                writers
                    .get(&id)
                    .filter(|entry| {
                        Arc::ptr_eq(&entry.current, &runtime.current)
                            && Arc::ptr_eq(&entry.handle, &runtime.pty)
                    })
                    .cloned()
                    .ok_or_else(|| "pane has no current physical writer".into())
            });
            match entry {
                Err(error) => {
                    let _ = reply.send(Err(error));
                }
                Ok(entry) => {
                    self.input_jobs += 1;
                    let writers = self.pty_writers.clone();
                    let sender = self.sender.clone();
                    thread::spawn(move || {
                        let result = match bytes {
                            Some(bytes) => super::agent_dispatch::write_current_raw_input(
                                &writers, &id, &entry, &bytes,
                            ),
                            None => super::agent_dispatch::write_current_pane_input(
                                &writers,
                                &id,
                                &entry,
                                text.as_deref().expect("typed input"),
                            ),
                        };
                        let _ = sender.send(OwnerMessage::InputWritten { reply, result });
                    });
                }
            }
            return;
        }
        let result = match request.command {
            OwnerCommand::PromoteStandalone => {
                self.gui_presence.promote();
                self.residency.send_replace(ResidencySnapshot {
                    startup_intent: self.gui_presence.intent(),
                    exit_started: false,
                });
                Ok(json!({"startup_intent":self.gui_presence.intent()}))
            }
            OwnerCommand::Health => Ok(
                json!({"startup_intent":self.gui_presence.intent(),"gui_presence_count":self.gui_presence.count(),"pid":std::process::id(),"host_started_at":crate::process::host_process_start_time(std::process::id()),"host_instance_id":self.host_instance_id,"project_key":self.project_key,"panes":self.runtimes.len(),"pending_transport":self.pending_transport.len(),"draining":self.stopping,"reconciliation_required":self.retirements.values().any(Option::is_some)||self.agent_registry.is_err(),"reconciliation":self.retirements.iter().filter_map(|((id,incarnation),captured)| captured.as_ref().map(|_| json!({"id":id,"incarnation":incarnation}))).collect::<Vec<_>>()}),
            ),
            OwnerCommand::ListPanes => Ok(json!({
                "panes":self.runtimes.iter().filter_map(|(id,runtime)| self.pane_snapshot(id,runtime.incarnation).ok()).collect::<Vec<_>>(),
                "canonical_rows":self.registry_projection,
                "pending":self.pending.iter().map(|(id,incarnation)| json!({"id":id,"incarnation":incarnation})).collect::<Vec<_>>(),
                "closing":self.closing.iter().map(|(id,incarnation)| json!({"id":id,"incarnation":incarnation})).collect::<Vec<_>>(),
                "reconciliation":self.retirements.keys().map(|(id,incarnation)| json!({"id":id,"incarnation":incarnation})).collect::<Vec<_>>(),
            })),

            OwnerCommand::Close { id, incarnation } => {
                if self.closing.get(&id) == Some(&incarnation) {
                    self.close_replies
                        .entry((id, incarnation))
                        .or_default()
                        .push(reply);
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
                            self.start_close(id, runtime, cause, reply);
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
                    Err("pane incarnation mismatch".into())
                } else {
                    let runtime = self.runtimes.remove(&id).expect("validated exact pane");
                    self.start_close(id, runtime, CloseCause::ExplicitClose, reply);
                    return;
                }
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

            OwnerCommand::UpdateLayout { .. }
            | OwnerCommand::CloseStoppedSession { .. }
            | OwnerCommand::LaunchShell { .. }
            | OwnerCommand::LaunchConfiguredShell { .. }
            | OwnerCommand::RestoreSavedSession { .. }
            | OwnerCommand::LaunchAgent { .. }
            | OwnerCommand::Input { .. }
            | OwnerCommand::SendInput { .. }
            | OwnerCommand::PendingCancel { .. }
            | OwnerCommand::ContinueWork { .. } => unreachable!(),
        };
        let _ = reply.send(result);
    }
    fn pane_snapshot(&self, id: &str, incarnation: u64) -> OwnerReply {
        self.runtimes.get(id).filter(|runtime| runtime.incarnation == incarnation)
            .ok_or_else(|| "pane incarnation mismatch".to_string()).and_then(|runtime| {
            let pane = runtime.pane.lock().map_err(|error| error.to_string())?;
            let agent = runtime.agent.as_ref();
            Ok(json!({
                "id":id, "incarnation":incarnation, "screen":pane.screen().contents(),
                "screen_ansi":pane.screen().contents_formatted(), "screen_seq":pane.output_seq(), "seq":pane.output_seq(),
                "child_pid":runtime.pty.process_id(), "started_at_ms":runtime.started_at_ms,
                "raw_status":runtime.pty_status, "status":Self::runtime_status(runtime), "detail":runtime.detail,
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
                "closing":self.closing.get(id) == Some(&incarnation),
            }))
        })
    }
    fn cancel_pending(
        &mut self,
        id: String,
        operation_id: String,
        reply: oneshot::Sender<OwnerReply>,
    ) {
        let Some(operation) = self.agent_operations.get_mut(&operation_id) else {
            // Cancel may arrive over HTTP before the corresponding LaunchAgent.
            // This is an entry in the same operation cache, not another ledger.
            self.agent_operations.insert(
                operation_id.clone(),
                AgentOperation {
                    session_id: None,
                    early_events: VecDeque::new(),
                    request: serde_json::Value::Null,
                    id: id.clone(),
                    incarnation: 0,
                    current: Arc::new(AtomicBool::new(false)),
                    replies: Vec::new(),
                    cancel_replies: Vec::new(),
                    cancellation_cleaned: true,
                    pending_continue: None,
                    result: Some(Err("launch cancelled before owner admission".into())),
                },
            );
            let _ = reply.send(Ok(
                json!({"cancelled":true,"id":id,"operation_id":operation_id}),
            ));
            return;
        };
        if operation.id != id {
            let _ = reply.send(Err("operation identity belongs to another pane".into()));
            return;
        }
        operation.current.store(false, Ordering::Release);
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
        let incarnation = operation.incarnation;
        if self
            .runtimes
            .get(&id)
            .is_some_and(|runtime| runtime.incarnation == incarnation)
            || self.closing.get(&id) == Some(&incarnation)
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
        let is_git = gwt_git::Repository::discover(&self.root).is_ok();
        let action = super::continuation::coordinate_continue_work(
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
        );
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
                        agent.snapshot = snapshot;
                    }
                }
            }
        }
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
                        config: Box::new(config),
                        metadata: Box::new(metadata),
                        cols: 80,
                        rows: 24,
                    },
                    reply,
                    Some(pending),
                    None,
                );
            }
        }
    }
    fn restore_saved_session(&mut self, command: OwnerCommand, reply: oneshot::Sender<OwnerReply>) {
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
                .is_some_and(|raw| !raw.is_empty() && !raw.contains("::"))
        {
            let _ = reply.send(Err(
                "restore requires an exact source, origin, and fixed-project pane identity".into(),
            ));
            return;
        }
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
            registry,
            placeholders,
            launch_started: false,
            member_reservation: None,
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
        );
    }

    fn launch_configured_shell(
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
        let OwnerCommand::LaunchConfiguredShell {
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
                .is_some_and(|raw| !raw.is_empty() && !raw.contains("::"))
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
                session_id: None,
                early_events: VecDeque::new(),
                request,
                id: id.clone(),
                incarnation,
                current: current.clone(),
                replies: vec![reply],
                cancel_replies: Vec::new(),
                cancellation_cleaned: false,
                pending_continue: None,
                result: None,
            },
        );
        let live_session_ids = self
            .runtimes
            .values()
            .filter_map(|runtime| runtime.agent.as_ref())
            .map(|agent| agent.active.session_id.clone())
            .collect();
        let root = self.root.clone();
        let project_key = self.project_key.clone();
        let sender = self.sender.clone();
        let events = self.events.clone();
        thread::spawn(move || {
            let prepared = (|| {
                if let Some(path) = config.working_dir.as_deref().filter(|path| path.exists()) {
                    let scope = gwt_core::daemon::RuntimeScope::from_project_root(
                        path,
                        gwt_core::daemon::RuntimeTarget::Host,
                    )
                    .map_err(|error| error.to_string())?;
                    if scope.repo_hash != project_key {
                        return Err("shell worktree belongs to another project".into());
                    }
                }
                super::installation::prepare_owner_shell_launch(
                    &root,
                    &id,
                    &mut config,
                    &live_session_ids,
                    &current,
                    |message| {
                        let _ = events.send(OwnerEvent::LaunchProgress {
                            operation_id: operation_id.clone(),
                            id: id.clone(),
                            incarnation,
                            message: message.into(),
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
                super::spawn_unbound_pane(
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
                )
            });
            if let Err(error) = sender.send(OwnerMessage::Prepared {
                id,
                incarnation,
                pane,
                reply: None,
                operation_id: Some(operation_id),
                initial_prompt_file,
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

    fn launch_agent(&mut self, command: OwnerCommand, reply: oneshot::Sender<OwnerReply>) {
        self.launch_agent_inner(command, reply, None, None);
    }
    fn launch_agent_inner(
        &mut self,
        command: OwnerCommand,
        reply: oneshot::Sender<OwnerReply>,
        continuation: Option<super::launch_payload::PendingContinueWork>,
        mut restore: Option<super::installation::OwnerSavedSessionRestore>,
    ) {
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
            .and_then(|feedback| feedback.issue_monitor_project_root.as_deref())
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
        if continuation.is_some()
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
        let is_monitor = metadata
            .launch_feedback_context
            .as_ref()
            .is_some_and(|feedback| feedback.issue_monitor_issue_number.is_some());
        let is_review = config
            .env_vars
            .get("GWT_REVIEW_DISPATCH")
            .is_some_and(|value| value == "1");
        if continuation.is_none()
            && restore.is_none()
            && !is_monitor
            && !is_review
            && metadata.manual_successor.is_none()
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
                        session_id: None,
                        early_events: VecDeque::new(),
                        request,
                        id,
                        incarnation,
                        current: Arc::new(AtomicBool::new(false)),
                        replies: Vec::new(),
                        cancel_replies: Vec::new(),
                        cancellation_cleaned: true,
                        pending_continue: None,
                        result: Some(Ok(receipt.clone())),
                    },
                );
                self.focus_owner_pane(&existing_id);
                let _ = reply.send(Ok(receipt));
                return;
            }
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
        if let Some(path) = config.working_dir.as_deref().filter(|path| path.exists()) {
            let scope = gwt_core::daemon::RuntimeScope::from_project_root(
                path,
                gwt_core::daemon::RuntimeTarget::Host,
            );
            if !scope.is_ok_and(|scope| scope.repo_hash == self.project_key) {
                let _ = reply.send(Err("launch worktree belongs to another project".into()));
                return;
            }
        }
        let manual_stop = if let Some(choice) =
            metadata.manual_successor.as_ref().filter(|choice| {
                choice.predecessor_kind
                    == gwt_agent::ManualLaunchSuccessorPredecessor::ExactTerminalActive
            }) {
            let Some(expected) = choice.expected_predecessor.as_deref() else {
                let _ = reply.send(Err(
                    "Active manual successor requires an exact predecessor Session".into(),
                ));
                return;
            };
            let Some(gwt_agent::ManualLaunchRuntimeEvidence::Proof(proof)) =
                choice.expected_runtime
            else {
                let _ = reply.send(Err("The exact holder runtime proof is unavailable".into()));
                return;
            };
            let predecessor = self.runtimes.iter().find_map(|(id, runtime)| {
                let agent = runtime.agent.as_ref()?;
                (proof.host_pid == std::process::id()
                    && proof.runtime_incarnation == runtime.incarnation
                    && agent.active.session_id == expected.session_id
                    && !self.closing.contains_key(id)
                    && !self.readiness.contains_key(id)
                    && agent.pending_fresh.is_none()
                    && agent.pending_continue.is_none()
                    && gwt_agent::SessionExecutionIdentity::from_session(&agent.snapshot)
                        .ok()
                        .flatten()
                        .as_ref()
                        == Some(expected)
                    && agent.capability_token.is_some())
                .then(|| id.clone())
            });
            let Some(predecessor_id) = predecessor else {
                let _ = reply.send(Err(
                    "The exact holder runtime or Session changed before termination".into(),
                ));
                return;
            };
            let runtime = self
                .runtimes
                .remove(&predecessor_id)
                .expect("exact manual predecessor");
            self.retirements
                .insert((predecessor_id.clone(), runtime.incarnation), None);
            self.retiring += 1;
            Some((predecessor_id, runtime, expected.clone()))
        } else {
            None
        };
        self.next_incarnation += 1;
        let incarnation = self.next_incarnation;
        let current = Arc::new(AtomicBool::new(true));
        self.pending.insert(id.clone(), incarnation);
        self.agent_operations.insert(
            operation_id.clone(),
            AgentOperation {
                session_id: None,
                early_events: VecDeque::new(),
                request,
                id: id.clone(),
                incarnation,
                current: current.clone(),
                replies: vec![reply],
                cancel_replies: Vec::new(),
                cancellation_cleaned: false,
                pending_continue: continuation.clone(),
                result: None,
            },
        );
        let observed_at = chrono::Utc::now().to_rfc3339();
        let windows = self
            .runtimes
            .iter()
            .filter_map(|(id, runtime)| {
                let agent = runtime.agent.as_ref()?;
                Some(crate::IssueMonitorWindowObservation {
                    monitor_owned: crate::cli::execution_state::session_launch_route_from_session(
                        &agent.snapshot,
                    ) == gwt_agent::LaunchRoute::Autonomous,
                    window_id: id.clone(),
                    issue_number: agent.snapshot.linked_issue_number,
                    status: Self::runtime_status(runtime),
                    review_dispatch: agent.snapshot.review_dispatch,
                    hold_reason: None,
                    last_output_at: None,
                    session_id: Some(agent.active.session_id.clone()),
                })
            })
            .chain(
                self.agent_operations
                    .values()
                    .filter(|operation| operation.result.is_none() && operation.id != id)
                    .map(|operation| {
                        let metadata = operation
                            .request
                            .get("metadata")
                            .and_then(|value| value.get("launch_feedback_context"));
                        crate::IssueMonitorWindowObservation {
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
                        }
                    }),
            )
            .collect();
        let snapshot = crate::IssueMonitorWindowSnapshot {
            project_tab_id: self.project_key.clone(),
            observed_at,
            windows,
        };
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
        let retained_names: Vec<_> = self
            .runtimes
            .iter()
            .filter_map(|(id, runtime)| {
                let agent = runtime.agent.as_ref()?;
                Some(crate::agent_names::RetainedAgentName {
                    project_root: self.root.clone(),
                    window_id: id.clone(),
                    session_id: Some(agent.active.session_id.clone()),
                    name: agent.snapshot.agent_name.clone()?,
                })
            })
            .collect();
        let owner_registry = self.agent_registry.clone();
        let owner_registry_path = crate::persistence::workspace_state_path(&self.root);
        let root = self.root.clone();
        let issuer = self.issuer.clone();
        let materializer_id = self.host_instance_id.clone();
        let sender = self.sender.clone();
        let events = self.events.clone();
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
        #[cfg(any(test, feature = "test-gh-guard"))]
        let test_pty_start_gate = self.test_pty_start_gate.clone();
        thread::spawn(move || {
            let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
                gwt_core::operation_deadline::now() + std::time::Duration::from_secs(120),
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
                    Ok(())
                })();
                let (ack, accepted) = mpsc::channel();
                let sent = sender.send(OwnerMessage::ManualPredecessorStopped {
                    id: predecessor_id,
                    incarnation: predecessor_incarnation,
                    runtime,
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
            let is_restart = continuation.is_none()
                && metadata.inherited_agent_name.is_some()
                && config.predecessor_session_id.is_some();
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
                sessions_dir: sessions_dir.clone(),
                stage_id: incarnation,
                tab_id,
                window_id: id.clone(),
                workspace_resume_context: None,
                incarnation,
            };
            let output_id = id.clone();
            let output_operation_id = operation_id.clone();
            let mut name_reservation = None;
            let mut purpose_title = None;
            let result = manual_stop_result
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
                    super::continuation::prepare_manual_successor_before_pane(
                        &root,
                        &sessions_dir,
                        Some(&issuer),
                        &mut config,
                    )
                    .map_err(AgentLaunchError::from)?;
                    let host_project_roots = super::installation::owner_host_project_roots(&root)
                        .map_err(AgentLaunchError::from)?;
                    let mut admitted = super::installation::prepare_owner_agent_admission(
                        super::installation::OwnerAgentAdmissionInput {
                            project_root: &root,
                            sessions_dir: &sessions_dir,
                            issue_link_cache_dir: &input.issue_link_cache_dir,
                            window_id: &id,
                            materializer_id: &input.materializer_id,
                            host_project_roots: &host_project_roots,
                            snapshot,
                            snapshot_tabs,
                            retained_names: &retained_names,
                            metadata: *metadata,
                            is_continue_work: input.is_continue_work,
                        },
                        &mut config,
                    )
                    .map_err(AgentLaunchError::from)?;
                    input.workspace_resume_context = admitted.workspace_resume_context.take();
                    input.launch_feedback_context = admitted.launch_feedback_context.take();
                    input.pending_pm_project_root = config
                        .working_dir
                        .as_deref()
                        .filter(|path| crate::pm_registry::is_canonical_pm_worktree(path))
                        .map(|_| root.clone());
                    name_reservation = admitted.name_reservation.take();
                    purpose_title = admitted.purpose_title.take();
                    if let Some(restore) = restore.as_mut() {
                        restore.launch_started = true;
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
                            issue_monitor_trust_candidate: admitted.issue_monitor_trust_candidate,
                            issue_monitor_launch: admitted.issue_monitor_launch,
                        },
                        move |event| {
                            let event = match event {
                                super::launch::AgentLaunchEvent::Progress { message } => {
                                    OwnerEvent::LaunchProgress {
                                        operation_id: output_operation_id.clone(),
                                        id: output_id.clone(),
                                        incarnation,
                                        message,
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
            let materialized_snapshot = result.as_ref().ok().and_then(|launch| {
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
            let mut retirement_reason = None;
            let mut registry_cleanup = None;
            let result = result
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
            drop(name_reservation);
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
                if let Some(pending) = input.pending_fresh_execution.as_ref() {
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
            let mut restore_cleanup_complete = true;
            if let (Err(error), Some(restore)) = (&result, restore.as_mut()) {
                if input.failed_launch.is_none() {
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
            let cancelled_cleanup = restore_cleanup_complete
                && !input.current.load(Ordering::Acquire)
                && !input.physical_spawn_started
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
            let completion = AgentPrepared {
                restore,
                retirement_reason,
                registry_cleanup,
                cancelled_cleanup,
                durable_candidate_removed,
                purpose_title,
                operation_id,
                input,
                result,
            };
            #[cfg(any(test, feature = "test-gh-guard"))]
            if let Some(checkpoint) = launch_checkpoint {
                checkpoint.pause(super::test_support::OwnerLaunchEvidence {
                    id: completion.input.window_id.clone(), incarnation,
                    operation_id: completion.operation_id.clone(),
                    session_id: completion.result.as_ref().ok().map(|success| success.active_session.session_id.clone())
                        .or_else(|| completion.input.failed_launch.as_ref().map(|success| success.active_session.session_id.clone())),
                    current: completion.input.current.clone(),
                });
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
                        ) {
                            tracing::error!(%error, "lost owner launch completion retained exact recovery evidence");
                        }
                    }
                }
            }
        });
    }
    fn finish_agent_operation(&mut self, operation_id: &str, result: OwnerReply) {
        if let Some(operation) = self.agent_operations.get_mut(operation_id) {
            operation.result = Some(result.clone());
            for reply in operation.replies.drain(..) {
                let _ = reply.send(result.clone());
            }
            let cancellation = if operation.cancellation_cleaned {
                Ok(json!({"cancelled":true,"id":operation.id,"operation_id":operation_id}))
            } else {
                Err("cancelled launch cleanup requires exact reconciliation".to_string())
            };
            for reply in operation.cancel_replies.drain(..) {
                let _ = reply.send(cancellation.clone());
            }
            if result.is_err() {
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
            mut restore,
            retirement_reason,
            registry_cleanup,
            cancelled_cleanup,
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
                if let Some(failed) = input.failed_launch.take() {
                    self.start_retirement(
                        id,
                        incarnation,
                        Retirement::Agent {
                            restore,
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
                if let Some(operation) = self.agent_operations.get_mut(&operation_id) {
                    operation.cancellation_cleaned = cancelled_cleanup;
                }
                let result = restore
                    .as_ref()
                    .map(|restore| Ok(restore.outcome(&error.detail)))
                    .unwrap_or_else(|| Err(error.detail));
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
                    restore,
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
            current: input.current.clone(),
            active: success.active_session,
            snapshot,
            capability_token: success.capability_token,
            issuer: self.issuer.clone(),
            pending_fresh: success.pending_fresh_execution,
            pending_continue: success.pending_continue_work,
            purpose_title,
            readiness_deadline,
        };
        let result = self.install_pane(id.clone(), incarnation, success.pane);
        // A failed writer-index publication must not turn a bound Session into
        // an unbound physical-only cleanup. Install its captured metadata first.
        if let Some(runtime) = self
            .runtimes
            .get_mut(&id)
            .filter(|runtime| runtime.incarnation == incarnation)
        {
            runtime._initial_prompt_file = initial_prompt_file;
            runtime.registry_cleanup = registry_cleanup;
            runtime.current = input.current.clone();
            runtime.agent = Some(record);
        }
        let result = result.and_then(|mut receipt| {
            self.register_owner_writer(&id)?;
            receipt["session_id"] = json!(session_id);
            receipt["operation_id"] = json!(operation_id);
            receipt["awaiting_readiness"] = json!(awaiting_readiness);
            Ok(receipt)
        });
        if result.is_err() {
            if self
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
        }
        self.refresh_registry_projection();
        self.finish_agent_operation(&operation_id, result);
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

    fn start_close(
        &mut self,
        id: String,
        runtime: WindowRuntime,
        cause: CloseCause,
        reply: oneshot::Sender<OwnerReply>,
    ) {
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
                                canonical_id: id.clone(),
                                expected_session_id,
                            });
                    }
                }
            }
        }
        runtime.current.store(false, Ordering::Release);
        runtime.pty.revoke_input_generation();
        if let Some(agent) = &runtime.agent {
            agent.current.store(false, Ordering::Release);
        }
        self.closing.insert(id.clone(), incarnation);
        if self.readiness_inflight(&id, incarnation) {
            let job = self.readiness.get(&id).expect("exact readiness job");
            job.current.store(false, Ordering::Release);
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
    fn spawn_close(&self, id: String, mut runtime: WindowRuntime, cause: CloseCause) {
        let incarnation = runtime.incarnation;
        let sender = self.sender.clone();
        let writers = self.pty_writers.clone();
        thread::spawn(move || {
            let registry_result =
                super::agent_dispatch::forget_owner_writer(&writers, &id, &runtime.current);
            let result = close_runtime(&id, &mut runtime, cause).and(registry_result);
            let _ = sender.send(OwnerMessage::Closed {
                id,
                incarnation,
                runtime,
                cause,
                result,
            });
        });
    }
    fn closed(
        &mut self,
        id: String,
        incarnation: u64,
        runtime: WindowRuntime,
        cause: CloseCause,
        result: Result<(), String>,
    ) {
        let result =
            if self.closing.get(&id) != Some(&incarnation) {
                self.retirements.insert(
                    (id.clone(), incarnation),
                    Some(Retirement::Runtime { runtime, cause }),
                );
                Err("close incarnation replaced".into())
            } else {
                self.closing.remove(&id);
                let natural_terminal = matches!(cause, CloseCause::NaturalExit) && result.is_ok();
                if natural_terminal {
                    // Replaying the accepted operation must carry its completed
                    // lifecycle even when the GUI missed the initial reply/event.
                    for operation in self.agent_operations.values_mut().filter(|operation| {
                        operation.id == id && operation.incarnation == incarnation
                    }) {
                        if let Some(Ok(receipt)) = operation.result.as_mut() {
                            receipt["closed"] = json!(true);
                            receipt["natural_exit"] = json!(true);
                        }
                    }
                    self.dispatch_project(
                        crate::BackendEvent::TerminalStatus {
                            id: id.clone(),
                            status: crate::WindowProcessStatus::Stopped,
                            detail: runtime.detail.clone(),
                            error_code: None,
                            retryable: None,
                        },
                        None,
                    );
                    let _ = self.events.send(OwnerEvent::Status {
                        id: id.clone(),
                        incarnation,
                        status: crate::WindowProcessStatus::Stopped,
                        detail: runtime.detail.clone(),
                        exit_confirmed: true,
                        raw_status: runtime.pty_status,
                        exit_code: runtime
                            .pane
                            .lock()
                            .ok()
                            .and_then(|pane| pane.last_exit().map(|exit| exit.exit_code)),
                    });
                    let _ = self.events.send(OwnerEvent::WindowRemoved {
                        id: id.clone(),
                        incarnation,
                    });
                }
                let _ = self.events.send(OwnerEvent::Closed {
                    id: id.clone(),
                    incarnation,
                    error: result.as_ref().err().cloned(),
                });
                if result.is_err() {
                    self.retirements.insert(
                        (id.clone(), incarnation),
                        Some(Retirement::Runtime { runtime, cause }),
                    );
                }
                result.map(|_| json!({"closed":true,"id":id,"incarnation":incarnation}))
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
            thread::spawn(move || {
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
        initial_prompt_file: Option<Arc<tempfile::TempPath>>,
        operation_id: Option<String>,
        reply: Option<oneshot::Sender<OwnerReply>>,
    ) {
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
        let result = pane.and_then(|pane| self.install_pane(id.clone(), incarnation, pane));
        match result {
            Ok(mut receipt) => {
                let runtime = self.runtimes.get_mut(&id).expect("installed exact process");
                runtime._initial_prompt_file = initial_prompt_file;
                if let Some(current) = current {
                    runtime.current = current;
                }
                receipt["session_id"] = serde_json::Value::Null;
                if let Err(error) = self.register_owner_writer(&id) {
                    let runtime = self
                        .runtimes
                        .remove(&id)
                        .expect("failed process writer registration");
                    self.close_failed_process_launch(id, runtime, operation_id, reply, error);
                    return;
                }
                self.publish_shell_registry(id, incarnation, receipt, reply, operation_id);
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
        thread::spawn(move || {
            let mut captured = captured;
            let result = match &mut captured {
                Retirement::Agent {
                    success,
                    sessions_dir,
                    durable_candidate_removed,
                    registry_cleanup,
                    restore,
                    ..
                } => {
                    abandon_agent_launch(success, sessions_dir, &issuer, *durable_candidate_removed)
                        .and_then(|()| {
                            registry_cleanup
                                .as_ref()
                                .map_or(Ok(()), |cleanup| cleanup.finish())
                        })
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
                        })
                }
                Retirement::StoppedWindow(capture) => capture.finish(),
                Retirement::Pane { pane, .. } => {
                    crate::session_finalizer::kill_and_reap(&pane.shared_pty(), &id)
                        .map_err(|error| error.to_string())
                        .and_then(|reaped| {
                            if reaped {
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
                    if let Some(detail) = detail {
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
            ReadinessPending::Fresh(pending)
        } else if let Some(pending) = agent.pending_continue.clone() {
            ReadinessPending::Continue(pending)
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
        thread::spawn(move || {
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
                snapshot,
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
        let closing = self.stopping || self.closing.get(&fence.id) == Some(&fence.incarnation);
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
        if committed {
            let agent = self
                .runtimes
                .get_mut(&fence.id)
                .unwrap()
                .agent
                .as_mut()
                .unwrap();
            agent.readiness_deadline = None;
            self.runtimes.get_mut(&fence.id).unwrap().detail = None;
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
                // The worker already removed the exact durable candidate. A
                // second durable close would reject that successful rollback.
                let runtime = self.runtimes.get_mut(&fence.id).unwrap();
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
        if let Some(deferred) = self.deferred_readiness_closes.remove(&fence.id) {
            if deferred.incarnation == fence.incarnation {
                if let Some(runtime) = self.runtimes.remove(&fence.id) {
                    self.spawn_close(fence.id, runtime, deferred.cause);
                }
            } else {
                self.deferred_readiness_closes.insert(fence.id, deferred);
            }
        }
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
            if let Ok(registry) = registry.try_lock() {
                self.registry_projection = registry.persisted().clone();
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
            if self.readiness_inflight(&id, incarnation) {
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
            snapshots.push(PaneSnapshotInput {
                id: id.clone(),
                pane: runtime.map(|runtime| runtime.pane.clone()),
                cached_snapshot: None,
                launch_error_snapshot: None,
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
            if self.closing.contains_key(&id) {
                return None;
            }
            let row_exists = panes.iter().any(|pane| pane.window.id == id);
            if !row_exists {
                return None;
            }
            let runtime = self.runtimes.remove(&id);
            let incarnation = runtime.as_ref().map_or(0, |runtime| runtime.incarnation);
            self.closing.insert(id.clone(), incarnation);
            let expected_session_id = panes
                .iter()
                .find(|pane| pane.window.id == id)
                .and_then(|pane| pane.window.session_id.clone());
            let mut runtime = runtime;
            if let Some(runtime) = runtime.as_mut() {
                runtime.registry_cleanup = Some(super::agent_dispatch::OwnedWindowRecordCleanup {
                    registry: registry.clone(),
                    registry_path: crate::persistence::workspace_state_path(&self.root),
                    root: self.root.clone(),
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
                project_scope: self.project_key.clone(),
                kind,
                workspace: crate::WorkspaceView {
                    windows: wire_rows,
                    work_items: Vec::new(),
                },
                running_agent_count: running_agents.len() as u32,
                running_agents,
            },
            physical,
            generations,
            writers: self.pty_writers.clone(),
            registry,
        };
        self.agent_dispatch_jobs += 1;
        let sender = self.sender.clone();
        thread::spawn(move || {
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
                        runtime,
                        CloseCause::ExplicitClose,
                        close.result,
                    );
                } else if close.result.is_ok() {
                    self.closing.remove(&close.id);
                } else if let Some(husk) = close.husk {
                    self.closing.remove(&close.id);
                    self.retirements
                        .insert((close.id, 0), Some(Retirement::StoppedWindow(husk)));
                }
            } else if self.closing.get(&close.id) == Some(&incarnation) {
                self.closing.remove(&close.id);
                if let Some(runtime) = close.runtime {
                    if self.stopping {
                        let (reply, _) = oneshot::channel();
                        self.start_close(close.id, runtime, CloseCause::GuiLifetime, reply);
                    } else {
                        self.runtimes.insert(close.id, runtime);
                    }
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
        if let Ok(registry) = &self.agent_registry {
            runtime.registry_cleanup = Some(super::agent_dispatch::OwnedWindowRecordCleanup {
                registry: registry.clone(),
                registry_path: crate::persistence::workspace_state_path(&self.root),
                root: self.root.clone(),
                canonical_id: pending.window_id.clone(),
                expected_session_id: Some(pending.session_id),
            });
        }
        let (reply, receive) = oneshot::channel();
        self.start_close(pending.window_id, runtime, CloseCause::ExplicitClose, reply);
        let sender = self.sender.clone();
        thread::spawn(move || {
            let _ = receive.blocking_recv();
            let _ = sender.send(OwnerMessage::AgentSelfCloseFinished(ticket));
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
        thread::spawn(move || {
            let result = (|| {
                let mut registry = registry.lock().map_err(|error| error.to_string())?;
                registry.merge_owner_layout(&layout);
                crate::persistence::save_workspace_state_durable(
                    &crate::persistence::workspace_state_path(&root),
                    &registry.persistable_state(),
                )
                .map_err(|error| error.to_string())?;
                Ok(registry.persisted().clone())
            })();
            let _ = sender.send(OwnerMessage::OwnerLayoutCommitted { result, reply });
        });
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
        let capture = super::agent_dispatch::StoppedWindowRetirement {
            sessions_dir: gwt_core::paths::gwt_sessions_dir(),
            expected: Some(*expected),
            cleanup: super::agent_dispatch::OwnedWindowRecordCleanup {
                registry,
                registry_path: crate::persistence::workspace_state_path(&self.root),
                root: self.root.clone(),
                canonical_id: id.clone(),
                expected_session_id: Some(session_id),
            },
        };
        self.start_retirement(id, 0, Retirement::StoppedWindow(capture), Some(reply), None);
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
                    .any(|arg| arg.contains(crate::issue_monitor::ISSUE_MONITOR_LAUNCH_PROVENANCE))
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
        let current = runtime.current.clone();
        let sender = self.sender.clone();
        thread::spawn(move || {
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
            let _ = sender.send(OwnerMessage::ShellRegistryPublished {
                id,
                incarnation,
                cleanup,
                result,
                receipt,
                reply,
                operation_id,
            });
        });
    }
    fn shell_registry_published(
        &mut self,
        id: String,
        incarnation: u64,
        cleanup: Option<super::agent_dispatch::OwnedWindowRecordCleanup>,
        result: Result<(), String>,
        receipt: serde_json::Value,
        reply: Option<oneshot::Sender<OwnerReply>>,
        operation_id: Option<String>,
    ) {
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
                    self.finish_process_launch(operation_id.as_deref(), reply, Ok(receipt), false);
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
            TransportEvent::AgentFrontend {
                client_id,
                grant,
                request,
            } => self.dispatch_agent_frontend(client_id, grant, request),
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
                            }
                        })
                    })
                    .collect();
                self.agent_dispatch_jobs += 1;
                let sender = self.sender.clone();
                thread::spawn(move || {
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
            TransportEvent::RuntimeHook(event) => self.runtime_hook(event),
            TransportEvent::WorkspaceProjectionChanged { project_root } => {
                if gwt_core::paths::resolve_project_scope(&project_root)
                    .hash
                    .as_str()
                    == self.project_key
                {
                    let _ = self.events.send(OwnerEvent::Invalidated);
                }
            }
            event => self.pending_transport.push_back(event),
        }
    }
    fn runtime_hook(&mut self, mut event: crate::RuntimeHookEvent) {
        if self.stopping {
            return;
        }
        if event.project_root.as_deref().is_some_and(|root| {
            gwt_core::paths::resolve_project_scope(std::path::Path::new(root))
                .hash
                .as_str()
                != self.project_key
        }) {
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
            operation
                .early_events
                .push_back(TransportEvent::RuntimeHook(event));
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
        if session_start {
            self.begin_readiness(&id, readiness_nonce, false, None);
        }
        let Some(status) = crate::window_state::runtime_hook_window_state(&event) else {
            return;
        };
        let runtime = self.runtimes.get_mut(&id).expect("matched exact Session");
        let before = Self::runtime_status(runtime);
        runtime.hook_status = Some(status);
        let incarnation = runtime.incarnation;
        let status = Self::runtime_status(runtime);
        // Hooks lack a physical incarnation. In particular Stop is display
        // evidence, never permission to reap a same-Session replacement.
        if before != status {
            self.publish_status(id, incarnation, status, event.message, false);
        }
    }
    fn runtime_status(runtime: &WindowRuntime) -> crate::WindowProcessStatus {
        crate::window_state::compose_window_state_with_active_session(
            runtime.pty_status,
            if runtime.agent.is_some() {
                crate::WindowPreset::Agent
            } else {
                crate::WindowPreset::Shell
            },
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
        let (raw_status, exit_code) = self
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
                )
            })
            .unwrap_or((status, None));
        let _ = self.events.send(OwnerEvent::Status {
            id,
            incarnation,
            status,
            detail,
            exit_confirmed,
            raw_status,
            exit_code,
        });
    }
    fn pane_event(&mut self, event: PaneRuntimeEvent) {
        let projected = match event {
            PaneRuntimeEvent::Output {
                id,
                incarnation,
                data,
                seq,
                ..
            } if self.exact(&id, incarnation).is_ok() => {
                self.runtimes
                    .get_mut(&id)
                    .expect("exact output pane")
                    .output_bytes = self.runtimes[&id]
                    .output_bytes
                    .saturating_add(data.len() as u64);
                self.runtimes.get_mut(&id).unwrap().last_output_at =
                    Some(chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true));
                use base64::Engine;
                self.dispatch_project(
                    crate::BackendEvent::TerminalOutput {
                        id: id.clone(),
                        data_base64: base64::engine::general_purpose::STANDARD.encode(&data),
                    },
                    Some(seq),
                );
                let (screen, screen_ansi, screen_seq) = {
                    let pane = self.runtimes[&id]
                        .pane
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    (
                        pane.screen().contents(),
                        pane.screen().contents_formatted(),
                        pane.output_seq(),
                    )
                };
                OwnerEvent::Output {
                    id,
                    incarnation,
                    data,
                    seq,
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
                let runtime = self.runtimes.get_mut(&id).expect("exact status pane");
                runtime.pty_status = status;
                let clean_agent_exit = exit_confirmed
                    && status == crate::WindowProcessStatus::Stopped
                    && runtime.agent.is_some()
                    && !super::runtime_events::has_provider_limit_notice_for_exit(
                        runtime
                            .agent
                            .as_ref()
                            .map(|agent| agent.active.agent_id.as_str()),
                        detail.as_deref(),
                        &runtime.pane,
                    );
                if clean_agent_exit {
                    runtime.detail = detail;
                    let runtime = self.runtimes.remove(&id).expect("exact clean exit runtime");
                    let (reply, _) = oneshot::channel();
                    self.start_close(id, runtime, CloseCause::NaturalExit, reply);
                    return;
                }
                let status = Self::runtime_status(runtime);
                self.publish_status(id, incarnation, status, detail, exit_confirmed);
                return;
            }
            _ => return,
        };
        let _ = self.events.send(projected);
    }
}
#[allow(clippy::too_many_arguments)]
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
    let exact = current.load(Ordering::Acquire)
        && fence
            .token
            .as_deref()
            .is_some_and(|token| issuer.active_token_is_current(token, &pending.binding))
        && probe.is_ok_and(|receipt| {
            receipt.execution_binding == pending.binding.identity
                && receipt.capability_generation == pending.binding.capability_generation
        });
    if exact
        && super::continuation::resolve_activated_fresh_execution_commit(
            &pending.project_root,
            &pending.worktree_path,
            pending.owner,
            &pending.operation_id,
            &pending.request,
            sessions,
            &pending.session_identity,
        )
        .is_ok_and(|committed| committed)
        && current.load(Ordering::Acquire)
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
) -> Result<(), String> {
    let id = &success.active_session.window_id;
    if !crate::session_finalizer::kill_and_reap(&success.pane.shared_pty(), id)
        .map_err(|error| error.to_string())?
    {
        return Err("cancelled agent process tree has not exited".into());
    }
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
                Some(false),
                None,
            )?;
        }
    }
    if let Some(token) = &success.capability_token {
        issuer.revoke_token(token);
    }
    Ok(())
}

fn finish_agent_session(
    sessions_dir: &std::path::Path,
    snapshot: &gwt_agent::Session,
    incarnation: u64,
    pty: &PtyHandle,
    id: &str,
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
                if !crate::session_finalizer::kill_and_reap(pty, id)
                    .map_err(|error| std::io::Error::other(error.to_string()))?
                {
                    return Err(std::io::Error::other("agent process tree did not exit"));
                }
                runtime.status = gwt_agent::AgentStatus::Stopped;
                runtime.updated_at = chrono::Utc::now();
                runtime.save(&path)?;
                session.update_status(gwt_agent::AgentStatus::Stopped);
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

fn close_agent_runtime(
    id: &str,
    runtime: &WindowRuntime,
    agent: &AgentRuntimeRecord,
    desired_restore_on_startup: Option<bool>,
) -> Result<(), String> {
    let sessions_dir = gwt_core::paths::gwt_sessions_dir();
    let mut handled = false;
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
            handled = super::launch_finalization::rollback_worker_fresh_execution(
                &sessions_dir,
                pending,
            )? || handled;
        }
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
            desired_restore_on_startup,
            exit_receipt.as_ref(),
        )?;
    }
    if let Some(token) = &agent.capability_token {
        agent.issuer.revoke_token(token);
    }
    Ok(())
}

pub(crate) fn close_runtime(
    id: &str,
    runtime: &mut WindowRuntime,
    cause: CloseCause,
) -> Result<(), String> {
    if let Some(agent) = &runtime.agent {
        close_agent_runtime(id, runtime, agent, cause.restore_policy())?;
    } else if !crate::session_finalizer::kill_and_reap(&runtime.pty, id)
        .map_err(|e| e.to_string())?
    {
        return Err("owned process tree did not exit".into());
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
    if matches!(cause, CloseCause::ExplicitClose | CloseCause::NaturalExit) {
        if let Some(cleanup) = runtime.registry_cleanup.as_ref() {
            cleanup.finish()?;
            runtime.registry_cleanup = None;
        }
    }
    tracing::info!(target: "gwt.pane.teardown", window_id = %id, incarnation = runtime.incarnation, stage = "close_finalizer", outcome = "completed", "pane close finalizer completed");
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn owner_fixture(
        root: &std::path::Path,
    ) -> (OwnerState, mpsc::Receiver<OwnerMessage>, OwnerHandle) {
        let capabilities = AgentCapabilityRegistry::default();
        let (sender, receiver) = mpsc::channel();
        let (events, _) = broadcast::channel(16);
        let handle = OwnerHandle {
            sender: sender.clone(),
            events: events.clone(),
            residency: tokio::sync::watch::channel(ResidencySnapshot::default()).1,
        };
        let state = OwnerState {
            agent_registry: super::super::agent_dispatch::load_owner_registry(root),
            registry_projection: crate::persistence::empty_workspace_state(),
            pty_writers: Arc::new(std::sync::RwLock::new(HashMap::new())),
            agent_dispatch_jobs: 0,
            deferred_agent_frontend: HashMap::new(),
            pending_agent_self_closes: HashMap::new(),
            #[cfg(any(test, feature = "test-gh-guard"))]
            next_launch_checkpoint: None,
            #[cfg(any(test, feature = "test-gh-guard"))]
            test_pty_start_gate: None,
            root: root.into(),
            project_key: "0123456789abcdef".into(),
            runtimes: HashMap::new(),
            clients: ClientHub::default(),
            issuer: AgentCapabilityIssuer::new(
                "http://127.0.0.1/hook".into(),
                "ws://127.0.0.1/pane".into(),
                "ws://127.0.0.1/pane".into(),
                capabilities.clone(),
            ),
            capabilities,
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
            residency: tokio::sync::watch::channel(ResidencySnapshot::default()).0,
            shutdown_replies: Vec::new(),
            retiring: 0,
            input_jobs: 0,
            agent_operations: HashMap::new(),
            retirements: HashMap::new(),
            readiness: HashMap::new(),
            close_replies: HashMap::new(),
            continue_work_outcomes: HashMap::new(),
            continue_work_waiters: HashMap::new(),
            deferred_readiness_closes: HashMap::new(),
        };
        (state, receiver, handle)
    }
    fn unbound_fixture(root: &std::path::Path) -> (gwt_agent::Session, Pane) {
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
    fn active_fixture(root: &std::path::Path, session: &gwt_agent::Session) -> ActiveAgentSession {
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
                session_id: Some("materialized-session".into()),
                early_events: VecDeque::new(),
                request: json!({}),
                id: "pane".into(),
                incarnation: 1,
                current: Arc::new(AtomicBool::new(true)),
                replies: Vec::new(),
                cancel_replies: Vec::new(),
                cancellation_cleaned: false,
                pending_continue: None,
                result: None,
            },
        );
        let event = crate::RuntimeHookEvent {
            kind: crate::RuntimeHookEventKind::RuntimeState,
            source_event: Some("SessionStart".into()),
            gwt_session_id: Some("materialized-session".into()),
            continuation_readiness_nonce: Some("private-challenge".into()),
            agent_session_id: None,
            project_root: Some(root.path().display().to_string()),
            branch: None,
            status: None,
            tool_name: None,
            message: None,
            occurred_at: chrono::Utc::now().to_rfc3339(),
        };
        state.handle_transport_event(TransportEvent::RuntimeHook(event.clone()));
        assert_eq!(
            state.agent_operations["launch"].early_events.len(),
            1,
            "a materialized SessionStart must survive the physical installation gap"
        );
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
    }

    #[test]
    fn rolled_back_readiness_close_is_physical_only_after_session_removal() {
        let root = tempfile::tempdir().unwrap();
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
                requested_at: chrono::Utc::now(),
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
        state.install_pane("pane".into(), 1, pane).unwrap();
        state.runtimes.get_mut("pane").unwrap().agent = Some(AgentRuntimeRecord {
            current: current.clone(),
            active: active_fixture(root.path(), &snapshot),
            snapshot: snapshot.clone(),
            capability_token: Some(token.clone()),
            issuer: issuer.clone(),
            pending_fresh: Some(pending.clone()),
            pending_continue: None,
            purpose_title: None,
            readiness_deadline: None,
        });
        state.readiness.insert(
            "pane".into(),
            ReadinessJob {
                fence: fence.clone(),
                pending: ReadinessPending::Fresh(pending),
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
            match receiver
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap()
            {
                OwnerMessage::Closed {
                    runtime, result, ..
                } => break (runtime, result),
                _ => {}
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
        let actor = thread::spawn(move || state.run(receiver));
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
        let actor = thread::spawn(move || state.run(receiver));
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
    fn unbound_close_preserves_metadata_and_rejects_replacement_proof() {
        let root = tempfile::tempdir().unwrap();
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
    async fn shutdown_retains_failed_close_and_accepts_exact_retry() {
        let root = tempfile::tempdir().unwrap();
        let (snapshot, pane) = unbound_fixture(root.path());
        let pty = pane.shared_pty();
        let (mut state, receiver, handle) = owner_fixture(root.path());
        state.install_pane("pane".into(), 1, pane).unwrap();
        state.runtimes.get_mut("pane").unwrap().agent = Some(AgentRuntimeRecord {
            current: Arc::new(AtomicBool::new(true)),
            active: active_fixture(root.path(), &snapshot),
            snapshot: snapshot.clone(),
            capability_token: None,
            issuer: state.issuer.clone(),
            pending_fresh: None,
            pending_continue: None,
            purpose_title: None,
            readiness_deadline: None,
        });
        set_fixture_incarnation(&snapshot, 2);
        let owner = thread::spawn(move || state.run(receiver));
        let (shutdown, mut done) = oneshot::channel();
        handle
            .sender
            .send(OwnerMessage::Shutdown(shutdown))
            .ok()
            .unwrap();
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
            assert!(std::time::Instant::now() < deadline);
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert!(
            matches!(done.try_recv(), Err(oneshot::error::TryRecvError::Empty)),
            "failed close cannot acknowledge shutdown"
        );
        set_fixture_incarnation(&snapshot, 1);
        let result = handle
            .request(request(OwnerCommand::Close {
                id: "pane".into(),
                incarnation: 1,
            }))
            .await;
        assert!(
            result.is_ok(),
            "exact close must remain retryable during drain: {result:?}"
        );
        done.await.unwrap();
        owner.join().unwrap();
    }

    #[tokio::test]
    async fn failed_agent_retirement_retains_capability_and_exact_retry() {
        let root = tempfile::tempdir().unwrap();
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
                session_id: None,
                early_events: VecDeque::new(),
                request: json!(null),
                id: "pane".into(),
                incarnation: 1,
                current: Arc::new(AtomicBool::new(false)),
                replies: vec![reply],
                cancel_replies: Vec::new(),
                cancellation_cleaned: false,
                pending_continue: None,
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
            pending_fresh_execution: None,
            pending_continue_work: None,
            workspace_projection_updated: false,
            pm_registration: None,
            cached_session: Some(snapshot.clone()),
            session_snapshot: Some(snapshot.clone()),
            predecessor_session_id: None,
            materialized_genesis: None,
        };
        let owner = thread::spawn(move || state.run(receiver));
        handle
            .sender
            .send(OwnerMessage::AgentPrepared(Box::new(AgentPrepared {
                restore: None,
                registry_cleanup: None,
                retirement_reason: None,
                cancelled_cleanup: false,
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
            _initial_prompt_file: None,
            registry_cleanup: None,
            started_at_ms: 0,
            current: Arc::new(AtomicBool::new(true)),
            detail: None,
            last_output_at: None,
            pty: pane.shared_pty(),
            incarnation: 1,
            pane: Arc::new(Mutex::new(pane)),
            output_thread: None,
            status_thread: Some(finalizer),
            pty_status: crate::WindowProcessStatus::Running,
            hook_status: None,
            output_bytes: 0,
            agent: None,
        };
        let state = OwnerState {
            agent_registry: super::super::agent_dispatch::load_owner_registry(root.path()),
            registry_projection: crate::persistence::empty_workspace_state(),
            pty_writers: Arc::new(std::sync::RwLock::new(HashMap::new())),
            agent_dispatch_jobs: 0,
            deferred_agent_frontend: HashMap::new(),
            pending_agent_self_closes: HashMap::new(),
            #[cfg(any(test, feature = "test-gh-guard"))]
            next_launch_checkpoint: None,
            #[cfg(any(test, feature = "test-gh-guard"))]
            test_pty_start_gate: None,
            root: root.path().to_path_buf(),
            project_key: "0123456789abcdef".into(),
            runtimes: HashMap::from([("pane".into(), runtime)]),
            clients: ClientHub::default(),
            issuer: AgentCapabilityIssuer::new(
                "http://127.0.0.1/hook".into(),
                "ws://127.0.0.1/pane".into(),
                "ws://127.0.0.1/pane".into(),
                capabilities.clone(),
            ),
            capabilities,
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
            residency: tokio::sync::watch::channel(ResidencySnapshot::default()).0,
            shutdown_replies: Vec::new(),
            retiring: 0,
            input_jobs: 0,
            agent_operations: HashMap::new(),
            retirements: HashMap::new(),
            readiness: HashMap::new(),
            close_replies: HashMap::new(),
            continue_work_outcomes: HashMap::new(),
            continue_work_waiters: HashMap::new(),
            deferred_readiness_closes: HashMap::new(),
        };
        let owner_thread = thread::spawn(move || state.run(receiver));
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
    async fn natural_exit_commits_session_receipt_and_stopped_state_before_terminal_projection() {
        let root = tempfile::tempdir().unwrap();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let (mut state, receiver, handle) = owner_fixture(root.path());
        let (mut snapshot, pane) = unbound_fixture(root.path());
        snapshot.update_status(gwt_agent::AgentStatus::Running);
        snapshot.restore_window_on_startup = true;
        snapshot.save(&sessions).unwrap();
        let child_pid = pane.pty().process_id().unwrap();
        let issued = state.issuer.issue(root.path(), &snapshot.id).unwrap();
        state.install_pane("pane".into(), 1, pane).unwrap();
        state.runtimes.get_mut("pane").unwrap().agent = Some(AgentRuntimeRecord {
            current: Arc::new(AtomicBool::new(true)),
            active: active_fixture(root.path(), &snapshot),
            snapshot: snapshot.clone(),
            capability_token: Some(issued.token),
            issuer: state.issuer.clone(),
            pending_fresh: None,
            pending_continue: None,
            purpose_title: None,
            readiness_deadline: None,
        });
        let mut events = handle.subscribe();
        let actor = thread::spawn(move || state.run(receiver));
        handle
            .request(request(OwnerCommand::Input {
                id: "pane".into(),
                incarnation: 1,
                data: b"finish\n".to_vec(),
            }))
            .await
            .unwrap();
        let terminal = tokio::time::timeout(gwt_core::deadline_budget::HANG_GUARD, async {
            loop {
                if matches!(events.recv().await.unwrap(), OwnerEvent::Status { ref id, incarnation: 1, exit_confirmed: true, .. } if id == "pane") { break; }
            }
        }).await;
        handle.request(request(OwnerCommand::Health)).await.unwrap();
        let observed =
            gwt_agent::Session::load(&sessions.join(format!("{}.toml", snapshot.id))).unwrap();
        let child_gone = !crate::process::is_process_alive(child_pid);
        handle.shutdown().await;
        actor.join().unwrap();
        assert!(
            terminal.is_ok(),
            "the actual owned PTY must report its exact exit"
        );
        assert_eq!(
            observed.status,
            gwt_agent::AgentStatus::Stopped,
            "natural exit must be finalized by its physical project owner"
        );
        assert_eq!(
            observed.last_exit_code,
            Some(0),
            "Session must retain the physical exit receipt"
        );
        assert!(
            !observed.restore_window_on_startup,
            "a clean Agent exit closes its saved window"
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
        state.agent_operations.insert(
            "completed".into(),
            AgentOperation {
                session_id: Some(snapshot.id.clone()),
                early_events: VecDeque::new(),
                request: json!(null),
                id: id.clone(),
                incarnation: 1,
                current: Arc::new(AtomicBool::new(false)),
                replies: Vec::new(),
                cancel_replies: Vec::new(),
                cancellation_cleaned: false,
                pending_continue: None,
                result: Some(Ok(json!({"id":id}))),
            },
        );
        let owner_home = home.path().to_path_buf();
        let actor = thread::spawn(move || {
            let _home = gwt_core::test_support::ScopedGwtHome::set(owner_home);
            state.run(receiver);
        });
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
    async fn shutdown_keeps_accepted_self_close_explicit_before_origin_commit() {
        let root = tempfile::tempdir().unwrap();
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
        state.install_pane(id.clone(), 1, pane).unwrap();
        let token = state.issuer.issue(root.path(), &snapshot.id).unwrap().token;
        let grant = state.issuer.grant_for_test(&token).unwrap();
        let ticket = state.issuer.begin_self_close_if_current(&grant).unwrap();
        let current = state.runtimes[&id].current.clone();
        let mut active = active_fixture(root.path(), &snapshot);
        active.window_id = id.clone();
        state.runtimes.get_mut(&id).unwrap().agent = Some(AgentRuntimeRecord {
            current,
            active,
            snapshot: snapshot.clone(),
            capability_token: Some(token),
            issuer: state.issuer.clone(),
            pending_fresh: None,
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
        let actor = thread::spawn(move || state.run(receiver));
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
        let (mut snapshot, pane) = unbound_fixture(root.path());
        let sessions = gwt_core::paths::gwt_sessions_dir();
        snapshot.restore_window_on_startup = true;
        snapshot.save(&sessions).unwrap();
        let (mut state, receiver, handle) = owner_fixture(root.path());
        let mut events = handle.subscribe();
        let id = "pane".to_string();
        state.install_pane(id.clone(), 1, pane).unwrap();
        let token = state.issuer.issue(root.path(), &snapshot.id).unwrap().token;
        let grant = state.issuer.grant_for_test(&token).unwrap();
        let ticket = state.issuer.begin_self_close_if_current(&grant).unwrap();
        let current = state.runtimes[&id].current.clone();
        state.runtimes.get_mut(&id).unwrap().agent = Some(AgentRuntimeRecord {
            current,
            active: active_fixture(root.path(), &snapshot),
            snapshot: snapshot.clone(),
            capability_token: Some(token),
            issuer: state.issuer.clone(),
            pending_fresh: None,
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
        let actor = thread::spawn(move || state.run(receiver));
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
