//! HTTP and WebSocket transport shared by project runtime owners.
//! Browser assets and GUI dispatch remain in the embedding application.
use crate::agent_capability::{
    durable_agent_execution_authority_async, durable_agent_execution_authority_with_lease_async,
    AgentCapabilityGrant, AgentCapabilityRegistry, AgentDurableAuthority, AgentFrontendRequest,
    AgentPmSendResponder, AgentSelfCloseDirectAcceptance, AgentSelfCloseResponder,
    AgentSessionPrincipal, AGENT_PM_SEND_ACCEPTANCE_DEADLINE,
};
use crate::{
    mobile_screen::ForPhone, AgentBuildAbortTerminalizationRequest,
    AgentWorkMaterializationProbeRequest, AgentWorkTerminalizationRequest,
    AgentWorkspaceCloseProofRepairRequest, AgentWorkspaceReopenRequest, AgentWorkspaceUpdateError,
    AgentWorkspaceUpdateErrorCode, AgentWorkspaceUpdateRequest, BackendEvent, FrontendEvent,
    RuntimeHookEvent,
};
use axum::{
    extract::{
        connect_info::ConnectInfo,
        ws::{Message, WebSocket, WebSocketUpgrade},
        Request, State,
    },
    http::{
        header::{AUTHORIZATION, USER_AGENT},
        HeaderMap, StatusCode,
    },
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use futures_util::{SinkExt, StreamExt};
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, LazyLock, Mutex,
    },
    time::{Duration, Instant},
};
use tracing::Instrument;
use uuid::Uuid;

mod projection_splice;
use projection_splice::ProjectionSplices;
pub use projection_splice::{PreparedActiveWorkKind, ProjectionSpliceVersion};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientScope {
    Hub,
    Project(gwt_core::repo_hash::ProjectKey),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchTarget {
    All,
    Hub,
    Project(gwt_core::repo_hash::ProjectKey),
    Client(String),
}

#[derive(Debug, Clone)]
pub enum KnowledgeWireMetadata {
    SemanticRetry(crate::KnowledgeSemanticRetry),
    /// The search completed without its semantic rows and no retry helps.
    SemanticUnavailable,
    NonSemanticError,
}

#[derive(Debug, Clone, Copy)]
pub struct KnowledgeLoadTiming {
    pub queued_at: Instant,
    pub dispatch_enqueued_at: Instant,
}

#[derive(Debug, Clone)]
pub struct OutboundEvent {
    pub target: DispatchTarget,
    pub event: BackendEvent,
    /// SPEC #1939 FR-407 / SPEC #3170 FR-098: private wire-only metadata for
    /// semantic retry directives and explicitly non-semantic search errors.
    /// Keeping it outside the public `BackendEvent` preserves the baseline
    /// Rust construction/destructuring shape.
    pub knowledge_wire_metadata: Option<KnowledgeWireMetadata>,
    /// Issue #4095: pane stream position for `terminal_output` (the chunk's
    /// own position) and `terminal_snapshot` (the position the snapshot was
    /// serialized at). Never serialized; the client queue uses it to skip
    /// streamed chunks that a queued snapshot already contains.
    pub terminal_stream_seq: Option<u64>,
    /// The Project whose pane a terminal event sent to one client shows. Set
    /// by the runtime that owns the pane; never serialized or inferred from
    /// the client. A mobile client accepts no terminal event without it.
    pub terminal_project: Option<gwt_core::repo_hash::ProjectKey>,
    /// Error provenance only; never serialized or inferred from dispatch targets.
    pub error_origin: Option<crate::error_report::ErrorOrigin>,
    /// First cache response timing across the GUI dispatch queue; never serialized.
    pub knowledge_load_timing: Option<KnowledgeLoadTiming>,
}

impl OutboundEvent {
    pub fn project(project_key: gwt_core::repo_hash::ProjectKey, event: BackendEvent) -> Self {
        Self {
            target: DispatchTarget::Project(project_key),
            event,
            knowledge_wire_metadata: None,
            terminal_stream_seq: None,
            terminal_project: None,
            error_origin: None,
            knowledge_load_timing: None,
        }
    }

    pub fn hub(event: BackendEvent) -> Self {
        let mut outbound = Self::reply("", event);
        outbound.target = DispatchTarget::Hub;
        outbound
    }

    pub fn broadcast(event: BackendEvent) -> Self {
        // Process diagnostics, account state, host settings, and the updater
        // are the complete global inventory. System settings live in the
        // user's global config; autostart describes the user's OS registration.
        // Their request handlers still reply only to the requesting client:
        // permission to broadcast does not turn a request reply into a broadcast.
        // Project and Hub payloads need an owner.
        assert!(
            matches!(
                &event,
                BackendEvent::LogEntryAppended { .. }
                    | BackendEvent::RuntimeHealth { .. }
                    | BackendEvent::ProviderUsage { .. }
                    | BackendEvent::BoardAuthStatus { .. }
                    | BackendEvent::SystemSettings { .. }
                    | BackendEvent::SystemSettingsUpdated { .. }
                    | BackendEvent::SystemSettingsError { .. }
                    | BackendEvent::MachineSettings { .. }
                    | BackendEvent::ProjectsFolderLook { .. }
                    | BackendEvent::BypassNotice { .. }
                    | BackendEvent::SetupChecks { .. }
                    | BackendEvent::FirstRunSetupError { .. }
                    | BackendEvent::AutostartStatus { .. }
                    | BackendEvent::AutostartError { .. }
                    | BackendEvent::SupportedAgentList { .. }
                    | BackendEvent::AgentVersions { .. }
                    | BackendEvent::SupportedAgentMaintenance { .. }
                    | BackendEvent::UpdateState(_)
                    | BackendEvent::UpdateCheckResult { .. }
                    | BackendEvent::UpdateProgress { .. }
                    | BackendEvent::UpdateReady { .. }
                    | BackendEvent::UpdateDownloadStatus { .. }
                    | BackendEvent::UpdateAutoApply { .. }
                    | BackendEvent::UpdateApplyPendingPersisted { .. }
                    | BackendEvent::UpdateApplyError { .. }
            ),
            "project-owned events require an explicit dispatch scope"
        );
        Self {
            target: DispatchTarget::All,
            event,
            knowledge_wire_metadata: None,
            terminal_stream_seq: None,
            terminal_project: None,
            error_origin: None,
            knowledge_load_timing: None,
        }
    }

    /// Host update notifications share the toast wire shape, but never carry
    /// an Issue owner. Keep this exception separate from project broadcasts:
    /// allowing SchedulerToast in broadcast would also admit project toasts.
    /// Callers supply only host update text; the constructor fixes the owner to None.
    pub fn global_update_notice(level: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            target: DispatchTarget::All,
            event: BackendEvent::SchedulerToast {
                host_notice: true,
                notification_transition: None,
                notification_transition_id: None,
                level: level.into(),
                message: message.into(),
                issue_number: None,
            },
            knowledge_wire_metadata: None,
            terminal_stream_seq: None,
            terminal_project: None,
            error_origin: Some(crate::error_report::ErrorOrigin::Host),
            knowledge_load_timing: None,
        }
    }

    pub fn with_error_project_root(mut self, root: &Path) -> Self {
        self.error_origin = Some(crate::error_report::ErrorOrigin::Project(
            root.display().to_string(),
        ));
        self
    }

    pub fn reply(client_id: impl Into<String>, event: BackendEvent) -> Self {
        Self {
            target: DispatchTarget::Client(client_id.into()),
            event,
            knowledge_wire_metadata: None,
            terminal_stream_seq: None,
            terminal_project: None,
            error_origin: None,
            knowledge_load_timing: None,
        }
    }

    pub fn reply_with_knowledge_semantic_retry(
        client_id: impl Into<String>,
        event: BackendEvent,
        semantic_retry: Option<crate::KnowledgeSemanticRetry>,
    ) -> Self {
        Self::reply_with_knowledge_search(
            client_id,
            event,
            semantic_retry.map(KnowledgeWireMetadata::SemanticRetry),
        )
    }

    /// A search completion that says its semantic rows are missing for good.
    pub fn reply_with_knowledge_semantic_unavailable(
        client_id: impl Into<String>,
        event: BackendEvent,
    ) -> Self {
        Self::reply_with_knowledge_search(
            client_id,
            event,
            Some(KnowledgeWireMetadata::SemanticUnavailable),
        )
    }

    fn reply_with_knowledge_search(
        client_id: impl Into<String>,
        event: BackendEvent,
        knowledge_wire_metadata: Option<KnowledgeWireMetadata>,
    ) -> Self {
        assert!(
            matches!(event, BackendEvent::KnowledgeSearchResults { .. }),
            "knowledge semantic retry metadata requires KnowledgeSearchResults"
        );
        Self {
            target: DispatchTarget::Client(client_id.into()),
            event,
            knowledge_wire_metadata,
            terminal_stream_seq: None,
            terminal_project: None,
            error_origin: None,
            knowledge_load_timing: None,
        }
    }

    pub fn reply_with_nonsemantic_knowledge_error(
        client_id: impl Into<String>,
        event: BackendEvent,
    ) -> Self {
        assert!(
            matches!(
                event,
                BackendEvent::KnowledgeError {
                    request_id: Some(_),
                    query: Some(_),
                    ..
                }
            ),
            "non-semantic knowledge error metadata requires a correlated KnowledgeError"
        );
        Self {
            target: DispatchTarget::Client(client_id.into()),
            event,
            knowledge_wire_metadata: Some(KnowledgeWireMetadata::NonSemanticError),
            terminal_stream_seq: None,
            terminal_project: None,
            error_origin: None,
            knowledge_load_timing: None,
        }
    }

    /// Name the Project that owns the pane of a terminal event.
    pub fn with_terminal_project(mut self, project: gwt_core::repo_hash::ProjectKey) -> Self {
        self.terminal_project = Some(project);
        self
    }

    /// Attach the pane stream position of a `terminal_output` /
    /// `terminal_snapshot` event (Issue #4095). Private to the process; the
    /// client queue reads it, the wire never carries it.
    pub fn with_terminal_stream_seq(mut self, seq: Option<u64>) -> Self {
        self.terminal_stream_seq = seq;
        self
    }
}

/// AgentFrontend delivery must enqueue only: it runs under the registry fence.
#[derive(Clone)]
pub struct TransportState {
    clients: ClientHub,
    agent_capabilities: AgentCapabilityRegistry,
    host_instance_id: String,
    sink: Arc<dyn Fn(TransportEvent) + Send + Sync>,
}
impl TransportState {
    pub fn new(
        clients: ClientHub,
        agent_capabilities: AgentCapabilityRegistry,
        host_instance_id: String,
        sink: Arc<dyn Fn(TransportEvent) + Send + Sync>,
    ) -> Self {
        Self {
            clients,
            agent_capabilities,
            host_instance_id,
            sink,
        }
    }
    fn send(&self, event: TransportEvent) {
        (self.sink)(event);
    }

    /// Host-only handoff from an authenticated encrypted mobile transport.
    /// Queueing does not authorize, consume a sequence, or use browser fast paths.
    pub fn send_mobile_input(&self, request: Arc<crate::mobile_connection::MobileInputRequest>) {
        self.send(TransportEvent::MobileInput(request));
    }

    /// Host-only: ask the runtime to project one mobile client's Project.
    pub fn send_mobile_resync(&self, request: crate::mobile_transport::MobileResync) {
        self.send(TransportEvent::MobileResync(request));
    }

    /// Host-only: a mobile session reads or asks something of its Project.
    pub fn send_mobile_project(&self, request: crate::mobile_project::MobileProjectRequest) {
        self.send(TransportEvent::MobileProject(request));
    }
}
pub enum TransportEvent {
    BrowserDisconnected {
        client_id: String,
    },
    MobileInput(Arc<crate::mobile_connection::MobileInputRequest>),
    MobileResync(crate::mobile_transport::MobileResync),
    MobileProject(crate::mobile_project::MobileProjectRequest),
    FreshExecutionReadyResend {
        grant: AgentCapabilityGrant,
        request: crate::AgentExecutionContinuationRequest,
        reply: std::sync::mpsc::Sender<
            Result<
                Option<crate::AgentExecutionContinuationReceipt>,
                crate::AgentWorkspaceUpdateError,
            >,
        >,
    },
    /// This agent now works in another execution generation.
    ExecutionMoved {
        grant: AgentCapabilityGrant,
        reply: std::sync::mpsc::Sender<Result<(), String>>,
    },
    RuntimeHook(RuntimeHookEvent),
    AuthenticatedRuntimeHook {
        grant: AgentCapabilityGrant,
        event: RuntimeHookEvent,
    },
    WorkspaceProjectionChanged {
        project_root: PathBuf,
    },
    AgentFrontend {
        client_id: String,
        grant: AgentCapabilityGrant,
        request: AgentFrontendRequest,
    },
    ClientPaneSnapshotRepair {
        client_id: String,
        pane_ids: Vec<String>,
    },
    BrowserFrontend {
        client_id: String,
        input_seq: Arc<AtomicU64>,
        event: FrontendEvent,
        received_at: Instant,
    },
}

/// SPEC-2359 W-17 (FR-394/FR-395): per-client outbound queue limits.
///
/// `LOSSY_HIGH_WATER` caps droppable stream traffic (terminal output and
/// other `Streamed` / `EphemeralStatus` kinds); past it those entries are
/// dropped instead of disconnecting the client. `LOSSLESS_HARD_CAP` is the
/// disconnect of last resort for a client that stopped draining entirely.
/// `DRAIN_LOW_WATER` is the drain level at which panes whose output was
/// dropped get scheduled for snapshot self-repair (FR-396).
const LOSSY_HIGH_WATER: usize = 256;
const DRAIN_LOW_WATER: usize = 32;
const LOSSLESS_HARD_CAP: usize = 8192;
/// What a waiting `pane.name` hears when the capability of its call is not, or
/// not yet, the current one.
pub const AGENT_CAPABILITY_REFUSAL: &str = "Agent capability is missing, stale, or unavailable";
pub const AGENT_STALE_BINDING_CLOSE: ClientCloseFrame = ClientCloseFrame {
    code: 1008,
    reason: "execution binding is no longer current",
};
pub const AGENT_AUTHORITY_UNAVAILABLE_CLOSE: ClientCloseFrame = ClientCloseFrame {
    code: 1011,
    reason: "execution authority is unavailable",
};
// Leave time for the close frame to reach pane.read before its 15 s deadline.
const AGENT_PANE_SYNC_DEADLINE: Duration = Duration::from_secs(10);
const AGENT_PANE_SYNC_TIMEOUT_CLOSE: ClientCloseFrame = ClientCloseFrame {
    code: 1013,
    reason: "pane_sync_timeout",
};
/// Upper bound on the in-memory access log ring buffer. The canonical sink
/// for production is `tracing::info!(target: "gwt_access", ...)` which writes
/// to `~/.gwt/logs/<date>/`; this in-memory ring exists only so tests (and an
/// eventual operator-visible Live tab) can sample the most recent entries
/// without parsing log files. Older entries are evicted FIFO once the ring
/// reaches the cap. SPEC-1942 US-14 follow-up review: previous unbounded Vec
/// would grow without limit in long-running browser-server sessions.
const ACCESS_LOG_RING_CAPACITY: usize = 1024;
const AGENT_PM_TERMINAL_SEND_DEADLINE: Duration = Duration::from_secs(1);
const AGENT_PM_TARGET_REFUSAL: &str =
    "pm.message.send refused: target is not an authorized live agent pane";

/// One captured HTTP / WebSocket access event. Emitted both as
/// `tracing::info!(target: "gwt_access", ...)` (or `debug!` for `/healthz`)
/// and into an in-memory [`AccessLogSink`] for test inspection.
///
/// SPEC-1942 FR-098: visibility for LAN-bound browser-server mode — operators need to see
/// where access comes from when running with `--bind` on a LAN-reachable
/// address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessLogRecord {
    pub method: String,
    pub path: String,
    pub status: u16,
    pub peer: Option<String>,
    pub user_agent: Option<String>,
    pub elapsed_ms: u64,
}

/// In-memory ring of access log entries. Cloning yields a handle to the same
/// underlying buffer (Arc-wrapped) so the embedded server, middleware and
/// tests observe the same recordings. The ring is capped at
/// `ACCESS_LOG_RING_CAPACITY` entries; older records are evicted FIFO so
/// memory stays bounded under long-running browser-server sessions.
#[derive(Clone, Default)]
pub struct AccessLogSink {
    inner: Arc<Mutex<std::collections::VecDeque<AccessLogRecord>>>,
}

#[derive(Clone)]
pub struct AccessLogPolicy {
    sink: AccessLogSink,
    record_user_agent: bool,
}

impl AccessLogPolicy {
    pub fn browser(sink: AccessLogSink) -> Self {
        Self {
            sink,
            record_user_agent: true,
        }
    }

    fn agent(sink: AccessLogSink) -> Self {
        Self {
            sink,
            record_user_agent: false,
        }
    }
}

impl AccessLogSink {
    pub(crate) fn record(&self, rec: AccessLogRecord) {
        if let Ok(mut guard) = self.inner.lock() {
            if guard.len() == ACCESS_LOG_RING_CAPACITY {
                guard.pop_front();
            }
            guard.push_back(rec);
        }
    }

    /// Returns a snapshot copy of every recorded entry so callers do not have
    /// to hold the underlying mutex.
    #[cfg(any(test, feature = "test-gh-guard"))]
    pub fn snapshot(&self) -> Vec<AccessLogRecord> {
        self.inner
            .lock()
            .map(|guard| guard.iter().cloned().collect())
            .unwrap_or_default()
    }
}

/// How one [`BackendEvent`] kind behaves when a client's outbound queue is
/// under pressure. Derived from `BACKEND_EVENT_POLICIES` (`protocol.rs`),
/// which is the single source of truth for the delivery contract
/// (SPEC-2359 W-17 FR-394).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QueueClass {
    /// Droppable stream (terminal output, ephemeral statuses). Dropped past
    /// `LOSSY_HIGH_WATER`; pane-scoped drops self-repair via snapshot.
    Lossy,
    /// Only the latest payload matters; replaces the queued entry in place.
    IdempotentLatest,
    /// Latest snapshot per (kind, pane) replaces the queued one — lossless,
    /// but a replay burst never stacks stale snapshots.
    SnapshotLatest,
    /// Must reach the client. Never dropped; the hard cap disconnects the
    /// client instead (last resort).
    Lossless,
}

fn queue_class_for_kind(kind: &str) -> QueueClass {
    use crate::protocol::BackendEventDeliveryClass as Delivery;
    match crate::protocol::backend_event_policy(kind) {
        Some(policy) => match policy.delivery {
            Delivery::Streamed | Delivery::EphemeralStatus | Delivery::BestEffortDaemon => {
                QueueClass::Lossy
            }
            Delivery::IdempotentLatest => QueueClass::IdempotentLatest,
            Delivery::Snapshot => QueueClass::SnapshotLatest,
            Delivery::Error => QueueClass::Lossless,
        },
        // Kinds missing from the policy table must never be silently
        // droppable — fail toward guaranteed delivery.
        None => QueueClass::Lossless,
    }
}

type DeferredOutboundPayload = LazyLock<Arc<str>, Box<dyn FnOnce() -> Arc<str> + Send>>;

#[derive(Clone)]
enum SharedOutboundPayload {
    Serialized(Arc<str>),
    Deferred(Arc<DeferredOutboundPayload>),
}

impl SharedOutboundPayload {
    fn serialized(&self) -> &Arc<str> {
        match self {
            Self::Serialized(payload) => payload,
            Self::Deferred(payload) => LazyLock::force(payload),
        }
    }
}

impl std::ops::Deref for SharedOutboundPayload {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        self.serialized().as_ref()
    }
}

impl AsRef<str> for SharedOutboundPayload {
    fn as_ref(&self) -> &str {
        self.serialized().as_ref()
    }
}

/// One backend event encoded once and shared across every client queue.
///
/// `coalesce_key` and `repair_pane_id` are deliberately separate identities.
/// `coalesce_key` collapses successive snapshots of the same logical target to
/// the latest value (terminal pane for `terminal_snapshot`, `operation_id` for
/// `attachment_progress`). `repair_pane_id` names the terminal pane whose
/// dropped streamed output must self-heal via a snapshot re-send. A single
/// event participates in at most one role, so attachment progress can coalesce
/// by operation without being mistaken for a terminal pane needing repair
/// (Issue #3315).
pub struct PreparedOutbound {
    payload: SharedOutboundPayload,
    source_project: Option<Arc<gwt_core::repo_hash::ProjectKey>>,
    kind: &'static str,
    coalesce_key: Option<String>,
    repair_pane_id: Option<String>,
    class: QueueClass,
    /// Terminal pane a `terminal_output` / `terminal_snapshot` belongs to
    /// (Issue #4095), paired with `stream_seq`.
    terminal_pane: Option<String>,
    /// Pane stream position: the chunk's own position for `terminal_output`,
    /// the serialization position for `terminal_snapshot`. `None` for events
    /// produced outside the PTY reader (launch mirror, daemon replay).
    stream_seq: Option<u64>,
}

const KNOWLEDGE_SEMANTIC_RETRY_INITIAL_DELAY_MS: u64 = 5_000;

#[cfg(test)]
thread_local! {
    static DEFERRED_SERIALIZATIONS: std::cell::Cell<usize> =
        const { std::cell::Cell::new(0) };
    static DEFERRED_SERIALIZATION_OBSERVER:
        std::cell::RefCell<Option<Arc<dyn Fn() + Send + Sync>>> =
        const { std::cell::RefCell::new(None) };
}

/// Large events whose JSON encoding must not run on the GUI producer thread.
/// The client sender materializes them once, outside every queue mutex.
fn defers_serialization(event: &BackendEvent) -> bool {
    matches!(
        event,
        BackendEvent::ActiveWorkProjectionPatch { .. }
            | BackendEvent::BoardEntries { .. }
            | BackendEvent::TerminalSnapshot { .. }
            | BackendEvent::SchedulerInbox { .. }
            | BackendEvent::SchedulerStatus { .. }
    )
}

#[cfg(test)]
fn observe_deferred_serialization(event: &BackendEvent) {
    if defers_serialization(event) {
        DEFERRED_SERIALIZATIONS.with(|count| count.set(count.get() + 1));
        let observer = DEFERRED_SERIALIZATION_OBSERVER.with(|observer| observer.borrow().clone());
        if let Some(observer) = observer {
            observer();
        }
    }
}

fn serialize_backend_event(event: &BackendEvent) -> Arc<str> {
    #[cfg(test)]
    observe_deferred_serialization(event);
    Arc::from(serde_json::to_string(event).expect("backend event json"))
}

fn prepare_outbound(event: &crate::BackendEvent) -> PreparedOutbound {
    prepare_outbound_with_payload(
        event,
        SharedOutboundPayload::Serialized(serialize_backend_event(event)),
    )
}

fn prepare_outbound_with_payload(
    event: &crate::BackendEvent,
    payload: SharedOutboundPayload,
) -> PreparedOutbound {
    let kind = event.event_kind();
    let (coalesce_key, repair_pane_id, terminal_pane) = match event {
        crate::BackendEvent::TerminalOutput { id, .. } => {
            (None, Some(id.clone()), Some(id.clone()))
        }
        crate::BackendEvent::TerminalPreview { id, .. } => (Some(id.clone()), None, None),
        crate::BackendEvent::TerminalSnapshot { id, .. } => {
            (Some(id.clone()), None, Some(id.clone()))
        }
        // SPEC #5016 AC-14: a window's process status is state. Each window
        // keeps only its latest status, which a flood can no longer drop.
        crate::BackendEvent::TerminalStatus { id, .. }
        | crate::BackendEvent::WindowState { window_id: id, .. } => (Some(id.clone()), None, None),
        // SPEC #5016 AC-14: a maintenance result ends the request; each agent
        // keeps only its latest progress or result.
        crate::BackendEvent::SupportedAgentMaintenance { agent_id, .. } => {
            (Some(agent_id.clone()), None, None)
        }
        crate::BackendEvent::AttachmentProgress { operation_id, .. } => {
            (Some(operation_id.clone()), None, None)
        }
        // Issue #5561: an inbox replaces the previous one and carries every
        // Issue body, so a client that is not draining keeps only the newest.
        crate::BackendEvent::SchedulerInbox { .. } => {
            (Some("issue_monitor_inbox".to_string()), None, None)
        }
        _ => (None, None, None),
    };
    PreparedOutbound {
        payload,
        source_project: None,
        kind,
        coalesce_key,
        repair_pane_id,
        class: queue_class_for_kind(kind),
        terminal_pane,
        stream_seq: None,
    }
}

fn terminal_source_project(
    outbound: &OutboundEvent,
) -> Option<Arc<gwt_core::repo_hash::ProjectKey>> {
    let project = match &outbound.target {
        DispatchTarget::Project(project) => Some(project),
        DispatchTarget::Client(_) => outbound.terminal_project.as_ref(),
        _ => None,
    };
    match &outbound.event {
        BackendEvent::TerminalOutput { .. }
        | BackendEvent::TerminalSnapshot { .. }
        | BackendEvent::TerminalPreview { .. } => project.cloned().map(Arc::new),
        _ => None,
    }
}

/// Serialize private Knowledge wire metadata without changing the public
/// `BackendEvent` construction/destructuring shape.
pub fn prepare_outbound_event(outbound: &OutboundEvent) -> PreparedOutbound {
    let mut prepared = prepare_outbound(&outbound.event);
    prepared.source_project = terminal_source_project(outbound);
    prepared.stream_seq = outbound.terminal_stream_seq;
    let Some(metadata) = outbound.knowledge_wire_metadata.as_ref() else {
        return prepared;
    };
    let mut payload = serde_json::to_value(&outbound.event).expect("backend event value");
    let object = payload
        .as_object_mut()
        .expect("internally tagged backend event must serialize as an object");
    match metadata {
        KnowledgeWireMetadata::SemanticRetry(semantic_retry) => {
            if !matches!(
                outbound.event,
                crate::BackendEvent::KnowledgeSearchResults { .. }
            ) || !semantic_retry.retryable
                || !matches!(
                    semantic_retry.error_code.as_str(),
                    "INDEX_NOT_READY" | "SEARCH_UNAVAILABLE"
                )
                || semantic_retry.retry_after_ms != KNOWLEDGE_SEMANTIC_RETRY_INITIAL_DELAY_MS
            {
                return prepared;
            }
            object.insert(
                "semantic_retry".to_string(),
                serde_json::to_value(semantic_retry).expect("knowledge semantic retry value"),
            );
        }
        KnowledgeWireMetadata::SemanticUnavailable => {
            if !matches!(
                outbound.event,
                crate::BackendEvent::KnowledgeSearchResults { .. }
            ) {
                return prepared;
            }
            object.insert(
                "semantic_unavailable".to_string(),
                serde_json::Value::Bool(true),
            );
        }
        KnowledgeWireMetadata::NonSemanticError => {
            if !matches!(
                outbound.event,
                crate::BackendEvent::KnowledgeError {
                    request_id: Some(_),
                    query: Some(_),
                    ..
                }
            ) {
                return prepared;
            }
            object.insert(
                "error_domain".to_string(),
                serde_json::Value::String("non_semantic".to_string()),
            );
        }
    }
    prepared.payload = SharedOutboundPayload::Serialized(Arc::from(
        serde_json::to_string(&payload).expect("backend event json"),
    ));
    prepared
}

fn prepare_owned_outbound(outbound: OutboundEvent) -> PreparedOutbound {
    if !defers_serialization(&outbound.event) || outbound.knowledge_wire_metadata.is_some() {
        return prepare_outbound_event(&outbound);
    }
    let source_project = terminal_source_project(&outbound);
    let stream_seq = outbound.terminal_stream_seq;
    let event = outbound.event;
    // Issues #4411 / #5379: keep this exact event at its existing FIFO
    // position and routing identity, but encode it once on the sender instead
    // of the GUI producer. The consumed closure releases its structured
    // payload after encoding.
    let mut prepared =
        prepare_outbound_with_payload(&event, SharedOutboundPayload::Serialized(Arc::from("")));
    prepared.payload =
        SharedOutboundPayload::Deferred(Arc::new(LazyLock::new(Box::new(move || {
            serialize_backend_event(&event)
        }))));
    prepared.source_project = source_project;
    prepared.stream_seq = stream_seq;
    prepared
}

struct QueuedOutbound {
    payload: SharedOutboundPayload,
    source_project: Option<Arc<gwt_core::repo_hash::ProjectKey>>,
    kind: &'static str,
    coalesce_key: Option<String>,
    terminal_pane: Option<String>,
    stream_seq: Option<u64>,
}

#[derive(Default)]
struct ClientQueueState {
    entries: std::collections::VecDeque<QueuedOutbound>,
    dirty_panes: std::collections::HashSet<String>,
    /// Issue #4095: highest pane stream position a queued or delivered
    /// `terminal_snapshot` was serialized at, per pane. A `terminal_output`
    /// at or below it is already part of that snapshot and must not follow it.
    snapshot_stream_seq: HashMap<String, u64>,
    /// Issue #4206: panes whose streamed output has a hole in it. A chunk the
    /// client never received carried the cursor moves the following chunks
    /// position themselves against, so the surviving suffix is unusable until
    /// a snapshot re-establishes the screen. Cleared by that snapshot.
    torn_panes: std::collections::HashSet<String>,
    dropped_lossy: u64,
    dead: bool,
    close_frame: Option<ClientCloseFrame>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientCloseFrame {
    pub code: u16,
    pub reason: &'static str,
}

/// One step handed to the per-client drain loop in [`client_session`].
pub enum DrainStep<Payload = String> {
    Message {
        payload: Payload,
        kind: &'static str,
        /// What the message replaces an older one of, when it replaces any.
        target: Option<String>,
        /// Host-supplied Project of a Project-targeted terminal event. Consumers
        /// still check the payload and current client authorization.
        source_project: Option<Arc<gwt_core::repo_hash::ProjectKey>>,
        /// Panes whose streamed output was dropped while the queue was
        /// saturated; the session loop must request snapshot re-sends for
        /// them (SPEC-2359 W-17 FR-396).
        repair_panes: Vec<String>,
    },
    Closed(Option<ClientCloseFrame>),
}

impl DrainStep<Arc<str>> {
    fn into_owned(self) -> DrainStep {
        match self {
            Self::Message {
                payload,
                kind,
                target,
                source_project,
                repair_panes,
            } => DrainStep::Message {
                payload: payload.to_string(),
                kind,
                target,
                source_project,
                repair_panes,
            },
            Self::Closed(reason) => DrainStep::Closed(reason),
        }
    }
}

/// SPEC-2359 W-17 (FR-394/FR-395): per-client outbound queue that enforces
/// the `BACKEND_EVENT_POLICIES` delivery contract. Replaces the former
/// bounded mpsc channel whose overflow disconnected the client — under an
/// agent-startup output flood that evicted the very client that initiated
/// the launch and lost its lossless replies.
pub struct ClientQueue {
    state: Mutex<ClientQueueState>,
    notify: tokio::sync::Notify,
    input_liveness: std::sync::RwLock<bool>,
    input_close_requested: std::sync::atomic::AtomicBool,
    native_input_permits:
        Mutex<Vec<std::sync::Weak<crate::mobile_input_permit::NativeInputPermit>>>,
    sent: crate::perf::developer::SentLedger,
}

impl Default for ClientQueue {
    fn default() -> Self {
        Self {
            state: Mutex::default(),
            notify: tokio::sync::Notify::new(),
            input_liveness: std::sync::RwLock::new(true),
            input_close_requested: std::sync::atomic::AtomicBool::new(false),
            native_input_permits: Mutex::default(),
            sent: Default::default(),
        }
    }
}

impl ClientQueue {
    /// Enqueue one prepared event. Returns `true` when the client crossed
    /// the lossless hard cap and must be unregistered by the caller.
    pub fn enqueue(&self, message: &PreparedOutbound) -> bool {
        if self.input_close_requested.load(Ordering::Acquire) {
            return true;
        }
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.dead {
            return true;
        }
        if Self::superseded_by_snapshot(&state, message) {
            return false;
        }
        if Self::withheld_from_torn_pane(&mut state, message) {
            return false;
        }
        // Snapshot-class kinds without a coalesce key (file trees, resume acks,
        // release notes) must not replace each other by kind alone — different
        // windows would clobber one another. They get lossless append semantics
        // instead.
        let effective_class = match message.class {
            QueueClass::SnapshotLatest if message.coalesce_key.is_none() => QueueClass::Lossless,
            other => other,
        };
        match effective_class {
            QueueClass::IdempotentLatest => {
                Self::order_projection_family(&mut state, message.kind);
                if let Some(entry) = state
                    .entries
                    .iter_mut()
                    .find(|entry| entry.kind == message.kind)
                {
                    entry.payload = message.payload.clone();
                    entry.source_project.clone_from(&message.source_project);
                } else {
                    state.entries.push_back(Self::queued(message));
                }
            }
            QueueClass::SnapshotLatest => {
                Self::heal_torn_pane(&mut state, message);
                Self::record_snapshot_position(&mut state, message);
                Self::requeue_latest_state(&mut state, message);
                if let Some(entry) = state.entries.iter_mut().find(|entry| {
                    entry.kind == message.kind && entry.coalesce_key == message.coalesce_key
                }) {
                    entry.payload = message.payload.clone();
                    entry.source_project.clone_from(&message.source_project);
                    entry.stream_seq = message.stream_seq;
                } else {
                    if state.entries.len() >= LOSSLESS_HARD_CAP {
                        drop(state);
                        self.close();
                        return true;
                    }
                    state.entries.push_back(Self::queued(message));
                }
            }
            QueueClass::Lossy => {
                if state.entries.len() >= LOSSY_HIGH_WATER {
                    state.dropped_lossy += 1;
                    if let Some(pane) = &message.repair_pane_id {
                        state.dirty_panes.insert(pane.clone());
                        // Issue #4206: the hole starts here. Everything the
                        // pane streams from now on is positioned against a
                        // screen the client will never have.
                        state.torn_panes.insert(pane.clone());
                    }
                    if message.kind == "log_entry_appended" {
                        Self::queue_log_stream_gap(&mut state);
                    }
                    return false;
                }
                state.entries.push_back(Self::queued(message));
            }
            QueueClass::Lossless => {
                if state.entries.len() >= LOSSLESS_HARD_CAP {
                    drop(state);
                    self.close();
                    return true;
                }
                state.entries.push_back(Self::queued(message));
            }
        }
        drop(state);
        self.notify.notify_one();
        false
    }

