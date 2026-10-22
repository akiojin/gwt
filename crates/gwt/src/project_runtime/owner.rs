//! Project-scoped agent lifecycle owner and its private daemon protocol.
use crate::agent_capability::AgentCapabilityIssuer;
use base64::Engine as _;
use super::workspace::{ActiveAgentSession, WorkspaceResumeContext};
use gwt_agent::{
    AgentColor, AgentId, DockerLifecycleIntent, LaunchRoute, LaunchRuntimeTarget,
    PermissionModeDecision, SessionMode, ToolRuntimeProvenance,
};
use std::{collections::HashMap, path::PathBuf, sync::mpsc};

/// Launch settings contain no prepared binding, runtime proof, or capability.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaunchSettings {
    pub agent_id: AgentId,
    pub command: String,
    pub args: Vec<String>,
    pub env_vars: HashMap<String, String>,
    pub remove_env: Vec<String>,
    pub working_dir: Option<PathBuf>,
    pub branch: Option<String>,
    pub base_branch: Option<String>,
    pub display_name: String,
    pub color: AgentColor,
    pub model: Option<String>,
    pub tool_version: Option<String>,
    pub tool_runtime_provenance: Option<ToolRuntimeProvenance>,
    pub tool_runtime_source_session_id: Option<String>,
    pub reasoning_level: Option<String>,
    pub session_mode: SessionMode,
    pub resume_session_id: Option<String>,
    pub predecessor_session_id: Option<String>,
    pub skip_permissions: bool,
    pub fast_mode: bool,
    pub codex_fast_mode: bool,
    pub runtime_target: LaunchRuntimeTarget,
    pub docker_service: Option<String>,
    pub docker_lifecycle_intent: DockerLifecycleIntent,
    pub linked_issue_number: Option<u64>,
    pub windows_shell: Option<gwt_agent::WindowsShellKind>,
    pub is_ephemeral: bool,
    pub ephemeral_base_ref: Option<String>,
    pub suppress_execution_control: bool,
    pub explicit_follow_up: bool,
    pub launch_route: LaunchRoute,
    pub permission_decision: PermissionModeDecision,
}

impl TryFrom<gwt_agent::LaunchConfig> for LaunchSettings {
    type Error = String;
    fn try_from(config: gwt_agent::LaunchConfig) -> Result<Self, String> {
        if !matches!(
            config.execution_intent,
            gwt_agent::ExecutionLaunchIntent::Automatic
        ) {
            return Err(
                "prepared or runtime-derived execution intent cannot cross the daemon boundary"
                    .into(),
            );
        }
        Ok(Self {
            agent_id: config.agent_id,
            command: config.command,
            args: config.args,
            env_vars: config.env_vars,
            remove_env: config.remove_env,
            working_dir: config.working_dir,
            branch: config.branch,
            base_branch: config.base_branch,
            display_name: config.display_name,
            color: config.color,
            model: config.model,
            tool_version: config.tool_version,
            tool_runtime_provenance: config.tool_runtime_provenance,
            tool_runtime_source_session_id: config.tool_runtime_source_session_id,
            reasoning_level: config.reasoning_level,
            session_mode: config.session_mode,
            resume_session_id: config.resume_session_id,
            predecessor_session_id: config.predecessor_session_id,
            skip_permissions: config.skip_permissions,
            fast_mode: config.fast_mode,
            codex_fast_mode: config.codex_fast_mode,
            runtime_target: config.runtime_target,
            docker_service: config.docker_service,
            docker_lifecycle_intent: config.docker_lifecycle_intent,
            linked_issue_number: config.linked_issue_number,
            windows_shell: config.windows_shell,
            is_ephemeral: config.is_ephemeral,
            ephemeral_base_ref: config.ephemeral_base_ref,
            suppress_execution_control: config.suppress_execution_control,
            explicit_follow_up: config.explicit_follow_up,
            launch_route: config.launch_route,
            permission_decision: config.permission_decision,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RestoreLaunchMode {
    Automatic,
    UserRequested,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreLaunchHint {
    pub source_session_id: String,
    pub mode: RestoreLaunchMode,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaunchRequest {
    pub pane_id: String,
    pub project_root: PathBuf,
    pub operation_id: String,
    pub cols: u16,
    pub rows: u16,
    pub settings: LaunchSettings,
    pub intent: LaunchIntent,
    #[serde(default)]
    pub workspace_resume_context: Option<WorkspaceResumeContext>,
    #[serde(default)]
    pub monitor_delivery_id: Option<String>,
    #[serde(default)]
    pub restore: Option<RestoreLaunchHint>,
    #[serde(default)]
    pub pm: bool,
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContinueRequest {
    pub project_root: PathBuf,
    pub pane_id: String,
    pub client_id: String,
    pub operation_id: String,
    pub work_id: String,
    pub cols: u16,
    pub rows: u16,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShellRequest {
    pub project_root: PathBuf,
    pub pane_id: String,
    pub operation_id: String,
    pub cols: u16,
    pub rows: u16,
    pub config: crate::launch_wizard::ShellLaunchConfig,
}

/// A user choice and stale-view expectations, never a prepared execution grant.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum LaunchIntent {
    Automatic,
    ManualSuccessor {
        expected_binding: gwt_agent::ExecutionBindingIdentity,
        expected_predecessor: Option<gwt_agent::SessionExecutionIdentity>,
        stop_existing: bool,
    },
}
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct LaunchReceipt {
    #[serde(default)]
    pub started_at_ms: Option<u64>,
    pub pane_id: String,
    pub session_id: Option<String>,
    pub incarnation: u64,
    pub identity: Option<gwt_agent::SessionExecutionIdentity>,
}
pub struct ProjectRuntimeConfig {
    pub project_root: PathBuf,
    pub sessions_dir: PathBuf,
    pub profile_config_path: PathBuf,
}
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CloseExactRequest {
    pub pane_id: String,
    pub incarnation: u64,
    pub session_id: Option<String>,
    pub identity: Option<gwt_agent::SessionExecutionIdentity>,
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputRequest {
    pub target: CloseExactRequest,
    pub data: String,
    pub submit: bool,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkCloseRequest {
    pub project_root: PathBuf,
    pub work_id: String,
    pub close_kind: String,
}

pub enum ProjectRuntimeCommand {
    MonitorWindowSnapshot { request: super::monitor_usage::MonitorWindowSnapshotRequest, reply: tokio::sync::oneshot::Sender<Result<(), String>> },
    PmWake { request: super::pm_delivery::PmWakeRequest, reply: tokio::sync::oneshot::Sender<Result<super::pm_delivery::PmWakeWrite, String>> },
    WorkClose { request: WorkCloseRequest, reply: tokio::sync::oneshot::Sender<Result<(), String>> },
    InputCompleted { target:CloseExactRequest, resolves_approval:bool, result:Result<(),String>, reply:tokio::sync::oneshot::Sender<Result<(),String>> },
    UsageSnapshot { accounts:Vec<gwt_core::usage::ProviderUsage>, reply:tokio::sync::oneshot::Sender<Result<(),String>> },
    CommitAgentSelfClose { ticket: crate::agent_capability::AgentSelfCloseCapabilityTicket },
    ProjectionCloseResult(super::agent_frontend::ProjectionCloseResult),
    MonitorAnswerSubmitted { target: CloseExactRequest, delivery_id:String, attempt:u32, result:Result<(),String> },
    RecoverStartup { request: super::startup::StartupRecoveryRequest, reply: tokio::sync::oneshot::Sender<Result<(), String>> },
    MonitorLaunch { request: LaunchRequest, reply: tokio::sync::oneshot::Sender<Result<Option<LaunchReceipt>, String>> },
    MonitorPreparationFailed { request:super::monitor::MonitorPreparationFailure, reply:tokio::sync::oneshot::Sender<Result<(),String>> },
    MonitorPresentation { request: super::monitor::MonitorPresentationRequest, reply: tokio::sync::oneshot::Sender<Result<(), String>> },
    Input { request: InputRequest, reply: tokio::sync::oneshot::Sender<Result<(), String>> },
    StopExact { request: CloseExactRequest, reply: tokio::sync::oneshot::Sender<Result<(), String>> },
    Continue { request: ContinueRequest, reply: tokio::sync::oneshot::Sender<Result<Option<LaunchReceipt>, String>> },
    Shell { request: ShellRequest, reply: tokio::sync::oneshot::Sender<Result<LaunchReceipt, String>> },
    ShellPrepared { pane_id: String, result: Result<super::launch::ProcessLaunch, String> },
    LaunchPrepared { window_id: String, result: super::launch::AgentLaunchResult },
    Pane(crate::pane_runtime::PaneRuntimeEvent),
    LaunchProgress { window_id: String, message: String },
    LaunchTerminalOutput { window_id: String, data: Vec<u8> },
    Transport(crate::project_transport::TransportEvent),
    Launch {
        request: LaunchRequest,
        reply: tokio::sync::oneshot::Sender<Result<LaunchReceipt, String>>,
    },
    RuntimeHook(crate::RuntimeHookEvent),
    CloseCompleted(Box<super::runtime_events::CloseCompleted>),
    CloseExact {
        request: CloseExactRequest,
        reply: tokio::sync::oneshot::Sender<Result<(), String>>,
    },
    Shutdown,
}
pub enum ProjectRuntimeOutput {
    PmEnsureRequested { target:CloseExactRequest },
    CloseClient { client_id: String, frame: crate::project_transport::ClientCloseFrame },
    ProjectionClose(super::agent_frontend::ProjectionCloseRequest),
    MonitorPresentationRequired { target: CloseExactRequest, delivery_id:String },
    PaneFinalized { target: CloseExactRequest, remove_window: bool, status: crate::WindowProcessStatus },
    WorkspaceChanged { project_root: PathBuf },
    Activated { pane_id: String },
    Frontend(crate::project_transport::OutboundEvent),
}
#[derive(Clone)]
pub struct ProjectRuntimeHandle {
    pub sender: mpsc::Sender<ProjectRuntimeCommand>,
    join: std::sync::Arc<std::sync::Mutex<Option<std::thread::JoinHandle<Result<(), String>>>>>,
}
pub(super) enum LaunchReply {
    Launch(tokio::sync::oneshot::Sender<Result<LaunchReceipt, String>>),
    Continue(tokio::sync::oneshot::Sender<Result<Option<LaunchReceipt>, String>>),
}
impl LaunchReply {
    fn send(self, result: Result<LaunchReceipt, String>) -> Result<(), ()> {
        match self {
            Self::Launch(reply) => reply.send(result).map_err(|_| ()),
            Self::Continue(reply) => reply.send(result.map(Some)).map_err(|_| ()),
        }
    }
    fn send_optional(self, result: Result<Option<LaunchReceipt>, String>) {
        match self {
            Self::Continue(reply) => { let _ = reply.send(result); }
            Self::Launch(reply) => { let _ = reply.send(result.and_then(|receipt| receipt.ok_or_else(|| "launch completed without a pane".into()))); }
        }
    }
}

struct PendingLaunch {
    cols: u16,
    rows: u16,
    reply: LaunchReply,
}
pub(super) struct OwnedPane {
    pub(super) child_identity: Option<(u32, u64)>,
    pub(super) started_at_ms: u64,
    pub(super) identity: Option<gwt_agent::SessionExecutionIdentity>,
    pub(super) session: Option<gwt_agent::Session>,
    pub(super) incarnation: u64,
    pub(super) pane: std::sync::Arc<std::sync::Mutex<gwt_terminal::Pane>>,
    pub(super) output: Option<std::thread::JoinHandle<()>>,
    pub(super) status: Option<std::thread::JoinHandle<()>>,
}
pub struct ProjectRuntime {
    pub(super) pending_closes: HashMap<String, super::runtime_events::PendingClose>,
    pub(super) close_workers: Vec<std::thread::JoinHandle<()>>,
    pub(super) pending_agent_self_closes: HashMap<String, super::agent_frontend::PendingAgentSelfClose>,
    pub(super) pending_pm_wakes: HashMap<String, super::pm_delivery::PmWakeRequest>,
    pub(super) pending_projection_closes: HashMap<String, super::agent_frontend::PendingProjectionClose>,
    pub(super) pty_writers: std::sync::Arc<std::sync::RwLock<HashMap<String, std::sync::Arc<gwt_terminal::PtyHandle>>>>,
    pub(super) project_root: PathBuf,
    pub(super) monitor_materializer_id: String,
    pub(super) monitor_deliveries: HashMap<String, super::monitor::MonitorDelivery>,
    pub(super) project_key: gwt_core::repo_hash::ProjectKey,
    pub(super) sessions_dir: PathBuf,
    pub(super) profile_config_path: PathBuf,
    pub(super) agent_capability_issuer: Option<AgentCapabilityIssuer>,
    pub(super) agent_capability_tokens: HashMap<String, String>,
    pub(super) active_agent_sessions: HashMap<String, ActiveAgentSession>,
    pub(super) pending_continue_work: HashMap<String, PendingContinueWork>,
    pub(super) pending_fresh_execution_launches: HashMap<String, PendingFreshExecutionLaunch>,
    pub(super) pending_tool_runtime_migrations: HashMap<String, super::launch::PendingToolRuntimeMigration>,
    pending_launches: HashMap<String, PendingLaunch>,
    pub(super) closed_receipts: HashMap<String, CloseExactRequest>,
    pub(super) continue_work_outcomes: HashMap<String, CachedContinueWorkOutcome>,
    pub(super) continue_work_waiters: HashMap<String, std::collections::HashSet<String>>,
    pub(super) window_details: HashMap<String, String>,
    pub(super) window_output_bytes: HashMap<String, u64>,
    pub(super) observation: super::runtime_events::RuntimeObservations,
    pub(super) retained_stopped_panes: std::collections::HashSet<String>,
    pub(super) restore_sources: HashMap<String, (gwt_agent::Session, RestoreLaunchMode)>,
    pub(super) pending_pm_launch: Option<String>,
    pub(super) launch_resume_contexts: HashMap<String, WorkspaceResumeContext>,
    pub(super) window_hook_states: HashMap<String, crate::WindowProcessStatus>,
    pub(super) window_pty_statuses: HashMap<String, crate::WindowProcessStatus>,
    pub(super) readiness_deadlines: HashMap<String, (std::time::Instant, super::launch::ContinueWorkReadinessWatch)>,
    launch_workers: Vec<std::thread::JoinHandle<()>>,
    pub(super) input_workers: Vec<std::thread::JoinHandle<()>>,
    #[cfg(test)]
    pub(super) agent_after_durable_check: Option<Box<dyn FnOnce() + Send>>,
    #[cfg(test)]
    pub(super) agent_leased_physical_write: Option<Box<dyn FnOnce() + Send>>,
    pub(super) panes: HashMap<String, OwnedPane>,
    pub(super) sender: mpsc::Sender<ProjectRuntimeCommand>,
    pub(super) outbound: tokio::sync::mpsc::UnboundedSender<ProjectRuntimeOutput>,
}
impl ProjectRuntimeHandle {
    #[cfg(test)]
    pub(super) fn with_test_sender(sender: mpsc::Sender<ProjectRuntimeCommand>) -> Self {
        Self { sender, join: std::sync::Arc::new(std::sync::Mutex::new(None)) }
    }

    pub fn shutdown_and_wait(&self) -> Result<(), String> {
        let _ = self.sender.send(ProjectRuntimeCommand::Shutdown);
        let mut join = self.join.lock().map_err(|_| "owner join lock poisoned".to_string())?;
        if let Some(join) = join.take() {
            join.join().map_err(|_| "project runtime owner panicked".to_string())??;
        }
        Ok(())
    }
}
impl ProjectRuntime {
    pub fn spawn(
        config: ProjectRuntimeConfig,
        issuer: AgentCapabilityIssuer,
        outbound: tokio::sync::mpsc::UnboundedSender<ProjectRuntimeOutput>,
    ) -> Result<ProjectRuntimeHandle, String> {
        let (mut owner, receiver) = Self::initialize(config, issuer, outbound)?;
        let sender = owner.sender.clone();
        let join = std::thread::Builder::new().name("project-runtime".into()).spawn(move || owner.run(receiver))
            .map_err(|error| error.to_string())?;
        Ok(ProjectRuntimeHandle { sender, join: std::sync::Arc::new(std::sync::Mutex::new(Some(join))) })
    }

    pub(super) fn initialize(
        config: ProjectRuntimeConfig,
        issuer: AgentCapabilityIssuer,
        outbound: tokio::sync::mpsc::UnboundedSender<ProjectRuntimeOutput>,
    ) -> Result<(Self, mpsc::Receiver<ProjectRuntimeCommand>), String> {
        let project_key = gwt_core::repo_hash::detect_repo_hash(&config.project_root)
            .ok_or_else(|| "project runtime requires a canonical project identity".to_string())?;
        let (sender, receiver) = mpsc::channel();
        let owner = Self {
            pending_closes: HashMap::new(),
            close_workers: Vec::new(),
            pending_agent_self_closes: HashMap::new(),
            pending_pm_wakes: HashMap::new(),
            pending_projection_closes: HashMap::new(),
            pty_writers: std::sync::Arc::new(std::sync::RwLock::new(HashMap::new())),
            project_root: config.project_root,
            monitor_materializer_id: uuid::Uuid::new_v4().to_string(),
            monitor_deliveries: HashMap::new(),
            project_key,
            sessions_dir: config.sessions_dir,
            profile_config_path: config.profile_config_path,
            agent_capability_issuer: Some(issuer),
            agent_capability_tokens: HashMap::new(),
            active_agent_sessions: HashMap::new(),
            pending_continue_work: HashMap::new(),
            pending_fresh_execution_launches: HashMap::new(),
            pending_tool_runtime_migrations: HashMap::new(),
            pending_launches: HashMap::new(),
            closed_receipts: HashMap::new(),
            continue_work_outcomes: HashMap::new(),
            continue_work_waiters: HashMap::new(),
            window_details: HashMap::new(),
            window_output_bytes: HashMap::new(),
            observation: super::runtime_events::RuntimeObservations::default(),
            retained_stopped_panes: std::collections::HashSet::new(),
            restore_sources: HashMap::new(),
            pending_pm_launch: None,
            launch_resume_contexts: HashMap::new(),
            window_hook_states: HashMap::new(),
            window_pty_statuses: HashMap::new(),
            readiness_deadlines: HashMap::new(),
            launch_workers: Vec::new(),
            input_workers: Vec::new(),
            #[cfg(test)]
            agent_after_durable_check: None,
            #[cfg(test)]
            agent_leased_physical_write: None,
            panes: HashMap::new(),
            sender: sender.clone(),
            outbound,
        };
        Ok((owner, receiver))
    }
    pub(super) fn run(&mut self, receiver: mpsc::Receiver<ProjectRuntimeCommand>) -> Result<(), String> {
        self.reconcile_durable_fresh_execution_launches();
        loop {
            self.process_readiness_deadlines();
            self.expire_projection_closes();
            self.process_observation_deadlines();
            let next_deadline = self.readiness_deadlines.values().map(|(deadline, _)| *deadline).chain(self.next_projection_close_deadline()).chain(self.next_observation_deadline()).min();
            let command = match next_deadline {
                Some(deadline) => match receiver.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now())) {
                    Ok(command) => command,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                },
                None => match receiver.recv() { Ok(command) => command, Err(_) => break },
            };
            match command {
                ProjectRuntimeCommand::MonitorWindowSnapshot { request, reply } => { let _ = reply.send(self.publish_monitor_window_snapshot(request)); },
                ProjectRuntimeCommand::PmWake { request, reply } => { let _ = reply.send(self.wake_pm(request)); },
                ProjectRuntimeCommand::WorkClose { request, reply } => { let _ = reply.send(self.close_work(request)); },
                ProjectRuntimeCommand::CommitAgentSelfClose { ticket } => self.commit_agent_self_close(ticket),
                ProjectRuntimeCommand::ProjectionCloseResult(result) => self.projection_close_result(result),
                ProjectRuntimeCommand::MonitorAnswerSubmitted { target, delivery_id, attempt, result } => self.monitor_answer_submitted(target, delivery_id, attempt, result),
                ProjectRuntimeCommand::RecoverStartup { request, reply } => {
                    let project_key = self.project_key.clone();
                    let sessions_dir = self.sessions_dir.clone();
                    let active_sessions = self.active_agent_sessions.values().map(|session| session.session_id.clone()).collect();
                    self.launch_workers.push(std::thread::spawn(move || {
                        let _ = reply.send(super::startup::recover_startup(&project_key, &sessions_dir, &active_sessions, request));
                    }));
                },
                ProjectRuntimeCommand::MonitorLaunch { request, reply } => self.start_monitor_launch(request, reply),
                ProjectRuntimeCommand::MonitorPreparationFailed {request,reply} => { let _ = reply.send(self.monitor_preparation_failed(request)); },
                ProjectRuntimeCommand::MonitorPresentation { request, reply } => { let _ = reply.send(self.ack_monitor_presentation(request)); },
                ProjectRuntimeCommand::InputCompleted { target, resolves_approval, result, reply } => self.complete_input(target, resolves_approval, result, reply),
                ProjectRuntimeCommand::UsageSnapshot { accounts, reply } => {
                    let events = self.handle_provider_usage_snapshot(accounts, chrono::Utc::now());
                    self.publish(events);
                    let _ = reply.send(Ok(()));
                },
                ProjectRuntimeCommand::Input { request, reply } => self.input_exact(request, reply),
                ProjectRuntimeCommand::StopExact { request, reply } => { let _ = reply.send(self.stop_exact(request)); }
                ProjectRuntimeCommand::Continue { request, reply } => self.start_continue(request, reply),
                ProjectRuntimeCommand::Shell { request, reply } => self.start_shell(request, reply),
                ProjectRuntimeCommand::ShellPrepared { pane_id, result } => {
                    if let Some(pending) = self.pending_launches.remove(&pane_id) {
                        let result = result.and_then(|process| self.install_shell(&pane_id, pending.cols, pending.rows, process));
                        let _ = pending.reply.send(result);
                    }
                }
                ProjectRuntimeCommand::Launch { request, reply } => self.start_launch(request, reply),
                ProjectRuntimeCommand::LaunchPrepared { window_id, result } => {
                    let Some(pending) = self.pending_launches.remove(&window_id) else { continue; };
                    let result = self.install_prepared_launch(&window_id, pending.cols, pending.rows, result);
                    let _ = pending.reply.send(result);
                }
                ProjectRuntimeCommand::RuntimeHook(event) => self.handle_runtime_hook(event),
                ProjectRuntimeCommand::Transport(crate::project_transport::TransportEvent::RuntimeHook(event)) => self.handle_runtime_hook(event),
                ProjectRuntimeCommand::CloseCompleted(completion) => self.complete_close(*completion),
                ProjectRuntimeCommand::CloseExact { request, reply } => self.begin_close(request, super::runtime_events::CloseResponse::Control(reply)),
                ProjectRuntimeCommand::Pane(event) => self.handle_pane_event(event),
                ProjectRuntimeCommand::LaunchProgress { window_id, message } => {
                    if self.pending_launches.contains_key(&window_id) {
                        self.publish(vec![crate::project_transport::OutboundEvent::project(self.project_key.clone(), crate::BackendEvent::LaunchProgress { id: window_id, message })]);
                    }
                }
                ProjectRuntimeCommand::LaunchTerminalOutput { window_id, data } => {
                    if self.pending_launches.contains_key(&window_id) {
                        self.publish(vec![crate::project_transport::OutboundEvent::project(self.project_key.clone(), crate::BackendEvent::TerminalOutput { id: window_id, data_base64: base64::engine::general_purpose::STANDARD.encode(data) })]);
                    }
                }
                ProjectRuntimeCommand::Transport(event) => self.handle_transport(event),
                ProjectRuntimeCommand::Shutdown => break,
            }
        }
        for worker in self.launch_workers.drain(..) { let _ = worker.join(); }
        for worker in self.close_workers.drain(..) { let _ = worker.join(); }
        // Every started worker has now published its completion. Cancel prepared
        // launches through the existing exact cleanup; never spawn during shutdown.
        for command in receiver.try_iter() {
            if let ProjectRuntimeCommand::CloseCompleted(completion) = command {
                self.complete_close(*completion);
            } else if let ProjectRuntimeCommand::LaunchPrepared { window_id, result } = command {
                if let Some(pending) = self.pending_launches.remove(&window_id) {
                    if let Ok(completion) = result { self.discard_prepared_launch(&completion); }
                    let _ = pending.reply.send(Err("project runtime is shutting down".into()));
                }
            }
        }
        let requests: Vec<_> = self.panes.iter().map(|(pane_id, pane)| {
            let session = self.active_agent_sessions.get(pane_id);
            let identity = pane.identity.clone();
            CloseExactRequest { pane_id: pane_id.clone(), incarnation: pane.incarnation, session_id: session.map(|session| session.session_id.clone()), identity }
        }).collect();
        let mut shutdown_errors = Vec::new();
        for request in requests {
            let pane_id = request.pane_id.clone();
            if let Err(error) = self.close_exact(request) {
                shutdown_errors.push(format!("{pane_id}: {error}"));
                // Session authority may have changed, but the captured old PTY
                // still belongs to this owner and must exit before its lease.
                if let Err(error) = self.teardown_owned_pane(&pane_id) {
                    shutdown_errors.push(format!("{pane_id}: {error}"));
                }
            }
        }
        for worker in self.input_workers.drain(..) {
            if worker.join().is_err() { shutdown_errors.push("input worker panicked".into()); }
        }
        if shutdown_errors.is_empty() { Ok(()) } else { Err(shutdown_errors.join("; ")) }
    }
    fn start_launch(&mut self, request: LaunchRequest, reply: tokio::sync::oneshot::Sender<Result<LaunchReceipt, String>>) {
        self.start_launch_with_reply(request, LaunchReply::Launch(reply));
    }

    pub(super) fn start_launch_with_reply(&mut self, request: LaunchRequest, reply: LaunchReply) {
        let pane_id = request.pane_id.clone();
        let delivery_id = request.monitor_delivery_id.clone();
        let mut owns_admission = false;
        let preparation = (|| -> Result<gwt_agent::LaunchConfig, String> {
            if pane_id.is_empty() || self.panes.contains_key(&pane_id) || self.pending_closes.contains_key(&pane_id) || self.pending_launches.contains_key(&pane_id) {
                return Err("pane is invalid or already owned".into());
            }
            if !self.owns_project_root(&request.project_root) { return Err("launch belongs to another project".into()); }
            if request.settings.working_dir.as_deref().is_some_and(|path| path.exists() && !self.owns_project_root(path)) {
                return Err("launch worktree belongs to another project".into());
            }
            owns_admission = true;
            let mut config = request.settings.into_config();
            if request.restore.is_some() && !matches!(request.intent, LaunchIntent::Automatic) {
                return Err("restore cannot carry a manual execution successor intent".into());
            }
            self.prepare_restore_launch(&pane_id, &request.project_root, request.restore, &mut config)?;
            self.prepare_pm_launch(&pane_id, &request.project_root, &config, request.pm)?;
            self.prepare_requested_manual_successor(&request.project_root, &request.operation_id, request.intent, &mut config)?;
            Ok(config)
        })();
        let config = match preparation {
            Ok(config) => config,
            Err(error) => {
                self.refuse_launch_admission(&pane_id, delivery_id.as_deref(), owns_admission, reply, error);
                if owns_admission { self.restore_sources.remove(&pane_id); self.clear_pending_pm_launch(&pane_id); }
                return;
            }
        };
        if let Some(context) = request.workspace_resume_context { self.launch_resume_contexts.insert(pane_id.clone(), context); }
        self.closed_receipts.remove(&pane_id);
        self.pending_launches.insert(pane_id.clone(), PendingLaunch { cols: request.cols, rows: request.rows, reply });
        if let Err(error) = self.spawn_launch_worker(&pane_id, &request.project_root, config) {
            self.clear_pending_pm_launch(&pane_id);
            self.launch_resume_contexts.remove(&pane_id);
            if let Some(pending) = self.pending_launches.remove(&pane_id) {
                self.refuse_launch_admission(&pane_id, delivery_id.as_deref(), true, pending.reply, error);
            }
            self.restore_sources.remove(&pane_id);
        }
    }

    fn refuse_launch_admission(&mut self, pane_id: &str, delivery_id: Option<&str>, owns_admission: bool, reply: LaunchReply, error: String) {
        if owns_admission && (self.restore_sources.contains_key(pane_id)
            || delivery_id.is_some_and(|id| self.monitor_deliveries.get(pane_id).is_some_and(|delivery| delivery.delivery_id == id))) {
            if let Err(ack_error) = self.monitor_launch_failed(pane_id, &error) {
                tracing::warn!(%ack_error, "Monitor admission failure acknowledgement remains pending");
            }
        }
        let _ = reply.send(Err(error));
    }

}

#[derive(Debug, Clone)]
pub(super) struct PendingContinueWork {
    pub(super) client_id: String,
    pub(super) operation_id: String,
    pub(super) work_id: String,
    pub(super) project_root: PathBuf,
    pub(super) worktree_path: PathBuf,
    pub(super) owner: crate::cli::execution_state::ExecutionOwnerKey,
    pub(super) work_branch: String,
    pub(super) work_agent_id: gwt_agent::AgentId,
    pub(super) work_agent_session_id: Option<String>,
    pub(super) execution: PendingContinueWorkExecution,
    pub(super) binding: gwt_agent::SessionExecutionBinding,
    pub(super) readiness_nonce: String,
    pub(super) outcome: crate::ContinueWorkOutcomeKind,
    pub(super) resume_context: WorkspaceResumeContext,
    pub(super) predecessor_session_id: String,
    pub(super) predecessor_binding: gwt_agent::ExecutionBindingIdentity,
}
#[derive(Debug, Clone)]
pub(super) enum PendingContinueWorkExecution {
    Successor(crate::cli::execution_state::SuccessorRequest),
    #[allow(dead_code)] // Retained for reconciliation of legacy in-memory fixtures.
    Takeover(crate::cli::execution_state::GenerationTakeoverRequest),
}
#[derive(Debug, Clone)]
pub(super) struct PendingFreshExecutionLaunch {
    pub(super) operation_id: String,
    pub(super) project_root: PathBuf,
    pub(super) worktree_path: PathBuf,
    pub(super) owner: crate::cli::execution_state::ExecutionOwnerKey,
    pub(super) request: crate::cli::execution_state::SuccessorRequest,
    pub(super) binding: gwt_agent::SessionExecutionBinding,
    pub(super) session_identity: gwt_agent::SessionExecutionIdentity,
    pub(super) readiness_nonce: String,
    pub(super) predecessor_binding: gwt_agent::ExecutionBindingIdentity,
    pub(super) base_branch: Option<String>,
    pub(super) linked_issue_number: Option<u64>,
    pub(super) resume_context: Option<WorkspaceResumeContext>,
    pub(super) launch_feedback_context: Option<LaunchFeedbackContext>,
}
#[derive(Debug, Clone)]
pub(super) struct CachedContinueWorkOutcome {
    pub(super) work_id: String,
    pub(super) outcome: crate::ContinueWorkOutcomeKind,
    pub(super) message: Option<String>,
    pub(super) error_code: Option<String>,
    pub(super) retryable: bool,
}
#[derive(Debug, Clone)]
pub struct LaunchFeedbackContext {
    pub(super) client_id: String,
    pub(super) title: String,
    pub(super) issue_monitor_issue_number: Option<u64>,
    pub(super) issue_monitor_delivery_id: Option<String>,
    pub(super) issue_monitor_project_root: Option<PathBuf>,
    pub(super) issue_monitor_session_mode: Option<gwt_agent::SessionMode>,
    /// Write-ahead answered handoff carried by a native Resume. Only the
    /// provider's UserPromptSubmit receipt may mark it delivered.
    pub(super) issue_monitor_autonomous_handoff: Option<crate::AutonomousHandoffDeliveryAttempt>,
    /// Set immediately before the provider process spawn call. Failures while
    /// false are definitely pre-submit and keep the bounded retry ladder;
    /// failures while true have an ambiguous provider outcome.
    pub(super) issue_monitor_autonomous_submit_started: bool,
    /// SPEC #3200 Option A / Issue #4041: the independent review agent is
    /// subordinate to the implementing launch. Its window must never be
    /// ACKed as the Issue's launch: that rebinds `launched_issues` to the
    /// review window, drops the implementation claim, and takes an active
    /// slot while the implementation window is still running.
    pub(super) issue_monitor_review_dispatch: bool,
}
impl LaunchFeedbackContext {
    /// The Issue whose Monitor launch this window materializes. `None` for a
    /// review dispatch, whose window observes the Issue without owning its
    /// launch binding (Issue #4041).
    pub(super) fn issue_monitor_launch_binding_issue_number(&self) -> Option<u64> {
        if self.issue_monitor_review_dispatch {
            None
        } else {
            self.issue_monitor_issue_number
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{path::Path, sync::Arc, time::Duration};

    #[test]
    fn daemon_fresh_agent_launch_activates_and_finalizes_exact_session() {
        let _env = gwt_core::test_support::env_lock().lock().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let _process_home = gwt_core::test_support::ScopedEnvVar::set("HOME", temp.path());
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            assert!(std::process::Command::new("git")
                .args(args)
                .current_dir(&repo)
                .output()
                .unwrap()
                .status
                .success());
        };
        git(&["init", "-b", "work/issue-2359"]);
        git(&["remote", "add", "origin", "https://github.com/example/owner-regression.git"]);
        git(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "--allow-empty",
            "-m",
            "fixture",
        ]);
        let owner = crate::cli::execution_state::ExecutionOwnerKey {
            kind: crate::cli::execution_state::ExecutionOwnerKind::Issue,
            number: 2359,
        };
        // Reuse the durable predecessor setup from the existing fresh-launch
        // activation regression. The owner must prepare its own candidate.
        crate::cli::execution_state::materialize_at_launch(
            &repo,
            owner.kind,
            owner.number,
            "blocked-predecessor",
            "$gwt-execute #2359",
            false,
        )
        .unwrap();
        assert!(matches!(
            crate::cli::execution_state::settle(
                &repo,
                "blocked-predecessor",
                crate::cli::execution_state::ExecutionSettlement::Blocked {
                    reason: "prior blocker".into(),
                    missing_verification: None,
                }
            )
            .unwrap(),
            crate::cli::execution_state::SettleResult::Settled(_)
        ));
        crate::cli::execution_state::ensure_generation_ledger(
            &repo,
            owner,
            crate::cli::execution_state::LegacyActiveDisposition::Unknown,
        )
        .unwrap();
        let predecessor = crate::cli::execution_state::current_execution_binding(&repo, owner)
            .unwrap()
            .unwrap();

        let tokio = tokio::runtime::Runtime::new().unwrap();
        let listener = tokio
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .unwrap();
        let address = listener.local_addr().unwrap();
        let registry = crate::agent_capability::AgentCapabilityRegistry::default();
        let issuer = AgentCapabilityIssuer::new(
            format!("http://{address}/internal/hook-live"),
            format!("ws://{address}/ws"),
            format!("ws://{address}/internal/pane-ws"),
            registry.clone(),
        );
        let (outbound, mut events) = tokio::sync::mpsc::unbounded_channel();
        let sessions_dir = gwt_core::paths::gwt_sessions_dir();
        let runtime = ProjectRuntime::spawn(
            ProjectRuntimeConfig {
                project_root: repo.clone(),
                sessions_dir: sessions_dir.clone(),
                profile_config_path: temp.path().join("config.toml"),
            },
            issuer,
            outbound,
        )
        .unwrap();
        let sender = runtime.sender.clone();
        let state = crate::project_transport::TransportState::new(
            crate::project_transport::ClientHub::default(),
            registry,
            "owner-regression".into(),
            Arc::new(move |event| {
                if let crate::project_transport::TransportEvent::RuntimeHook(event) = event {
                    sender
                        .send(ProjectRuntimeCommand::RuntimeHook(event))
                        .unwrap();
                }
            }),
        );
        let router = crate::project_transport::agent_router(
            state,
            crate::project_transport::AccessLogSink::default(),
        );
        let server = tokio.spawn(async move {
            axum::serve(listener, router.into_make_service_with_connect_info::<std::net::SocketAddr>()).await.unwrap();
        });

        let capture = temp.path().join("child-authority");
        let mut config = gwt_agent::AgentLaunchBuilder::new(AgentId::ClaudeCode).build();
        let fake_agent = temp.path().join("fake-agent");
        std::fs::write(&fake_agent, "#!/bin/sh\nprintf '%s\\n' \"$GWT_SESSION_ID\" \"$GWT_HOOK_FORWARD_TOKEN\" \"$GWT_CONTINUE_WORK_READY_TOKEN\" \"$GWT_HOOK_FORWARD_URL\" \"$$\" > \"$OWNER_CAPTURE\"\nwhile IFS= read -r line; do :; done\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake_agent, std::fs::Permissions::from_mode(0o700)).unwrap();
        config.command = fake_agent.display().to_string();
        config.args = vec!["$gwt-execute #2359".into()];
        config.working_dir = Some(repo.clone());
        config.branch = Some("work/issue-2359".into());
        config.linked_issue_number = Some(owner.number);
        config
            .env_vars
            .insert("OWNER_CAPTURE".into(), capture.display().to_string());
        let (reply, received) = tokio::sync::oneshot::channel();
        runtime
            .sender
            .send(ProjectRuntimeCommand::Launch {
                request: LaunchRequest {
                    pane_id: "tab-1:agent-1".into(),
                    project_root: repo.clone(),
                    operation_id: "fresh-owner-regression".into(),
                    cols: 80,
                    rows: 24,
                    settings: LaunchSettings::try_from(config).unwrap(),
                    intent: LaunchIntent::Automatic,
                    workspace_resume_context: None,
                    monitor_delivery_id: None,
                    restore: None,
                    pm: false,
                },
                reply,
            })
            .unwrap();
        let receipt = tokio.block_on(async {
            tokio::time::timeout(Duration::from_secs(30), received)
                .await
                .unwrap()
                .unwrap()
                .unwrap()
        });
        assert_eq!(
            crate::cli::execution_state::current_execution_binding(&repo, owner).unwrap(),
            Some(predecessor.clone()),
            "spawn must not activate the prepared successor"
        );
        let authority = read_child_authority(&capture);
        assert_eq!(Some(authority[0].as_str()), receipt.session_id.as_deref());
        let child_pid = authority[4].parse::<u32>().unwrap();
        assert!(child_is_alive(child_pid));
        let hook = crate::RuntimeHookEvent {
            kind: crate::daemon_runtime::RuntimeHookEventKind::RuntimeState,
            source_event: Some("SessionStart".into()),
            gwt_session_id: receipt.session_id.clone(),
            continuation_readiness_nonce: Some(authority[2].clone()),
            agent_session_id: Some("fake-native-session".into()),
            project_root: Some(repo.display().to_string()),
            branch: Some("work/issue-2359".into()),
            status: Some("Working".into()),
            tool_name: None,
            message: None,
            occurred_at: chrono::Utc::now().to_rfc3339(),
        };
        let response = reqwest::blocking::Client::new()
            .post(&authority[3])
            .bearer_auth(&authority[1])
            .json(&hook)
            .send()
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::NO_CONTENT);
        tokio.block_on(async {
            tokio::time::timeout(Duration::from_secs(30), async {
                loop {
                    if let Some(ProjectRuntimeOutput::Activated { pane_id }) = events.recv().await {
                        assert_eq!(pane_id, receipt.pane_id);
                        break;
                    }
                }
            })
            .await
            .unwrap();
        });
        let identity = receipt.identity.unwrap();
        assert_eq!(
            crate::cli::execution_state::current_execution_binding(&repo, owner).unwrap(),
            Some(identity.execution_binding.identity.clone())
        );
        let ledger = crate::cli::execution_state::load_generation_ledger(&repo, owner)
            .unwrap()
            .unwrap();
        assert_eq!(ledger.generations.len(), 2);
        assert_eq!(
            ledger.generations[0].status,
            crate::cli::execution_state::ExecutionControlStatus::Blocked
        );
        let (reply, received) = tokio::sync::oneshot::channel();
        runtime.sender.send(ProjectRuntimeCommand::StopExact {
            request: CloseExactRequest {
                pane_id: receipt.pane_id.clone(), incarnation: receipt.incarnation,
                session_id: receipt.session_id.clone(), identity: Some(identity.clone()),
            }, reply,
        }).unwrap();
        tokio.block_on(async { tokio::time::timeout(Duration::from_secs(30), received).await.unwrap().unwrap().unwrap() });
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        loop {
            let sidecar = gwt_agent::runtime_state_path_for_pid(&sessions_dir, std::process::id(), receipt.session_id.as_deref().unwrap());
            if gwt_agent::SessionRuntimeState::load(&sidecar).ok().is_some_and(|state| state.status == gwt_agent::AgentStatus::Stopped) { break; }
            assert!(std::time::Instant::now() < deadline, "Stop must persist its exact terminal runtime proof");
            std::thread::sleep(Duration::from_millis(100));
        }
        let (reply, received) = tokio::sync::oneshot::channel();
        runtime
            .sender
            .send(ProjectRuntimeCommand::CloseExact {
                request: CloseExactRequest {
                    pane_id: receipt.pane_id,
                    incarnation: receipt.incarnation,
                    session_id: receipt.session_id.clone(),
                    identity: Some(identity),
                },
                reply,
            })
            .unwrap();
        tokio.block_on(async {
            tokio::time::timeout(Duration::from_secs(30), received)
                .await
                .unwrap()
                .unwrap()
                .unwrap()
        });
        let stopped =
            gwt_agent::Session::load(&sessions_dir.join(format!("{}.toml", receipt.session_id.as_deref().unwrap())))
                .unwrap();
        assert_eq!(stopped.status, gwt_agent::AgentStatus::Stopped);
        assert!(!stopped.restore_window_on_startup);
        assert!(
            !child_is_alive(child_pid),
            "exact close must reap the real fake-agent child"
        );
        runtime.shutdown_and_wait().unwrap();
        server.abort();
    }

    fn child_is_alive(pid: u32) -> bool {
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .output()
            .unwrap()
            .status
            .success()
    }

    fn read_child_authority(path: &Path) -> Vec<String> {
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        loop {
            if let Ok(data) = std::fs::read_to_string(path) {
                let fields: Vec<_> = data.lines().map(str::to_string).collect();
                if fields.len() == 5 && fields.iter().all(|field| !field.is_empty()) {
                    return fields;
                }
            }
            assert!(
                std::time::Instant::now() < deadline,
                "fake agent did not receive its launch authority (capture exists: {}, nonempty fields: {:?})",
                path.exists(),
                std::fs::read_to_string(path).ok().map(|data| data.lines().map(|field| !field.is_empty()).collect::<Vec<_>>())
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

impl LaunchSettings {
 pub(super) fn into_config(self) -> gwt_agent::LaunchConfig {
 gwt_agent::LaunchConfig {
agent_id: self.agent_id,
command: self.command,
args: self.args,
env_vars: self.env_vars,
remove_env: self.remove_env,
working_dir: self.working_dir,
branch: self.branch,
base_branch: self.base_branch,
display_name: self.display_name,
color: self.color,
model: self.model,
tool_version: self.tool_version,
tool_runtime_provenance: self.tool_runtime_provenance,
tool_runtime_source_session_id: self.tool_runtime_source_session_id,
reasoning_level: self.reasoning_level,
session_mode: self.session_mode,
resume_session_id: self.resume_session_id,
predecessor_session_id: self.predecessor_session_id,
skip_permissions: self.skip_permissions,
fast_mode: self.fast_mode,
codex_fast_mode: self.codex_fast_mode,
runtime_target: self.runtime_target,
docker_service: self.docker_service,
docker_lifecycle_intent: self.docker_lifecycle_intent,
linked_issue_number: self.linked_issue_number,
windows_shell: self.windows_shell,
is_ephemeral: self.is_ephemeral,
ephemeral_base_ref: self.ephemeral_base_ref,
suppress_execution_control: self.suppress_execution_control,
explicit_follow_up: self.explicit_follow_up,
launch_route: self.launch_route,
permission_decision: self.permission_decision,
execution_intent: gwt_agent::ExecutionLaunchIntent::Automatic,
}
}
}

static NEXT_WINDOW_RUNTIME_INCARNATION: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(1);

pub fn next_window_runtime_incarnation() -> u64 {
    NEXT_WINDOW_RUNTIME_INCARNATION
        .fetch_update(
            std::sync::atomic::Ordering::Relaxed,
            std::sync::atomic::Ordering::Relaxed,
            |incarnation| incarnation.checked_add(1),
        )
        .expect("window runtime incarnation space exhausted")
}

impl ProjectRuntime {
    fn start_shell(&mut self, request: ShellRequest, reply: tokio::sync::oneshot::Sender<Result<LaunchReceipt, String>>) {
        if request.pane_id.is_empty() || self.panes.contains_key(&request.pane_id) || self.pending_closes.contains_key(&request.pane_id) || self.pending_launches.contains_key(&request.pane_id) {
            let _ = reply.send(Err("pane is invalid or already owned".into())); return;
        }
        if gwt_core::repo_hash::detect_repo_hash(&request.project_root).as_ref() != Some(&self.project_key)
            || request.config.working_dir.as_deref().is_some_and(|path| path.exists() && gwt_core::repo_hash::detect_repo_hash(path).as_ref() != Some(&self.project_key)) {
            let _ = reply.send(Err("shell launch belongs to another project".into())); return;
        }
        let live_session_ids = self.active_agent_sessions.values().map(|session| session.session_id.clone()).collect();
        match super::workspace::save_shell_work_projection(&request.project_root, &request.pane_id,
            request.config.working_dir.clone(), request.config.branch.clone(), &live_session_ids) {
            Ok(()) => self.publish_workspace_changed(&request.project_root),
            Err(error) => tracing::warn!(%error, pane_id = %request.pane_id, "shell Work projection registration skipped"),
        }
        let pane_id = request.pane_id;
        let profile = self.profile_config_path.clone();
        let sender = self.sender.clone();
        let expected_project = self.project_key.clone();
        self.closed_receipts.remove(&pane_id);
        self.pending_launches.insert(pane_id.clone(), PendingLaunch { cols: request.cols, rows: request.rows, reply: LaunchReply::Launch(reply) });
        self.launch_workers.push(std::thread::spawn(move || {
            let result = (|| {
                let mut config = request.config;
                crate::launch_runtime::resolve_shell_launch_worktree(&request.project_root, &mut config)?;
                let worktree = config.working_dir.as_deref().unwrap_or(&request.project_root);
                if gwt_core::repo_hash::detect_repo_hash(worktree).as_ref() != Some(&expected_project) { return Err("resolved shell worktree belongs to another project".into()); }
                gwt_agent::LaunchEnvironment::from_active_profile(&profile, config.runtime_target)?
                    .with_project_root(worktree).apply_to_parts(&mut config.env_vars, &mut config.remove_env);
                crate::launch_runtime::build_shell_process_launch(&request.project_root, &mut config)
            })();
            let _ = sender.send(ProjectRuntimeCommand::ShellPrepared { pane_id, result });
        }));
    }
}

impl ProjectRuntime {
    pub(super) fn spawn_launch_worker(&mut self, pane_id: &str, root: &std::path::Path, config: gwt_agent::LaunchConfig) -> Result<(), String> {
        let claim = super::launch::claim_prepared_manual_successor_launch(&self.sessions_dir, root, &config)?;
        let monitor_trust = self.monitor_deliveries.get(pane_id).map(|delivery| super::launch::IssueMonitorTrustCandidate {
            issue_number: delivery.issue_number,
            project_root: delivery.project_root.clone(),
            session_mode: config.session_mode,
        });
        let sender = self.sender.clone();
        let sessions_dir = self.sessions_dir.clone();
        let profile = self.profile_config_path.clone();
        let issuer = self.agent_capability_issuer.clone();
        let pane_id = pane_id.to_string();
        let project_root = root.display().to_string();
        self.launch_workers.push(std::thread::spawn(move || {
            let result = super::launch::prepare_launch(sender.clone(), sessions_dir, project_root, pane_id.clone(), config, profile, issuer, claim, monitor_trust);
            let _ = sender.send(ProjectRuntimeCommand::LaunchPrepared { window_id: pane_id, result });
        }));
        Ok(())
    }

    fn start_continue(&mut self, request: ContinueRequest, reply: tokio::sync::oneshot::Sender<Result<Option<LaunchReceipt>, String>>) {
        if !self.owns_project_root(&request.project_root) || request.pane_id.is_empty() || self.panes.contains_key(&request.pane_id) || self.pending_closes.contains_key(&request.pane_id) || self.pending_launches.contains_key(&request.pane_id) {
            let _ = reply.send(Err("continuation project or reserved pane is invalid".into())); return;
        }
        self.closed_receipts.remove(&request.pane_id);
        self.pending_launches.insert(request.pane_id.clone(), PendingLaunch { cols: request.cols, rows: request.rows, reply: LaunchReply::Continue(reply) });
        let events = self.continue_work_events(&request);
        self.publish(events);
        if !self.pending_continue_work.contains_key(&request.pane_id) {
            if let Some(pending) = self.pending_launches.remove(&request.pane_id) { pending.reply.send_optional(Ok(None)); }
        }
    }

    pub(super) fn receipt_for_pane(&self, id: &str) -> Option<LaunchReceipt> {
        self.panes.get(id).map(|pane| LaunchReceipt { started_at_ms: Some(pane.started_at_ms), pane_id: id.into(), session_id: pane.session.as_ref().map(|session| session.id.clone()), incarnation: pane.incarnation, identity: pane.identity.clone() })
    }

    pub(super) fn spawn_continue_work_window(&mut self, pane_id: &str, config: gwt_agent::LaunchConfig, _grid: (u16, u16), _resume_context: WorkspaceResumeContext, continuation: PendingContinueWork) -> Result<Vec<crate::project_transport::OutboundEvent>, String> {
        if !self.pending_launches.contains_key(pane_id) { return Err("continuation pane reservation is unavailable".into()); }
        let root = continuation.project_root.clone();
        self.pending_continue_work.insert(pane_id.into(), continuation);
        if let Err(error) = self.spawn_launch_worker(pane_id, &root, config) {
            self.pending_continue_work.remove(pane_id);
            return Err(error);
        }
        Ok(self.status_events(pane_id.into(), crate::WindowProcessStatus::Running, Some("Launching...".into())))
    }

    pub(super) fn close_work(&mut self, request: WorkCloseRequest) -> Result<(), String> {
        if !self.owns_project_root(&request.project_root) {
            return Err("Work close belongs to another project".into());
        }
        let work_id = request.work_id.trim();
        if work_id.is_empty() { return Err("Work identity is empty".into()); }
        let close_kind = match request.close_kind.trim().to_ascii_lowercase().as_str() {
            "done" => gwt_core::workspace_projection::WorkCloseKind::Done,
            "discarded" => gwt_core::workspace_projection::WorkCloseKind::Discarded,
            _ => return Err("unknown Work close kind".into()),
        };
        let session_id = work_id.strip_prefix("work-session-").map(str::trim).filter(|id| !id.is_empty());
        let has_live_agent = session_id.is_some_and(|id| self.active_agent_sessions.values().any(|session| session.session_id == id));
        if matches!(gwt_core::workspace_projection::decide_work_close(has_live_agent, None),
            gwt_core::workspace_projection::WorkCloseDecision::BlockedLiveAgent) {
            return Err("Work close blocked: stop the owning agent first".into());
        }
        let now = chrono::Utc::now();
        match close_kind {
            gwt_core::workspace_projection::WorkCloseKind::Done =>
                gwt_core::workspace_projection::emit_workspace_done_event_if_absent(&request.project_root, work_id, now),
            gwt_core::workspace_projection::WorkCloseKind::Discarded =>
                gwt_core::workspace_projection::emit_workspace_discard_event_if_absent(&request.project_root, work_id, now),
        }.map_err(|error| error.to_string())?;
        self.publish_workspace_changed(&request.project_root);
        Ok(())
    }

    pub(super) fn prepare_pm_launch(&mut self, pane_id: &str, root: &std::path::Path, config: &gwt_agent::LaunchConfig, explicit: bool) -> Result<(), String> {
        if !self.owns_project_root(root) { return Err("PM launch belongs to another project".into()); }
        let pm_worktree = crate::pm_registry::pm_worktree_path_for_repo_path(root);
        let managed = config.working_dir.as_deref().is_some_and(|path| super::paths::same_worktree_path(path, &pm_worktree));
        let source = self.restore_sources.get(pane_id).map(|(session, _)| session.id.as_str());
        if !explicit && !managed && source.is_none() { return Ok(()); }
        let prefs = crate::pm_registry::load_pm_prefs(&crate::pm_registry::pm_prefs_path_for_repo_path(root)).map_err(|error| error.to_string())?;
        let restores_pm = source.is_some_and(|source| prefs.registration.as_ref().is_some_and(|registered| registered.session_id == source));
        if !explicit && !managed && !restores_pm { return Ok(()); }
        if !managed || !self.owns_project_root(&pm_worktree) {
            return Err("PM launch must use this project's managed PM worktree".into());
        }
        if self.pending_pm_launch.is_some() || self.active_agent_sessions.iter().any(|(id, active)| {
            super::paths::same_worktree_path(&active.worktree_path, &pm_worktree)
                && self.panes.contains_key(id)
                && !matches!(self.window_status(id), Some(crate::WindowProcessStatus::Stopped | crate::WindowProcessStatus::Error))
        }) { return Err("this project already has a live or launching PM".into()); }
        if prefs.registration.as_ref().is_some_and(|registered| !matches!(
            self.classify_nonlocal_active_owner_liveness(&registered.session_id),
            super::continuation::ActiveOwnerLiveness::Stale(_),
        )) { return Err("the registered PM still has live or unconfirmed runtime ownership".into()); }
        self.pending_pm_launch = Some(pane_id.into());
        Ok(())
    }

    pub(super) fn clear_pending_pm_launch(&mut self, pane_id: &str) {
        if self.pending_pm_launch.as_deref() == Some(pane_id) { self.pending_pm_launch = None; }
    }

    pub(super) fn register_owned_pm_launch(&mut self, pane_id: &str) -> Result<(), String> {
        if self.pending_pm_launch.as_deref() != Some(pane_id) { return Ok(()); }
        let active = self.active_agent_sessions.get(pane_id).ok_or("PM launch has no owned Session")?.clone();
        let prefs_path = crate::pm_registry::pm_prefs_path_for_repo_path(&self.project_root);
        let previous = crate::pm_registry::load_pm_prefs(&prefs_path).map_err(|error| error.to_string())?.registration;
        let previous_session = previous.as_ref().filter(|previous| previous.session_id != active.session_id)
            .map(|previous| -> Result<Option<gwt_agent::Session>, String> {
                gwt_agent::validate_session_id_path_component(&previous.session_id)?;
                let path = self.sessions_dir.join(format!("{}.toml", previous.session_id));
                match gwt_agent::Session::load(&path) {
                    Ok(session) if session.id == previous.session_id && self.owns_project_root(&session.worktree_path) => Ok(Some(session)),
                    Ok(_) => Err("previous PM Session belongs to another project".into()),
                    Err(_) if !path.exists() => Ok(None),
                    Err(error) => Err(error.to_string()),
                }
            }).transpose()?.flatten();
        let candidate = crate::pm_registry::PmRegistration {
            session_id: active.session_id.clone(), agent_id: active.agent_id.clone(),
            worktree_path: active.worktree_path.to_string_lossy().into_owned(),
            created_at: Some(chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)),
            consecutive_crashes: 0, next_not_before: None,
        };
        let (_, outcome) = crate::pm_registry::try_register_pm(&prefs_path, candidate, |registered| {
            self.active_agent_sessions.iter().any(|(id, session)| id != pane_id && session.session_id == registered.session_id
                && self.panes.contains_key(id)
                && !matches!(self.window_status(id), Some(crate::WindowProcessStatus::Stopped | crate::WindowProcessStatus::Error)))
        }).map_err(|error| error.to_string())?;
        match outcome {
            crate::pm_registry::PmRegisterOutcome::RejectedLive { .. } => return Err("another live PM retained its registration".into()),
            crate::pm_registry::PmRegisterOutcome::ReplacedStale { previous } => {
                if let Some(source) = previous_session.filter(|source| source.id == previous.session_id) {
                    if source.status != gwt_agent::AgentStatus::Stopped || source.restore_window_on_startup {
                        let mut stopped = source.clone();
                        stopped.update_status(gwt_agent::AgentStatus::Stopped);
                        stopped.restore_window_on_startup = false;
                        if !stopped.save_if_unchanged(&self.sessions_dir, &source).map_err(|error| error.to_string())? {
                            return Err("previous PM Session changed during succession".into());
                        }
                    }
                }
            }
            crate::pm_registry::PmRegisterOutcome::Registered => {}
        }
        Ok(())
    }

    pub(super) fn owns_project_root(&self, root: &std::path::Path) -> bool {
        gwt_core::repo_hash::detect_repo_hash(root).as_ref() == Some(&self.project_key)
    }
    pub(super) fn owned_project_root(&self, root: &std::path::Path) -> Option<PathBuf> { self.owns_project_root(root).then(|| root.to_path_buf()) }
    pub(super) fn project_root_for_pane(&self, id: &str) -> Option<PathBuf> {
        let root = self.pending_continue_work.get(id).map(|pending| &pending.project_root)
            .or_else(|| self.pending_fresh_execution_launches.get(id).map(|pending| &pending.project_root))
            .or_else(|| self.panes.get(id).and_then(|pane| pane.session.as_ref()).and_then(|session| session.project_state_root.as_ref()))?;
        self.owned_project_root(root)
    }
    pub(super) fn publish_workspace_changed(&self, root: &std::path::Path) {
        let _ = self.outbound.send(ProjectRuntimeOutput::WorkspaceChanged { project_root: root.to_path_buf() });
    }
    pub(super) fn window_status(&self, id: &str) -> Option<crate::WindowProcessStatus> {
        let pane = self.panes.get(id)?;
        let physical = pane.pane.lock().ok().map(|pane| match pane.status() {
            gwt_terminal::PaneStatus::Running => crate::WindowProcessStatus::Running,
            gwt_terminal::PaneStatus::Completed(_) => crate::WindowProcessStatus::Stopped,
            gwt_terminal::PaneStatus::Error(_) => crate::WindowProcessStatus::Error,
        })?;
        let pty_state = self.window_pty_statuses.get(id).copied().unwrap_or(physical);
        let is_agent = pane.session.is_some();
        Some(self.observed_window_status(id, crate::window_state::compose_window_state_with_active_session(
            pty_state,
            if is_agent { crate::WindowPreset::Agent } else { crate::WindowPreset::Shell },
            self.window_hook_states.get(id).copied(),
            self.active_agent_sessions.contains_key(id),
        )))
    }
    pub(super) fn existing_live_work_agent_events(&mut self, id: &str, _grid: Option<(u16, u16)>) -> Vec<crate::project_transport::OutboundEvent> {
        self.status_events(id.into(), self.window_status(id).unwrap_or(crate::WindowProcessStatus::Running), None)
    }
    pub(super) fn active_profile_grok_home_for_continuation(&self, source_session: &gwt_agent::Session, launch_cwd: &std::path::Path) -> Option<PathBuf> {
        let (effective_env, _) = gwt_agent::LaunchEnvironment::from_active_profile(&self.profile_config_path, source_session.runtime_target).ok()?.with_project_root(launch_cwd).into_parts();
        gwt_core::usage::grok::grok_home_from_env(&effective_env, launch_cwd)
    }
}

impl ProjectRuntime {
    pub(super) fn arm_continue_work_readiness_deadline(&mut self, id: &str, operation_id: String) {
        let mut watch = super::launch::ContinueWorkReadinessWatch::new(operation_id);
        watch.observed_output_bytes = self.observed_window_output_bytes(id);
        self.rearm_continue_work_readiness_deadline(id, watch);
    }
    pub(super) fn rearm_continue_work_readiness_deadline(&mut self, id: &str, watch: super::launch::ContinueWorkReadinessWatch) {
        self.readiness_deadlines.insert(id.into(), (std::time::Instant::now() + watch.delay(), watch));
    }
    fn process_readiness_deadlines(&mut self) {
        let now = std::time::Instant::now();
        let expired: Vec<_> = self.readiness_deadlines.iter().filter(|(_, (deadline, _))| *deadline <= now).map(|(id, _)| id.clone()).collect();
        for id in expired {
            if let Some((_, watch)) = self.readiness_deadlines.remove(&id) {
                let events = self.handle_continue_work_ready_timeout(&id, &watch);
                self.publish(events);
            }
        }
    }
    pub(super) fn observed_window_output_bytes(&self, id: &str) -> u64 { self.window_output_bytes.get(id).copied().unwrap_or(0) }
    pub(super) fn readiness_pane_evidence(&self, id: &str, expected_session: &str) -> super::launch::ReadinessPaneEvidence {
        use super::launch::ReadinessPaneEvidence;
        if self.active_agent_sessions.get(id).map(|session| session.session_id.as_str()) != Some(expected_session) { return ReadinessPaneEvidence::Foreign; }
        match self.panes.get(id) {
            None => ReadinessPaneEvidence::Dead,
            Some(runtime) => match runtime.pane.lock() {
                Ok(pane) if matches!(pane.status(), gwt_terminal::PaneStatus::Running) => ReadinessPaneEvidence::Live,
                Ok(_) => ReadinessPaneEvidence::Dead,
                Err(_) => ReadinessPaneEvidence::Foreign,
            },
        }
    }
    /// Finalize the same physical unbound launch while retaining hook observations.
    /// The existing Session lease covers both provenance validation and mutation.
    pub(super) fn finalize_unbound_session(&self, id: &str, close_window: bool,
        exit: Option<&gwt_agent::SessionExitReceipt>) -> Result<gwt_agent::Session, String> {
        let runtime = self.panes.get(id).ok_or("unbound pane is no longer owned")?;
        if runtime.identity.is_some() { return Err("producing Session requires exact binding finalization".into()); }
        let expected = runtime.session.as_ref().ok_or("unbound pane has no Session")?;
        let child = runtime.child_identity.ok_or("unbound child observation is unavailable")?;
        let pty = self.pty_writers.read().map_err(|error| error.to_string())?
            .get(id).cloned().ok_or("unbound PTY is no longer owned")?;
        finalize_unbound_session(&self.sessions_dir, &self.project_key, expected,
            runtime.incarnation, child, &pty, close_window, exit)
    }
    pub(super) fn readiness_handoff_events(&mut self, id: &str, detail: String) -> Vec<crate::project_transport::OutboundEvent> {
        self.window_details.insert(id.into(), detail.clone());
        self.status_events(id.into(), self.window_status(id).unwrap_or(crate::WindowProcessStatus::Running), Some(detail))
    }
}

pub(super) fn finalize_unbound_session(
    sessions_dir: &std::path::Path, project_key: &gwt_core::repo_hash::ProjectKey,
    expected: &gwt_agent::Session, incarnation: u64, child: (u32, u64),
    pty: &gwt_terminal::PtyHandle, close_window: bool,
    exit: Option<&gwt_agent::SessionExitReceipt>,
) -> Result<gwt_agent::Session, String> {
        let mut expected = expected.clone();
        expected.migrate_legacy_launch_args();
        if pty.try_wait().map_err(|error| error.to_string())?.is_none() { return Err("unbound child exit is not confirmed".into()); }
        let root = expected.project_state_root.as_deref().unwrap_or(&expected.worktree_path);
        if gwt_core::repo_hash::detect_repo_hash(root).as_ref() != Some(project_key)
            || expected.repo_hash.as_deref().is_some_and(|key| key != project_key.as_str()) {
            return Err("unbound Session belongs to another project".into());
        }
        gwt_agent::update_session(sessions_dir, &expected.id, |current| {
            if !std::fs::symlink_metadata(sessions_dir.join(format!("{}.toml", expected.id)))?.file_type().is_file() {
                return Err(std::io::Error::other("unbound Session path is not a regular file"));
            }
            let proof = gwt_agent::SessionRuntimeState::load(&gwt_agent::runtime_state_path(sessions_dir, &expected.id))?;
            if proof.execution_identity.is_some() || proof.runtime_incarnation != Some(incarnation)
                || proof.host_started_at != crate::process::host_process_start_time(std::process::id())
                || proof.child_pid.zip(proof.child_started_at) != Some(child) {
                return Err(std::io::Error::other("unbound physical launch observation changed"));
            }
            // Hooks append provider conversation history; they never replace its prefix.
            if current.status != expected.status && !matches!(current.status, gwt_agent::AgentStatus::Running | gwt_agent::AgentStatus::Idle)
                || !current.session_history.starts_with(&expected.session_history)
                || current.agent_session_id != expected.agent_session_id && !current.agent_session_id.as_ref().is_some_and(|native|
                    !native.trim().is_empty() && current.session_history.iter().any(|entry| &entry.agent_session_id == native))
                || current.updated_at < expected.updated_at || current.last_activity_at < expected.last_activity_at
                || current.last_hook_event_at < expected.last_hook_event_at
                || current.last_completed_stop_at < expected.last_completed_stop_at
                || current.consecutive_interruptions != expected.consecutive_interruptions
                    && !(current.consecutive_interruptions == 0 && current.last_completed_stop_at > expected.last_completed_stop_at) {
                return Err(std::io::Error::other("unbound Session observation moved backwards"));
            }
            let mut observed = expected.clone();
            observed.agent_session_id = current.agent_session_id.clone();
            observed.session_history = current.session_history.clone();
            observed.status = current.status;
            observed.updated_at = current.updated_at;
            observed.last_activity_at = current.last_activity_at;
            observed.last_hook_event = current.last_hook_event.clone();
            observed.last_hook_event_at = current.last_hook_event_at;
            observed.last_completed_stop_at = current.last_completed_stop_at;
            observed.consecutive_interruptions = current.consecutive_interruptions;
            if serde_json::to_value(&observed).map_err(std::io::Error::other)?
                != serde_json::to_value(&*current).map_err(std::io::Error::other)? {
                return Err(std::io::Error::other("unbound Session launch provenance changed"));
            }
            current.update_status(gwt_agent::AgentStatus::Stopped);
            if close_window { current.restore_window_on_startup = false; }
            if let Some(exit) = exit { current.record_process_exit(exit); }
            Ok(())
        }).map_err(|error| error.to_string())

}