    /// Issue #5016 AC-14: the dropped append leaves a hole in the live Logs
    /// slice that the receiver cannot see. Queue one gap notice behind the
    /// appends that survived so the client re-reads that slice; a notice that
    /// is still pending already covers every later drop.
    fn queue_log_stream_gap(state: &mut ClientQueueState) {
        if state
            .entries
            .iter()
            .any(|entry| entry.kind == "log_stream_gap")
        {
            return;
        }
        let gap = prepare_outbound(&crate::BackendEvent::LogStreamGap {});
        state.entries.push_back(Self::queued(&gap));
    }

    fn queued(message: &PreparedOutbound) -> QueuedOutbound {
        QueuedOutbound {
            payload: message.payload.clone(),
            source_project: message.source_project.clone(),
            kind: message.kind,
            coalesce_key: message.coalesce_key.clone(),
            terminal_pane: message.terminal_pane.clone(),
            stream_seq: message.stream_seq,
        }
    }

    /// Issue #4095: a streamed chunk whose pane stream position is at or
    /// below a snapshot this queue already holds is reproduced by that
    /// snapshot; delivering it afterwards would re-apply its cursor moves.
    /// SPEC #5016 AC-14: the full Active Work projection and its patch carry
    /// one slice, so in-place coalescing by kind alone could deliver an older
    /// one after a newer one. A full projection supersedes every queued
    /// patch. A patch never stays ahead of a queued full projection: it
    /// leaves its old position and re-enters behind it.
    fn order_projection_family(state: &mut ClientQueueState, kind: &str) {
        const FULL: &str = "active_work_projection";
        const PATCH: &str = "active_work_projection_patch";
        match kind {
            FULL => state.entries.retain(|entry| entry.kind != PATCH),
            PATCH if state.entries.iter().any(|entry| entry.kind == FULL) => {
                state.entries.retain(|entry| entry.kind != PATCH);
            }
            _ => {}
        }
    }

    /// SPEC #5016 AC-14: workspace snapshots also carry runtime status, and
    /// the frontend applies statuses and snapshots in arrival order. A newer
    /// window status therefore re-enters behind everything queued before it
    /// instead of jumping ahead into its predecessor's position. A maintenance
    /// update likewise stays behind a catalog that would clear it as pending.
    fn requeue_latest_state(state: &mut ClientQueueState, message: &PreparedOutbound) {
        if matches!(
            message.kind,
            "terminal_status" | "window_state" | "supported_agent_maintenance"
        ) {
            state.entries.retain(|entry| {
                entry.kind != message.kind || entry.coalesce_key != message.coalesce_key
            });
        }
    }

    fn superseded_by_snapshot(state: &ClientQueueState, message: &PreparedOutbound) -> bool {
        if message.kind != "terminal_output" {
            return false;
        }
        let (Some(pane), Some(seq)) = (&message.terminal_pane, message.stream_seq) else {
            return false;
        };
        state
            .snapshot_stream_seq
            .get(pane)
            .is_some_and(|snapshot_seq| seq <= *snapshot_seq)
    }

    /// Issue #4206: hold back a torn pane's stream. Once a chunk is dropped
    /// under queue pressure the client's screen and the pane's byte stream
    /// have diverged, and every later chunk positions its text against the
    /// state the missing one produced — writing it paints unrelated output
    /// across whatever occupies those cells instead. The pane is re-marked
    /// dirty so the drain loop keeps asking for the snapshot that heals it;
    /// without that a pane whose first repair failed would never recover.
    fn withheld_from_torn_pane(state: &mut ClientQueueState, message: &PreparedOutbound) -> bool {
        let Some(pane) = &message.repair_pane_id else {
            return false;
        };
        if !state.torn_panes.contains(pane) {
            return false;
        }
        state.dropped_lossy += 1;
        state.dirty_panes.insert(pane.clone());
        true
    }

    /// Issue #4206: a snapshot replaces the client's screen wholesale, so it
    /// closes the pane's hole regardless of whether the stream position that
    /// produced it is known.
    fn heal_torn_pane(state: &mut ClientQueueState, message: &PreparedOutbound) {
        if message.kind != "terminal_snapshot" {
            return;
        }
        let Some(pane) = &message.terminal_pane else {
            return;
        };
        state.torn_panes.remove(pane);
        state.dirty_panes.remove(pane);
    }

    /// Issue #4095: remember the snapshot's stream position and drop every
    /// queued chunk of the same pane it already contains — including chunks
    /// queued after an older snapshot whose slot this one is about to reuse.
    fn record_snapshot_position(state: &mut ClientQueueState, message: &PreparedOutbound) {
        if message.kind != "terminal_snapshot" {
            return;
        }
        let (Some(pane), Some(seq)) = (&message.terminal_pane, message.stream_seq) else {
            return;
        };
        let position = state.snapshot_stream_seq.entry(pane.clone()).or_insert(0);
        *position = (*position).max(seq);
        let position = *position;
        state.entries.retain(|entry| {
            !(entry.kind == "terminal_output"
                && entry.terminal_pane.as_deref() == Some(pane.as_str())
                && entry
                    .stream_seq
                    .is_some_and(|chunk_seq| chunk_seq <= position))
        });
    }

    /// Pop the next message without waiting. `None` means the queue is
    /// currently empty (but alive).
    pub fn try_next(&self) -> Option<DrainStep> {
        self.try_next_shared().map(DrainStep::into_owned)
    }

    /// For Developer Mode, just before a taken message goes to the socket.
    fn record_sent(
        &self,
        kind: &'static str,
        target: Option<&str>,
        content: &str,
        wire_bytes: usize,
    ) {
        crate::perf::developer::record_sent(&self.sent, kind, target, content, wire_bytes);
    }

    fn try_next_shared(&self) -> Option<DrainStep<Arc<str>>> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.dead {
            return Some(DrainStep::Closed(state.close_frame));
        }
        let entry = state.entries.pop_front()?;
        let repair_panes = if state.entries.len() < DRAIN_LOW_WATER && !state.dirty_panes.is_empty()
        {
            state.dirty_panes.drain().collect()
        } else {
            Vec::new()
        };
        // Materialization can encode a large patch or wait for another
        // client's shared encoding. Never hold the producer's queue mutex.
        drop(state);
        let payload = Arc::clone(entry.payload.serialized());
        Some(DrainStep::Message {
            payload,
            source_project: entry.source_project,
            kind: entry.kind,
            target: entry.coalesce_key,
            repair_panes,
        })
    }

    /// Wait until a message or the close may be ready, without taking it, for
    /// a single consumer that drains with `try_next`. It may wake spuriously.
    /// Cancel-safe: an enqueue that races the wait keeps its wakeup.
    pub async fn wait_ready(&self) {
        self.notify.notified().await;
    }

    /// Await the next drain step. Cancel-safe: a popped message is returned
    /// synchronously, never lost across an await point.
    pub async fn next(&self) -> DrainStep {
        self.next_shared().await.into_owned()
    }

    async fn next_shared(&self) -> DrainStep<Arc<str>> {
        loop {
            if let Some(step) = self.try_next_shared() {
                return step;
            }
            // Notification keeps one permit when enqueue wins the gap
            // between inspecting the queue and registering the wait.
            self.notify.notified().await;
        }
    }

    fn close(&self) {
        self.close_with_frame(None);
    }

    fn close_with_frame(&self, close_frame: Option<ClientCloseFrame>) {
        self.input_close_requested.store(true, Ordering::Release);
        // Native effects do not hold the client lease across RPC. Closing the
        // registration instead invalidates each input's shared final permit.
        let mut permits = self
            .native_input_permits
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for permit in permits.drain(..).filter_map(|permit| permit.upgrade()) {
            permit.revoke();
        }
        drop(permits);
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.close_frame = close_frame;
        drop(state);
        self.finish_input_close();
    }

    fn finish_input_close(&self) {
        if !self.input_close_requested.load(Ordering::Acquire) {
            return;
        }
        // The GUI's outbound dispatch must never wait for a native input ACK.
        // Its existing queue publishes Closed after the last accepted lease
        // ends; closing immediately refuses every new input lease.
        let mut live = match self.input_liveness.try_write() {
            Ok(live) => live,
            Err(std::sync::TryLockError::Poisoned(error)) => error.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return,
        };
        *live = false;
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .dead = true;
        self.notify.notify_one();
    }

    fn health_stats(&self) -> ClientHubHealthStats {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        ClientHubHealthStats {
            client_count: 0,
            queued_entries: state.entries.len(),
            dirty_panes: state.dirty_panes.len(),
            dropped_lossy: state.dropped_lossy,
            dead_clients: usize::from(state.dead),
        }
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entries
            .len()
    }

    #[cfg(test)]
    fn is_dead(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .dead
    }

    #[cfg(test)]
    fn dropped_lossy(&self) -> u64 {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .dropped_lossy
    }

    /// Test-only convenience mirroring the old mpsc `try_recv`: pop the next
    /// queued payload, ignoring repair bookkeeping.
    #[cfg(any(test, feature = "test-gh-guard"))]
    pub fn try_recv(&self) -> Option<String> {
        match self.try_next()? {
            DrainStep::Message { payload, .. } => Some(payload),
            DrainStep::Closed(_) => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ClientHubHealthStats {
    pub client_count: usize,
    pub queued_entries: usize,
    pub dirty_panes: usize,
    pub dropped_lossy: u64,
    pub dead_clients: usize,
}

#[cfg(test)]
type ClientHubDispatchHook = Arc<dyn Fn() + Send + Sync>;

/// The size each pane has: from the screen that used it last, a browser of the
/// Project or a phone (mobile-remote-access FR-030).
type PaneGrids = HashMap<(gwt_core::repo_hash::ProjectKey, String), PaneGrid>;

#[derive(Clone, Copy)]
struct PaneGrid {
    size: (u16, u16),
    /// A phone used the pane last. A browser that only shows it does not
    /// size it then.
    by_phone: bool,
    at: Instant,
}

/// A pane's screen read before its new size arrived still has the old one.
const FRESH_PANE_GRID: Duration = Duration::from_secs(5);
/// The sizes a terminal may get from outside this computer.
const PANE_COLS: std::ops::RangeInclusive<u16> = 20..=500;
const PANE_ROWS: std::ops::RangeInclusive<u16> = 6..=200;
const MAX_PANE_GRIDS: usize = 1024;
const MAX_LATE_PAGES: usize = 256;

#[derive(Clone, Default)]
pub struct ClientHub {
    clients: Arc<Mutex<HashMap<String, ClientRegistration>>>,
    browser_generation: Arc<AtomicU64>,
    pane_grids: Arc<Mutex<PaneGrids>>,
    /// What the pages heard that a notice may come of. Only the gwt
    /// application collects it.
    notice_signals: Option<Arc<Mutex<crate::notices::NoticeSignals>>>,
    /// The project pages of late, newest last. How something ended still
    /// belongs to the project when the page that asked for it is gone.
    late_pages: Arc<Mutex<VecDeque<(String, gwt_core::repo_hash::ProjectKey)>>>,
    /// gwt is about to end for an update and starts again.
    updating: Arc<tokio::sync::watch::Sender<bool>>,
    #[cfg(test)]
    before_dispatch_enqueue: Arc<Mutex<Option<ClientHubDispatchHook>>>,
}

#[derive(Clone)]
struct ClientRegistration {
    queue: Arc<ClientQueue>,
    receives_broadcasts: bool,
    /// A page a person can look at. A PM operation hears the same broadcasts
    /// but never counts as someone being there.
    browser: bool,
    /// The computer's screens on a phone. It hears its own project alone, and
    /// of that only what [`crate::mobile_screen::for_phone`] lets pass.
    phone_screen: bool,
    scope: ClientScope,
}

impl ClientRegistration {
    fn is_selected(&self, client_id: &str, target: &DispatchTarget) -> bool {
        !self.phone_screen
            && target_selects(target, client_id, self.receives_broadcasts, &self.scope)
    }

    /// Whether an event is meant for this phone's screen: its own project's or
    /// a reply to it. What goes to every page is about the whole computer, and
    /// of that a phone hears what [`crate::mobile_screen::for_every_phone`] says.
    fn shows_on_phone(&self, client_id: &str, target: &DispatchTarget) -> bool {
        self.phone_screen
            && matches!(
                target,
                DispatchTarget::Project(_) | DispatchTarget::Client(_)
            )
            && target_selects(target, client_id, true, &self.scope)
    }

    fn for_phone(
        &self,
        client_id: &str,
        target: &DispatchTarget,
        event: &BackendEvent,
    ) -> Option<BackendEvent> {
        let ClientScope::Project(project) = &self.scope else {
            return None;
        };
        let to_all = self.phone_screen
            && *target == DispatchTarget::All
            && crate::mobile_screen::for_every_phone(event);
        if !to_all && !self.shows_on_phone(client_id, target) {
            return None;
        }
        match crate::mobile_screen::for_phone(event, project) {
            ForPhone::AsIs => Some(event.clone()),
            ForPhone::Own(own) => Some(*own),
            ForPhone::Held => None,
        }
    }
}

/// An immutable registration snapshot, sharing the existing queue lifetime.
/// It cannot authorize mobile input; the Host authority still owns that check.
#[doc(hidden)]
#[derive(Clone)]
pub struct ClientProjectBinding {
    queue: Arc<ClientQueue>,
    scope: ClientScope,
}

impl ClientProjectBinding {
    /// The callback may only perform short local authorization/permit arming;
    /// never retain this lease through an RPC or physical write.
    pub fn with_native_permit<T>(
        &self,
        project: &gwt_core::repo_hash::ProjectKey,
        permit: &Arc<crate::mobile_input_permit::NativeInputPermit>,
        effect: impl FnOnce() -> T,
    ) -> Option<T> {
        self.while_current(project, || {
            let mut permits = self.queue.native_input_permits.lock().ok()?;
            // Pair this check/registration with close's mutex. A concurrent
            // close either precedes registration or revokes the registered gate.
            if self.queue.input_close_requested.load(Ordering::Acquire) {
                return None;
            }
            permits.retain(|permit| permit.strong_count() != 0);
            let weak = Arc::downgrade(permit);
            if !permits.iter().any(|existing| existing.ptr_eq(&weak)) {
                permits.push(weak);
            }
            Some(effect())
        })?
    }

    pub fn while_current<T>(
        &self,
        project: &gwt_core::repo_hash::ProjectKey,
        effect: impl FnOnce() -> T,
    ) -> Option<T> {
        let live = self.queue.input_liveness.read().ok()?;
        let is_live = *live;
        struct Lease<'a> {
            queue: &'a ClientQueue,
            live: Option<std::sync::RwLockReadGuard<'a, bool>>,
        }
        impl Drop for Lease<'_> {
            fn drop(&mut self) {
                self.live.take();
                self.queue.finish_input_close();
            }
        }
        let _lease = Lease {
            queue: &self.queue,
            live: Some(live),
        };
        if !is_live
            || self.queue.input_close_requested.load(Ordering::Acquire)
            || !matches!(&self.scope, ClientScope::Project(key) if key == project)
        {
            return None;
        }
        Some(effect())
    }
}

fn target_selects(
    target: &DispatchTarget,
    client_id: &str,
    receives_broadcasts: bool,
    scope: &ClientScope,
) -> bool {
    match target {
        DispatchTarget::All => receives_broadcasts,
        DispatchTarget::Hub => receives_broadcasts && *scope == ClientScope::Hub,
        DispatchTarget::Project(key) => {
            receives_broadcasts
                && matches!(scope, ClientScope::Project(client_key) if client_key == key)
        }
        DispatchTarget::Client(id) => id == client_id,
    }
}

impl ClientHub {
    /// Connected phones hear it, as they lose their connection by it
    /// (mobile-remote-access FR-064).
    pub fn set_updating(&self, updating: bool) {
        self.updating.send_replace(updating);
    }

    pub(crate) fn updating(&self) -> tokio::sync::watch::Receiver<bool> {
        self.updating.subscribe()
    }

    #[doc(hidden)]
    pub fn capture_project_binding(&self, client_id: &str) -> Option<ClientProjectBinding> {
        let clients = self.clients.lock().ok()?;
        let registration = clients.get(client_id)?;
        Some(ClientProjectBinding {
            queue: registration.queue.clone(),
            scope: registration.scope.clone(),
        })
    }
    #[cfg(test)]
    fn set_before_dispatch_enqueue_hook(&self, hook: ClientHubDispatchHook) {
        *self
            .before_dispatch_enqueue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(hook);
    }

    #[cfg(any(test, feature = "test-gh-guard"))]
    pub fn register(&self, client_id: String) -> Arc<ClientQueue> {
        self.register_scoped(client_id, ClientScope::Hub)
    }

    pub fn register_scoped(&self, client_id: String, scope: ClientScope) -> Arc<ClientQueue> {
        self.register_with_broadcasts(client_id, true, true, scope)
    }

    /// A connection for one PM operation (Issue #7518): it is answered like a
    /// browser of that scope without being one.
    pub fn register_operation(&self, client_id: String, scope: ClientScope) -> Arc<ClientQueue> {
        self.register_with_broadcasts(client_id, true, false, scope)
    }

    /// The screens of one project on a paired phone. Like the phone itself it
    /// never counts as an open page.
    pub fn register_phone_screen(
        &self,
        client_id: String,
        project: gwt_core::repo_hash::ProjectKey,
    ) -> Arc<ClientQueue> {
        // In one step: an event between two would pass as a page's own.
        self.register_client(client_id, true, false, true, ClientScope::Project(project))
    }

    /// Remember the size a Project browser sent for one of its panes. While a
    /// phone used the pane last, the browser gets the phone's size instead.
    pub fn record_pane_grid(
        &self,
        client_id: &str,
        pane: &str,
        cols: u16,
        rows: u16,
    ) -> Result<(), (u16, u16)> {
        let Some(ClientScope::Project(project)) = self.scope(client_id) else {
            return Ok(());
        };
        let before = self.change_pane_grid(&project, pane, |known| {
            (!known.is_some_and(|grid| grid.by_phone)).then_some(((cols, rows), false))
        });
        if let Some(phone) = before.filter(|grid| grid.by_phone).map(|grid| grid.size) {
            self.dispatch(vec![OutboundEvent::reply(
                client_id,
                BackendEvent::TerminalPhoneGrid {
                    id: pane.to_owned(),
                    grid: Some(phone),
                },
            )]);
            return Err(phone);
        }
        Ok(())
    }

    /// A person uses this pane in a browser again. False when no phone had it.
    pub fn release_phone_grid(&self, client_id: &str, pane: &str) -> bool {
        let Some(ClientScope::Project(project)) = self.scope(client_id) else {
            return false;
        };
        let before = self.change_pane_grid(&project, pane, |known| {
            known
                .filter(|grid| grid.by_phone)
                .map(|grid| (grid.size, false))
        });
        let released = before.is_some_and(|grid| grid.by_phone);
        if released {
            self.tell_phone_grid(&project, pane, None);
        }
        released
    }

    fn tell_phone_grid(
        &self,
        project: &gwt_core::repo_hash::ProjectKey,
        pane: &str,
        grid: Option<(u16, u16)>,
    ) {
        self.dispatch(vec![OutboundEvent::project(
            project.clone(),
            BackendEvent::TerminalPhoneGrid {
                id: pane.to_owned(),
                grid,
            },
        )]);
    }

    /// A closed pane's id is given to a later one, which starts afresh.
    fn forget_closed_panes(
        &self,
        project: &gwt_core::repo_hash::ProjectKey,
        workspace: &crate::AppStateView,
    ) {
        self.pane_grids
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .retain(|(owner, pane), _| {
                owner != project
                    || workspace
                        .tabs
                        .iter()
                        .any(|tab| tab.workspace.windows.iter().any(|open| open.id == *pane))
            });
    }

    /// A phone uses this pane now: it gets the phone's size, and the browsers
    /// that show it follow. `None` when the phone has it at that size already.
    pub fn take_pane_grid(
        &self,
        project: &gwt_core::repo_hash::ProjectKey,
        pane: &str,
        cols: u16,
        rows: u16,
    ) -> Option<(u16, u16)> {
        let size = (
            cols.clamp(*PANE_COLS.start(), *PANE_COLS.end()),
            rows.clamp(*PANE_ROWS.start(), *PANE_ROWS.end()),
        );
        let same = |grid: PaneGrid| grid.by_phone && grid.size == size;
        let before = self.change_pane_grid(project, pane, |known| {
            (!known.is_some_and(same)).then_some((size, true))
        });
        if before.is_some_and(same) {
            return None;
        }
        self.tell_phone_grid(project, pane, Some(size));
        Some(size)
    }

    /// Remember the size a pane has. Its owner tells it with each screen, so
    /// that a pane no browser has shown yet has one too.
    pub fn learn_pane_grid(
        &self,
        project: &gwt_core::repo_hash::ProjectKey,
        pane: &str,
        cols: u16,
        rows: u16,
    ) {
        let stands =
            |grid: PaneGrid| grid.size == (cols, rows) || grid.at.elapsed() < FRESH_PANE_GRID;
        let mut ended = false;
        self.change_pane_grid(project, pane, |known| {
            if known.is_some_and(stands) {
                return None;
            }
            ended = known.is_some_and(|grid| grid.by_phone);
            Some(((cols, rows), false))
        });
        if ended {
            self.tell_phone_grid(project, pane, None);
        }
    }

    /// Give a pane the size and the user that `change` says, if any, and tell
    /// what it had. Both in one go: a phone and a browser may ask at once.
    fn change_pane_grid(
        &self,
        project: &gwt_core::repo_hash::ProjectKey,
        pane: &str,
        change: impl FnOnce(Option<PaneGrid>) -> Option<((u16, u16), bool)>,
    ) -> Option<PaneGrid> {
        let mut grids = self
            .pane_grids
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let known = grids.get(&(project.clone(), pane.to_owned())).copied();
        let Some((size, by_phone)) = change(known) else {
            return known;
        };
        // Closed panes leave entries behind; a lost one only means the default.
        if grids.len() >= MAX_PANE_GRIDS {
            grids.retain(|_, grid| grid.by_phone);
        }
        grids.insert(
            (project.clone(), pane.to_owned()),
            PaneGrid {
                size,
                by_phone,
                at: Instant::now(),
            },
        );
        known
    }

    pub fn pane_grid(
        &self,
        project: &gwt_core::repo_hash::ProjectKey,
        pane: &str,
    ) -> Option<(u16, u16)> {
        self.pane_grids
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(&(project.clone(), pane.to_owned()))
            .map(|grid| grid.size)
    }

    pub fn scope(&self, client_id: &str) -> Option<ClientScope> {
        self.clients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(client_id)
            .map(|registration| registration.scope.clone())
    }

    /// Only browser views bound to this Project participate in notification delivery.
    pub fn project_browser_client_ids(&self, key: &gwt_core::repo_hash::ProjectKey) -> Vec<String> {
        self.clients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|(_, client)| {
                client.browser
                    && matches!(&client.scope, ClientScope::Project(project) if project == key)
            })
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// Whether any page of gwt is open. Each page also connects without a project.
    pub fn has_browser_clients(&self) -> bool {
        self.clients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .any(|client| client.browser)
    }

    pub fn has_project_browser_clients(&self, key: &gwt_core::repo_hash::ProjectKey) -> bool {
        self.clients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .any(|client| {
                client.browser
                    && matches!(&client.scope, ClientScope::Project(project) if project == key)
            })
    }

    fn register_pane(&self, client_id: String) -> Arc<ClientQueue> {
        self.register_with_broadcasts(client_id, false, false, ClientScope::Hub)
    }

    /// The project a page shows. Home and a PM operation show none.
    fn project_of_page(&self, client_id: &str) -> Option<gwt_core::repo_hash::ProjectKey> {
        let clients = self
            .clients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(page) = clients.get(client_id) {
            return match &page.scope {
                ClientScope::Project(key) if page.browser => Some(key.clone()),
                _ => None,
            };
        }
        drop(clients);
        self.late_pages
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .rev()
            .find(|(id, _)| id == client_id)
            .map(|(_, key)| key.clone())
    }

    fn remember_page(&self, client_id: &str, key: &gwt_core::repo_hash::ProjectKey) {
        let mut pages = self
            .late_pages
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if pages.len() >= MAX_LATE_PAGES {
            pages.pop_front();
        }
        pages.push_back((client_id.to_owned(), key.clone()));
    }

    fn register_with_broadcasts(
        &self,
        client_id: String,
        receives_broadcasts: bool,
        browser: bool,
        scope: ClientScope,
    ) -> Arc<ClientQueue> {
        self.register_client(client_id, receives_broadcasts, browser, false, scope)
    }

    fn register_client(
        &self,
        client_id: String,
        receives_broadcasts: bool,
        browser: bool,
        phone_screen: bool,
        scope: ClientScope,
    ) -> Arc<ClientQueue> {
        let queue = Arc::new(ClientQueue::default());
        if let (true, true, ClientScope::Project(key)) =
            (browser, self.notice_signals.is_some(), &scope)
        {
            self.remember_page(&client_id, key);
        }
        if browser {
            self.browser_generation.fetch_add(1, Ordering::Relaxed);
        }
        let previous = self
            .clients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                client_id,
                ClientRegistration {
                    queue: queue.clone(),
                    receives_broadcasts,
                    browser,
                    phone_screen,
                    scope,
                },
            );
        if let Some(previous) = previous {
            previous.queue.close();
        }
        queue
    }

    pub fn unregister(&self, client_id: &str) {
        self.unregister_with_close_frame(client_id, None);
    }

    pub fn unregister_with_close_frame(
        &self,
        client_id: &str,
        close_frame: Option<ClientCloseFrame>,
    ) {
        let removed = self
            .clients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(client_id);
        if let Some(registration) = removed {
            registration.queue.close_with_frame(close_frame);
        }
    }

    /// SPEC-2970 FR-007: whether any GUI client is currently connected. The
    /// usage poller skips work entirely when no one is watching.
    pub fn has_clients(&self) -> bool {
        !self
            .clients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty()
    }

    /// Transient lifetime ignores agent pane sockets and remembers a browser
    /// even when its entire connection occurs between monitor polls.
    pub fn browser_session_state(&self) -> (u64, bool) {
        let connected = self
            .clients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .any(|client| client.browser);
        (self.browser_generation.load(Ordering::Relaxed), connected)
    }

    /// The Hub and each project that a browser window shows now, once each.
    pub fn browser_scopes(&self) -> Vec<ClientScope> {
        let mut scopes = Vec::new();
        for client in self
            .clients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
        {
            if client.receives_broadcasts && !scopes.contains(&client.scope) {
                scopes.push(client.scope.clone());
            }
        }
        scopes
    }

    /// SPEC-3107: lightweight queue pressure snapshot for runtime health.
    /// The registry lock is held only long enough to clone queue handles; each
    /// queue is sampled under its own mutex.
    pub fn health_stats(&self) -> ClientHubHealthStats {
        let snapshot: Vec<Arc<ClientQueue>> = {
            let clients = self
                .clients
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            clients
                .values()
                .map(|registration| registration.queue.clone())
                .collect()
        };

        let mut stats = ClientHubHealthStats {
            client_count: snapshot.len(),
            ..ClientHubHealthStats::default()
        };
        for queue in snapshot {
            let queue_stats = queue.health_stats();
            stats.queued_entries += queue_stats.queued_entries;
            stats.dirty_panes += queue_stats.dirty_panes;
            stats.dropped_lossy += queue_stats.dropped_lossy;
            stats.dead_clients += queue_stats.dead_clients;
        }
        stats
    }

    /// Starts keeping what [`Self::take_notice_signals`] hands over.
    pub fn collecting_notice_signals(mut self) -> Self {
        self.notice_signals.get_or_insert_default();
        self
    }

    pub fn take_notice_signals(&self) -> Vec<crate::notices::NoticeSignal> {
        self.notice_signals
            .as_ref()
            .map_or_else(Vec::new, |signals| {
                signals
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take()
            })
    }

    pub fn dispatch(&self, events: Vec<OutboundEvent>) {
        // The event loop asks several times for each thing that happens, mostly
        // with nothing to send (Issue #8121).
        if events.is_empty() {
            return;
        }
        // Snapshot queue handles under a short-lived lock so serialization
        // and per-client enqueue work happen outside the registry mutex. This
        // keeps register/unregister responsive even when the broadcast batch
        // is large or one client is slow to drain its queue.
        let snapshot: Vec<(String, ClientRegistration)> = {
            let clients = self
                .clients
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            clients
                .iter()
                .map(|(id, registration)| (id.clone(), registration.clone()))
                .collect()
        };

        // The test barrier intentionally sits after the registry snapshot
        // guard is dropped and before serialization or per-client enqueue.
        // This makes the lock boundary observable without relying on a
        // scheduler-sensitive latency assertion.
        #[cfg(test)]
        if let Some(hook) = self
            .before_dispatch_enqueue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            hook();
        }

        let mut dead_clients: Vec<String> = Vec::new();
        for outbound in events {
            let target = outbound.target.clone();
            if let (DispatchTarget::Project(project), BackendEvent::WorkspaceState { workspace }) =
                (&target, &outbound.event)
            {
                self.forget_closed_panes(project, workspace);
            }
            let client_id = match &target {
                DispatchTarget::Client(id) => Some(id.as_str()),
                _ => None,
            };
            let knowledge_load = match &outbound.event {
                BackendEvent::KnowledgeEntries { id, request_id, .. } => Some((
                    id.clone(),
                    *request_id,
                    Instant::now(),
                    outbound.knowledge_load_timing,
                )),
                _ => None,
            };
            if let Some((window_id, request_id, started, Some(timing))) = &knowledge_load {
                let elapsed_ms = started.duration_since(timing.queued_at).as_secs_f64() * 1000.0;
                tracing::info!(target: "gwt::knowledge_load", stage = "dispatch_wait", status = "completed",
                    %window_id, ?request_id, client_id, elapsed_ms,
                    duration_ms = started.duration_since(timing.dispatch_enqueued_at).as_secs_f64() * 1000.0,
                    deadline_exceeded_stage = (elapsed_ms >= 60_000.0).then_some("dispatch_wait"),
                    "Issue cache response dispatch queue wait");
            }
            if let Some(signals) = &self.notice_signals {
                if let Some(signal) =
                    crate::notices::NoticeSignal::of(&target, &outbound.event, |id| {
                        self.project_of_page(id)
                    })
                {
                    signals
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push(signal);
                }
            }
            crate::error_report::queue_backend_event_with_origin(
                &outbound.event,
                outbound.error_origin.as_ref(),
            );
            for (client_id, phone) in &snapshot {
                let Some(shown) = phone.for_phone(client_id, &target, &outbound.event) else {
                    continue;
                };
                let shown = prepare_owned_outbound(OutboundEvent {
                    target: target.clone(),
                    event: shown,
                    knowledge_wire_metadata: outbound.knowledge_wire_metadata.clone(),
                    terminal_stream_seq: None,
                    terminal_project: None,
                    error_origin: None,
                    knowledge_load_timing: None,
                });
                if phone.queue.enqueue(&shown) {
                    dead_clients.push(client_id.clone());
                }
            }
            let prepared = prepare_owned_outbound(outbound);
            for (client_id, client) in &snapshot {
                if client.is_selected(client_id, &target) && client.queue.enqueue(&prepared) {
                    dead_clients.push(client_id.clone());
                }
            }
            if let Some((window_id, request_id, started, timing)) = knowledge_load {
                let elapsed_ms =
                    timing.map(|timing| timing.queued_at.elapsed().as_secs_f64() * 1000.0);
                tracing::info!(target: "gwt::knowledge_load", stage = "send", status = "completed",
                    %window_id, ?request_id, client_id, elapsed_ms,
                    duration_ms = started.elapsed().as_secs_f64() * 1000.0,
                    deadline_exceeded_stage = elapsed_ms.filter(|elapsed| *elapsed >= 60_000.0).map(|_| "send"),
                    boundary = "serialize_and_socket_queue", "Issue cache response queued");
            }
        }

        if !dead_clients.is_empty() {
            dead_clients.sort();
            dead_clients.dedup();
            // SPEC-2359 W-17 (FR-395): queue pressure alone no longer
            // disconnects a client — only the lossless hard cap does, as the
            // last resort for a client that stopped draining entirely.
            tracing::warn!(
                target: "crate::client_hub",
                lossless_hard_cap = LOSSLESS_HARD_CAP,
                dead_client_count = dead_clients.len(),
                dead_clients = ?dead_clients,
                "disconnecting websocket clients stuck past the lossless hard cap; reconnect will replay latest state"
            );
            let removed: Vec<_> = {
                let mut clients = self
                    .clients
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                dead_clients
                    .into_iter()
                    .filter_map(|id| clients.remove(&id))
                    .collect()
            };
            for registration in removed {
                registration.queue.close();
            }
        }
    }

    /// Issue #3777: enqueue a background-serialized Active Work snapshot
    /// without reserializing its large Work/event graph on the tao thread.
    pub fn dispatch_prepared_active_work(
        &self,
        kind: PreparedActiveWorkKind,
        payload: Arc<str>,
        target: DispatchTarget,
    ) {
        let snapshot: Vec<(String, ClientRegistration)> = {
            let clients = self
                .clients
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            clients
                .iter()
                .map(|(id, registration)| (id.clone(), registration.clone()))
                .collect()
        };
        let kind = kind.event_kind();
        let prepared = PreparedOutbound {
            payload: SharedOutboundPayload::Serialized(payload),
            source_project: None,
            kind,
            coalesce_key: None,
            repair_pane_id: None,
            class: queue_class_for_kind(kind),
            // Not a PTY event: it belongs to no terminal pane and carries no
            // position in a pane's output stream (Issue #4095).
            terminal_pane: None,
            stream_seq: None,
        };
        let mut dead_clients = Vec::new();
        for (client_id, client) in snapshot {
            // A phone's screen gets this project's list of work as a page does.
            let selected = client.is_selected(&client_id, &target)
                || client.shows_on_phone(&client_id, &target);
            if selected && client.queue.enqueue(&prepared) {
                dead_clients.push(client_id);
            }
        }
        if !dead_clients.is_empty() {
            let removed: Vec<_> = {
                let mut clients = self
                    .clients
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                dead_clients
                    .into_iter()
                    .filter_map(|id| clients.remove(&id))
                    .collect()
            };
            for registration in removed {
                registration.queue.close();
            }
        }
    }
}

pub fn agent_router(state: TransportState, access_log: AccessLogSink) -> Router {
    Router::new()
        .route("/internal/hook-live", post(hook_live_handler))
        .route("/internal/pane-ws", get(agent_pane_websocket_handler))
        .route("/internal/host-contract", post(host_contract_handler))
        .route(
            "/internal/execution-binding-probe",
            post(execution_binding_probe_handler),
        )
        .route(
            "/internal/execution-continuation",
            post(execution_continuation_handler),
        )
        .route(
            "/internal/execution-adoption",
            post(execution_adoption_handler),
        )
        .route("/internal/workspace-update", post(workspace_update_handler))
        .route("/internal/workspace-reopen", post(workspace_reopen_handler))
        .route(
            "/internal/workspace-close-proof-repair",
            post(workspace_close_proof_repair_handler),
        )
        .route(
            "/internal/work-materialization-probe",
            post(work_materialization_probe_handler),
        )
        .route(
            "/internal/work-terminalization",
            post(work_terminalization_handler),
        )
        .route(
            "/internal/build-abort-terminalization",
            post(build_abort_terminalization_handler),
        )
        .with_state(state)
        .layer(middleware::from_fn_with_state(
            AccessLogPolicy::agent(access_log),
            access_log_middleware,
        ))
}

pub fn agent_bridge_bind_ip() -> IpAddr {
    // Docker Desktop and Podman Machine proxy their host aliases to host
    // loopback. Native Linux host-gateway aliases target a bridge interface,
    // so this wildcard bind is intentional and applies only to the
    // capability-only router protected by an opaque two-UUID bearer; browser
    // routes stay on the independently configured listener.
    if cfg!(target_os = "linux") {
        IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED)
    } else {
        IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)
    }
}

/// SPEC-1942 FR-098: access log middleware. Captures every HTTP request (and
/// the start of every WebSocket upgrade — the upgrade returns a `101 Switching
/// Protocols` response which is exactly what we record) into both
/// `tracing::info!(target: "gwt_access", ...)` and an in-memory sink for tests.
///
/// `/healthz` is demoted to `tracing::debug!` so periodic health probes do not
/// dominate the stderr stream when the operator wants to spot real LAN access.
/// Successful `/internal/hook-live` posts are internal hook-forwarding traffic
/// and are omitted entirely; failures remain visible for diagnosis.
pub async fn access_log_middleware(
    State(policy): State<AccessLogPolicy>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Request,
    next: Next,
) -> Response {
    let method = request.method().to_string();
    let path = request.uri().path().to_string();
    let user_agent = policy.record_user_agent.then(|| {
        request
            .headers()
            .get(USER_AGENT)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string)
    });
    let user_agent = user_agent.flatten();

    let started = Instant::now();
    let response = if path == "/internal/work-materialization-probe" {
        // The access record below exists only after a reply. Keep entry and
        // progress observable even when a probe never produces that reply.
        let span = tracing::info_span!(
            target: "gwt.work_materialization_probe",
            "work_materialization_probe",
            request_id = %Uuid::new_v4()
        );
        async {
            tracing::info!(target: "gwt.work_materialization_probe", stage = "request");
            let response = next.run(request).await;
            tracing::info!(
                target: "gwt.work_materialization_probe",
                stage = "reply",
                status = response.status().as_u16(),
                elapsed_ms = started.elapsed().as_millis() as u64,
            );
            response
        }
        .instrument(span)
        .await
    } else {
        next.run(request).await
    };
    let elapsed_ms = started.elapsed().as_millis() as u64;
    let status = response.status().as_u16();

    let record = AccessLogRecord {
        method,
        path,
        status,
        peer: Some(peer.to_string()),
        user_agent,
        elapsed_ms,
    };

    if should_drop_access_log_record(&record) {
        return response;
    }

    if record.path == "/healthz" {
        tracing::debug!(
            target: "gwt_access",
            method = %record.method,
            path = %record.path,
            status,
            peer = %peer,
            user_agent = ?record.user_agent,
            elapsed_ms,
            "healthz probe"
        );
    } else {
        tracing::info!(
            target: "gwt_access",
            method = %record.method,
            path = %record.path,
            status,
            peer = %peer,
            user_agent = ?record.user_agent,
            elapsed_ms,
            "embedded server access"
        );
    }
    policy.sink.record(record);

    response
}

fn should_drop_access_log_record(record: &AccessLogRecord) -> bool {
    record.method == "POST" && record.path == "/internal/hook-live" && record.status == 204
}

async fn agent_pane_websocket_handler(
    headers: HeaderMap,
    ws: WebSocketUpgrade,
    State(state): State<TransportState>,
) -> Response {
    let Some(grant) = agent_capability_grant(&headers, &state) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    // Issue #3667: no durable-authority check at connect. The transport
    // carries observation for every authenticated capability — including a
    // settled session whose durable binding is no longer current, which must
    // not hold less authority than a session that never had a binding.
    // Producing mutation is re-checked per request by the in-session durable
    // fence below and again at runtime dispatch.
    ws.on_upgrade(move |socket| agent_pane_client_session(socket, state, grant))
}

async fn hook_live_handler(
    headers: HeaderMap,
    State(state): State<TransportState>,
    Json(mut event): Json<RuntimeHookEvent>,
) -> StatusCode {
    let received_at = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_millis();
    let source_event = match event.source_event.as_deref() {
        Some(
            source @ ("SessionStart" | "UserPromptSubmit" | "PreToolUse" | "PostToolUse" | "Stop"
            | "SubagentStart" | "SubagentStop" | "Notification" | "PermissionRequest"),
        ) => source,
        None => "none",
        _ => "other",
    };
    let Some(grant) = agent_capability_grant(&headers, &state) else {
        crate::launch_trace::hook(
            event.gwt_session_id.as_deref(),
            source_event,
            "invalid_grant",
            &received_at,
        );
        return StatusCode::UNAUTHORIZED;
    };
    let principal = grant.principal();
    if event.gwt_session_id.as_deref() != Some(principal.session_id()) {
        crate::launch_trace::hook(
            Some(principal.session_id()),
            source_event,
            "session_mismatch",
            &received_at,
        );
        tracing::warn!(
            target: "gwt_security",
            "hook-live session claim did not match the authenticated agent capability"
        );
        return StatusCode::UNAUTHORIZED;
    }

    // The payload is observational data, not routing authority. Docker agents
    // may report an in-container cwd, so dispatch uses the server-side scope.
    event.gwt_session_id = Some(principal.session_id().to_string());
    event.project_root = Some(
        principal
            .canonical_project_root()
            .to_string_lossy()
            .into_owned(),
    );
    crate::launch_trace::hook(
        Some(principal.session_id()),
        source_event,
        "authenticated",
        &received_at,
    );
    let occurred_at =
        if gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(&event.occurred_at).is_ok() {
            event.occurred_at.as_str()
        } else {
            "invalid"
        };
    tracing::info!(
        target: "gwt.hook.delivery",
        stage = "receipt",
        outcome = "authenticated",
        gwt_session_id = principal.session_id(),
        source_event,
        occurred_at,
        "runtime hook delivery"
    );
    #[cfg(any(test, feature = "test-gh-guard"))]
    {
        let captured = grant.clone();
        if tokio::task::spawn_blocking(move || {
            crate::project_runtime::agent_frontend::run_owner_agent_dispatch_test_hook(
                &captured,
                crate::project_runtime::agent_frontend::OwnerAgentDispatchTestStage::BeforeHookDispatch,
            );
        })
        .await
        .is_err()
        {
            return StatusCode::INTERNAL_SERVER_ERROR;
        }
    }
    state.send(TransportEvent::AuthenticatedRuntimeHook { grant, event });
    StatusCode::NO_CONTENT
}

async fn workspace_update_handler(
    headers: HeaderMap,
    State(state): State<TransportState>,
    Json(request): Json<AgentWorkspaceUpdateRequest>,
) -> Response {
    let Some(principal) = agent_capability_principal(&headers, &state) else {
        return workspace_update_error_response(
            StatusCode::UNAUTHORIZED,
            AgentWorkspaceUpdateError::new(
                AgentWorkspaceUpdateErrorCode::InvalidRequest,
                "agent capability is missing or invalid".to_string(),
            ),
        );
    };

    let Some(execution_binding) = principal.active_execution_binding().cloned() else {
        return execution_binding_error_response(
            "workspace_update_requires_active_execution_authority",
        );
    };
    let operation_id = match headers.get(crate::workspace_update_receipt::OPERATION_HEADER) {
        Some(value) => match value
            .to_str()
            .ok()
            .filter(|id| crate::workspace_update_receipt::validate_operation_id(id).is_ok())
        {
            Some(id) => Some(id.to_string()),
            None => {
                return workspace_update_error_response(
                    StatusCode::BAD_REQUEST,
                    AgentWorkspaceUpdateError::new(
                        AgentWorkspaceUpdateErrorCode::InvalidRequest,
                        "invalid workspace operation_id",
                    ),
                )
            }
        },
        None => None,
    };
    let project_root = principal.canonical_project_root().to_path_buf();
    let session_id = principal.session_id().to_string();
    let mutation_project_root = project_root.clone();
    let result = tokio::task::spawn_blocking(move || {
        // Issue #8111 AC-1: `gwtd:workspace.update` is measured in the gwtd
        // process; the Host records how much of it was this mutation and how
        // much of the mutation was Work projection I/O.
        let started = std::time::Instant::now();
        let projection_io = crate::perf::ProjectionIoPhases::for_host_operation("workspace.update");
        let result = crate::apply_bound_authenticated_workspace_update_with_operation_id(
            &mutation_project_root,
            &session_id,
            &execution_binding,
            request,
            operation_id.as_deref(),
        );
        drop(projection_io);
        crate::perf::record_operation_phase("workspace.update", "host_apply", started.elapsed());
        result
    })
    .await;

    match result {
        Ok(Ok(receipt)) => {
            state.send(TransportEvent::WorkspaceProjectionChanged { project_root });
            Json(receipt).into_response()
        }
        Ok(Err(error)) => {
            let status = workspace_update_error_status(error.code);
            workspace_update_error_response(status, error)
        }
        Err(_) => workspace_update_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            AgentWorkspaceUpdateError::new(
                AgentWorkspaceUpdateErrorCode::Internal,
                "Host workspace mutation task failed before a response was produced".to_string(),
            ),
        ),
    }
}

async fn workspace_reopen_handler(
    headers: HeaderMap,
    State(state): State<TransportState>,
    Json(request): Json<AgentWorkspaceReopenRequest>,
) -> Response {
    let Some(principal) = agent_capability_principal(&headers, &state) else {
        return workspace_update_error_response(
            StatusCode::UNAUTHORIZED,
            AgentWorkspaceUpdateError::new(
                AgentWorkspaceUpdateErrorCode::InvalidRequest,
                "agent capability is missing or invalid",
            ),
        );
    };
    let Some(execution_binding) = principal.active_execution_binding().cloned() else {
        return execution_binding_error_response(
            "workspace_reopen_requires_active_execution_authority",
        );
    };
    let project_root = principal.canonical_project_root().to_path_buf();
    let session_id = principal.session_id().to_string();
    let mutation_project_root = project_root.clone();
    let result = tokio::task::spawn_blocking(move || {
        crate::cli::execution_state::with_current_active_execution_binding_lease(
            &gwt_core::paths::gwt_sessions_dir(),
            &execution_binding,
            || {
                crate::apply_bound_authenticated_workspace_reopen(
                    &mutation_project_root,
                    &session_id,
                    &execution_binding,
                    request,
                )
            },
        )
        .map_err(|_| {
            AgentWorkspaceUpdateError::new(
                AgentWorkspaceUpdateErrorCode::ExecutionBindingMismatch,
                "workspace reopen authority lease is unavailable",
            )
        })?
        .ok_or_else(|| {
            AgentWorkspaceUpdateError::new(
                AgentWorkspaceUpdateErrorCode::ExecutionBindingMismatch,
                "workspace reopen authority changed before mutation",
            )
        })?
    })
    .await;
    match result {
        Ok(Ok(receipt)) => {
            state.send(TransportEvent::WorkspaceProjectionChanged { project_root });
            Json(receipt).into_response()
        }
        Ok(Err(error)) => {
            let status = workspace_update_error_status(error.code);
            workspace_update_error_response(status, error)
        }
        Err(_) => workspace_update_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            AgentWorkspaceUpdateError::new(
                AgentWorkspaceUpdateErrorCode::Internal,
                "Host workspace reopen task failed before a response was produced",
            ),
        ),
    }
}

async fn workspace_close_proof_repair_handler(
    headers: HeaderMap,
    State(state): State<TransportState>,
    Json(request): Json<AgentWorkspaceCloseProofRepairRequest>,
) -> Response {
    let Some(principal) = agent_capability_principal(&headers, &state) else {
        return workspace_update_error_response(
            StatusCode::UNAUTHORIZED,
            AgentWorkspaceUpdateError::new(
                AgentWorkspaceUpdateErrorCode::InvalidRequest,
                "agent capability is missing or invalid",
            ),
        );
    };
    let Some(execution_binding) = principal.active_execution_binding().cloned() else {
        return execution_binding_error_response(
            "close_proof_repair_requires_active_execution_authority",
        );
    };
    let project_root = principal.canonical_project_root().to_path_buf();
    let session_id = principal.session_id().to_string();
    let mutation_project_root = project_root.clone();
    let result = tokio::task::spawn_blocking(move || {
        crate::cli::execution_state::with_current_active_execution_binding_lease(
            &gwt_core::paths::gwt_sessions_dir(),
            &execution_binding,
            || {
                crate::apply_bound_authenticated_workspace_close_proof_repair(
                    &mutation_project_root,
                    &session_id,
                    &execution_binding,
                    request,
                )
            },
        )
        .map_err(|_| {
            AgentWorkspaceUpdateError::new(
                AgentWorkspaceUpdateErrorCode::ExecutionBindingMismatch,
                "close proof repair authority lease is unavailable",
            )
        })?
        .ok_or_else(|| {
            AgentWorkspaceUpdateError::new(
                AgentWorkspaceUpdateErrorCode::ExecutionBindingMismatch,
                "close proof repair authority changed before mutation",
            )
        })?
    })
    .await;
    match result {
        Ok(Ok(receipt)) => {
            state.send(TransportEvent::WorkspaceProjectionChanged { project_root });
            Json(receipt).into_response()
        }
        Ok(Err(error)) => {
            let status = workspace_update_error_status(error.code);
            workspace_update_error_response(status, error)
        }
        Err(_) => workspace_update_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            AgentWorkspaceUpdateError::new(
                AgentWorkspaceUpdateErrorCode::Internal,
                "Host close proof repair task failed before a response was produced",
            ),
        ),
    }
}

async fn work_terminalization_handler(
    headers: HeaderMap,
    State(state): State<TransportState>,
    Json(request): Json<AgentWorkTerminalizationRequest>,
) -> Response {
    let Some(principal) = agent_capability_principal(&headers, &state) else {
        return workspace_update_error_response(
            StatusCode::UNAUTHORIZED,
            AgentWorkspaceUpdateError::new(
                AgentWorkspaceUpdateErrorCode::InvalidRequest,
                "agent capability is missing or invalid".to_string(),
            ),
        );
    };

    let Some(execution_binding) = principal.active_execution_binding().cloned() else {
        return execution_binding_error_response(
            "work_terminalization_requires_active_execution_authority",
        );
    };
    let project_root = principal.canonical_project_root().to_path_buf();
    let session_id = principal.session_id().to_string();
    let mutation_project_root = project_root.clone();
    let result = tokio::task::spawn_blocking(move || {
        crate::apply_bound_authenticated_work_terminalization(
            &mutation_project_root,
            &session_id,
            &execution_binding,
            request,
        )
    })
    .await;

    match result {
        Ok(Ok(receipt)) => {
            state.send(TransportEvent::WorkspaceProjectionChanged { project_root });
            Json(receipt).into_response()
        }
        Ok(Err(error)) => {
            let status = workspace_update_error_status(error.code);
            workspace_update_error_response(status, error)
        }
        Err(_) => workspace_update_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            AgentWorkspaceUpdateError::new(
                AgentWorkspaceUpdateErrorCode::Internal,
                "Host Work terminalization task failed before a response was produced".to_string(),
            ),
        ),
    }
}

async fn build_abort_terminalization_handler(
    headers: HeaderMap,
    State(state): State<TransportState>,
    Json(request): Json<AgentBuildAbortTerminalizationRequest>,
) -> Response {
    let Some(principal) = agent_capability_principal(&headers, &state) else {
        return workspace_update_error_response(
            StatusCode::UNAUTHORIZED,
            AgentWorkspaceUpdateError::new(
                AgentWorkspaceUpdateErrorCode::InvalidRequest,
                "agent capability is missing or invalid".to_string(),
            ),
        );
    };

    let Some(execution_binding) = principal.active_execution_binding().cloned() else {
        return execution_binding_error_response(
            "build_abort_terminalization_requires_bound_execution_authority",
        );
    };
    let project_root = principal.canonical_project_root().to_path_buf();
    let session_id = principal.session_id().to_string();
    let mutation_project_root = project_root.clone();
    let result = tokio::task::spawn_blocking(move || {
        crate::apply_bound_authenticated_blocked_build_abort_terminalization(
            &mutation_project_root,
            &session_id,
            &execution_binding,
            request,
        )
    })
    .await;

    match result {
        Ok(Ok(receipt)) => {
            state.send(TransportEvent::WorkspaceProjectionChanged { project_root });
            Json(receipt).into_response()
        }
        Ok(Err(error)) => {
            let status = workspace_update_error_status(error.code);
            workspace_update_error_response(status, error)
        }
        Err(_) => workspace_update_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            AgentWorkspaceUpdateError::new(
                AgentWorkspaceUpdateErrorCode::Internal,
                "Host build abort mutation task failed before a response was produced".to_string(),
            ),
        ),
    }
}

async fn work_materialization_probe_handler(
    headers: HeaderMap,
    State(state): State<TransportState>,
    Json(request): Json<AgentWorkMaterializationProbeRequest>,
) -> Response {
    tracing::info!(target: "gwt.work_materialization_probe", stage = "authentication");
    let Some(principal) = agent_capability_principal(&headers, &state) else {
        return workspace_update_error_response(
            StatusCode::UNAUTHORIZED,
            AgentWorkspaceUpdateError::new(
                AgentWorkspaceUpdateErrorCode::InvalidRequest,
                "agent capability is missing or invalid",
            ),
        );
    };

    let Some(execution_binding) = principal.active_execution_binding().cloned() else {
        return execution_binding_error_response(
            "work_materialization_probe_requires_active_execution_authority",
        );
    };
    tracing::info!(
        target: "gwt.work_materialization_probe",
        stage = "authenticated",
        gwt_session_id = principal.session_id(),
        owner_number = execution_binding.owner_number,
    );
    let project_root = principal.canonical_project_root().to_path_buf();
    let session_id = principal.session_id().to_string();
    let span = tracing::Span::current();
    let dispatcher = tracing::dispatcher::get_default(Clone::clone);
    tracing::info!(target: "gwt.work_materialization_probe", stage = "dispatch");
    let result = tokio::task::spawn_blocking(move || {
        tracing::dispatcher::with_default(&dispatcher, || {
            span.in_scope(|| {
                tracing::info!(target: "gwt.work_materialization_probe", stage = "worker");
                let result = crate::probe_bound_authenticated_work_materialization(
                    &project_root,
                    &session_id,
                    &execution_binding,
                    request,
                );
                tracing::info!(
                    target: "gwt.work_materialization_probe",
                    stage = "worker_complete",
                    success = result.is_ok(),
                );
                result
            })
        })
    })
    .await;

    match result {
        Ok(Ok(receipt)) => Json(receipt).into_response(),
        Ok(Err(error)) => {
            let status = workspace_update_error_status(error.code);
            workspace_update_error_response(status, error)
        }
        Err(_) => workspace_update_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            AgentWorkspaceUpdateError::new(
                AgentWorkspaceUpdateErrorCode::Internal,
                "Host Work materialization probe failed before a response was produced",
            ),
        ),
    }
}

fn workspace_update_error_status(code: AgentWorkspaceUpdateErrorCode) -> StatusCode {
    match code {
        AgentWorkspaceUpdateErrorCode::InvalidRequest => StatusCode::BAD_REQUEST,
        AgentWorkspaceUpdateErrorCode::RelaunchRequired
        | AgentWorkspaceUpdateErrorCode::ExecutionBindingMismatch
        | AgentWorkspaceUpdateErrorCode::WorkspaceEnsureRequired
        | AgentWorkspaceUpdateErrorCode::ProvenanceMismatch
        | AgentWorkspaceUpdateErrorCode::IdentityConflict
        | AgentWorkspaceUpdateErrorCode::PrimaryActorRequired
        | AgentWorkspaceUpdateErrorCode::TerminalWork
        | AgentWorkspaceUpdateErrorCode::TransactionConflict => StatusCode::CONFLICT,
        AgentWorkspaceUpdateErrorCode::Internal => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

/// Answer the Host contract preflight (SPEC #3248 FR-242, Issue #4546).
///
/// Deliberately the one authenticated route that does *not* demand execution
/// authority. The preflight runs before a generation, a binding or a
/// capability exists — requiring one here would make the contract unprovable
/// exactly when it matters, and the launch would materialize first and
/// discover the mismatch afterwards, which is the failure this route removes.
///
/// It touches no store and spawns no work: the answer is assembled from
/// compile-time constants and the presented principal, which is what makes the
/// zero-side-effect guarantee checkable rather than merely asserted.
async fn host_contract_handler(
    headers: HeaderMap,
    State(state): State<TransportState>,
    Json(request): Json<crate::AgentHostContractRequest>,
) -> Response {
    let Some(principal) = agent_capability_principal(&headers, &state) else {
        return workspace_update_error_response(
            StatusCode::UNAUTHORIZED,
            AgentWorkspaceUpdateError::new(
                AgentWorkspaceUpdateErrorCode::InvalidRequest,
                "agent capability is missing or invalid".to_string(),
            ),
        );
    };
    let capability_generation = principal
        .execution_binding()
        .map_or(0, |binding| binding.capability_generation);
    match crate::describe_authenticated_host_contract(
        &request,
        principal.session_id(),
        &state.host_instance_id,
        capability_generation,
    ) {
        Ok(receipt) => Json(receipt).into_response(),
        Err(error) => {
            let status = workspace_update_error_status(error.code);
            workspace_update_error_response(status, error)
        }
    }
}

async fn execution_binding_probe_handler(
    headers: HeaderMap,
    State(state): State<TransportState>,
    Json(request): Json<crate::AgentExecutionBindingProbeRequest>,
) -> Response {
    let Some(principal) = agent_capability_principal(&headers, &state) else {
        return workspace_update_error_response(
            StatusCode::UNAUTHORIZED,
            AgentWorkspaceUpdateError::new(
                AgentWorkspaceUpdateErrorCode::InvalidRequest,
                "agent capability is missing or invalid".to_string(),
            ),
        );
    };
    // This route authorizes agent-initiated producing mutation. Prepared
    // authority is observation-only until the coordinator commits and
    // promotes the bearer, so this probe must never hand it a successful
    // receipt.
    let Some(execution_binding) = principal.active_execution_binding().cloned() else {
        return execution_binding_error_response(
            "execution_binding_probe_requires_active_execution_authority",
        );
    };
    let project_root = principal.canonical_project_root().to_path_buf();
    let session_id = principal.session_id().to_string();
    let host_instance_id = state.host_instance_id.clone();
    let result = tokio::task::spawn_blocking(move || {
        crate::probe_authenticated_execution_binding(
            &project_root,
            &session_id,
            &execution_binding,
            &host_instance_id,
            request,
        )
    })
    .await;

    match result {
        Ok(Ok(receipt)) => Json(receipt).into_response(),
        Ok(Err(error)) => {
            let status = workspace_update_error_status(error.code);
            workspace_update_error_response(status, error)
        }
        Err(_) => workspace_update_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            AgentWorkspaceUpdateError::new(
                AgentWorkspaceUpdateErrorCode::Internal,
                "Host execution binding probe failed before a response was produced".to_string(),
            ),
        ),
    }
}

async fn execution_adoption_handler(
    headers: HeaderMap,
    State(state): State<TransportState>,
    Json(request): Json<crate::AgentExecutionAdoptionRequest>,
) -> Response {
    let Some(grant) = agent_capability_grant(&headers, &state) else {
        return workspace_update_error_response(
            StatusCode::UNAUTHORIZED,
            AgentWorkspaceUpdateError::new(
                AgentWorkspaceUpdateErrorCode::InvalidRequest,
                "agent capability is missing or invalid",
            ),
        );
    };
    let project_root = grant.principal().canonical_project_root().to_path_buf();
    let capabilities = state.agent_capabilities.clone();
    let adopter = grant.clone();
    match tokio::task::spawn_blocking(move || capabilities.adopt_execution(&adopter, request)).await
    {
        Ok(Ok(receipt)) => {
            follow_moved_execution(&state, grant).await;
            state.send(TransportEvent::WorkspaceProjectionChanged { project_root });
            Json(receipt).into_response()
        }
        Ok(Err(error)) => {
            workspace_update_error_response(workspace_update_error_status(error.code), error)
        }
        Err(_) => workspace_update_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            AgentWorkspaceUpdateError::new(
                AgentWorkspaceUpdateErrorCode::Internal,
                "Host adoption failed; inspect execution.status before retrying",
            ),
        ),
    }
}

async fn execution_continuation_handler(
    headers: HeaderMap,
    State(state): State<TransportState>,
    Json(request): Json<crate::AgentExecutionContinuationRequest>,
) -> Response {
    let Some(grant) = agent_capability_grant(&headers, &state) else {
        return workspace_update_error_response(
            StatusCode::UNAUTHORIZED,
            AgentWorkspaceUpdateError::new(
                AgentWorkspaceUpdateErrorCode::InvalidRequest,
                "agent capability is missing or invalid".to_string(),
            ),
        );
    };
    let project_root = grant.principal().canonical_project_root().to_path_buf();
    let session_id = grant.principal().session_id().to_string();
    if let Err(error) = request.validate() {
        return workspace_update_error_response(workspace_update_error_status(error.code), error);
    }
    if grant.principal().execution_binding().is_some() {
        let (reply, response) = std::sync::mpsc::channel();
        state.send(TransportEvent::FreshExecutionReadyResend {
            grant: grant.clone(),
            request: request.clone(),
            reply,
        });
        match tokio::task::spawn_blocking(move || response.recv_timeout(Duration::from_secs(25)))
            .await
        {
            Ok(Ok(Ok(Some(receipt)))) => return Json(receipt).into_response(),
            Ok(Ok(Ok(None))) => {}
            Ok(Ok(Err(error))) => {
                return workspace_update_error_response(
                    workspace_update_error_status(error.code),
                    error,
                )
            }
            _ => {
                return workspace_update_error_response(
                    StatusCode::SERVICE_UNAVAILABLE,
                    AgentWorkspaceUpdateError::new(
                        AgentWorkspaceUpdateErrorCode::Internal,
                        "Host readiness coordinator is unavailable; retry execution.continue",
                    ),
                )
            }
        }
    }
    let mutation_project_root = project_root.clone();
    let operation = tokio::task::spawn_blocking(move || {
        crate::continue_authenticated_execution(&mutation_project_root, &session_id, request)
    })
    .await;
    let (receipt, binding) = match operation {
        Ok(Ok(result)) => result,
        Ok(Err(error)) => {
            return workspace_update_error_response(
                workspace_update_error_status(error.code),
                error,
            );
        }
        Err(_) => {
            return workspace_update_error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                AgentWorkspaceUpdateError::new(
                    AgentWorkspaceUpdateErrorCode::Internal,
                    "Host continuation task failed before a response was produced".to_string(),
                ),
            );
        }
    };
    if state
        .agent_capabilities
        .promote_continuation(&grant, &binding)
        .is_err()
        || !state
            .agent_capabilities
            .refresh_grant(&grant)
            .is_some_and(|current| current.principal().active_execution_binding() == Some(&binding))
    {
        return workspace_update_error_response(
            StatusCode::CONFLICT,
            AgentWorkspaceUpdateError::new(
                AgentWorkspaceUpdateErrorCode::TransactionConflict,
                "agent capability changed before continuation authority could be published"
                    .to_string(),
            ),
        );
    }
    follow_moved_execution(&state, grant).await;
    state.send(TransportEvent::WorkspaceProjectionChanged { project_root });
    Json(receipt).into_response()
}

/// Issue #9844: the owner of the live process learns of its next generation
/// before the agent goes on, so that a message or a stop right after it still
/// reaches this agent. The move itself is already durable; an owner that can't
/// publish it now tries again by itself.
async fn follow_moved_execution(state: &TransportState, grant: AgentCapabilityGrant) {
    let (reply, response) = std::sync::mpsc::channel();
    state.send(TransportEvent::ExecutionMoved { grant, reply });
    let followed =
        tokio::task::spawn_blocking(move || response.recv_timeout(Duration::from_secs(5))).await;
    if !matches!(followed, Ok(Ok(Ok(())))) {
        tracing::warn!(
            ?followed,
            "the owner has not taken over the next execution generation yet"
        );
    }
}

fn execution_binding_error_response(diagnostic_reason: &'static str) -> Response {
    tracing::warn!(
        reason = diagnostic_reason,
        "Host-managed operation rejected an execution binding"
    );
    // Issue #4443 AC-2: `authority_mismatch` is the refusal agents got stuck
    // on, and "relaunch the Session" is not something an agent can do. Name the
    // diagnosis operation it can run, whose `available_recoveries` resolves to
    // the exact next operation for this record.
    let mut error = AgentWorkspaceUpdateError::new(
        AgentWorkspaceUpdateErrorCode::ExecutionBindingMismatch,
        "Execution binding is missing, stale, or no longer current; run JSON operation `execution.status` and follow its `available_recoveries`, or relaunch the Session",
    );
    error.diagnostic_reason = Some(diagnostic_reason.into());
    workspace_update_error_response(StatusCode::CONFLICT, error)
}

#[derive(Serialize)]
struct AgentWorkspaceUpdateErrorResponse {
    code: AgentWorkspaceUpdateErrorCode,
    reason: &'static str,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    details: Option<Box<gwt_core::workspace_projection::WorkTerminalDiagnosis>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    diagnostic_reason: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    mismatched_fields: Vec<String>,
    /// Issue #4443 AC-2: the route out, as canonical operation names the agent
    /// bridge is allowed to surface.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    recovery_operations: Vec<String>,
}

fn workspace_update_error_response(
    status: StatusCode,
    error: AgentWorkspaceUpdateError,
) -> Response {
    let reason = match error.code {
        AgentWorkspaceUpdateErrorCode::InvalidRequest => "invalid_request",
        AgentWorkspaceUpdateErrorCode::RelaunchRequired => "relaunch_required",
        AgentWorkspaceUpdateErrorCode::ExecutionBindingMismatch => "authority_mismatch",
        AgentWorkspaceUpdateErrorCode::WorkspaceEnsureRequired => "workspace_ensure_required",
        AgentWorkspaceUpdateErrorCode::ProvenanceMismatch => "provenance_mismatch",
        AgentWorkspaceUpdateErrorCode::IdentityConflict => "identity_conflict",
        AgentWorkspaceUpdateErrorCode::PrimaryActorRequired => "primary_actor_required",
        AgentWorkspaceUpdateErrorCode::TerminalWork => "terminal_work",
        AgentWorkspaceUpdateErrorCode::TransactionConflict => "transaction_conflict",
        AgentWorkspaceUpdateErrorCode::Internal => "internal",
    };
    (
        status,
        Json(AgentWorkspaceUpdateErrorResponse {
            code: error.code,
            reason,
            message: error.message,
            details: error.details,
            diagnostic_reason: error.diagnostic_reason,
            mismatched_fields: error.mismatched_fields,
            recovery_operations: error.recovery_operations,
        }),
    )
        .into_response()
}

struct AgentPaneSessionScope {
    grant: AgentCapabilityGrant,
    allowed_window_ids: HashSet<String>,
}

impl AgentPaneSessionScope {
    fn new(grant: AgentCapabilityGrant) -> Self {
        Self {
            grant,
            allowed_window_ids: HashSet::new(),
        }
    }

    fn filter_inbound(&self, event: FrontendEvent) -> Option<AgentFrontendRequest> {
        match event {
            FrontendEvent::FrontendReady => Some(AgentFrontendRequest::Ready),
            FrontendEvent::ListWindows => Some(AgentFrontendRequest::ListWindows),
            FrontendEvent::ListFleetPanes => Some(AgentFrontendRequest::ListFleetPanes),
            FrontendEvent::CloseWork {
                work_id,
                close_kind,
            } => Some(AgentFrontendRequest::CloseWork {
                work_id,
                close_kind,
            }),
            FrontendEvent::PaneName {
                candidate,
                request_id,
            } if self.grant.principal().authorizes_producing_mutation() => {
                Some(AgentFrontendRequest::Name {
                    candidate,
                    request_id,
                })
            }
            FrontendEvent::PaneName { request_id, .. } => {
                Some(AgentFrontendRequest::ReadName { request_id })
            }
            // Issue #3629 AC-9: closing a scoped peer pane is a window
            // lifecycle operation, not a producing Work mutation — the PM
            // holds only an observation grant and pane.close is its everyday
            // recovery tool. Project scoping (`allowed_window_ids`) still
            // applies, and an uncorrelated self-close is refused by the
            // runtime dispatch.
            FrontendEvent::CloseWindow { id, request_id }
                if self.allowed_window_ids.contains(&id) =>
            {
                Some(AgentFrontendRequest::CloseWindow {
                    id,
                    request_id,
                    responder: None,
                })
            }
            FrontendEvent::CloseFleetPane {
                request_id,
                id,
                session_id,
                child_pid,
                child_started_at,
            } if self.allowed_window_ids.contains(&id) => {
                Some(AgentFrontendRequest::CloseFleetPane {
                    request_id,
                    id,
                    session_id,
                    child_pid,
                    child_started_at,
                })
            }
            FrontendEvent::PaneSendInput {
                session_id,
                text,
                request_id,
            } if session_id == self.grant.principal().session_id()
                && self.grant.principal().authorizes_producing_mutation() =>
            {
                Some(AgentFrontendRequest::SendInput { text, request_id })
            }
            FrontendEvent::RecoverRestoredWindow {
                id,
                session_id,
                child_pid,
                child_started_at,
            } if self.allowed_window_ids.contains(&id) => {
                Some(AgentFrontendRequest::RecoverRestoredWindow {
                    id,
                    session_id,
                    child_pid,
                    child_started_at,
                })
            }
            FrontendEvent::PmPaneSendInput {
                operation_id,
                window_id,
                text,
            } if Uuid::parse_str(&operation_id)
                .is_ok_and(|parsed| parsed.hyphenated().to_string() == operation_id) =>
            {
                Some(AgentFrontendRequest::PmSendInput {
                    operation_id,
                    window_id,
                    text,
                    responder: None,
                })
            }
            FrontendEvent::AgentSchedulerScanNow {
                expected_project_scope,
                launch_now,
            } => Some(AgentFrontendRequest::SchedulerScanNow {
                expected_project_scope,
                launch_now,
            }),
            _ => None,
        }
    }

    fn filter_outbound(&mut self, payload: String) -> Option<String> {
        let mut value: serde_json::Value = serde_json::from_str(&payload).ok()?;
        match value.get("kind").and_then(serde_json::Value::as_str)? {
            "workspace_state" => {
                self.filter_workspace_state(&mut value)?;
                serde_json::to_string(&value).ok()
            }
            "fleet_pane_list" => {
                // Fleet inventory is independently scoped and may be the
                // first response on this socket, without workspace hydration.
                let panes = value.get_mut("panes")?.as_array_mut()?;
                panes.retain(|pane| {
                    pane.get("window_id")
                        .and_then(serde_json::Value::as_str)
                        .is_some()
                        && self.authorizes_tab(pane)
                });
                self.allowed_window_ids = panes
                    .iter()
                    .filter_map(|pane| {
                        pane.get("window_id")
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_string)
                    })
                    .collect();
                serde_json::to_string(&value).ok()
            }
            "terminal_snapshot" => value
                .get("id")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|id| self.allowed_window_ids.contains(id))
                .then_some(payload),
            "pane_sync_complete" => {
                for field in [
                    "empty_window_ids",
                    "busy_window_ids",
                    "unavailable_window_ids",
                    "failed_window_ids",
                ] {
                    value.get_mut(field)?.as_array_mut()?.retain(|id| {
                        id.as_str()
                            .is_some_and(|id| self.allowed_window_ids.contains(id))
                    });
                }
                serde_json::to_string(&value).ok()
            }
            "pane_send_result" if self.grant.principal().authorizes_producing_mutation() => value
                .get("window_id")
                .and_then(serde_json::Value::as_str)
                .is_none_or(|id| self.allowed_window_ids.contains(id))
                .then_some(payload),
            "issue_monitor_scan_request_result" => Some(payload),
            "pane_name_result" => Some(payload),
            // Issue #3629 AC-12: the close reply is already client-scoped by
            // its dispatch target; passing it through lets the requester hear
            // the outcome even after the window left the projection.
            "pane_close_result" | "pane_husk_removed" => Some(payload),
            "fleet_pane_close_result" => Some(payload),
            "work_close_result" => Some(payload),
            _ => None,
        }
    }

    fn filter_workspace_state(&mut self, value: &mut serde_json::Value) -> Option<()> {
        let workspace = value.get_mut("workspace")?.as_object_mut()?;
        let active_tab_id = workspace
            .get("active_tab_id")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string);
        let tabs = workspace.get_mut("tabs")?.as_array_mut()?;
        tabs.retain(|tab| self.authorizes_tab(tab));

        self.allowed_window_ids.clear();
        for tab in tabs.iter() {
            let windows = tab
                .get("workspace")
                .and_then(|workspace| workspace.get("windows"))
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten();
            for window in windows {
                if let Some(id) = window.get("id").and_then(serde_json::Value::as_str) {
                    self.allowed_window_ids.insert(id.to_string());
                }
            }
        }

        let first_tab_id = tabs
            .first()
            .and_then(|tab| tab.get("id"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_string);
        let active_is_allowed = active_tab_id.is_some_and(|active| {
            tabs.iter().any(|tab| {
                tab.get("id").and_then(serde_json::Value::as_str) == Some(active.as_str())
            })
        });
        if !active_is_allowed {
            workspace.insert(
                "active_tab_id".to_string(),
                first_tab_id
                    .map(serde_json::Value::String)
                    .unwrap_or(serde_json::Value::Null),
            );
        }
        workspace.insert(
            "recent_projects".to_string(),
            serde_json::Value::Array(Vec::new()),
        );
        Some(())
    }

    fn authorizes_tab(&self, tab: &serde_json::Value) -> bool {
        let Some(project_root) = tab.get("project_root").and_then(serde_json::Value::as_str) else {
            return false;
        };
        dunce::canonicalize(project_root)
            .map(|path| gwt_core::paths::normalize_windows_child_process_path(&path))
            .is_ok_and(|path| path == self.grant.principal().canonical_project_root())
    }

    fn filter_repair_panes(&self, repair_panes: Vec<String>) -> Vec<String> {
        repair_panes
            .into_iter()
            .filter(|id| self.allowed_window_ids.contains(id))
            .collect()
    }
}

enum ClientSessionScope {
    Browser(ClientScope),
    Agent(AgentPaneSessionScope),
}

enum ScopedFrontendRequest {
    Browser(FrontendEvent),
    Agent {
        grant: AgentCapabilityGrant,
        request: AgentFrontendRequest,
    },
    AgentPmRefusal {
        operation_id: String,
        window_id: String,
    },
}

impl ClientSessionScope {
    fn refresh_agent_grant(&mut self, registry: &AgentCapabilityRegistry) -> bool {
        match self {
            Self::Browser(_) => true,
            Self::Agent(scope) => {
                let Some(grant) = registry.refresh_grant(&scope.grant) else {
                    return false;
                };
                scope.grant = grant;
                true
            }
        }
    }

    fn filter_inbound(&self, event: FrontendEvent) -> Option<ScopedFrontendRequest> {
        match self {
            Self::Browser(_) if matches!(event, FrontendEvent::PaneName { .. }) => None,
            Self::Browser(_) => Some(ScopedFrontendRequest::Browser(event)),
            Self::Agent(scope) => {
                if let FrontendEvent::PmPaneSendInput {
                    operation_id,
                    window_id,
                    ..
                } = &event
                {
                    let canonical_operation_id = Uuid::parse_str(operation_id)
                        .is_ok_and(|parsed| parsed.hyphenated().to_string() == *operation_id);
                    if !canonical_operation_id {
                        return Some(ScopedFrontendRequest::AgentPmRefusal {
                            operation_id: operation_id.clone(),
                            window_id: window_id.clone(),
                        });
                    }
                }
                scope
                    .filter_inbound(event)
                    .map(|request| ScopedFrontendRequest::Agent {
                        grant: scope.grant.clone(),
                        request,
                    })
            }
        }
    }

    fn filter_outbound(&mut self, payload: String) -> Option<String> {
        match self {
            Self::Browser(_) => Some(payload),
            Self::Agent(scope) => scope.filter_outbound(payload),
        }
    }

    fn filter_repair_panes(&self, repair_panes: Vec<String>) -> Vec<String> {
        match self {
            Self::Browser(_) => repair_panes,
            Self::Agent(scope) => scope.filter_repair_panes(repair_panes),
        }
    }
}

/// Malformed tuning can only be correlated on its own authenticated browser project.
/// Payload identity is never routing authority, and parser diagnostics are not echoed.
fn rejected_tuning_parse(scope: &ClientSessionScope, text: &str) -> Option<BackendEvent> {
    let ClientSessionScope::Browser(ClientScope::Project(key)) = scope else {
        return None;
    };
    let raw: serde_json::Value = serde_json::from_str(text).ok()?;
    if raw.get("kind")?.as_str()? != "agent_roster"
        || raw.get("action")?.get("kind")?.as_str()? != "set_tuning"
        || raw.get("project_key")?.as_str()? != key.as_str()
    {
        return None;
    }
    let request_id = raw.get("request_id")?.as_str()?;
    if request_id.trim().is_empty() || request_id.len() > 256 {
        return None;
    }
    Some(BackendEvent::AgentRosterError { project_key: key.to_string(), request_id: Some(request_id.to_string()),
        message: "Invalid tuning request. Reload registered members and retry with explicit model and reasoning fields.".into() })
}

fn decode_frontend_event(text: &str) -> Result<FrontendEvent, serde_json::Error> {
    let event = serde_json::from_str(text)?;
    if matches!(&event, FrontendEvent::PaneName { .. }) {
        let raw: serde_json::Value = serde_json::from_str(text)?;
        if raw.as_object().is_some_and(|fields| {
            fields
                .keys()
                .any(|key| !["kind", "candidate", "request_id"].contains(&key.as_str()))
        }) {
            return Err(<serde_json::Error as serde::de::Error>::custom(
                "pane_name accepts only candidate and request_id; target and authority claims are forbidden",
            ));
        }
    }
    Ok(event)
}

pub async fn client_session(socket: WebSocket, state: TransportState, scope: ClientScope) {
    client_session_with_projection_splices(socket, state, scope, None).await;
}

pub async fn client_session_with_projection_splices(
    socket: WebSocket,
    state: TransportState,
    scope: ClientScope,
    projection_splice: Option<ProjectionSpliceVersion>,
) {
    let projection_splice = projection_splice.filter(|_| matches!(&scope, ClientScope::Project(_)));
    client_session_with_scope(
        socket,
        state,
        ClientSessionScope::Browser(scope),
        projection_splice,
    )
    .await;
}

async fn agent_pane_client_session(
    socket: WebSocket,
    state: TransportState,
    grant: AgentCapabilityGrant,
) {
    client_session_with_scope(
        socket,
        state,
        ClientSessionScope::Agent(AgentPaneSessionScope::new(grant)),
        None,
    )
    .await;
}

async fn send_agent_self_close_acceptance<S>(
    sender: &mut S,
    acceptance: AgentSelfCloseDirectAcceptance,
    deadline_after: Duration,
) where
    S: futures_util::Sink<Message> + Unpin,
{
    match acceptance.wire_payload() {
        Ok(payload) => {
            let _ =
                tokio::time::timeout(deadline_after, sender.send(Message::Text(payload.into())))
                    .await;
        }
        Err(error) => {
            tracing::error!(
                error = %error,
                "failed to serialize direct pane close acceptance"
            );
        }
    }
    // The accepted handoff finalizes after the bounded send attempt on every
    // result. If this future is cancelled while awaiting the sink, Rust drops
    // the owned acceptance and runs the same finalizer.
    drop(acceptance);
}

async fn send_agent_self_close_response<S>(
    sender: &mut S,
    response: crate::agent_capability::AgentSelfCloseResponse,
    deadline: Duration,
) where
    S: futures_util::Sink<Message> + Unpin,
{
    match response {
        Ok(acceptance) => send_agent_self_close_acceptance(sender, acceptance, deadline).await,
        Err(refusal) => {
            send_agent_terminal_result(
                sender,
                BackendEvent::PaneCloseResult {
                    ok: false,
                    window_id: refusal.window_id,
                    reason: Some(refusal.reason),
                },
                deadline,
            )
            .await
        }
    }
}

async fn send_agent_terminal_result<S>(
    sender: &mut S,
    event: BackendEvent,
    deadline_after: Duration,
) where
    S: futures_util::Sink<Message> + Unpin,
{
    match serde_json::to_string(&event) {
        Ok(payload) => {
            let _ =
                tokio::time::timeout(deadline_after, sender.send(Message::Text(payload.into())))
                    .await;
        }
        Err(error) => {
            tracing::error!(%error, "failed to serialize direct agent result");
        }
    }
}

fn correlate_agent_pm_terminal_result(
    operation_id: String,
    requested_window_id: String,
    event: BackendEvent,
) -> BackendEvent {
    match event {
        BackendEvent::PmMessageSendResult {
            operation_id: result_operation_id,
            status,
            window_id,
            reason,
        } if result_operation_id == operation_id
            && window_id
                .as_deref()
                .is_none_or(|window_id| window_id == requested_window_id) =>
        {
            BackendEvent::PmMessageSendResult {
                operation_id,
                status,
                window_id: Some(requested_window_id),
                reason,
            }
        }
        _ => BackendEvent::PmMessageSendResult {
            operation_id,
            status: "failed".to_string(),
            window_id: Some(requested_window_id),
            reason: Some("PM delivery returned a mismatched terminal result".to_string()),
        },
    }
}

fn opaque_agent_pm_target_refusal(operation_id: String, window_id: String) -> BackendEvent {
    BackendEvent::PmMessageSendResult {
        operation_id,
        status: "failed".to_string(),
        window_id: Some(window_id),
        reason: Some(AGENT_PM_TARGET_REFUSAL.to_string()),
    }
}

fn pane_name_correlation(payload: &str, kind: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(payload).ok()?;
    (value.get("kind")?.as_str()? == kind)
        .then(|| value.get("request_id")?.as_str().map(str::to_owned))?
}

async fn refuse_pending_agent_names<S>(
    sender: &mut S,
    pending_names: &mut HashSet<String>,
    error: &str,
) where
    S: futures_util::Sink<Message> + Unpin,
{
    for request_id in pending_names.drain() {
        send_agent_terminal_result(
            sender,
            BackendEvent::PaneNameResult {
                request_id,
                ok: false,
                agent_name: None,
                error: Some(error.to_string()),
            },
            Duration::from_secs(1),
        )
        .await;
    }
}

async fn send_agent_fence_close<S>(
    sender: &mut S,
    close_frame: ClientCloseFrame,
    pending_names: &mut HashSet<String>,
) where
    S: futures_util::Sink<Message> + Unpin,
{
    refuse_pending_agent_names(sender, pending_names, AGENT_CAPABILITY_REFUSAL).await;
    send_agent_close_frame(sender, close_frame).await;
}

async fn send_agent_close_frame<S>(sender: &mut S, close_frame: ClientCloseFrame)
where
    S: futures_util::Sink<Message> + Unpin,
{
    let _ = tokio::time::timeout(
        Duration::from_secs(1),
        sender.send(Message::Close(Some(axum::extract::ws::CloseFrame {
            code: close_frame.code,
            reason: close_frame.reason.into(),
        }))),
    )
    .await;
}

async fn client_session_with_scope(
    socket: WebSocket,
    state: TransportState,
    mut scope: ClientSessionScope,
    projection_splice: Option<ProjectionSpliceVersion>,
) {
    let mut projection_splices = projection_splice.map(ProjectionSplices::new);
    let client_id = Uuid::new_v4().to_string();
    let outbound = match &scope {
        ClientSessionScope::Browser(scope) => state
            .clients
            .register_scoped(client_id.clone(), scope.clone()),
        ClientSessionScope::Agent(_) => state.clients.register_pane(client_id.clone()),
    };
    let (mut sender, mut receiver) = socket.split();
    // A fence can fire on an unrelated outbound message before the name
    // result reaches the front of the queue. Retain each accepted correlation
    // until its reply is sent so revocation never becomes a silent timeout.
    let mut pending_names = HashSet::new();
    let mut pane_sync_started: Option<tokio::time::Instant> = None;

    let input_seq = Arc::new(AtomicU64::new(0));

    loop {
        tokio::select! {
            Some(started) = async {
                let started = pane_sync_started?;
                tokio::time::sleep_until(started + AGENT_PANE_SYNC_DEADLINE).await;
                Some(started)
            } => {
                if let ClientSessionScope::Agent(agent) = &scope {
                    tracing::warn!(
                        host_instance_id = %state.host_instance_id,
                        project_root = %agent.grant.principal().canonical_project_root().display(),
                        %client_id,
                        elapsed_ms = started.elapsed().as_millis(),
                        "pane sync timed out waiting for Owner completion"
                    );
                }
                state.clients.unregister(&client_id);
                send_agent_close_frame(&mut sender, AGENT_PANE_SYNC_TIMEOUT_CLOSE).await;
                break;
            }
            step = outbound.next_shared() => {
                match step {
                    DrainStep::Message { payload, kind, target, repair_panes, .. } => {
                        if !scope.refresh_agent_grant(&state.agent_capabilities) {
                            send_agent_fence_close(
                                &mut sender,
                                AGENT_STALE_BINDING_CLOSE,
                                &mut pending_names,
                            )
                            .await;
                            break;
                        }
                        let projection = projection_splices.as_mut().and_then(|splices| {
                            let channel = splices.channel(kind)?;
                            Some((splices, channel))
                        });
                        let (message, name_result, sent_projection) = if let Some((splices, channel)) = projection {
                            let Some((seq, delta)) = splices.prepare(channel, &payload) else {
                                break;
                            };
                            let wire_bytes = delta.as_ref().map_or(payload.len(), |delta| delta.len());
                            outbound.record_sent(kind, target.as_deref(), &payload, wire_bytes);
                            let message = match delta {
                                Some(delta) => Message::Binary(delta.into()),
                                None => Message::Text(payload.to_string().into()),
                            };
                            (message, None, Some((splices, channel, seq, payload)))
                        } else {
                            let Some(payload) = scope.filter_outbound(payload.to_string()) else {
                                continue;
                            };
                            outbound.record_sent(kind, target.as_deref(), &payload, payload.len());
                            let name_result = if pending_names.is_empty() { None } else {
                                pane_name_correlation(&payload, "pane_name_result")
                            };
                            (Message::Text(payload.into()), name_result, None)
                        };
                        if sender.send(message).await.is_err() {
                            break;
                        }
                        if let Some((splices, channel, seq, bytes)) = sent_projection {
                            splices.record_sent(channel, seq, bytes);
                        }
                        if kind == "pane_sync_complete" {
                            pane_sync_started = None;
                        }
                        if let Some(request_id) = name_result {
                            pending_names.remove(&request_id);
                        }
                        let repair_panes = scope.filter_repair_panes(repair_panes);
                        if !repair_panes.is_empty() {
                            // SPEC-2359 W-17 (FR-396): streamed output for
                            // these panes was dropped under queue pressure —
                            // ask the event loop for fresh snapshots so the
                            // display self-heals.
                            state.send(TransportEvent::ClientPaneSnapshotRepair {
                                client_id: client_id.clone(),
                                pane_ids: repair_panes,
                            });
                        }
                    }
                    DrainStep::Closed(close_frame) => {
                        if let Some(close_frame) = close_frame {
                            send_agent_fence_close(&mut sender, close_frame, &mut pending_names).await;
                        } else {
                            refuse_pending_agent_names(&mut sender, &mut pending_names,
                                "Agent connection closed before name lookup completed").await;
                        }
                        break;
                    }
                }
            }
            maybe_message = receiver.next() => {
                match maybe_message {
                    Some(Ok(Message::Text(text))) => {
                        let received_at = Instant::now();
                        let name_request_id = match &scope {
                            ClientSessionScope::Agent(_) => pane_name_correlation(text.as_ref(), "pane_name"),
                            ClientSessionScope::Browser(_) => None,
                        };
                        if let Some(request_id) = &name_request_id {
                            pending_names.insert(request_id.clone());
                        }
                        if !scope.refresh_agent_grant(&state.agent_capabilities) {
                            send_agent_fence_close(
                                &mut sender,
                                AGENT_STALE_BINDING_CLOSE,
                                &mut pending_names,
                            )
                            .await;
                            break;
                        }
                        match decode_frontend_event(text.as_ref()) {
                            Ok(event) => {
                                match scope.filter_inbound(event) {
                                    Some(ScopedFrontendRequest::Browser(event)) => {
                                        state.send(TransportEvent::BrowserFrontend {
                                            client_id: client_id.clone(), input_seq: input_seq.clone(), event, received_at,
                                        });
                                    }
                                    Some(ScopedFrontendRequest::AgentPmRefusal {
                                        operation_id,
                                        window_id,
                                    }) => {
                                        send_agent_terminal_result(
                                            &mut sender,
                                            opaque_agent_pm_target_refusal(operation_id, window_id),
                                            AGENT_PM_TERMINAL_SEND_DEADLINE,
                                        )
                                        .await;
                                        break;
                                    }
                                    Some(ScopedFrontendRequest::Agent {
                                        grant,
                                        mut request,
                                    }) => {
                                        if matches!(request, AgentFrontendRequest::Ready) {
                                            if pane_sync_started.is_some() {
                                                continue;
                                            }
                                            pane_sync_started = Some(tokio::time::Instant::now());
                                        }
                                        if grant.principal().authorizes_producing_mutation()
                                            && request.mutates_host_state()
                                        {
                                            let durable_authority =
                                                if request.requires_producing_authority() {
                                                    durable_agent_execution_authority_with_lease_async(
                                                        grant.principal().clone(),
                                                    )
                                                    .await
                                                } else {
                                                    durable_agent_execution_authority_async(
                                                        grant.principal().clone(),
                                                    )
                                                    .await
                                                };
                                            match durable_authority {
                                                AgentDurableAuthority::Current => {}
                                                AgentDurableAuthority::Stale => {
                                                    tracing::warn!(
                                                        target: "gwt_security",
                                                        "agent pane WebSocket execution binding is no longer current"
                                                    );
                                                    send_agent_fence_close(
                                                        &mut sender,
                                                        AGENT_STALE_BINDING_CLOSE,
                                                        &mut pending_names,
                                                    )
                                                    .await;
                                                    break;
                                                }
                                                AgentDurableAuthority::PendingActivation | AgentDurableAuthority::Unavailable => {
                                                    tracing::warn!(
                                                        target: "gwt_security",
                                                        "agent pane WebSocket execution authority is unavailable"
                                                    );
                                                    send_agent_fence_close(
                                                        &mut sender,
                                                        AGENT_AUTHORITY_UNAVAILABLE_CLOSE,
                                                        &mut pending_names,
                                                    )
                                                    .await;
                                                    break;
                                                }
                                                AgentDurableAuthority::ObservationOnly => {
                                                    send_agent_fence_close(
                                                        &mut sender,
                                                        AGENT_STALE_BINDING_CLOSE,
                                                        &mut pending_names,
                                                    )
                                                    .await;
                                                    break;
                                                }
                                            }
                                        }
                                        let mut direct_pm_result = None;
                                        let direct_acceptance = match &mut request {
                                            AgentFrontendRequest::CloseWindow {
                                                id,
                                                request_id: Some(_),
                                                responder,
                                            } => {
                                                let (direct_responder, acceptance) =
                                                    AgentSelfCloseResponder::channel();
                                                *responder = Some(direct_responder);
                                                Some((acceptance, id.clone()))
                                            }
                                            AgentFrontendRequest::PmSendInput {
                                                operation_id,
                                                window_id,
                                                responder,
                                                ..
                                            } => {
                                                let (direct_responder, result, cancellation) =
                                                    AgentPmSendResponder::channel();
                                                *responder = Some(direct_responder.clone());
                                                direct_pm_result = Some((
                                                    result,
                                                    cancellation,
                                                    operation_id.clone(),
                                                    window_id.clone(),
                                                ));
                                                None
                                            }
                                            _ => None,
                                        };
                                        let event_grant = grant.clone();
                                        let dispatched = state.agent_capabilities.dispatch_if_current(
                                            &grant,
                                            || {
                                                state.send(TransportEvent::AgentFrontend {
                                                    client_id: client_id.clone(),
                                                    grant: event_grant,
                                                    request,
                                                });
                                            },
                                        );
                                        if !dispatched {
                                            tracing::warn!(
                                                target: "gwt_security",
                                                "agent pane WebSocket capability rotated or revoked before dispatch"
                                            );
                                            if let Some((
                                                _direct_result,
                                                cancellation,
                                                operation_id,
                                                window_id,
                                            )) = direct_pm_result.take()
                                            {
                                                let _ = cancellation.cancel();
                                                send_agent_terminal_result(
                                                    &mut sender,
                                                    BackendEvent::PmMessageSendResult {
                                                        operation_id,
                                                        status: "failed".to_string(),
                                                        window_id: Some(window_id),
                                                        reason: Some(
                                                            "PM capability changed before dispatch"
                                                                .to_string(),
                                                        ),
                                                    },
                                                    AGENT_PM_TERMINAL_SEND_DEADLINE,
                                                )
                                                .await;
                                            } else {
                                                send_agent_fence_close(
                                                    &mut sender,
                                                    AGENT_STALE_BINDING_CLOSE,
                                                    &mut pending_names,
                                                )
                                                .await;
                                            }
                                            break;
                                        }
                                        if let Some((
                                            mut direct_result,
                                            cancellation,
                                            operation_id,
                                            window_id,
                                        )) = direct_pm_result
                                        {
                                            let deadline = tokio::time::Instant::now()
                                                + AGENT_PM_SEND_ACCEPTANCE_DEADLINE;
                                            let mut connected = true;
                                            let mut timed_out = false;
                                            let result = loop {
                                                tokio::select! {
                                                    result = &mut direct_result => break result.ok(),
                                                    incoming = receiver.next() => {
                                                        match incoming {
                                                            Some(Ok(Message::Close(_)))
                                                            | Some(Err(_))
                                                            | None => {
                                                                connected = false;
                                                                break None;
                                                            }
                                                            Some(Ok(_)) => {}
                                                        }
                                                    }
                                                    _ = tokio::time::sleep_until(deadline) => {
                                                        timed_out = true;
                                                        break None;
                                                    }
                                                }
                                            };
                                            let event = if let Some(result) = result {
                                                correlate_agent_pm_terminal_result(
                                                    operation_id,
                                                    window_id,
                                                    result,
                                                )
                                            } else {
                                                let mutation_committed = cancellation.cancel();
                                                BackendEvent::PmMessageSendResult {
                                                    operation_id,
                                                    // Issue #3608 (AC-2/AC-3): a committed input
                                                    // whose worker never answered is unverified,
                                                    // not failed, and nothing here observed the
                                                    // body sitting unsubmitted — only the durable
                                                    // receipt knows how it ended.
                                                    status: if mutation_committed {
                                                        "unverified".to_string()
                                                    } else {
                                                        "failed".to_string()
                                                    },
                                                    window_id: Some(window_id),
                                                    reason: Some(if mutation_committed {
                                                        "PM delivery returned no terminal result before the server acceptance deadline; the input was committed to the pane and the durable receipt records the final outcome — do not retry with a new operation"
                                                            .to_string()
                                                    } else if timed_out {
                                                        "PM delivery exceeded the server acceptance deadline"
                                                            .to_string()
                                                    } else {
                                                        "PM delivery origin disconnected before a terminal result"
                                                            .to_string()
                                                    }),
                                                }
                                            };
                                            if connected {
                                                send_agent_terminal_result(
                                                    &mut sender,
                                                    event,
                                                    AGENT_PM_TERMINAL_SEND_DEADLINE,
                                                )
                                                .await;
                                            }
                                            break;
                                        }
                                        if let Some((mut direct_acceptance, window_id)) = direct_acceptance {
                                            // Correlated self-close is a two-phase exchange. The
                                            // runtime owner first atomically accepts or rejects the
                                            // current capability generation. Only an accepted
                                            // request gets a direct response on this origin
                                            // socket; generic ClientHub traffic is never used.
                                            let deadline =
                                                tokio::time::Instant::now() + Duration::from_secs(2);
                                            let accepted = loop {
                                                tokio::select! {
                                                    result = &mut direct_acceptance => {
                                                        break result.ok();
                                                    }
                                                    incoming = receiver.next() => {
                                                        match incoming {
                                                            Some(Ok(Message::Close(_)))
                                                            | Some(Err(_))
                                                            | None => break None,
                                                            Some(Ok(_)) => {}
                                                        }
                                                    }
                                                    _ = tokio::time::sleep_until(deadline) => {
                                                        // Keep a response that already won the send/close race.
                                                        // Otherwise the Owner will see a closed receiver and
                                                        // roll back any tentative self-close acceptance.
                                                        direct_acceptance.close();
                                                        let response = direct_acceptance.try_recv().unwrap_or_else(|_| {
                                                            tracing::warn!(
                                                                host_instance_id = %state.host_instance_id,
                                                                %window_id,
                                                                elapsed_ms = received_at.elapsed().as_millis(),
                                                                "pane close timed out waiting for Owner acceptance"
                                                            );
                                                            Err(crate::agent_capability::AgentSelfCloseRefusal {
                                                                window_id,
                                                                reason: "pane_close_acceptance_timeout".into(),
                                                            })
                                                        });
                                                        break Some(response);
                                                    }
                                                }
                                            };
                                            let Some(response) = accepted else {
                                                break;
                                            };
                                            send_agent_self_close_response(&mut sender, response, Duration::from_secs(2)).await;
                                            break;
                                        }
                                    }
                                    None => {
                                        tracing::warn!(
                                            target: "gwt_security",
                                            "agent pane WebSocket rejected an out-of-scope frontend event"
                                        );
                                    }
                                }
                            }
                            Err(error) => {
                                if let Some(event) = rejected_tuning_parse(&scope, text.as_ref()) {
                                    send_agent_terminal_result(&mut sender, event, Duration::from_secs(1)).await;
                                }
                                if let Some(request_id) = name_request_id {
                                    pending_names.remove(&request_id);
                                    send_agent_terminal_result(&mut sender, BackendEvent::PaneNameResult {
                                        request_id, ok: false, agent_name: None,
                                        error: Some(format!("Invalid pane.name request: {error}")),
                                    }, Duration::from_secs(1)).await;
                                }
                                eprintln!("invalid frontend message: {error}");
                            }
                        }
                    }
                    Some(Ok(Message::Close(_))) => {
                        // Issue #7346: the transport queues the Close reply on
                        // receipt but only writes it on the next flush.
                        // Dropping the socket here would reset the connection
                        // and the client would observe abnormal 1006.
                        let _ = tokio::time::timeout(Duration::from_secs(1), sender.close()).await;
                        break;
                    }
                    None => break,
                    Some(Ok(_)) => {}
                    Some(Err(error)) => {
                        eprintln!("websocket error: {error}");
                        break;
                    }
                }
            }
        }
    }

    state.clients.unregister(&client_id);
    if matches!(scope, ClientSessionScope::Browser(_)) {
        state.send(TransportEvent::BrowserDisconnected { client_id });
    }
}

#[cfg(any(test, feature = "test-gh-guard"))]
pub fn hook_forward_authorized(headers: &HeaderMap, expected_token: &str) -> bool {
    bearer_token(headers)
        .is_some_and(|token| crate::agent_capability::constant_time_token_eq(token, expected_token))
}

fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .filter(|token| !token.is_empty())
}

fn agent_capability_principal(
    headers: &HeaderMap,
    state: &TransportState,
) -> Option<AgentSessionPrincipal> {
    state
        .agent_capabilities
        .authenticate(bearer_token(headers)?)
}

fn agent_capability_grant(
    headers: &HeaderMap,
    state: &TransportState,
) -> Option<AgentCapabilityGrant> {
    let token = bearer_token(headers)?.to_string();
    let principal = state.agent_capabilities.authenticate(&token)?;
    Some(AgentCapabilityGrant::new(token, principal))
}

#[cfg(any(test, feature = "test-gh-guard"))]
impl ClientHub {
    pub fn register_pane_for_test(&self, id: String) -> Arc<ClientQueue> {
        self.register_pane(id)
    }
    pub fn first_agent_queue_for_test(&self) -> Option<Arc<ClientQueue>> {
        self.clients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .find(|registration| !registration.receives_broadcasts)
            .map(|registration| registration.queue.clone())
    }
    pub fn scopes_for_test(&self) -> Vec<ClientScope> {
        self.clients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .map(|registration| registration.scope.clone())
            .collect()
    }
}
#[cfg(any(test, feature = "test-gh-guard"))]
impl ClientQueue {
    pub fn len_for_test(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entries
            .len()
    }
    pub fn enqueue_workspace_for_test(&self, payload: Arc<str>) -> bool {
        self.enqueue(&PreparedOutbound {
            payload: SharedOutboundPayload::Serialized(payload),
            source_project: None,
            kind: "workspace_state",
            coalesce_key: None,
            repair_pane_id: None,
            class: QueueClass::IdempotentLatest,
            terminal_pane: None,
            stream_seq: None,
        })
    }
}
#[cfg(any(test, feature = "test-gh-guard"))]
pub async fn send_agent_self_close_acceptance_for_test<S>(
    sender: &mut S,
    acceptance: AgentSelfCloseDirectAcceptance,
    deadline: Duration,
) where
    S: futures_util::Sink<Message> + Unpin,
{
    send_agent_self_close_acceptance(sender, acceptance, deadline).await;
}

#[cfg(test)]
mod tests {
    #[cfg(any(unix, windows))]
    #[test]
    fn closing_a_client_revokes_its_native_input_permit_without_a_writer_wait() {
        use super::{ClientHub, ClientScope};
        use crate::mobile_input_permit::NativeInputPermit;
        let project = gwt_core::paths::project_scope_hash(std::path::Path::new("/mobile-fixture"));
        let clients = ClientHub::default();
        clients.register_scoped("phone".into(), ClientScope::Project(project.clone()));
        let binding = clients.capture_project_binding("phone").unwrap();
        let permit = NativeInputPermit::new().unwrap();
        assert_eq!(binding.with_native_permit(&project, &permit, || 1), Some(1));
        clients.unregister("phone");
        assert!(permit.is_revoked());
        assert_eq!(binding.with_native_permit(&project, &permit, || 2), None);
        clients.register_scoped("phone".into(), ClientScope::Project(project.clone()));
        let fresh = NativeInputPermit::new().unwrap();
        assert_eq!(
            clients
                .capture_project_binding("phone")
                .unwrap()
                .with_native_permit(&project, &fresh, || 3),
            Some(3)
        );
        assert!(!fresh.is_revoked());
    }

    // mobile-remote-access FR-030
    #[test]
    fn a_pane_that_takes_a_closed_ones_id_does_not_get_its_phones_size() {
        use super::{BackendEvent, ClientHub, ClientScope, OutboundEvent};
        let project = gwt_core::paths::project_scope_hash(std::path::Path::new("/mobile-fixture"));
        let clients = ClientHub::default();
        clients.register_scoped("browser".into(), ClientScope::Project(project.clone()));
        let open = crate::persistence::default_workspace_state().windows[..1].to_vec();
        let kept = open[0].id.clone();
        for pane in [kept.as_str(), "closed"] {
            assert_eq!(
                clients.take_pane_grid(&project, pane, 45, 30),
                Some((45, 30))
            );
        }
        clients.dispatch(vec![OutboundEvent::project(
            project.clone(),
            BackendEvent::WorkspaceState {
                workspace: crate::AppStateView {
                    app_version: "test".into(),
                    tabs: vec![crate::ProjectTabView {
                        id: "tab-1".into(),
                        project_key: project.to_string(),
                        title: "Project".into(),
                        project_root: "/project".into(),
                        place_names: Vec::new(),
                        project_scope: project.to_string(),
                        kind: crate::ProjectKind::Git,
                        workspace: crate::WorkspaceView {
                            windows: open,
                            work_items: Vec::new(),
                            launches: Vec::new(),
                            not_resumed: Vec::new(),
                        },
                        running_agent_count: 0,
                        running_agents: Vec::new(),
                        execution: None,
                    }],
                    active_tab_id: None,
                    recent_projects: Vec::new(),
                },
            },
        )]);
        let sized = |pane: &str| clients.record_pane_grid("browser", pane, 120, 32);
        assert_eq!(sized("closed"), Ok(()));
        assert_eq!(sized(&kept), Err((45, 30)));
    }

    #[test]
    fn issue_3713_direct_self_close_refusal_crosses_the_origin_socket_with_recovery() {
        use futures_util::{SinkExt, StreamExt};
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                let socket = tokio_tungstenite::accept_async(stream).await.unwrap();
                let mut sender = socket.with(|message: axum::extract::ws::Message| {
                    let axum::extract::ws::Message::Text(text) = message else {
                        panic!("expected text response")
                    };
                    futures_util::future::ready(Ok::<_, tokio_tungstenite::tungstenite::Error>(
                        tokio_tungstenite::tungstenite::Message::Text(text.as_str().into()),
                    ))
                });
                super::send_agent_self_close_response(
                    &mut sender,
                    Err(crate::agent_capability::AgentSelfCloseRefusal {
                        window_id: "tab::own".into(),
                        reason: "unread evidence; run board.show all:true".into(),
                    }),
                    std::time::Duration::from_secs(1),
                )
                .await;
            });
            let (mut client, _) = tokio_tungstenite::connect_async(format!("ws://{address}"))
                .await
                .unwrap();
            let message = client.next().await.unwrap().unwrap();
            let payload: serde_json::Value =
                serde_json::from_str(message.to_text().unwrap()).unwrap();
            assert_eq!(payload["kind"], "pane_close_result");
            assert_eq!(payload["ok"], false);
            assert_eq!(payload["window_id"], "tab::own");
            assert!(payload["reason"].as_str().unwrap().contains("board.show"));
            server.await.unwrap();
        });
    }

    #[test]
    fn supported_agent_notifications_are_host_global_and_project_events_stay_scoped() {
        use super::{DispatchTarget, OutboundEvent};
        use crate::BackendEvent;
        for event in [
            BackendEvent::SupportedAgentList {
                agents: Vec::new(),
                auto_update: false,
                maintenance_pending: false,
            },
            BackendEvent::SupportedAgentMaintenance {
                agent_id: "codex".into(),
                pending: false,
                success: Some(true),
                message: "Updated".into(),
                before_version: None,
                after_version: Some("1.2.3".into()),
            },
        ] {
            assert!(matches!(
                OutboundEvent::broadcast(event).target,
                DispatchTarget::All
            ));
        }
        assert!(std::panic::catch_unwind(|| OutboundEvent::broadcast(
            BackendEvent::CloneProjectError {
                message: "project error".into(),
                existing_project_key: None,
            }
        ))
        .is_err());
    }
    use super::*;
    use crate::{AttachmentProgressPhase, KnowledgeKind, KnowledgeSemanticRetry};
    use gwt_core::repo_hash::ProjectKey;
    use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message as WireMessage};
    #[test]
    fn browser_lifetime_ignores_agent_connections_and_remembers_disconnect() {
        let clients = ClientHub::default();
        clients.register_pane("agent".into());
        assert_eq!(clients.browser_session_state(), (0, false));
        clients.register_scoped("browser".into(), ClientScope::Hub);
        assert_eq!(clients.browser_session_state(), (1, true));
        clients.unregister("browser");
        assert_eq!(clients.browser_session_state(), (1, false));
        clients.register_scoped("browser".into(), ClientScope::Hub);
        clients.unregister("browser");
        assert_eq!(clients.browser_session_state(), (2, false));
        assert!(clients.has_clients());
    }

    #[test]
    fn project_browser_membership_excludes_hub_panes_and_disconnected_clients() {
        let clients = ClientHub::default();
        let key = project_a();
        clients.register_pane("agent".into());
        clients.register_scoped("hub".into(), ClientScope::Hub);
        clients.register_scoped("a".into(), ClientScope::Project(key.clone()));
        clients.register_scoped(
            "b".into(),
            ClientScope::Project(ProjectKey::parse("fedcba9876543210").unwrap()),
        );
        assert_eq!(clients.project_browser_client_ids(&key), ["a"]);
        clients.unregister("a");
        assert!(clients.project_browser_client_ids(&key).is_empty());
    }
    #[tokio::test]
    async fn project_projection_splices_are_opt_in_with_independent_text_bases() {
        use super::{
            client_session_with_projection_splices, projection_splice, PreparedActiveWorkKind,
            ProjectionSpliceVersion,
        };
        use axum::{extract::ws::WebSocketUpgrade, routing::get, Router};
        use futures_util::{SinkExt, StreamExt};
        use std::{sync::Arc, time::Duration};
        use tokio_tungstenite::tungstenite::Message as WireMessage;

        let clients = super::ClientHub::default();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let state = super::TransportState::new(
            clients.clone(),
            Default::default(),
            "splice-test".into(),
            Arc::new(move |event| {
                let _ = tx.send(event);
            }),
        );
        let app = Router::new().route(
            "/{mode}",
            get(
                move |axum::extract::Path(mode): axum::extract::Path<String>,
                      ws: WebSocketUpgrade| {
                    let state = state.clone();
                    async move {
                        ws.on_upgrade(move |socket| {
                            client_session_with_projection_splices(
                                socket,
                                state,
                                super::ClientScope::Project(project_a()),
                                ProjectionSpliceVersion::from_query(&mode),
                            )
                        })
                    }
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        // SPEC developer-mode AC-002: recording changes nothing in what arrives,
        // and every record has the size that went over the wire.
        crate::perf::developer::start_capture(crate::perf::developer::CaptureScope::Sent, 60)
            .unwrap();
        let mut arrived = Vec::new();
        for mode in ["text", "1", "2", "2"] {
            let (mut socket, _) =
                tokio_tungstenite::connect_async(format!("ws://{address}/{mode}"))
                    .await
                    .unwrap();
            socket
                .send(WireMessage::text(r#"{"kind":"frontend_ready"}"#))
                .await
                .unwrap();
            let client_id = loop {
                // test-hygiene: allow-wall-clock-deadline Bound fixture I/O while waiting for the socket's frontend_ready event.
                let event = tokio::time::timeout(Duration::from_secs(5), rx.recv())
                    .await
                    .expect("frontend_ready dispatch deadline")
                    .expect("transport closed before frontend_ready");
                if let super::TransportEvent::BrowserFrontend { client_id, .. } = event {
                    break client_id;
                }
            };
            for seq in [1, 2] {
                for (kind, channel) in [
                    (PreparedActiveWorkKind::Full, 1),
                    (PreparedActiveWorkKind::Patch, 2),
                ] {
                    let event_kind = kind.event_kind();
                    let content = "日次🫧".repeat(1024);
                    let frame = |time| {
                        format!(
                            r#"{{"kind":"{event_kind}","time":{time},"projection":"{content}"}}"#
                        )
                    };
                    let next = frame(seq);
                    clients.dispatch_prepared_active_work(
                        kind,
                        Arc::from(next.as_str()),
                        super::DispatchTarget::Client(client_id.clone()),
                    );
                    // test-hygiene: allow-wall-clock-deadline A real frame bounds the transport contract.
                    let received = tokio::time::timeout(Duration::from_secs(5), socket.next())
                        .await
                        .unwrap()
                        .unwrap()
                        .unwrap();
                    arrived.push(received.len() as u64);
                    if mode != "text" && seq == 2 {
                        let WireMessage::Binary(bytes) = received else {
                            panic!("expected splice frame");
                        };
                        assert_eq!(bytes[4], channel);
                        assert_eq!(&bytes[5..13], &1_u64.to_le_bytes());
                        assert_eq!(&bytes[13..21], &2_u64.to_le_bytes());
                        assert_eq!(projection_splice::replay(&frame(1), &bytes), next);
                    } else {
                        let WireMessage::Text(text) = received else {
                            panic!("expected the original projection text for channel {channel}, sequence {seq}");
                        };
                        assert_eq!(text.as_str(), next.as_str());
                    }
                }

                let roster = |revision| BackendEvent::AgentRoster {
                    request_id: Some(format!("roster-{revision}")),
                    roster: crate::AgentRosterView {
                        tuning_choices: None,
                        project_key: project_a().to_string(),
                        project_name: "project".into(),
                        repository: None,
                        revision,
                        revision_decimal: revision.to_string(),
                        members: Vec::new(),
                        capacity: 0,
                        total_enabled: 0,
                        recommended_capacity: None,
                        earlier_history: Vec::new(),
                        earlier_unlisted: 0,
                        past_contributors: vec![crate::AgentPastContributorView {
                            session_id: "test-session".into(),
                            name: "日本語🫧".repeat(64),
                            kind: "implementation".into(),
                            issue_numbers: vec![42],
                            other_repository_issue_numbers: Vec::new(),
                            first_posted_at: None,
                            last_posted_at: None,
                            post_count: Some(0),
                            recorded: false,
                        }],
                        past_complete: true,
                        by_session: Default::default(),
                        error: None,
                    },
                };
                let event = roster(seq);
                let raw = serde_json::to_string(&event).unwrap();
                clients.dispatch(vec![super::OutboundEvent::reply(&client_id, event)]);
                // test-hygiene: allow-wall-clock-deadline A real roster frame establishes progress.
                let received = tokio::time::timeout(Duration::from_secs(5), socket.next())
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap();
                arrived.push(received.len() as u64);
                if mode == "2" && seq == 2 {
                    let WireMessage::Binary(bytes) = received else {
                        panic!("expected a v2 roster splice");
                    };
                    assert_eq!(bytes[4], 3);
                    assert_eq!(&bytes[5..13], &1_u64.to_le_bytes());
                    assert_eq!(&bytes[13..21], &2_u64.to_le_bytes());
                    let base = serde_json::to_string(&roster(1)).unwrap();
                    assert_eq!(projection_splice::replay(&base, &bytes), raw);
                } else {
                    let WireMessage::Text(text) = received else {
                        panic!("expected the original roster JSON for this capability/sequence");
                    };
                    assert_eq!(text.as_str(), raw);
                }

                let usage = BackendEvent::ProviderUsage {
                    accounts: Vec::new(),
                    sessions: Vec::new(),
                    consumption: Vec::new(),
                    providers: Vec::new(),
                };
                let raw_usage = serde_json::to_string(&usage).unwrap();
                clients.dispatch(vec![super::OutboundEvent::reply(&client_id, usage)]);
                // test-hygiene: allow-wall-clock-deadline Provider usage stays text at both levels.
                let received = tokio::time::timeout(Duration::from_secs(5), socket.next())
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap();
                arrived.push(received.len() as u64);
                assert!(matches!(received, WireMessage::Text(text) if text.as_str() == raw_usage));
            }
            socket.close(None).await.unwrap();
        }
        server.abort();
        let recorded: Vec<_> = crate::perf::developer::stop_and_list()
            .into_iter()
            .filter_map(|(_, bytes)| bytes)
            .collect();
        assert_eq!(recorded, arrived);
    }

    fn project_a() -> ProjectKey {
        ProjectKey::parse("0123456789abcdef").unwrap()
    }
    fn transport_all(event: BackendEvent) -> OutboundEvent {
        OutboundEvent {
            target: DispatchTarget::All,
            event,
            knowledge_wire_metadata: None,
            terminal_stream_seq: None,
            terminal_project: None,
            error_origin: None,
            knowledge_load_timing: None,
        }
    }

    #[test]
    fn knowledge_load_transport_records_dispatch_wait_and_send_deadlines() {
        let log = tempfile::NamedTempFile::new().unwrap();
        let subscriber = tracing_subscriber::fmt()
            .json()
            .with_max_level(tracing::Level::INFO)
            .with_writer(log.reopen().unwrap())
            .finish();
        let _log_guard = tracing::subscriber::set_default(subscriber);
        let event = BackendEvent::KnowledgeEntries {
            id: "tab-1::issue-1".into(),
            knowledge_kind: KnowledgeKind::Issue,
            request_id: Some(5543),
            revision: "cached".into(),
            entries: Vec::new(),
            selected_number: None,
            empty_message: None,
            refresh_enabled: false,
            cache_revision: None,
        };
        let now = Instant::now();
        let mut outbound = OutboundEvent::reply("client", event.clone());
        outbound.knowledge_load_timing = Some(KnowledgeLoadTiming {
            queued_at: now - Duration::from_secs(61),
            dispatch_enqueued_at: now - Duration::from_secs(60),
        });
        assert_eq!(
            prepare_outbound_event(&outbound).payload.as_ref(),
            serde_json::to_string(&event).unwrap(),
            "request timing is internal and must not change the wire payload"
        );
        ClientHub::default().dispatch(vec![outbound]);
        let records: Vec<serde_json::Value> = std::fs::read_to_string(log.path())
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .filter(|record: &serde_json::Value| record["target"] == "gwt::knowledge_load")
            .collect();
        for stage in ["dispatch_wait", "send"] {
            let fields = &records
                .iter()
                .find(|record| record["fields"]["stage"] == stage)
                .unwrap_or_else(|| panic!("missing {stage} timing"))["fields"];
            assert_eq!(fields["window_id"], "tab-1::issue-1");
            assert_eq!(fields["request_id"], "Some(5543)");
            assert_eq!(fields["client_id"], "client");
            assert_eq!(fields["status"], "completed");
            assert_eq!(fields["deadline_exceeded_stage"], stage);
            assert!(fields["elapsed_ms"].as_f64().unwrap() >= 61_000.0);
            assert!(fields["duration_ms"].as_f64().unwrap() >= 0.0);
        }
        let wait = records
            .iter()
            .find(|record| record["fields"]["stage"] == "dispatch_wait")
            .unwrap();
        assert!(wait["fields"]["duration_ms"].as_f64().unwrap() >= 60_000.0);
    }

    #[tokio::test]
    async fn authenticated_http_and_websocket_dispatch_without_gui() {
        let project = tempfile::tempdir().expect("project");
        let registry = crate::agent_capability::AgentCapabilityRegistry::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let issuer = crate::agent_capability::AgentCapabilityIssuer::new(
            format!("http://{addr}/internal/hook-live"),
            format!("ws://{addr}/ws"),
            format!("ws://{addr}/internal/pane-ws"),
            registry.clone(),
        );
        let grant = issuer.issue(project.path(), "transport-session").unwrap();
        let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
        let clients = ClientHub::default();
        let state = TransportState::new(
            clients.clone(),
            registry,
            "test-host".into(),
            std::sync::Arc::new(move |event| {
                let _ = events.send(event);
            }),
        );
        let app = agent_router(state, AccessLogSink::default());
        let hook_log = tempfile::NamedTempFile::new().unwrap();
        let subscriber = tracing_subscriber::fmt()
            .json()
            .with_max_level(tracing::Level::INFO)
            .with_writer(hook_log.reopen().unwrap())
            .finish();
        let _log_guard = tracing::subscriber::set_default(subscriber);
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await
            .unwrap();
        });
        crate::launch_trace::send("launch:test-8812", "transport-session");
        let rejected = reqwest::Client::new()
            .post(format!("http://{addr}/internal/hook-live"))
            .bearer_auth(&grant.token)
            .json(&serde_json::json!({
                "kind": "runtime_state", "gwt_session_id": "private-forged-session",
                "source_event": "private-hook-content", "occurred_at": "2026-09-28T00:00:00Z"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(rejected.status(), StatusCode::UNAUTHORIZED);
        let response = reqwest::Client::new()
            .post(format!("http://{addr}/internal/hook-live"))
            .bearer_auth(&grant.token)
            .json(&serde_json::json!({
                "kind": "runtime_state", "gwt_session_id": "transport-session",
                "source_event": "PostToolUse", "occurred_at": "2026-09-28T00:00:00Z",
                "agent_session_id": "private-provider-id", "message": "private-hook-content"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::NO_CONTENT);
        assert!(matches!(
            // test-hygiene: allow-wall-clock-deadline Bound delivery of the actual authenticated HTTP request; channel receipt establishes progress.
            tokio::time::timeout(std::time::Duration::from_secs(5), received.recv())
                .await
                .unwrap(),
            Some(TransportEvent::AuthenticatedRuntimeHook { .. })
        ));
        let text = std::fs::read_to_string(hook_log.path()).unwrap();
        let records: Vec<serde_json::Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let receipt = records
            .iter()
            .find(|record| record["target"] == "gwt.hook.delivery")
            .expect("authenticated receipt must survive outside the access ring");
        assert_eq!(receipt["level"], "INFO");
        assert_eq!(receipt["fields"]["stage"], "receipt");
        assert_eq!(receipt["fields"]["gwt_session_id"], "transport-session");
        assert_eq!(receipt["fields"]["source_event"], "PostToolUse");
        assert_eq!(receipt["fields"]["occurred_at"], "2026-09-28T00:00:00Z");
        assert!(
            records.iter().any(|record| {
                record["fields"]["stage"] == "hook_auth"
                    && record["fields"]["outcome"] == "session_mismatch"
            }),
            "a received but rejected hook must be distinguishable from no receipt"
        );
        let steps: Vec<_> = records
            .iter()
            .map(|r| &r["fields"])
            .filter(|f| f["delivery_id"] == "launch:test-8812")
            .map(|f| (f["stage"].as_str().unwrap(), f["outcome"].as_str().unwrap()))
            .collect();
        assert_eq!(
            steps,
            [
                ("initial_send", "spawn_requested"),
                ("hook_receipt", "received"),
                ("hook_auth", "session_mismatch"),
                ("hook_receipt", "received"),
                ("hook_auth", "authenticated")
            ]
        );
        assert!(!text.contains("private-forged-session"));
        for private in [
            grant.token.as_str(),
            "private-provider-id",
            "private-hook-content",
        ] {
            assert!(
                !text.contains(private),
                "receipt must contain correlation metadata only"
            );
        }
        let mut request = format!("ws://{addr}/internal/pane-ws")
            .into_client_request()
            .unwrap();
        request.headers_mut().insert(
            "Authorization",
            format!("Bearer {}", grant.token).parse().unwrap(),
        );
        let (mut socket, _) = tokio_tungstenite::connect_async(request.clone())
            .await
            .unwrap();
        socket
            .send(WireMessage::Text(r#"{"kind":"frontend_ready"}"#.into()))
            .await
            .unwrap();
        assert!(matches!(
            // test-hygiene: allow-wall-clock-deadline Hang guard only; receipt of the frontend-ready event decides the verdict.
            tokio::time::timeout(gwt_core::deadline_budget::HANG_GUARD, received.recv())
                .await
                .unwrap(),
            Some(TransportEvent::AgentFrontend {
                request: crate::agent_capability::AgentFrontendRequest::Ready,
                ..
            })
        ));
        let fixture_deadline = std::time::Duration::from_secs(5);
        let pane_id = "test-tab::own";
        let workspace = serde_json::json!({
            "kind": "workspace_state",
            "workspace": {
                "app_version": "test",
                "active_tab_id": "test-tab",
                "recent_projects": [],
                "tabs": [{
                    "id": "test-tab",
                    "project_root": project.path(),
                    "workspace": { "windows": [{ "id": pane_id }] }
                }]
            }
        });
        assert!(!clients
            .first_agent_queue_for_test()
            .unwrap()
            .enqueue_workspace_for_test(workspace.to_string().into()));
        // test-hygiene: allow-wall-clock-deadline Bound fixture I/O while workspace receipt establishes progress.
        let workspace_reply = tokio::time::timeout(fixture_deadline, socket.next())
            .await
            .expect("pane workspace reply deadline")
            .expect("transport closed before pane workspace")
            .unwrap();
        let workspace_reply: serde_json::Value =
            serde_json::from_str(workspace_reply.to_text().unwrap()).unwrap();
        assert_eq!(workspace_reply["kind"], "workspace_state");
        assert!(!clients
            .first_agent_queue_for_test()
            .unwrap()
            .enqueue(&prepare_outbound(&BackendEvent::PaneSyncComplete {
                empty_window_ids: vec![pane_id.into()],
                busy_window_ids: vec![],
                unavailable_window_ids: vec![],
                failed_window_ids: vec![],
            })));
        // test-hygiene: allow-wall-clock-deadline Bound fixture I/O while waiting for the completion frame.
        let completion = tokio::time::timeout(fixture_deadline, socket.next())
            .await
            .expect("pane sync completion deadline")
            .expect("transport closed before pane sync completion")
            .unwrap();
        let completion: serde_json::Value =
            serde_json::from_str(completion.to_text().unwrap()).unwrap();
        assert_eq!(completion["kind"], "pane_sync_complete");
        assert_eq!(completion["empty_window_ids"], serde_json::json!([pane_id]));
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(11)).await;
        tokio::time::resume();

        socket
            .send(WireMessage::Text(
                serde_json::json!({
                    "kind": "close_window",
                    "id": pane_id,
                    "request_id": "stalled-close"
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();
        // test-hygiene: allow-wall-clock-deadline Bound fixture I/O while the queued request establishes progress.
        let close_event = tokio::time::timeout(fixture_deadline, received.recv())
            .await
            .expect("pane close dispatch deadline");
        let Some(TransportEvent::AgentFrontend {
            request:
                crate::agent_capability::AgentFrontendRequest::CloseWindow {
                    responder: Some(stalled_owner),
                    ..
                },
            ..
        }) = close_event
        else {
            panic!("the correlated pane close must reach the Owner queue");
        };
        // Hold the responder without accepting the close, as a stalled Owner would.
        // The transport is responsible for ending the wait with a failure reply.
        // test-hygiene: allow-wall-clock-deadline Exercise the production WebSocket acceptance timeout.
        let reply = tokio::time::timeout(fixture_deadline, socket.next())
            .await
            .expect("pane close reply deadline")
            .expect("transport closed without a pane close result")
            .unwrap();
        let reply: serde_json::Value = serde_json::from_str(reply.to_text().unwrap()).unwrap();
        assert_eq!(reply["kind"], "pane_close_result");
        assert_eq!(reply["ok"], false);
        assert_eq!(reply["window_id"], pane_id);
        assert_eq!(reply["reason"], "pane_close_acceptance_timeout");
        assert!(!stalled_owner.refuse(pane_id.into(), "late result".into()));

        let (mut reader, _) = tokio_tungstenite::connect_async(request).await.unwrap();
        reader
            .send(WireMessage::Text(r#"{"kind":"frontend_ready"}"#.into()))
            .await
            .unwrap();
        // test-hygiene: allow-wall-clock-deadline Bound fixture I/O while dispatch establishes the timer start.
        let read_event = tokio::time::timeout(fixture_deadline, received.recv())
            .await
            .expect("stalled pane sync dispatch deadline");
        let Some(TransportEvent::AgentFrontend {
            client_id: reader_id,
            request: crate::agent_capability::AgentFrontendRequest::Ready,
            ..
        }) = read_event
        else {
            panic!("expected pane sync dispatch");
        };
        assert!(clients.scope(&reader_id).is_some());
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(11)).await;
        tokio::time::resume();
        // test-hygiene: allow-wall-clock-deadline Bound fixture I/O after advancing the transport timer.
        let reply = tokio::time::timeout(fixture_deadline, reader.next())
            .await
            .expect("stalled pane sync must receive a transport response")
            .expect("transport must send a close frame")
            .unwrap();
        let WireMessage::Close(Some(frame)) = reply else {
            panic!("expected a pane sync timeout close frame, got {reply:?}");
        };
        assert_eq!(u16::from(frame.code), 1013);
        assert_eq!(frame.reason, "pane_sync_timeout");
        assert!(clients.scope(&reader_id).is_none());
        server.abort();
    }
    #[test]
    fn pane_name_wire_refuses_target_and_authority_claims() {
        let request = serde_json::json!({
            "kind": "pane_name", "candidate": "Aster", "request_id": "request-1"
        });
        assert!(decode_frontend_event(&request.to_string()).is_ok());
        for forbidden in ["id", "window_id", "session_id", "project_root", "name"] {
            let mut foreign = request.clone();
            foreign[forbidden] = serde_json::json!("foreign");
            assert!(
                decode_frontend_event(&foreign.to_string()).is_err(),
                "accepted {forbidden}"
            );
        }
    }

    #[test]
    fn pane_name_separates_metadata_read_from_producing_assignment_and_refuses_browser() {
        let project = tempfile::tempdir().expect("project");
        let request = || {
            serde_json::from_value::<FrontendEvent>(serde_json::json!({
                "kind": "pane_name", "candidate": "Aster",
                "request_id": "72fc3cd4-ad49-43e3-bf3d-d791357643a3"
            }))
            .expect("self-naming wire request")
        };
        let binding = gwt_agent::SessionExecutionBinding {
            schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
            session_id: "session-name".to_string(),
            repo_hash: "repo-name".to_string(),
            owner_kind: "issue".to_string(),
            owner_number: 3824,
            identity: gwt_agent::ExecutionBindingIdentity {
                generation_id: "generation-name".to_string(),
                binding_id: "binding-name".to_string(),
                ledger_head_hash: "head-name".to_string(),
            },
            capability_generation: 1,
        };
        let bound =
            AgentSessionPrincipal::for_test_bound(project.path(), "session-name", binding.clone())
                .unwrap();
        let inspection = AgentSessionPrincipal::for_test(project.path(), "session-name").unwrap();
        let prepared =
            AgentSessionPrincipal::for_test_prepared(project.path(), "session-name", binding)
                .unwrap();
        for principal in [inspection, prepared] {
            let scope = AgentPaneSessionScope::new(AgentCapabilityGrant::new(
                "observation-capability".to_string(),
                principal,
            ));
            let read = scope
                .filter_inbound(request())
                .expect("own-name metadata read");
            assert!(!read.mutates_host_state());
            assert!(!read.requires_producing_authority());
        }
        let scope = AgentPaneSessionScope::new(AgentCapabilityGrant::new(
            "producing-capability".to_string(),
            bound,
        ));
        let name_request = scope
            .filter_inbound(request())
            .expect("producing self-name request");
        assert!(name_request.mutates_host_state());
        assert!(name_request.requires_producing_authority());
        let browser = ClientSessionScope::Browser(ClientScope::Hub);
        assert!(browser.filter_inbound(request()).is_none());
    }

    #[test]
    fn connected_agent_scope_refreshes_same_bearer_after_prepared_promotion() {
        let project = tempfile::tempdir().expect("project tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(project.path());
        let registry = AgentCapabilityRegistry::default();
        let binding = gwt_agent::SessionExecutionBinding {
            schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
            session_id: "session-connected-promotion".to_string(),
            repo_hash: "repo-connected-promotion".to_string(),
            owner_kind: "issue".to_string(),
            owner_number: 2359,
            identity: gwt_agent::ExecutionBindingIdentity {
                generation_id: "generation-connected-promotion".to_string(),
                binding_id: "binding-connected-promotion".to_string(),
                ledger_head_hash: "head-connected-promotion".to_string(),
            },
            capability_generation: 2,
        };
        let token = registry
            .issue_prepared(
                project.path(),
                "session-connected-promotion",
                binding.clone(),
            )
            .expect("Prepared capability");
        let grant = AgentCapabilityGrant::new(
            token.clone(),
            registry
                .authenticate(&token)
                .expect("authenticate Prepared capability"),
        );
        let mut scope = ClientSessionScope::Agent(AgentPaneSessionScope::new(grant));
        assert!(scope
            .filter_inbound(FrontendEvent::PaneSendInput {
                session_id: "session-connected-promotion".to_string(),
                text: "before-promotion".to_string(),
                request_id: None,
            })
            .is_none());

        registry
            .promote_prepared(&token, &binding)
            .expect("promote exact Prepared capability");
        assert!(
            scope.refresh_agent_grant(&registry),
            "an already-connected socket must refresh the same bearer"
        );
        assert!(matches!(
            scope.filter_inbound(FrontendEvent::PaneSendInput {
                session_id: "session-connected-promotion".to_string(),
                text: "after-promotion".to_string(),
                request_id: None,
            }),
            Some(ScopedFrontendRequest::Agent {
                request: AgentFrontendRequest::SendInput { text, .. },
                ..
            }) if text == "after-promotion"
        ));
    }

    #[test]
    fn bearer_token_parser_rejects_missing_empty_and_non_bearer_values() {
        let mut headers = HeaderMap::new();
        assert_eq!(bearer_token(&headers), None);

        headers.insert(AUTHORIZATION, "Bearer ".parse().expect("empty bearer"));
        assert_eq!(bearer_token(&headers), None);

        headers.insert(
            AUTHORIZATION,
            "bearer capability".parse().expect("lowercase bearer"),
        );
        assert_eq!(bearer_token(&headers), None);

        headers.insert(
            AUTHORIZATION,
            "Basic capability".parse().expect("basic authorization"),
        );
        assert_eq!(bearer_token(&headers), None);

        headers.insert(
            AUTHORIZATION,
            "Bearer capability".parse().expect("bearer authorization"),
        );
        assert_eq!(bearer_token(&headers), Some("capability"));
    }

    /// Fleet inventory is the first message on a lightweight socket. Its
    /// authoritative project scope also seeds the following exact close.
    #[test]
    fn agent_pane_scope_limits_fleet_inventory_and_generation_close() {
        let project = tempfile::tempdir().unwrap();
        let foreign = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(project.path());
        let principal = AgentSessionPrincipal::for_test(project.path(), "pm-session").unwrap();
        let mut scope = AgentPaneSessionScope::new(AgentCapabilityGrant::new(
            "test-capability".into(),
            principal,
        ));
        assert!(
            scope.allowed_window_ids.is_empty(),
            "a fresh fleet socket has no workspace projection"
        );
        let list = serde_json::from_value(serde_json::json!({"kind":"list_fleet_panes"})).unwrap();
        assert!(scope
            .filter_inbound(list)
            .is_some_and(|request| !request.mutates_host_state()));
        let close = |id| {
            serde_json::from_value(serde_json::json!({
                "kind":"close_fleet_pane", "request_id":"84ef22cc-44ef-415d-b4c4-06a6d4cc7416",
                "id":id, "session_id":"target-session", "child_pid":123, "child_started_at":456
            }))
            .unwrap()
        };
        let inventory = scope
            .filter_outbound(
                serde_json::json!({
                    "kind":"fleet_pane_list", "project_root":project.path(), "panes":[
                        {"window_id":"owned-window", "session_id":"owned-session", "project_root":project.path()},
                        {"window_id":"foreign-window", "session_id":"foreign-session", "project_root":foreign.path()},
                        {"window_id":"unscoped-window", "session_id":"unscoped-session"}
                    ]
                })
                .to_string(),
            )
            .expect("fleet inventory reaches its client");
        let inventory: serde_json::Value = serde_json::from_str(&inventory).unwrap();
        assert_eq!(inventory["panes"].as_array().unwrap().len(), 1);
        assert_eq!(inventory["panes"][0]["window_id"], "owned-window");
        assert!(scope
            .filter_inbound(close("owned-window"))
            .is_some_and(
                |request| request.mutates_host_state() && !request.requires_producing_authority()
            ));
        assert!(scope.filter_inbound(close("foreign-window")).is_none());
        assert!(scope.filter_inbound(close("unscoped-window")).is_none());
        scope
            .filter_outbound(
                serde_json::json!({
                    "kind":"fleet_pane_list", "project_root":project.path(), "panes":[
                        {"window_id":"new-owned-window", "project_root":project.path()}
                    ]
                })
                .to_string(),
            )
            .expect("a fresh atomic inventory replaces stale membership");
        assert!(scope.filter_inbound(close("new-owned-window")).is_some());
        assert!(scope.filter_inbound(close("owned-window")).is_none());
        let result = serde_json::json!({
            "kind":"fleet_pane_close_result", "request_id":"84ef22cc-44ef-415d-b4c4-06a6d4cc7416",
            "window_id":"owned-window", "ok":false, "reason":"runtime changed"
        })
        .to_string();
        assert_eq!(scope.filter_outbound(result.clone()), Some(result));
    }

    #[test]
    fn agent_pane_scope_limits_recovery_to_project_windows() {
        let project = tempfile::tempdir().expect("project");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(project.path());
        let principal = AgentSessionPrincipal::for_test(project.path(), "pm-session")
            .expect("observation principal");
        let mut scope = AgentPaneSessionScope::new(AgentCapabilityGrant::new(
            "test-capability".to_string(),
            principal,
        ));
        scope.allowed_window_ids.insert("owned-window".to_string());
        let request = |id: &str| {
            serde_json::from_value::<FrontendEvent>(serde_json::json!({
                "kind": "recover_restored_window", "id": id, "session_id": "restored-session",
                "child_pid": 123, "child_started_at": 456
            }))
            .expect("recovery request")
        };

        assert!(scope
            .filter_inbound(request("owned-window"))
            .is_some_and(
                |request| request.mutates_host_state() && !request.requires_producing_authority()
            ));
        assert!(scope.filter_inbound(request("foreign-window")).is_none());
    }

    #[test]
    fn agent_pane_scope_allows_observation_grant_close_and_passes_close_result() {
        let project = tempfile::tempdir().expect("project tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(project.path());
        let foreign = tempfile::tempdir().expect("foreign tempdir");
        let principal =
            AgentSessionPrincipal::for_test(project.path(), "session-pm").expect("agent principal");
        assert!(
            !principal.authorizes_producing_mutation(),
            "test precondition: the PM-shaped principal is observation-only"
        );
        let mut scope = super::AgentPaneSessionScope::new(super::AgentCapabilityGrant::new(
            "test-capability".to_string(),
            principal,
        ));
        let workspace = serde_json::json!({
            "kind": "workspace_state",
            "workspace": {
                "app_version": "test",
                "active_tab_id": "tab-owned",
                "recent_projects": [],
                "tabs": [
                    {
                        "id": "tab-owned",
                        "project_root": project.path(),
                        "workspace": { "windows": [{
                            "id": "tab-owned::agent-1",
                            "preset": "codex",
                            "status": "running",
                            "session_id": "target-session"
                        }] }
                    },
                    {
                        "id": "tab-foreign",
                        "project_root": foreign.path(),
                        "workspace": { "windows": [{ "id": "tab-foreign::agent-2" }] }
                    }
                ]
            }
        });
        scope
            .filter_outbound(workspace.to_string())
            .expect("workspace projection populates allowed ids");

        assert!(
            matches!(
                scope.filter_inbound(FrontendEvent::CloseWindow {
                    id: "tab-owned::agent-1".to_string(),
                    request_id: None,
                }),
                Some(super::AgentFrontendRequest::CloseWindow { .. })
            ),
            "an observation grant must be able to request a scoped peer close (Issue #3629 AC-9)"
        );
        assert!(
            scope
                .filter_inbound(FrontendEvent::CloseWindow {
                    id: "tab-foreign::agent-2".to_string(),
                    request_id: None,
                })
                .is_none(),
            "a foreign-project window stays out of reach"
        );
        scope.allowed_window_ids.clear();
        for reply in [
            serde_json::json!({
                "kind": "pane_close_result",
                "ok": true,
                "window_id": "tab-owned::agent-1",
                "reason": null
            }),
            serde_json::json!({
                "kind": "pane_husk_removed",
                "window_id": "tab-owned::agent-1"
            }),
        ] {
            let payload = reply.to_string();
            assert_eq!(
                scope.filter_outbound(payload.clone()),
                Some(payload),
                "both close outcomes must reach the client after window removal"
            );
        }
    }

    #[test]
    fn agent_workspace_close_preserves_authenticated_host_dispatch_and_reply() {
        let project = tempfile::tempdir().expect("project");
        let principal = AgentSessionPrincipal::for_test(project.path(), "pm-session").unwrap();
        let mut scope = super::AgentPaneSessionScope::new(super::AgentCapabilityGrant::new(
            "test-capability".into(),
            principal,
        ));
        assert!(matches!(scope.filter_inbound(FrontendEvent::CloseWork {
            work_id: "work-1".into(), close_kind: "done".into(),
        }), Some(super::AgentFrontendRequest::CloseWork { work_id, close_kind })
            if work_id == "work-1" && close_kind == "done"));
        let reply = serde_json::json!({"kind":"work_close_result","work_id":"work-1","close_kind":"done","ok":false,"retryable":true});
        assert_eq!(
            scope.filter_outbound(reply.to_string()),
            Some(reply.to_string())
        );
    }

    #[test]
    fn agent_pane_scope_filters_project_output_and_frontend_authority() {
        let project = tempfile::tempdir().expect("project tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(project.path());
        let foreign = tempfile::tempdir().expect("foreign tempdir");
        let principal =
            AgentSessionPrincipal::for_test(project.path(), "session-1").expect("agent principal");
        let mut scope = super::AgentPaneSessionScope::new(super::AgentCapabilityGrant::new(
            "test-capability".to_string(),
            principal,
        ));
        let workspace = serde_json::json!({
            "kind": "workspace_state",
            "workspace": {
                "app_version": "test",
                "active_tab_id": "tab-foreign",
                "recent_projects": [{ "path": foreign.path() }],
                "tabs": [
                    {
                        "id": "tab-owned",
                        "project_root": project.path(),
                        "workspace": { "windows": [{
                            "id": "tab-owned::agent-1",
                            "preset": "codex",
                            "status": "idle",
                            "session_id": "target-session"
                        }] }
                    },
                    {
                        "id": "tab-foreign",
                        "project_root": foreign.path(),
                        "workspace": { "windows": [{ "id": "tab-foreign::agent-2" }] }
                    }
                ]
            }
        });

        let filtered = scope
            .filter_outbound(workspace.to_string())
            .expect("owned workspace projection");
        let filtered: serde_json::Value =
            serde_json::from_str(&filtered).expect("filtered workspace JSON");
        let tabs = filtered["workspace"]["tabs"]
            .as_array()
            .expect("workspace tabs");
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0]["id"], "tab-owned");
        assert_eq!(filtered["workspace"]["active_tab_id"], "tab-owned");
        assert_eq!(
            filtered["workspace"]["recent_projects"],
            serde_json::json!([])
        );
        assert!(matches!(
            scope.filter_inbound(FrontendEvent::ListWindows),
            Some(super::AgentFrontendRequest::ListWindows)
        ));

        assert!(scope
            .filter_outbound(
                serde_json::json!({
                    "kind": "terminal_snapshot",
                    "id": "tab-owned::agent-1",
                    "data_base64": ""
                })
                .to_string()
            )
            .is_some());
        assert!(scope
            .filter_outbound(
                serde_json::json!({
                    "kind": "terminal_snapshot",
                    "id": "tab-foreign::agent-2",
                    "data_base64": ""
                })
                .to_string()
            )
            .is_none());
        let completion = scope
            .filter_outbound(
                serde_json::json!({
                    "kind": "pane_sync_complete",
                    "empty_window_ids": ["tab-owned::agent-1", "tab-foreign::agent-2"],
                    "busy_window_ids": ["tab-foreign::agent-2"],
                    "unavailable_window_ids": ["tab-owned::agent-1"],
                    "failed_window_ids": ["tab-foreign::agent-2"]
                })
                .to_string(),
            )
            .expect("pane completion reaches its origin client");
        let completion: serde_json::Value =
            serde_json::from_str(&completion).expect("filtered pane completion");
        assert_eq!(
            completion["empty_window_ids"],
            serde_json::json!(["tab-owned::agent-1"])
        );
        assert_eq!(completion["busy_window_ids"], serde_json::json!([]));
        assert_eq!(
            completion["unavailable_window_ids"],
            serde_json::json!(["tab-owned::agent-1"])
        );
        assert_eq!(completion["failed_window_ids"], serde_json::json!([]));
        assert!(
            scope
                .filter_inbound(FrontendEvent::CloseWindow {
                    id: "tab-owned::agent-1".to_string(),
                    request_id: None,
                })
                .is_some(),
            "Issue #3629 AC-9: an inspection principal may request a scoped peer close; \
             self-close correlation is enforced by the runtime dispatch"
        );
        assert!(scope
            .filter_inbound(FrontendEvent::CloseWindow {
                id: "tab-owned::agent-1".to_string(),
                request_id: Some("72fc3cd4-ad49-43e3-bf3d-d791357643a3".to_string()),
            })
            .is_some());
        assert!(scope
            .filter_inbound(FrontendEvent::CloseWindow {
                id: "tab-foreign::agent-2".to_string(),
                request_id: None,
            })
            .is_none());
        assert!(
            scope
                .filter_inbound(FrontendEvent::PaneSendInput {
                    session_id: "session-1".to_string(),
                    text: "hello".to_string(),
                    request_id: None,
                })
                .is_none(),
            "Inspection principal must not dispatch producing terminal input"
        );
        assert!(scope
            .filter_inbound(FrontendEvent::PaneSendInput {
                session_id: "foreign-claim".to_string(),
                text: "hello".to_string(),
                request_id: None,
            })
            .is_none());
        assert!(
            scope
                .filter_inbound(FrontendEvent::PmPaneSendInput {
                    operation_id: "72fc3cd4-ad49-43e3-bf3d-d791357643a3".to_string(),
                    window_id: "tab-owned::agent-1".to_string(),
                    text: "report status\r".to_string(),
                })
                .is_some(),
            "an authenticated principal must route PM delivery to the runtime gate instead of silently dropping it"
        );
        assert!(
            scope
                .filter_inbound(FrontendEvent::PmPaneSendInput {
                    operation_id: "72fc3cd4-ad49-43e3-bf3d-d791357643a4".to_string(),
                    window_id: "tab-foreign::agent-2".to_string(),
                    text: "must not cross projects\r".to_string(),
                })
                .is_some(),
            "canonical PM replays must reach the runtime's durable project gate even when the target is absent from the current projection"
        );
        assert!(matches!(
            scope.filter_inbound(FrontendEvent::AgentSchedulerScanNow {
                expected_project_scope: "scope-123".to_string(),
                launch_now: Some(42),
            }),
            Some(AgentFrontendRequest::SchedulerScanNow {
                expected_project_scope,
                launch_now: Some(42),
            }) if expected_project_scope == "scope-123"
        ));
        assert!(scope
            .filter_outbound(
                serde_json::json!({
                    "kind": "issue_monitor_scan_request_result",
                    "accepted": false,
                    "reason": "scan_already_in_flight"
                })
                .to_string()
            )
            .is_some());
        assert!(scope
            .filter_inbound(FrontendEvent::TerminalInput {
                id: "tab-owned::agent-1".to_string(),
                data: "not-authorized-on-agent-route".to_string(),
            })
            .is_none());

        let bound_principal = AgentSessionPrincipal::for_test_bound(
            project.path(),
            "session-1",
            gwt_agent::SessionExecutionBinding {
                schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
                session_id: "session-1".to_string(),
                repo_hash: "repo-current".to_string(),
                owner_kind: "issue".to_string(),
                owner_number: 2359,
                identity: gwt_agent::ExecutionBindingIdentity {
                    generation_id: "generation-current".to_string(),
                    binding_id: "binding-current".to_string(),
                    ledger_head_hash: "head-current".to_string(),
                },
                capability_generation: 1,
            },
        )
        .expect("bound agent principal");
        let mut bound_scope = super::AgentPaneSessionScope::new(super::AgentCapabilityGrant::new(
            "bound-capability".to_string(),
            bound_principal.clone(),
        ));
        bound_scope.filter_outbound(workspace.to_string()).unwrap();
        for agent in [&scope, &bound_scope] {
            assert!(agent.allowed_window_ids.contains("tab-owned::agent-1"));
            for wire in [
                serde_json::json!({"kind":"load_pm_request_task","id":"tab-owned::agent-1",
                    "request_id":1,"task_id":"task"}),
                serde_json::json!({"kind":"reopen_pm_request_task","id":"tab-owned::agent-1",
                    "request_id":2,"request":{"operation_id":"reopen","expected_revision":3,
                        "reason":"needs another review","task_id":"task"}}),
                serde_json::json!({"kind":"cancel_pm_request_task","id":"tab-owned::agent-1",
                    "request_id":3,"request":{"operation_id":"cancel","expected_revision":3,
                        "reason":"withdraw this request","task_id":"task"}}),
                serde_json::json!({"kind":"complete_pm_request_task","id":"tab-owned::agent-1",
                    "request_id":5,"request":{"operation_id":"complete","expected_revision":3,
                        "reason":"verified outcome","task_id":"task","condition_revision":1,
                        "review_generation":1,"evidence":["synthetic:outcome"]}}),
                serde_json::json!({"kind":"update_pm_request_task","id":"tab-owned::agent-1",
                    "request_id":4,"request":{"operation_id":"update","expected_revision":3,
                        "reason":"correct this request","task":{"id":"task","title":"Changed","purpose":"Changed",
                            "completion_conditions":["Outcome"],"issue_numbers":[],"goal_ids":[],"assignee":null}}}),
            ] {
                assert!(
                    agent
                        .filter_inbound(serde_json::from_value(wire).unwrap())
                        .is_none(),
                    "inspection and producing agents cannot claim the browser user task adapter"
                );
            }
        }
        assert!(matches!(
            bound_scope.filter_inbound(FrontendEvent::PaneSendInput {
                session_id: "session-1".to_string(),
                text: "hello".to_string(),
                request_id: Some(73),
            }),
            Some(super::AgentFrontendRequest::SendInput { text, request_id: Some(73) }) if text == "hello"
        ));
        // Issue #3552 AC-4: unblocking peer *close* (Issue #3629 AC-9) must not
        // leak into peer *injection*. An ordinary agent — even a fully bound,
        // producing one — keeps the SPEC-3050 FR-002 self-only contract here;
        // the only route into another pane's keyboard stays the registered-PM
        // path of SPEC-3431 FR-111.
        assert!(
            bound_scope
                .filter_inbound(FrontendEvent::PaneSendInput {
                    session_id: "session-peer".to_string(),
                    text: "hello".to_string(),
                    request_id: None,
                })
                .is_none(),
            "a producing ordinary agent still cannot inject into a peer Session's pane"
        );

        let prepared_principal = AgentSessionPrincipal::for_test_prepared(
            project.path(),
            "session-1",
            bound_principal
                .execution_binding()
                .expect("bound execution binding")
                .clone(),
        )
        .expect("prepared observation principal");
        let mut prepared_scope = super::AgentPaneSessionScope::new(
            super::AgentCapabilityGrant::new("prepared-capability".to_string(), prepared_principal),
        );
        assert!(prepared_scope
            .filter_outbound(workspace.to_string())
            .is_some());
        assert!(
            prepared_scope
                .filter_inbound(FrontendEvent::PaneSendInput {
                    session_id: "session-1".to_string(),
                    text: "must-not-dispatch".to_string(),
                    request_id: None,
                })
                .is_none(),
            "Prepared principal must remain observation-only"
        );
        assert!(
            prepared_scope
                .filter_inbound(FrontendEvent::CloseWindow {
                    id: "tab-owned::agent-1".to_string(),
                    request_id: None,
                })
                .is_some(),
            "Issue #3629 AC-9: a scoped peer close is a window lifecycle \
             operation available to every authenticated grant"
        );
        assert!(prepared_scope
            .filter_outbound(
                serde_json::json!({
                    "kind": "pane_send_result",
                    "ok": true,
                    "window_id": "tab-owned::agent-1",
                    "error": null
                })
                .to_string()
            )
            .is_none());

        let refreshed_workspace = serde_json::json!({
            "kind": "workspace_state",
            "workspace": {
                "active_tab_id": "tab-owned",
                "recent_projects": [],
                "tabs": [{
                    "id": "tab-owned",
                    "project_root": project.path(),
                    "workspace": { "windows": [{ "id": "tab-owned::agent-3" }] }
                }]
            }
        });
        scope
            .filter_outbound(refreshed_workspace.to_string())
            .expect("refreshed owned workspace projection");
        assert!(scope
            .filter_inbound(FrontendEvent::CloseWindow {
                id: "tab-owned::agent-1".to_string(),
                request_id: None,
            })
            .is_none());
        assert!(scope
            .filter_inbound(FrontendEvent::CloseWindow {
                id: "tab-owned::agent-3".to_string(),
                request_id: Some("17e16410-0b91-4382-83f0-625d2a81ee89".to_string()),
            })
            .is_some());
        assert_eq!(
            scope.filter_repair_panes(vec![
                "tab-owned::agent-1".to_string(),
                "tab-owned::agent-3".to_string(),
                "tab-foreign::agent-2".to_string(),
            ]),
            vec!["tab-owned::agent-3".to_string()]
        );
    }

    #[test]
    fn browser_client_scope_preserves_existing_unrestricted_websocket_contract() {
        let mut scope = super::ClientSessionScope::Browser(ClientScope::Hub);
        assert!(matches!(
            scope.filter_inbound(FrontendEvent::TerminalInput {
                id: "any-project::terminal-1".to_string(),
                data: "input".to_string(),
            }),
            Some(super::ScopedFrontendRequest::Browser(FrontendEvent::TerminalInput { id, data }))
                if id == "any-project::terminal-1" && data == "input"
        ));

        let payload = serde_json::json!({
            "kind": "workspace_state",
            "workspace": {
                "recent_projects": [{ "path": "/another/project" }],
                "tabs": [{ "id": "another-project" }]
            }
        })
        .to_string();
        assert_eq!(scope.filter_outbound(payload.clone()), Some(payload));
        assert_eq!(
            scope.filter_repair_panes(vec!["any-project::terminal-1".to_string()]),
            vec!["any-project::terminal-1".to_string()]
        );
    }

    #[test]
    fn agent_pane_client_registration_never_enqueues_global_broadcasts() {
        let clients = ClientHub::default();
        let browser = clients.register("browser".to_string());
        let pane = clients.register_pane("pane".to_string());

        clients.dispatch(vec![transport_all(terminal_snapshot(
            "foreign-tab::agent-1",
            "foreign snapshot",
        ))]);

        assert!(browser.try_recv().is_some());
        assert!(pane.try_recv().is_none());

        clients.dispatch(vec![OutboundEvent::reply(
            "pane",
            terminal_snapshot("scoped-tab::agent-1", "scoped snapshot"),
        )]);
        assert!(pane.try_recv().is_some());
    }

    fn terminal_output(pane: &str, data: &str) -> BackendEvent {
        BackendEvent::TerminalOutput {
            id: pane.to_string(),
            data_base64: data.to_string(),
        }
    }

    fn terminal_snapshot(pane: &str, data: &str) -> BackendEvent {
        BackendEvent::TerminalSnapshot {
            id: pane.to_string(),
            data_base64: data.to_string(),
        }
    }

    fn lossless_error(message: &str) -> BackendEvent {
        BackendEvent::ReleaseNotesError {
            id: "release-notes-1".to_string(),
            message: message.to_string(),
        }
    }

    fn index_status(message: &str) -> BackendEvent {
        BackendEvent::ProjectIndexStatus {
            project_root: "/tmp/project".to_string(),
            status: Box::new(crate::ProjectIndexStatusView::new(
                crate::ProjectIndexStatusState::Skipped,
                message,
            )),
            missing_tools: None,
        }
    }

    fn attachment_progress(
        pane: &str,
        operation_id: &str,
        phase: AttachmentProgressPhase,
    ) -> BackendEvent {
        BackendEvent::AttachmentProgress {
            id: pane.to_string(),
            operation_id: operation_id.to_string(),
            expected_target: None,
            phase,
            file_index: Some(0),
            file_count: 1,
            filename: Some("notes.txt".to_string()),
            bytes_done: Some(16),
            bytes_total: Some(16),
            message: None,
        }
    }

    fn log_appended(message: &str) -> BackendEvent {
        BackendEvent::LogEntryAppended {
            entry: gwt_core::logging::LogEvent::new(
                gwt_core::logging::LogLevel::Info,
                "test",
                message,
            ),
        }
    }

    // Issue #5016 AC-14: a live Logs append dropped under queue pressure is a
    // hole the receiver cannot see. The queue must hand the client exactly one
    // gap notice, after every append that survived, so it re-reads the slice.
    #[test]
    fn client_queue_reports_one_log_stream_gap_after_dropped_appends() {
        let queue = ClientQueue::default();
        for index in 0..(LOSSY_HIGH_WATER + 5) {
            queue.enqueue(&prepare_outbound(&log_appended(&format!("entry-{index}"))));
        }

        let (payloads, _) = drain_all(&queue);
        let gaps: Vec<usize> = payloads
            .iter()
            .enumerate()
            .filter(|(_, payload)| payload.contains("\"kind\":\"log_stream_gap\""))
            .map(|(index, _)| index)
            .collect();
        assert_eq!(gaps.len(), 1, "one gap notice per saturated burst");
        assert_eq!(
            gaps[0],
            payloads.len() - 1,
            "gap follows the surviving appends"
        );
        assert_eq!(payloads.len(), LOSSY_HIGH_WATER + 1);

        // A later burst that drops again reports again.
        for index in 0..(LOSSY_HIGH_WATER + 1) {
            queue.enqueue(&prepare_outbound(&log_appended(&format!("again-{index}"))));
        }
        let (payloads, _) = drain_all(&queue);
        assert_eq!(
            payloads
                .iter()
                .filter(|payload| payload.contains("\"kind\":\"log_stream_gap\""))
                .count(),
            1
        );
    }

    #[test]
    fn client_queue_sends_no_log_stream_gap_without_a_dropped_append() {
        let queue = ClientQueue::default();
        for index in 0..LOSSY_HIGH_WATER {
            queue.enqueue(&prepare_outbound(&log_appended(&format!("entry-{index}"))));
        }
        let (payloads, _) = drain_all(&queue);
        assert!(payloads
            .iter()
            .all(|payload| !payload.contains("log_stream_gap")));

        for index in 0..(LOSSY_HIGH_WATER + 5) {
            queue.enqueue(&prepare_outbound(&terminal_output(
                "tab-1::agent-1",
                &format!("chunk-{index}"),
            )));
        }
        let (payloads, _) = drain_all(&queue);
        assert!(
            payloads
                .iter()
                .all(|payload| !payload.contains("log_stream_gap")),
            "terminal drops self-repair by snapshot, not by a Logs gap"
        );
    }

    // Issue #5016 AC-14 (T-TRES): a reply that ends a pending UI state or
    // mutates a model the UI never re-reads must survive a lossy flood.
    // Dropping one left the surface waiting until the next reconnect.
    const REQUEST_TERMINAL_RESPONSES: [&str; 19] = [
        "branch_cleanup_result",
        "clone_project_done",
        "clone_project_parent_selected",
        "github_repository_search_results",
        "migration_done",
        "custom_agent_saved",
        "custom_agent_deleted",
        "agent_backend_saved",
        "agent_backend_deleted",
        "system_settings_updated",
        "ui_trace_saved",
        "hook_doctor",
        "bug_report",
        "developer_mode",
        "team",
        "own_machines",
        "orphan_daemon_result",
        "project_start_refused",
        "project_closed",
    ];

    #[test]
    fn request_terminal_responses_are_never_lossy() {
        for kind in REQUEST_TERMINAL_RESPONSES {
            assert_eq!(
                queue_class_for_kind(kind),
                QueueClass::Lossless,
                "{kind} ends a pending request and must not be droppable"
            );
        }
        // Pure progress stays droppable: the next one replaces it.
        assert_eq!(
            queue_class_for_kind("branch_cleanup_progress"),
            QueueClass::Lossy
        );
    }

    // SPEC #5016 AC-14: a maintenance result ends the operator's request and
    // the following catalog clears pending entries, so a dropped result would
    // leave the agent with no outcome at all. Each agent keeps its latest.
    #[test]
    fn client_queue_keeps_each_agents_latest_maintenance_result_through_a_flood() {
        let queue = ClientQueue::default();
        for index in 0..(LOSSY_HIGH_WATER + 5) {
            queue.enqueue(&prepare_outbound(&terminal_output(
                "tab-1::agent-1",
                &format!("chunk-{index}"),
            )));
        }
        for (agent, pending) in [("codex", true), ("claude", true), ("codex", false)] {
            queue.enqueue(&prepare_outbound(
                &BackendEvent::SupportedAgentMaintenance {
                    agent_id: agent.into(),
                    pending,
                    success: (!pending).then_some(true),
                    message: format!("{agent}-{pending}"),
                    before_version: None,
                    after_version: None,
                },
            ));
        }
        let (payloads, _) = drain_all(&queue);
        let mut delivered: Vec<String> = payloads
            .iter()
            .filter_map(|payload| {
                let value: serde_json::Value = serde_json::from_str(payload).ok()?;
                (value.get("kind")?.as_str()? == "supported_agent_maintenance").then_some(())?;
                value.get("message")?.as_str().map(str::to_owned)
            })
            .collect();
        delivered.sort();
        assert_eq!(delivered, ["claude-true", "codex-false"]);
    }

    // SPEC #5016 AC-14: a newer status must not jump ahead of a workspace
    // snapshot (which also carries runtime status) queued before it.
    fn payloads_after_status_follow_snapshot() -> bool {
        let queue = ClientQueue::default();
        let status = |state| BackendEvent::WindowState {
            window_id: "pane-a".into(),
            state,
            detail: None,
        };
        queue.enqueue(&prepare_outbound(&status(
            crate::WindowProcessStatus::Starting,
        )));
        queue.enqueue_workspace_for_test(Arc::from(r#"{"kind":"workspace_state"}"#));
        queue.enqueue(&prepare_outbound(&status(
            crate::WindowProcessStatus::Running,
        )));
        let (payloads, _) = drain_all(&queue);
        let kinds: Vec<_> = payloads
            .iter()
            .map(|payload| {
                let value: serde_json::Value = serde_json::from_str(payload).expect("json");
                format!(
                    "{}:{}",
                    value["kind"].as_str().unwrap_or(""),
                    value["state"].as_str().unwrap_or("")
                )
            })
            .collect();
        kinds == ["workspace_state:", "window_state:running"]
    }

    // SPEC #5016 AC-14: a window's process status is state, not progress. A
    // terminal flood must not leave a stale status badge until the next
    // reconnect; each window keeps only its latest status.
    #[test]
    fn client_queue_keeps_the_latest_window_status_through_a_lossy_flood() {
        let queue = ClientQueue::default();
        for index in 0..(LOSSY_HIGH_WATER + 5) {
            queue.enqueue(&prepare_outbound(&terminal_output(
                "tab-1::agent-1",
                &format!("chunk-{index}"),
            )));
        }
        for (pane, state) in [
            ("pane-a", crate::WindowProcessStatus::Running),
            ("pane-b", crate::WindowProcessStatus::Running),
            ("pane-a", crate::WindowProcessStatus::Stopped),
        ] {
            queue.enqueue(&prepare_outbound(&BackendEvent::TerminalStatus {
                id: pane.into(),
                status: state,
                detail: None,
                error_code: None,
                retryable: None,
            }));
            queue.enqueue(&prepare_outbound(&BackendEvent::WindowState {
                window_id: pane.into(),
                state,
                detail: None,
            }));
        }

        assert!(!queue.is_dead(), "statuses must not disconnect the client");
        assert!(
            payloads_after_status_follow_snapshot(),
            "a newer status is delivered after a workspace snapshot queued before it"
        );
        let (payloads, _) = drain_all(&queue);
        let statuses = |kind: &str| -> Vec<(String, String)> {
            payloads
                .iter()
                .filter_map(|payload| {
                    let value: serde_json::Value = serde_json::from_str(payload).ok()?;
                    (value.get("kind")?.as_str()? == kind).then_some(())?;
                    let id = value.get("id").or_else(|| value.get("window_id"))?;
                    let state = value.get("status").or_else(|| value.get("state"))?;
                    Some((id.as_str()?.to_owned(), state.as_str()?.to_owned()))
                })
                .collect()
        };
        for kind in ["terminal_status", "window_state"] {
            let mut delivered = statuses(kind);
            delivered.sort();
            assert_eq!(
                delivered,
                vec![
                    ("pane-a".to_owned(), "stopped".to_owned()),
                    ("pane-b".to_owned(), "running".to_owned()),
                ],
                "{kind}: every window's latest status survives, once"
            );
        }
    }

    #[test]
    fn client_queue_delivers_branch_cleanup_result_after_a_lossy_flood() {
        let queue = ClientQueue::default();
        for index in 0..(LOSSY_HIGH_WATER + 5) {
            queue.enqueue(&prepare_outbound(&terminal_output(
                "tab-1::agent-1",
                &format!("chunk-{index}"),
            )));
        }
        queue.enqueue(&prepare_outbound(
            &crate::BackendEvent::BranchCleanupResult {
                id: "branches-1".into(),
                operation_id: "op-1".into(),
                results: Vec::new(),
            },
        ));

        assert!(!queue.is_dead(), "one reply must not disconnect the client");
        let (payloads, _) = drain_all(&queue);
        assert_eq!(
            payloads
                .iter()
                .filter(|payload| payload.contains("\"kind\":\"branch_cleanup_result\""))
                .count(),
            1,
            "the cleanup modal must leave its running stage"
        );
    }

    fn drain_all(queue: &ClientQueue) -> (Vec<String>, Vec<String>) {
        let mut payloads = Vec::new();
        let mut repairs = Vec::new();
        while let Some(step) = queue.try_next() {
            match step {
                DrainStep::Message {
                    payload,
                    repair_panes,
                    ..
                } => {
                    payloads.push(payload);
                    repairs.extend(repair_panes);
                }
                DrainStep::Closed(_) => break,
            }
        }
        (payloads, repairs)
    }

    fn knowledge_search_results() -> BackendEvent {
        BackendEvent::KnowledgeSearchResults {
            id: "tab-1::issue-1".to_string(),
            knowledge_kind: KnowledgeKind::Issue,
            query: "silent recovery".to_string(),
            request_id: 7,
            entries: Vec::new(),
            selected_number: None,
            empty_message: None,
            refresh_enabled: true,
        }
    }

    fn semantic_retry_directive() -> KnowledgeSemanticRetry {
        KnowledgeSemanticRetry {
            error_code: "SEARCH_UNAVAILABLE".to_string(),
            retryable: true,
            retry_after_ms: KNOWLEDGE_SEMANTIC_RETRY_INITIAL_DELAY_MS,
        }
    }

    #[test]
    fn client_hub_defers_active_work_patch_encoding_and_preserves_batch_order() {
        let hub = ClientHub::default();
        let first = hub.register_scoped("first".into(), ClientScope::Project(project_a()));
        let second = hub.register_scoped("second".into(), ClientScope::Project(project_a()));
        let projection = serde_json::from_value(serde_json::json!({
            "id": "captured-projection", "title": "Captured Work patch",
            "status_category": "idle", "status_text": "Paused",
            "active_agents": 0, "blocked_agents": 0,
            "board_refs": [], "journal_entries": [], "works": [], "agents": []
        }))
        .expect("projection fixture");
        let events = vec![
            BackendEvent::ActiveWorkProjectionPatch {
                projection: Box::new(projection),
            },
            BackendEvent::WindowState {
                window_id: "pane".into(),
                state: crate::WindowProcessStatus::Stopped,
                detail: None,
            },
            BackendEvent::SchedulerInbox { items: Vec::new() },
            BackendEvent::BoardEntries {
                id: "board".into(),
                entries: Vec::new(),
                has_more_before: false,
            },
            BackendEvent::SchedulerStatus {
                status: Box::new(
                    crate::SchedulerState::new(crate::SchedulerConfig::default()).status_view(),
                ),
            },
            BackendEvent::TerminalStatus {
                id: "pane".into(),
                status: crate::WindowProcessStatus::Stopped,
                detail: None,
                error_code: None,
                retryable: None,
            },
        ];
        let expected: Vec<_> = events
            .iter()
            .map(|event| serde_json::to_string(event).expect("expected JSON"))
            .collect();
        DEFERRED_SERIALIZATIONS.with(|count| count.set(0));
        hub.dispatch(
            events
                .into_iter()
                .map(|event| OutboundEvent::project(project_a(), event))
                .collect(),
        );
        assert_eq!(
            DEFERRED_SERIALIZATIONS.with(std::cell::Cell::get),
            0,
            "GUI producer must enqueue the patch without encoding it"
        );

        // The counter only observes events already allowed to defer. Inspect
        // these new kinds directly so eager encoding cannot pass with zero.
        for queue in [&first, &second] {
            let state = queue.state.lock().unwrap();
            for kind in [
                "issue_monitor_inbox",
                "issue_monitor_status",
                "board_entries",
            ] {
                let queued = state
                    .entries
                    .iter()
                    .find(|entry| entry.kind == kind)
                    .unwrap();
                assert!(
                    matches!(&queued.payload, SharedOutboundPayload::Deferred(_)),
                    "GUI producer must defer {kind} encoding"
                );
            }
        }

        for (queue, encodings) in [(first, 4), (second, 0)] {
            let expected = expected.clone();
            std::thread::spawn(move || {
                DEFERRED_SERIALIZATIONS.with(|count| count.set(0));
                let observed_queue = queue.clone();
                DEFERRED_SERIALIZATION_OBSERVER.with(|observer| {
                    *observer.borrow_mut() = Some(Arc::new(move || {
                        assert!(
                            observed_queue.state.try_lock().is_ok(),
                            "encoding must happen after releasing the client queue mutex"
                        );
                    }));
                });
                let (payloads, repairs) = drain_all(&queue);
                assert_eq!(
                    payloads, expected,
                    "patch and status wire order is unchanged"
                );
                assert!(repairs.is_empty());
                assert_eq!(
                    DEFERRED_SERIALIZATIONS.with(std::cell::Cell::get),
                    encodings,
                    "both clients must share one consumer encoding"
                );
            })
            .join()
            .expect("consumer assertions");
        }
    }

    #[test]
    fn client_hub_defers_terminal_snapshot_encoding_off_the_gui_producer() {
        // Issue #5379: a full-scrollback snapshot is ~850KB of JSON; encoding
        // it per target on the tao thread blocked the GUI loop past 100ms.
        let hub = ClientHub::default();
        let queue = hub.register_scoped("client".into(), ClientScope::Project(project_a()));
        let event = BackendEvent::TerminalSnapshot {
            id: "pane".into(),
            data_base64: "QUJD".into(),
        };
        let expected = serde_json::to_string(&event).expect("expected JSON");
        DEFERRED_SERIALIZATIONS.with(|count| count.set(0));
        hub.dispatch(vec![
            OutboundEvent::project(project_a(), event).with_terminal_stream_seq(Some(7))
        ]);
        assert_eq!(
            DEFERRED_SERIALIZATIONS.with(std::cell::Cell::get),
            0,
            "GUI producer must enqueue the snapshot without encoding it"
        );
        let (payloads, repairs) = drain_all(&queue);
        assert_eq!(payloads, vec![expected]);
        assert!(repairs.is_empty());
        assert_eq!(DEFERRED_SERIALIZATIONS.with(std::cell::Cell::get), 1);
    }

    #[test]
    fn terminal_queue_keeps_source_project_with_the_materialized_payload() {
        let hub = ClientHub::default();
        let project = project_a();
        let queue = hub.register_scoped("client".into(), ClientScope::Project(project.clone()));

        let output = terminal_output("pane", "QQ==");
        let snapshot = terminal_snapshot("pane", "QUJD");
        let preview = |id: &str, text: &str| BackendEvent::TerminalPreview {
            id: id.into(),
            text: text.into(),
        };
        let expected = [
            (&output, Some(&project)),
            (&snapshot, Some(&project)),
            (&preview("pane", "retained"), Some(&project)),
            (&preview("other-pane", "replacement"), None),
        ];

        DEFERRED_SERIALIZATIONS.with(|count| count.set(0));
        hub.dispatch(vec![
            OutboundEvent::project(project.clone(), output.clone()),
            OutboundEvent::project(project.clone(), snapshot.clone()),
            OutboundEvent::project(project.clone(), preview("pane", "retained")),
            OutboundEvent::project(project.clone(), preview("other-pane", "original")),
            OutboundEvent::reply("client", preview("other-pane", "replacement")),
        ]);
        assert_eq!(DEFERRED_SERIALIZATIONS.with(std::cell::Cell::get), 0);

        for (event, project) in expected {
            let Some(DrainStep::Message {
                payload,
                source_project,
                ..
            }) = queue.try_next()
            else {
                panic!("expected a terminal event");
            };
            assert_eq!(payload, serde_json::to_string(event).unwrap());
            assert_eq!(source_project.as_deref(), project);
        }
        assert!(queue.try_next().is_none());
        assert_eq!(DEFERRED_SERIALIZATIONS.with(std::cell::Cell::get), 1);
    }

    #[test]
    fn prepared_active_work_enqueue_reuses_the_background_payload_allocation() {
        let queue = ClientQueue::default();
        let payload: Arc<str> = Arc::from("x".repeat(4 * 1024 * 1024));
        let prepared = PreparedOutbound {
            payload: SharedOutboundPayload::Serialized(payload.clone()),
            source_project: None,
            kind: "active_work_projection",
            coalesce_key: None,
            repair_pane_id: None,
            class: QueueClass::IdempotentLatest,
            terminal_pane: None,
            stream_seq: None,
        };

        assert!(!queue.enqueue(&prepared));

        let state = queue
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let queued = state.entries.front().expect("queued Active Work payload");
        assert!(
            Arc::ptr_eq(queued.payload.serialized(), &payload),
            "tao-side enqueue must retain the background Arc instead of cloning 4 MB"
        );
    }

    #[test]
    fn client_hub_injects_exact_semantic_retry_metadata_on_knowledge_search_wire() {
        let hub = ClientHub::default();
        let queue = hub.register("knowledge-client".to_string());
        hub.dispatch(vec![OutboundEvent::reply_with_knowledge_semantic_retry(
            "knowledge-client",
            knowledge_search_results(),
            Some(semantic_retry_directive()),
        )]);

        let (payloads, repairs) = drain_all(&queue);
        assert!(repairs.is_empty());
        assert_eq!(payloads.len(), 1);
        let value: serde_json::Value =
            serde_json::from_str(&payloads[0]).expect("knowledge search wire payload");
        let directive = value
            .get("semantic_retry")
            .expect("typed retry directive on outbound wire");
        assert_eq!(
            directive
                .get("error_code")
                .and_then(serde_json::Value::as_str),
            Some("SEARCH_UNAVAILABLE")
        );
        assert_eq!(
            directive
                .get("retryable")
                .and_then(serde_json::Value::as_bool),
            Some(true)
        );
        assert_eq!(
            directive
                .get("retry_after_ms")
                .and_then(serde_json::Value::as_u64),
            Some(KNOWLEDGE_SEMANTIC_RETRY_INITIAL_DELAY_MS)
        );
        assert_eq!(
            directive.as_object().map(serde_json::Map::len),
            Some(3),
            "wire directive must contain no raw diagnostic: {directive}"
        );
    }

    #[test]
    fn client_hub_omits_absent_semantic_retry_metadata() {
        let hub = ClientHub::default();
        let queue = hub.register("knowledge-client".to_string());
        hub.dispatch(vec![OutboundEvent::reply_with_knowledge_semantic_retry(
            "knowledge-client",
            knowledge_search_results(),
            None,
        )]);

        let (payloads, _) = drain_all(&queue);
        assert_eq!(payloads.len(), 1);
        let value: serde_json::Value =
            serde_json::from_str(&payloads[0]).expect("knowledge search wire payload");
        assert!(
            value.get("semantic_retry").is_none(),
            "None metadata must be absent from the wire: {value}"
        );
    }

    #[test]
    fn a_search_without_its_semantic_rows_says_so_on_the_wire() {
        let hub = ClientHub::default();
        let queue = hub.register("knowledge-client".to_string());
        hub.dispatch(vec![
            OutboundEvent::reply_with_knowledge_semantic_unavailable(
                "knowledge-client",
                knowledge_search_results(),
            ),
            OutboundEvent::reply_with_knowledge_semantic_retry(
                "knowledge-client",
                knowledge_search_results(),
                None,
            ),
        ]);

        let (payloads, _) = drain_all(&queue);
        let values: Vec<serde_json::Value> = payloads
            .iter()
            .map(|payload| serde_json::from_str(payload).expect("knowledge search wire payload"))
            .collect();
        assert_eq!(values.len(), 2);
        assert_eq!(values[0]["semantic_unavailable"], true);
        assert!(values[0].get("semantic_retry").is_none(), "{}", values[0]);
        assert!(
            values[1].get("semantic_unavailable").is_none(),
            "a complete search says nothing: {}",
            values[1]
        );
    }

    #[test]
    fn outbound_marks_correlated_nonsemantic_knowledge_errors_on_the_private_wire() {
        let outbound = OutboundEvent::reply_with_nonsemantic_knowledge_error(
            "knowledge-client",
            BackendEvent::KnowledgeError {
                id: "tab-1::issue-1".to_string(),
                knowledge_kind: KnowledgeKind::Issue,
                request_id: Some(7),
                query: Some("silent recovery".to_string()),
                message: "failed to read issue cache".to_string(),
            },
        );

        let prepared = prepare_outbound_event(&outbound);
        let value: serde_json::Value =
            serde_json::from_str(&prepared.payload).expect("knowledge error wire payload");
        assert_eq!(
            value
                .get("error_domain")
                .and_then(serde_json::Value::as_str),
            Some("non_semantic")
        );
        assert!(
            value.get("semantic_retry").is_none(),
            "non-semantic errors must never carry retry metadata: {value}"
        );
    }

    #[test]
    fn outbound_wire_accepts_both_allowlisted_semantic_retry_codes() {
        for error_code in ["INDEX_NOT_READY", "SEARCH_UNAVAILABLE"] {
            let outbound = OutboundEvent::reply_with_knowledge_semantic_retry(
                "knowledge-client",
                knowledge_search_results(),
                Some(KnowledgeSemanticRetry {
                    error_code: error_code.to_string(),
                    retryable: true,
                    retry_after_ms: KNOWLEDGE_SEMANTIC_RETRY_INITIAL_DELAY_MS,
                }),
            );
            let prepared = prepare_outbound_event(&outbound);
            let value: serde_json::Value =
                serde_json::from_str(&prepared.payload).expect("knowledge search wire payload");
            assert_eq!(
                value
                    .get("semantic_retry")
                    .and_then(|directive| directive.get("error_code"))
                    .and_then(serde_json::Value::as_str),
                Some(error_code)
            );
        }
    }

    #[test]
    fn outbound_wire_omits_invalid_semantic_retry_directives() {
        let cases = [
            (
                "unknown code",
                KnowledgeSemanticRetry {
                    error_code: "FUTURE_CODE".to_string(),
                    retryable: true,
                    retry_after_ms: KNOWLEDGE_SEMANTIC_RETRY_INITIAL_DELAY_MS,
                },
            ),
            (
                "non-retryable flag",
                KnowledgeSemanticRetry {
                    error_code: "INDEX_NOT_READY".to_string(),
                    retryable: false,
                    retry_after_ms: KNOWLEDGE_SEMANTIC_RETRY_INITIAL_DELAY_MS,
                },
            ),
            (
                "zero delay",
                KnowledgeSemanticRetry {
                    error_code: "SEARCH_UNAVAILABLE".to_string(),
                    retryable: true,
                    retry_after_ms: 0,
                },
            ),
            (
                "unexpected delay",
                KnowledgeSemanticRetry {
                    error_code: "SEARCH_UNAVAILABLE".to_string(),
                    retryable: true,
                    retry_after_ms: 30_000,
                },
            ),
        ];

        for (case, directive) in cases {
            let outbound = OutboundEvent::reply_with_knowledge_semantic_retry(
                "knowledge-client",
                knowledge_search_results(),
                Some(directive),
            );
            let prepared = prepare_outbound_event(&outbound);
            let value: serde_json::Value =
                serde_json::from_str(&prepared.payload).expect("knowledge search wire payload");
            assert!(
                value.get("semantic_retry").is_none(),
                "{case} must not cross the wire: {value}"
            );
        }
    }

    #[test]
    #[should_panic(expected = "requires KnowledgeSearchResults")]
    fn outbound_rejects_semantic_retry_metadata_for_non_knowledge_events() {
        let _ = OutboundEvent::reply_with_knowledge_semantic_retry(
            "knowledge-client",
            BackendEvent::KnowledgeError {
                id: "tab-1::issue-1".to_string(),
                knowledge_kind: KnowledgeKind::Issue,
                request_id: Some(7),
                query: Some("silent recovery".to_string()),
                message: "visible non-semantic failure".to_string(),
            },
            Some(semantic_retry_directive()),
        );
    }

    #[test]
    fn outbound_error_serialization_does_not_read_or_write_the_ledger() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let outbound = OutboundEvent::reply(
            "client",
            BackendEvent::SchedulerLaunchFailed {
                issue_number: 5187,
                message: "launch failed while the error ledger is unavailable".into(),
            },
        );
        let prepared = prepare_outbound_event(&outbound);
        assert!(prepared.payload.contains("launch failed"));
        assert!(
            gwt_core::error_ledger::list_since(None).unwrap().is_empty(),
            "wire serialization must leave error ledger I/O to the background reporter"
        );
    }

    #[test]
    fn outbound_error_origin_stays_in_ledger_not_wire() {
        use gwt_core::{
            error_ledger::{self, ErrorScope},
            test_support::ScopedGwtHome,
        };
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let event = BackendEvent::SchedulerToast {
            host_notice: false,
            notification_transition: None,
            notification_transition_id: None,
            level: "error".into(),
            message: "project launch error".into(),
            issue_number: Some(4735),
        };
        let outbound = OutboundEvent::reply("client", event.clone())
            .with_error_project_root(std::path::Path::new("/project-a"));
        let prepared = prepare_outbound_event(&outbound);
        assert_eq!(
            prepared.payload.as_ref(),
            serde_json::to_string(&event).unwrap()
        );
        let hub = ClientHub::default();
        hub.dispatch(vec![
            outbound.clone(),
            outbound,
            OutboundEvent::global_update_notice("error", "host update error"),
            OutboundEvent::reply(
                "client",
                BackendEvent::SchedulerLaunchFailed {
                    issue_number: 4735,
                    message: "unknown launch error".into(),
                },
            ),
        ]);
        crate::error_report::flush_backend_errors();
        let rows = error_ledger::list_since(None).unwrap();
        assert_eq!(rows.len(), 3);
        let project = rows
            .iter()
            .find(|row| row.message == "project launch error")
            .unwrap();
        assert_eq!(project.scope, ErrorScope::Project);
        assert_eq!(project.target.project_root.as_deref(), Some("/project-a"));
        assert_eq!(
            rows.iter()
                .find(|row| row.message == "host update error")
                .unwrap()
                .scope,
            ErrorScope::Host
        );
        assert_eq!(
            rows.iter()
                .find(|row| row.message == "unknown launch error")
                .unwrap()
                .scope,
            ErrorScope::Unknown
        );
    }

    #[test]
    fn prepare_outbound_ignores_invalid_private_metadata_defensively() {
        let outbound = OutboundEvent {
            target: DispatchTarget::Client("knowledge-client".to_string()),
            event: BackendEvent::KnowledgeError {
                id: "tab-1::issue-1".to_string(),
                knowledge_kind: KnowledgeKind::Issue,
                request_id: Some(7),
                query: Some("silent recovery".to_string()),
                message: "visible non-semantic failure".to_string(),
            },
            knowledge_wire_metadata: Some(KnowledgeWireMetadata::SemanticRetry(
                semantic_retry_directive(),
            )),
            terminal_stream_seq: None,
            terminal_project: None,
            error_origin: None,
            knowledge_load_timing: None,
        };
        let prepared = prepare_outbound_event(&outbound);
        let value: serde_json::Value =
            serde_json::from_str(&prepared.payload).expect("non-knowledge wire payload");
        assert!(
            value.get("semantic_retry").is_none(),
            "defensive serializer must ignore invalid metadata: {value}"
        );
        assert!(
            value.get("error_domain").is_none(),
            "legacy/untyped errors must not gain a non-semantic marker: {value}"
        );
    }

    // SPEC-2359 W-17 (FR-394/FR-395): queue pressure must never disconnect a
    // client for lossy traffic — only drop the lossy entries themselves.
    #[test]
    fn client_queue_drops_lossy_at_high_water_without_disconnect() {
        let queue = ClientQueue::default();

        for index in 0..(LOSSY_HIGH_WATER + 50) {
            queue.enqueue(&prepare_outbound(&terminal_output(
                "tab-1::agent-1",
                &format!("chunk-{index}"),
            )));
        }

        assert!(!queue.is_dead(), "lossy flood must not kill the client");
        assert_eq!(queue.len(), LOSSY_HIGH_WATER, "queue capped at high water");
        assert_eq!(queue.dropped_lossy(), 50, "overflow entries are dropped");
    }

    #[test]
    fn client_hub_health_stats_summarizes_queue_pressure() {
        let hub = ClientHub::default();
        let queue_a = hub.register("client-a".to_string());
        let queue_b = hub.register("client-b".to_string());

        for index in 0..(LOSSY_HIGH_WATER + 3) {
            queue_a.enqueue(&prepare_outbound(&terminal_output(
                "tab-1::agent-1",
                &format!("chunk-{index}"),
            )));
        }
        queue_b.enqueue(&prepare_outbound(&lossless_error("must arrive")));

        let stats = hub.health_stats();
        assert_eq!(stats.client_count, 2);
        assert_eq!(stats.queued_entries, LOSSY_HIGH_WATER + 1);
        assert_eq!(stats.dirty_panes, 1);
        assert_eq!(stats.dropped_lossy, 3);
        assert_eq!(stats.dead_clients, 0);
    }

    // SPEC-2359 W-17 (FR-395): lossless events must survive any lossy flood.
    #[test]
    fn client_queue_keeps_project_view_closed_under_saturation() {
        let queue = ClientQueue::default();
        for index in 0..LOSSY_HIGH_WATER {
            queue.enqueue(&prepare_outbound(&lossless_error(&format!("fill-{index}"))));
        }
        queue.enqueue(&prepare_outbound(&BackendEvent::ProjectViewClosed {
            project_key: "0123456789abcdef".into(),
        }));
        let (payloads, _) = drain_all(&queue);
        assert!(payloads
            .iter()
            .any(|payload| payload.contains("project_view_closed")));
        assert_eq!(queue.dropped_lossy(), 0);
    }

    #[test]
    fn client_queue_keeps_lossless_under_lossy_flood() {
        let queue = ClientQueue::default();

        for index in 0..(LOSSY_HIGH_WATER * 2) {
            queue.enqueue(&prepare_outbound(&terminal_output(
                "tab-1::agent-1",
                &format!("flood-{index}"),
            )));
        }
        for index in 0..5 {
            queue.enqueue(&prepare_outbound(&lossless_error(&format!(
                "must-arrive-{index}"
            ))));
        }
        for index in 0..LOSSY_HIGH_WATER {
            queue.enqueue(&prepare_outbound(&terminal_output(
                "tab-1::agent-1",
                &format!("flood-tail-{index}"),
            )));
        }

        let (payloads, _) = drain_all(&queue);
        for index in 0..5 {
            let marker = format!("must-arrive-{index}");
            assert!(
                payloads.iter().any(|payload| payload.contains(&marker)),
                "lossless payload {marker} must be delivered"
            );
        }
        assert!(!queue.is_dead());
    }

    // SPEC-2359 W-17 (FR-394): IdempotentLatest kinds keep one entry holding
    // the latest payload (server-side LatestWins).
    #[test]
    fn client_queue_replaces_idempotent_latest_in_place() {
        let queue = ClientQueue::default();

        queue.enqueue(&prepare_outbound(&index_status("first")));
        queue.enqueue(&prepare_outbound(&lossless_error("between")));
        queue.enqueue(&prepare_outbound(&index_status("latest")));

        let (payloads, _) = drain_all(&queue);
        let index_payloads: Vec<&String> = payloads
            .iter()
            .filter(|payload| payload.contains("\"kind\":\"project_index_status\""))
            .collect();
        assert_eq!(index_payloads.len(), 1, "only one queued entry per kind");
        assert!(
            index_payloads[0].contains("latest"),
            "queued entry must carry the latest payload"
        );
        assert!(
            payloads[0].contains("project_index_status"),
            "replacement keeps the original queue position"
        );
    }

    fn projection_event(full: bool, title: &str) -> BackendEvent {
        let projection = serde_json::from_value(serde_json::json!({
            "id": "projection", "title": title,
            "status_category": "idle", "status_text": "Paused",
            "active_agents": 0, "blocked_agents": 0,
            "board_refs": [], "journal_entries": [], "works": [], "agents": []
        }))
        .expect("projection fixture");
        if full {
            BackendEvent::ActiveWorkProjection {
                projection: Box::new(projection),
            }
        } else {
            BackendEvent::ActiveWorkProjectionPatch {
                projection: Box::new(projection),
            }
        }
    }

    fn drained_projection_titles(queue: &ClientQueue) -> Vec<String> {
        drain_all(queue)
            .0
            .iter()
            .filter_map(|payload| {
                let value: serde_json::Value = serde_json::from_str(payload).ok()?;
                let kind = value.get("kind")?.as_str()?;
                kind.starts_with("active_work_projection").then(|| {
                    value
                        .pointer("/projection/title")?
                        .as_str()
                        .map(str::to_owned)
                })?
            })
            .collect()
    }

    // SPEC #5016 AC-14: the full projection and its patch carry the same
    // slice. Coalescing either kind in place must never let an older one be
    // delivered after a newer one.
    #[test]
    fn client_queue_never_delivers_an_older_projection_after_a_newer_one() {
        let queue = ClientQueue::default();
        queue.enqueue(&prepare_outbound(&projection_event(true, "A")));
        queue.enqueue(&prepare_outbound(&projection_event(false, "B")));
        queue.enqueue(&prepare_outbound(&projection_event(true, "C")));
        assert_eq!(
            drained_projection_titles(&queue).last().map(String::as_str),
            Some("C"),
            "a full projection supersedes every patch queued before it"
        );

        let queue = ClientQueue::default();
        queue.enqueue(&prepare_outbound(&projection_event(false, "P1")));
        queue.enqueue(&prepare_outbound(&projection_event(true, "F")));
        queue.enqueue(&prepare_outbound(&projection_event(false, "P2")));
        assert_eq!(
            drained_projection_titles(&queue),
            vec!["F".to_owned(), "P2".to_owned()],
            "a patch is delivered after the full projection it follows"
        );
    }

    // Issue #5561: every inbox broadcast carries every Issue body. A client
    // that stops draining must hold only the newest inbox, not one per scan.
    #[test]
    fn client_queue_keeps_only_the_latest_scheduler_inbox() {
        let queue = ClientQueue::default();
        let mut latest = None;
        for _ in 0..3 {
            let prepared = prepare_owned_outbound(OutboundEvent::project(
                project_a(),
                BackendEvent::SchedulerInbox { items: Vec::new() },
            ));
            latest = Some(prepared.payload.clone());
            queue.enqueue(&prepared);
        }

        let state = queue.state.lock().unwrap();
        let inboxes: Vec<_> = state
            .entries
            .iter()
            .filter(|entry| entry.kind == "issue_monitor_inbox")
            .collect();
        assert_eq!(inboxes.len(), 1, "queued inboxes must not accumulate");
        let (
            SharedOutboundPayload::Deferred(queued),
            Some(SharedOutboundPayload::Deferred(latest)),
        ) = (&inboxes[0].payload, latest.as_ref())
        else {
            panic!("inbox encoding must stay deferred");
        };
        assert!(
            Arc::ptr_eq(queued, latest),
            "the queued inbox is the newest one"
        );
    }

    // SPEC-2359 W-17 (FR-396/FR-397): snapshots dedupe per pane so a replay
    // burst cannot accumulate stale snapshots, while staying lossless.
    #[test]
    fn client_queue_replaces_snapshot_per_pane() {
        let queue = ClientQueue::default();

        queue.enqueue(&prepare_outbound(&terminal_snapshot("pane-a", "a-v1")));
        queue.enqueue(&prepare_outbound(&terminal_snapshot("pane-b", "b-v1")));
        queue.enqueue(&prepare_outbound(&terminal_snapshot("pane-a", "a-v2")));

        let (payloads, _) = drain_all(&queue);
        assert_eq!(payloads.len(), 2, "one snapshot per pane");
        assert!(
            payloads.iter().any(|payload| payload.contains("a-v2")),
            "pane-a keeps only the newest snapshot"
        );
        assert!(
            !payloads.iter().any(|payload| payload.contains("a-v1")),
            "stale pane-a snapshot is superseded"
        );
        assert!(payloads.iter().any(|payload| payload.contains("b-v1")));
    }

    #[test]
    fn terminal_preview_keeps_latest_for_each_of_three_panes() {
        let policy = crate::protocol::backend_event_policy("terminal_preview")
            .expect("preview event policy");
        assert!(
            !policy.coalesces_on_frontend(),
            "three panes must not coalesce by kind"
        );
        let queue = ClientQueue::default();
        for (id, text) in [
            ("a", "old"),
            ("b", "second"),
            ("c", "third"),
            ("a", "latest"),
        ] {
            let prepared = prepare_outbound(&BackendEvent::TerminalPreview {
                id: id.into(),
                text: text.into(),
            });
            assert!(prepared.terminal_pane.is_none());
            queue.enqueue(&prepared);
        }
        let (payloads, _) = drain_all(&queue);
        assert_eq!(payloads.len(), 3);
        assert!(payloads.iter().any(|value| value.contains("latest")));
        assert!(!payloads.iter().any(|value| value.contains("old")));
    }

    // SPEC-2359 W-17 (FR-395): disconnect is the last resort, reached only via
    // the lossless hard cap (a truly stuck client).
    #[test]
    fn client_queue_goes_dead_only_at_lossless_hard_cap() {
        let queue = ClientQueue::default();

        for index in 0..LOSSLESS_HARD_CAP {
            let dead = queue.enqueue(&prepare_outbound(&lossless_error(&format!("fill-{index}"))));
            assert!(!dead, "client stays alive until the hard cap");
        }
        assert!(!queue.is_dead());

        let dead = queue.enqueue(&prepare_outbound(&lossless_error("overflow")));
        assert!(dead, "hard cap overflow marks the client dead");
        assert!(queue.is_dead());
        assert!(
            matches!(queue.try_next(), Some(DrainStep::Closed(_))),
            "dead queue reports Closed to the drain loop"
        );
    }

    // SPEC-2359 W-17 (FR-396): dropped pane output self-heals via a snapshot
    // repair request once the queue drains below the low-water mark.
    #[test]
    fn client_queue_surfaces_repair_panes_after_drain_below_low_water() {
        let queue = ClientQueue::default();

        for index in 0..(LOSSY_HIGH_WATER + 10) {
            queue.enqueue(&prepare_outbound(&terminal_output(
                "tab-1::agent-7",
                &format!("chunk-{index}"),
            )));
        }

        let (payloads, repairs) = drain_all(&queue);
        assert_eq!(payloads.len(), LOSSY_HIGH_WATER);
        assert_eq!(
            repairs,
            vec!["tab-1::agent-7".to_string()],
            "dropped pane is reported exactly once for snapshot repair"
        );
        assert!(
            queue.len() < DRAIN_LOW_WATER,
            "repair fires only below the low-water mark"
        );
    }

    fn terminal_output_at(pane: &str, data: &str, seq: u64) -> PreparedOutbound {
        prepare_outbound_event(
            &transport_all(terminal_output(pane, data)).with_terminal_stream_seq(Some(seq)),
        )
    }

    fn terminal_snapshot_at(pane: &str, data: &str, seq: u64) -> PreparedOutbound {
        prepare_outbound_event(
            &OutboundEvent::reply("client-1", terminal_snapshot(pane, data))
                .with_terminal_stream_seq(Some(seq)),
        )
    }

    fn drained_terminal_events(queue: &ClientQueue) -> Vec<String> {
        let (payloads, _) = drain_all(queue);
        payloads
            .iter()
            .filter_map(|payload| {
                let value: serde_json::Value = serde_json::from_str(payload).ok()?;
                let kind = value.get("kind")?.as_str()?;
                if !kind.starts_with("terminal_") {
                    return None;
                }
                let data = value.get("data_base64")?.as_str()?;
                Some(format!("{kind}:{data}"))
            })
            .collect()
    }

    // Issue #4095: a repair / reconnect snapshot is serialized on the event
    // loop from a pane the reader thread may already have advanced past the
    // last dispatched chunk. Chunks the snapshot already contains must not
    // follow it to the client, or their cursor-up / erase-line redraws land on
    // a screen that already moved.
    #[test]
    fn client_queue_never_replays_output_a_queued_snapshot_already_contains() {
        let queue = ClientQueue::default();
        let pane = "tab-1::agent-7";
        queue.enqueue(&terminal_output_at(pane, "chunk-1", 1));
        queue.enqueue(&terminal_output_at(pane, "chunk-2", 2));
        // Event loop: snapshot taken while the reader had parsed chunks 3-4.
        queue.enqueue(&terminal_snapshot_at(pane, "snapshot-4", 4));
        queue.enqueue(&terminal_output_at(pane, "chunk-3", 3));
        queue.enqueue(&terminal_output_at(pane, "chunk-4", 4));
        queue.enqueue(&terminal_output_at(pane, "chunk-5", 5));
        // Another pane and an un-sequenced legacy chunk are untouched.
        queue.enqueue(&terminal_output_at("tab-1::agent-8", "other-1", 1));
        queue.enqueue(&prepare_outbound(&terminal_output(pane, "unsequenced")));

        assert_eq!(
            drained_terminal_events(&queue),
            vec![
                "terminal_snapshot:snapshot-4".to_string(),
                "terminal_output:chunk-5".to_string(),
                "terminal_output:other-1".to_string(),
                "terminal_output:unsequenced".to_string(),
            ]
        );
        assert_eq!(
            queue.dropped_lossy(),
            0,
            "superseded chunks are not queue-pressure drops"
        );
    }

    // Issue #4095: SnapshotLatest keeps the older queue slot when a newer
    // snapshot replaces it, so chunks queued between the two would otherwise
    // be delivered after a snapshot that already contains them.
    #[test]
    fn client_queue_coalesced_snapshot_purges_output_it_already_contains() {
        let queue = ClientQueue::default();
        let pane = "tab-1::agent-7";
        queue.enqueue(&terminal_snapshot_at(pane, "snapshot-1", 1));
        queue.enqueue(&terminal_output_at(pane, "chunk-2", 2));
        queue.enqueue(&terminal_output_at("tab-1::agent-8", "other-2", 2));
        queue.enqueue(&terminal_snapshot_at(pane, "snapshot-2", 2));
        queue.enqueue(&terminal_output_at(pane, "chunk-3", 3));

        assert_eq!(
            drained_terminal_events(&queue),
            vec![
                "terminal_snapshot:snapshot-2".to_string(),
                "terminal_output:other-2".to_string(),
                "terminal_output:chunk-3".to_string(),
            ]
        );
    }

    // Issue #4206 AC-1 / AC-2: a dropped chunk tears the pane's byte stream.
    // Every later chunk of that pane positions its text relative to the screen
    // the dropped one produced, so delivering the surviving suffix paints at
    // offsets that never existed — two legitimate outputs of the same stream
    // crossing inside one line. The pane must stay silent from the drop until
    // a snapshot re-baselines the client screen.
    #[test]
    fn client_queue_withholds_torn_pane_output_until_a_snapshot_rebaselines_it() {
        let queue = ClientQueue::default();
        let torn = "tab-1::agent-7";
        let healthy = "tab-1::agent-8";

        // Saturate with unrelated lossless traffic so the pane's own delivery
        // is the only terminal_* content under test.
        for index in 0..LOSSY_HIGH_WATER {
            queue.enqueue(&prepare_outbound(&lossless_error(&format!("fill-{index}"))));
        }
        queue.enqueue(&terminal_output_at(torn, "dropped", 1));
        // Room again: the queue would accept this pane's next chunk, and
        // before Issue #4206 it did.
        let _ = queue.try_next();
        queue.enqueue(&terminal_output_at(torn, "post-hole", 2));
        queue.enqueue(&terminal_output_at(healthy, "unaffected", 2));

        assert_eq!(
            drained_terminal_events(&queue),
            vec!["terminal_output:unaffected".to_string()],
            "a torn pane stays silent until repaired; other panes are untouched"
        );

        queue.enqueue(&terminal_snapshot_at(torn, "repair", 3));
        queue.enqueue(&terminal_output_at(torn, "rebaselined", 4));

        assert_eq!(
            drained_terminal_events(&queue),
            vec![
                "terminal_snapshot:repair".to_string(),
                "terminal_output:rebaselined".to_string(),
            ],
            "the repair snapshot re-baselines the screen and the stream resumes"
        );
    }

    // Issue #4206 AC-1: withholding must not strand a pane. While torn, the
    // pane stays scheduled for repair so the drain loop keeps asking the event
    // loop for a snapshot instead of leaving the display frozen forever.
    #[test]
    fn client_queue_keeps_requesting_repair_while_a_pane_stays_torn() {
        let queue = ClientQueue::default();
        let pane = "tab-1::agent-7";

        for index in 0..LOSSY_HIGH_WATER {
            queue.enqueue(&prepare_outbound(&lossless_error(&format!("fill-{index}"))));
        }
        queue.enqueue(&terminal_output_at(pane, "dropped", 1));
        let (_, first_repairs) = drain_all(&queue);
        assert_eq!(first_repairs, vec![pane.to_string()]);

        // The repair snapshot never materialized (contended pane lock, empty
        // screen). The next withheld chunk must re-arm the request.
        queue.enqueue(&terminal_output_at(pane, "still-torn", 2));
        queue.enqueue(&prepare_outbound(&lossless_error("carrier")));
        let (_, second_repairs) = drain_all(&queue);
        assert_eq!(
            second_repairs,
            vec![pane.to_string()],
            "a still-torn pane is re-scheduled for repair, never left blank"
        );
    }

    // Issue #4206 AC-3: the reported corruption needed a saturated host — the
    // WebView stopped draining under CPU pressure while writers kept
    // producing. Reproduce that shape (concurrent writers against a drain that
    // runs behind them) and assert the property that actually protects the
    // screen: what a client receives for a pane is always an unbroken prefix
    // of what that pane produced. A gap is the corruption.
    #[test]
    fn client_queue_delivers_gap_free_pane_prefixes_under_concurrent_saturation() {
        use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};

        const WRITERS: u64 = 4;
        const CHUNKS_PER_WRITER: u64 = 4_000;

        let queue = Arc::new(ClientQueue::default());
        let writers_done = Arc::new(AtomicBool::new(false));

        let writers = (0..WRITERS)
            .map(|writer| {
                let queue = Arc::clone(&queue);
                std::thread::spawn(move || {
                    let pane = format!("tab-1::agent-{writer}");
                    for index in 0..CHUNKS_PER_WRITER {
                        queue.enqueue(&terminal_output_at(&pane, &format!("{index}"), index + 1));
                    }
                })
            })
            .collect::<Vec<_>>();

        // A drain that keeps falling behind: the queue oscillates around the
        // high-water mark, so panes tear and the queue then has room again.
        let drainer = {
            let queue = Arc::clone(&queue);
            let writers_done = Arc::clone(&writers_done);
            std::thread::spawn(move || {
                let mut delivered: HashMap<String, Vec<u64>> = HashMap::new();
                loop {
                    let Some(DrainStep::Message { payload, .. }) = queue.try_next() else {
                        if writers_done.load(AtomicOrdering::Relaxed) {
                            break;
                        }
                        std::thread::yield_now();
                        continue;
                    };
                    let value: serde_json::Value =
                        serde_json::from_str(&payload).expect("outbound payload json");
                    if value.get("kind").and_then(serde_json::Value::as_str)
                        != Some("terminal_output")
                    {
                        continue;
                    }
                    let pane = value["id"].as_str().expect("pane id").to_string();
                    let index = value["data_base64"]
                        .as_str()
                        .expect("chunk label")
                        .parse::<u64>()
                        .expect("chunk index");
                    delivered.entry(pane).or_default().push(index);
                    std::thread::yield_now();
                }
                delivered
            })
        };

        for writer in writers {
            writer.join().expect("writer thread");
        }
        writers_done.store(true, AtomicOrdering::Relaxed);
        let delivered = drainer.join().expect("drain thread");

        assert!(
            queue.dropped_lossy() > 0,
            "the test must actually saturate the queue"
        );
        for (pane, indices) in &delivered {
            let expected = (0..indices.len() as u64).collect::<Vec<_>>();
            assert_eq!(
                indices, &expected,
                "{pane} received a torn stream: a gap means later chunks painted \
                 against a screen state the client never saw"
            );
        }
    }

    // SPEC-2359 W-17 (FR-394): kinds missing from BACKEND_EVENT_POLICIES are
    // treated as lossless so new events can never be silently dropped.
    #[test]
    fn queue_class_falls_back_to_lossless_for_unknown_kind() {
        assert_eq!(
            queue_class_for_kind("definitely_not_a_kind"),
            QueueClass::Lossless
        );
        assert_eq!(queue_class_for_kind("terminal_output"), QueueClass::Lossy);
        assert_eq!(
            queue_class_for_kind("project_index_status"),
            QueueClass::IdempotentLatest
        );
        assert_eq!(
            queue_class_for_kind("terminal_snapshot"),
            QueueClass::SnapshotLatest
        );
        // Issue #3315: attachment progress is a lossless snapshot, not lossy.
        assert_eq!(
            queue_class_for_kind("attachment_progress"),
            QueueClass::SnapshotLatest
        );
        assert_eq!(
            queue_class_for_kind("release_notes_error"),
            QueueClass::Lossless
        );
    }

    // SPEC-2359 W-17 (FR-394): Snapshot-class kinds without an extracted pane
    // id (file trees, release notes, resume acks) must append — replacing by
    // kind alone would let unrelated windows clobber each other's payloads.
    #[test]
    fn client_queue_appends_snapshot_kinds_without_pane_id() {
        let queue = ClientQueue::default();

        let payload_for = |id: &str| BackendEvent::ReleaseNotesPayload {
            id: id.to_string(),
            entries: Vec::new(),
            focus_version: None,
            current_version: "1.0.0".to_string(),
        };
        queue.enqueue(&prepare_outbound(&payload_for("window-1")));
        queue.enqueue(&prepare_outbound(&payload_for("window-2")));

        let (payloads, _) = drain_all(&queue);
        assert_eq!(payloads.len(), 2, "distinct windows must both be delivered");
        assert!(payloads.iter().any(|payload| payload.contains("window-1")));
        assert!(payloads.iter().any(|payload| payload.contains("window-2")));
        for request_id in [41, 42] {
            queue.enqueue(&prepare_outbound(&BackendEvent::PmRequestTask {
                id: "same-window".into(),
                request_id,
                result: crate::protocol::PmRequestTaskResult::Error {
                    code: "conflict".into(),
                    message: "reread task".into(),
                    current_revision: Some(3),
                    recovery_operation: "load_pm_request_task".into(),
                },
            }));
        }
        let (payloads, _) = drain_all(&queue);
        let request_ids: Vec<_> = payloads
            .iter()
            .map(|payload| {
                serde_json::from_str::<serde_json::Value>(payload).unwrap()["request_id"]
                    .as_u64()
                    .unwrap()
            })
            .collect();
        assert_eq!(
            request_ids,
            [41, 42],
            "correlated task replies must not coalesce"
        );
    }

    /// Issue #3755 AC-2: pane hydration finishes with one lossless receipt.
    /// Queue pressure may drop terminal output, but it must preserve both the
    /// latest snapshot and the completion ordering observed by pane.read.
    #[test]
    fn client_queue_preserves_pane_snapshot_before_completion_under_pressure() {
        let queue = ClientQueue::default();
        let pane_id = "tab-1::agent-7";
        for index in 0..(LOSSY_HIGH_WATER + 10) {
            queue.enqueue(&prepare_outbound(&terminal_output(
                pane_id,
                &format!("chunk-{index}"),
            )));
        }

        assert!(
            !queue.enqueue(&prepare_outbound(&BackendEvent::TerminalSnapshot {
                id: pane_id.to_string(),
                data_base64: "c25hcHNob3QK".to_string(),
            }))
        );
        assert!(
            !queue.enqueue(&prepare_outbound(&BackendEvent::PaneSyncComplete {
                empty_window_ids: Vec::new(),
                busy_window_ids: Vec::new(),
                unavailable_window_ids: Vec::new(),
                failed_window_ids: Vec::new(),
            }))
        );

        let (payloads, _) = drain_all(&queue);
        let kinds = payloads
            .iter()
            .map(|payload| {
                serde_json::from_str::<serde_json::Value>(payload)
                    .expect("queued backend event json")
                    .get("kind")
                    .and_then(serde_json::Value::as_str)
                    .expect("queued backend event kind")
                    .to_string()
            })
            .collect::<Vec<_>>();
        let snapshot_index = kinds
            .iter()
            .position(|kind| kind == "terminal_snapshot")
            .expect("terminal snapshot survives pressure");
        let completion_index = kinds
            .iter()
            .position(|kind| kind == "pane_sync_complete")
            .expect("pane completion survives pressure");
        assert!(snapshot_index < completion_index);
        assert_eq!(
            kinds
                .iter()
                .filter(|kind| kind.as_str() == "pane_sync_complete")
                .count(),
            1
        );
    }

    /// What is said only once arrives, in its order, while an agent writes a
    /// lot to its terminal.
    #[test]
    fn one_time_notices_survive_a_terminal_flood() {
        let queue = ClientQueue::default();
        for index in 0..(LOSSY_HIGH_WATER + 20) {
            queue.enqueue(&prepare_outbound(&terminal_output(
                "tab-1::agent-1",
                &format!("chunk-{index}"),
            )));
        }
        let kinds = [
            "issue_monitor_toast",
            "update_ready",
            "update_auto_apply",
            "update_apply_pending_persisted",
            "migration_detected",
        ];
        for kind in kinds.iter().chain(&kinds[..1]) {
            queue.enqueue(&PreparedOutbound {
                payload: SharedOutboundPayload::Serialized(Arc::from(format!(
                    r#"{{"kind":"{kind}"}}"#
                ))),
                source_project: None,
                kind,
                coalesce_key: None,
                repair_pane_id: None,
                class: queue_class_for_kind(kind),
                terminal_pane: None,
                stream_seq: None,
            });
        }
        let (payloads, _) = drain_all(&queue);
        let arrived: Vec<_> = payloads
            .iter()
            .filter(|payload| !payload.contains("terminal_output"))
            .collect();
        assert_eq!(arrived.len(), kinds.len() + 1, "{arrived:?}");
    }

    // Issue #3315: under a terminal-output flood that saturates the lossy
    // queue, a full attachment operation must still coalesce to a single
    // latest-state entry and preserve the terminal `Attached` phase. The old
    // EphemeralStatus/Lossy class dropped these past the high-water mark, which
    // left the frontend surface stuck at `Queued · 100%`.
    #[test]
    fn client_queue_coalesces_attachment_progress_and_preserves_terminal_state_under_lossy_flood() {
        let queue = ClientQueue::default();

        for index in 0..(LOSSY_HIGH_WATER + 20) {
            queue.enqueue(&prepare_outbound(&terminal_output(
                "tab-1::agent-1",
                &format!("chunk-{index}"),
            )));
        }
        assert_eq!(
            queue.len(),
            LOSSY_HIGH_WATER,
            "lossy flood saturates the queue at the high-water mark"
        );

        for phase in [
            AttachmentProgressPhase::Queued,
            AttachmentProgressPhase::Staging,
            AttachmentProgressPhase::Injecting,
            AttachmentProgressPhase::Attached,
        ] {
            queue.enqueue(&prepare_outbound(&attachment_progress(
                "tab-1::agent-1",
                "op-1",
                phase,
            )));
        }

        assert!(
            !queue.is_dead(),
            "attachment progress must never disconnect the client"
        );

        let (payloads, _) = drain_all(&queue);
        let attachment: Vec<&String> = payloads
            .iter()
            .filter(|payload| payload.contains("\"kind\":\"attachment_progress\""))
            .collect();
        assert_eq!(
            attachment.len(),
            1,
            "one operation coalesces to a single queued entry regardless of flood"
        );
        assert!(
            attachment[0].contains("\"phase\":\"attached\""),
            "the terminal Attached state survives the lossy flood"
        );
        assert!(attachment[0].contains("\"operation_id\":\"op-1\""));
    }

    // Issue #3315: coalescing is keyed by operation_id — different attachment
    // operations in the same pane must never clobber one another, and a
    // terminal `Failed` is as durable as `Attached`.
    #[test]
    fn client_queue_keeps_distinct_attachment_operations_independent() {
        let queue = ClientQueue::default();

        queue.enqueue(&prepare_outbound(&attachment_progress(
            "tab-1::agent-1",
            "op-a",
            AttachmentProgressPhase::Queued,
        )));
        queue.enqueue(&prepare_outbound(&attachment_progress(
            "tab-1::agent-1",
            "op-b",
            AttachmentProgressPhase::Staging,
        )));
        queue.enqueue(&prepare_outbound(&attachment_progress(
            "tab-1::agent-1",
            "op-a",
            AttachmentProgressPhase::Attached,
        )));
        queue.enqueue(&prepare_outbound(&attachment_progress(
            "tab-1::agent-1",
            "op-b",
            AttachmentProgressPhase::Failed,
        )));

        let (payloads, _) = drain_all(&queue);
        let attachment: Vec<&String> = payloads
            .iter()
            .filter(|payload| payload.contains("\"kind\":\"attachment_progress\""))
            .collect();
        assert_eq!(
            attachment.len(),
            2,
            "two distinct operations keep two independent entries"
        );
        assert!(
            attachment
                .iter()
                .any(|payload| payload.contains("\"operation_id\":\"op-a\"")
                    && payload.contains("\"phase\":\"attached\"")),
            "op-a keeps only its latest (Attached) state"
        );
        assert!(
            attachment
                .iter()
                .any(|payload| payload.contains("\"operation_id\":\"op-b\"")
                    && payload.contains("\"phase\":\"failed\"")),
            "op-b keeps its terminal Failed state independently"
        );
    }

    // Issue #3315: a runaway progress stream for one operation must not grow
    // the queue toward the lossless hard cap or disconnect the client — the
    // latest state replaces the queued one in place.
    #[test]
    fn client_queue_does_not_disconnect_under_attachment_progress_flood() {
        let queue = ClientQueue::default();

        for index in 0..(LOSSLESS_HARD_CAP + 100) {
            let phase = if index % 2 == 0 {
                AttachmentProgressPhase::Staging
            } else {
                AttachmentProgressPhase::Injecting
            };
            let dead = queue.enqueue(&prepare_outbound(&attachment_progress(
                "tab-1::agent-1",
                "op-flood",
                phase,
            )));
            assert!(!dead, "coalesced snapshot flood never reaches the hard cap");
        }

        assert!(!queue.is_dead());
        assert_eq!(
            queue.len(),
            1,
            "same-operation progress coalesces to a single queued entry"
        );
    }

    // Issue #3315 / SPEC-2359 FR-563: coalescing only bounds repeated
    // snapshots for the same operation. A stuck client can still receive
    // many distinct operations, so adding a new coalesce key must retain the
    // same hard-cap disconnect contract as any other lossless event.
    #[test]
    fn client_queue_disconnects_when_distinct_attachment_operations_exceed_hard_cap() {
        let queue = ClientQueue::default();

        for index in 0..LOSSLESS_HARD_CAP {
            let dead = queue.enqueue(&prepare_outbound(&attachment_progress(
                "tab-1::agent-1",
                &format!("op-{index}"),
                AttachmentProgressPhase::Staging,
            )));
            assert!(!dead, "client stays alive until the hard cap");
        }
        assert_eq!(queue.len(), LOSSLESS_HARD_CAP);
        assert!(!queue.is_dead());

        let dead = queue.enqueue(&prepare_outbound(&attachment_progress(
            "tab-1::agent-1",
            "op-0",
            AttachmentProgressPhase::Attached,
        )));
        assert!(
            !dead,
            "an existing operation can still reach its terminal state at the hard cap"
        );
        assert_eq!(queue.len(), LOSSLESS_HARD_CAP);

        let dead = queue.enqueue(&prepare_outbound(&attachment_progress(
            "tab-1::agent-1",
            "op-overflow",
            AttachmentProgressPhase::Attached,
        )));
        assert!(dead, "a distinct operation beyond the hard cap is rejected");
        assert!(queue.is_dead());
        assert!(
            matches!(queue.try_next(), Some(DrainStep::Closed(_))),
            "hard-capped snapshot queue reports Closed to the drain loop"
        );
    }

    // SPEC-2359 SC-399 names both terminal phases. Failed must remain
    // lossless under the same lossy terminal-output flood as Attached.
    #[test]
    fn client_queue_preserves_failed_attachment_state_under_lossy_flood() {
        let queue = ClientQueue::default();

        for index in 0..(LOSSY_HIGH_WATER + 20) {
            queue.enqueue(&prepare_outbound(&terminal_output(
                "tab-1::agent-1",
                &format!("chunk-{index}"),
            )));
        }
        queue.enqueue(&prepare_outbound(&attachment_progress(
            "tab-1::agent-1",
            "op-failed",
            AttachmentProgressPhase::Queued,
        )));
        queue.enqueue(&prepare_outbound(&attachment_progress(
            "tab-1::agent-1",
            "op-failed",
            AttachmentProgressPhase::Failed,
        )));

        let (payloads, _) = drain_all(&queue);
        let attachment: Vec<&String> = payloads
            .iter()
            .filter(|payload| payload.contains("\"kind\":\"attachment_progress\""))
            .collect();
        assert_eq!(attachment.len(), 1, "one operation keeps one latest entry");
        assert!(attachment[0].contains("\"phase\":\"failed\""));
        assert!(!queue.is_dead());
    }

    // SPEC-2359 W-17 (FR-395/SC-263): the dispatch path keeps clients
    // registered under a terminal output flood — the requesting client must
    // still receive lossless replies afterwards.
    #[test]
    fn client_hub_keeps_client_registered_under_terminal_output_flood() {
        let hub = ClientHub::default();
        let queue = hub.register("busy-client".to_string());

        for index in 0..(LOSSY_HIGH_WATER * 4) {
            hub.dispatch(vec![transport_all(terminal_output(
                "tab-1::agent-1",
                &format!("chunk-{index}"),
            ))]);
        }

        {
            let clients = hub
                .clients
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            assert!(
                clients.contains_key("busy-client"),
                "lossy flood must not evict the client"
            );
        }

        hub.dispatch(vec![transport_all(lossless_error("after-flood"))]);
        let (payloads, _) = drain_all(&queue);
        assert!(
            payloads
                .iter()
                .any(|payload| payload.contains("after-flood")),
            "lossless reply still reaches the client after the flood"
        );
    }

    // SPEC-2359 W-17 (FR-395): only the lossless hard cap unregisters a
    // client (replacement for the old capacity-64 eviction behavior).
    #[test]
    fn client_hub_unregisters_client_only_at_lossless_hard_cap() {
        let hub = ClientHub::default();
        let _queue = hub.register("stuck-client".to_string());

        let events: Vec<OutboundEvent> = (0..=LOSSLESS_HARD_CAP)
            .map(|index| transport_all(lossless_error(&format!("fill-{index}"))))
            .collect();
        hub.dispatch(events);

        let clients = hub
            .clients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(
            !clients.contains_key("stuck-client"),
            "hard-capped client is unregistered as the last resort"
        );
    }

    #[test]
    fn client_hub_dispatch_releases_lock_before_serializing_and_sending() {
        let hub = ClientHub::default();
        let _receiver = hub.register("busy-client".to_string());
        let (dispatch_paused_tx, dispatch_paused_rx) = std::sync::mpsc::sync_channel(1);
        let (release_dispatch_tx, release_dispatch_rx) = std::sync::mpsc::sync_channel(1);
        let release_dispatch_rx = Arc::new(Mutex::new(release_dispatch_rx));
        hub.set_before_dispatch_enqueue_hook(Arc::new(move || {
            dispatch_paused_tx
                .send(())
                .expect("report dispatch enqueue phase");
            release_dispatch_rx
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .recv()
                .expect("release dispatch enqueue phase");
        }));
        let dispatch_hub = hub.clone();
        let dispatch_handle = std::thread::spawn(move || {
            dispatch_hub.dispatch(vec![transport_all(BackendEvent::ProjectOpenError {
                message: "blocked enqueue".to_string(),
                request_id: None,
            })]);
        });

        gwt_core::test_support::recv_event(
            &dispatch_paused_rx,
            "dispatch pausing after it released the client registry lock",
        );

        let register_hub = hub.clone();
        let (register_done_tx, register_done_rx) = std::sync::mpsc::sync_channel(1);
        let register_handle = std::thread::spawn(move || {
            let queue = register_hub.register("intruder".to_string());
            register_done_tx
                .send(queue)
                .expect("report concurrent registration");
        });

        // Dispatch is still paused here: a registration that needs the lock it
        // holds never reports, and the hang guard ends the test.
        let _intruder_rx = gwt_core::test_support::recv_event(
            &register_done_rx,
            "registration completing while dispatch enqueue work is paused",
        );
        let _ = release_dispatch_tx.send(());
        register_handle.join().expect("register thread joins");
        dispatch_handle.join().expect("dispatch thread joins");
    }

    #[test]
    fn client_hub_filters_both_dispatch_paths_by_connection_scope() {
        let hub = ClientHub::default();
        let a = hub.register_scoped("a".into(), ClientScope::Project(project_a()));
        let b = hub.register_scoped(
            "b".into(),
            ClientScope::Project(ProjectKey::parse("fedcba9876543210").unwrap()),
        );
        let home = hub.register("home".into());
        let agent = hub.register_pane("agent".into());
        let queues = [&a, &b, &home, &agent];
        for (target, expected) in [
            (DispatchTarget::Project(project_a()), [1, 0, 0, 0]),
            (DispatchTarget::Hub, [0, 0, 1, 0]),
            (DispatchTarget::All, [1, 1, 1, 0]),
            (DispatchTarget::Client("agent".into()), [0, 0, 0, 1]),
        ] {
            let outbound = match &target {
                DispatchTarget::Project(key) => {
                    OutboundEvent::project(key.clone(), lossless_error("scope"))
                }
                _ => OutboundEvent {
                    target: target.clone(),
                    event: lossless_error("scope"),
                    knowledge_wire_metadata: None,
                    terminal_stream_seq: None,
                    terminal_project: None,
                    error_origin: None,
                    knowledge_load_timing: None,
                },
            };
            hub.dispatch(vec![outbound]);
            for (queue, count) in queues.iter().zip(expected) {
                assert_eq!(drain_all(queue).0.len(), count);
            }
            hub.dispatch_prepared_active_work(
                PreparedActiveWorkKind::Full,
                Arc::from("{}"),
                target,
            );
            for (queue, count) in queues.iter().zip(expected) {
                assert_eq!(drain_all(queue).0.len(), count);
            }
        }
        assert_eq!(hub.scope("a"), Some(ClientScope::Project(project_a())));
        hub.unregister("a");
        assert_eq!(hub.scope("a"), None);
        hub.register("a".into());
        assert_eq!(hub.scope("a"), Some(ClientScope::Hub));
    }
}

#[cfg(test)]
mod tuning_parse_tests {
    use super::*;
    #[test]
    fn malformed_tuning_correlates_only_the_authenticated_browser_project() {
        let key = gwt_core::repo_hash::ProjectKey::parse("0123456789abcdef").unwrap();
        let scope = ClientSessionScope::Browser(ClientScope::Project(key.clone()));
        let request = serde_json::json!({"kind":"agent_roster","project_key":key.as_str(),"request_id":"tune-1",
            "action":{"kind":"set_tuning","member_id":"member","model":null,"expected_core_revision":"token","authority":"forged"}});
        assert!(decode_frontend_event(&request.to_string()).is_err());
        let event = rejected_tuning_parse(&scope, &request.to_string()).unwrap();
        assert!(
            matches!(event, BackendEvent::AgentRosterError { project_key, request_id: Some(id), .. } if project_key == key.as_str() && id == "tune-1")
        );
        assert!(rejected_tuning_parse(
            &ClientSessionScope::Browser(ClientScope::Hub),
            &request.to_string()
        )
        .is_none());
        let mut foreign = request;
        foreign["project_key"] = serde_json::json!("fedcba9876543210");
        assert!(rejected_tuning_parse(&scope, &foreign.to_string()).is_none());
    }
}
