// Issue #8141: `print!`-family macros panic when the agent window has already
// closed the stream. Use `cli::hook::diagnostics::stderr_line` for diagnostics.
#![cfg_attr(not(test), deny(clippy::print_stdout, clippy::print_stderr))]

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs},
    path::PathBuf,
    sync::OnceLock,
    time::{Duration, Instant},
};

use gwt_agent::{
    Session, GWT_HOOK_FORWARD_TOKEN_ENV, GWT_HOOK_FORWARD_URL_ENV, GWT_SESSION_ID_ENV,
    GWT_SESSION_RUNTIME_PATH_ENV,
};
use gwt_core::deadline_budget::DeadlineBudget;
use reqwest::Url;
use serde::{Deserialize, Serialize};

use crate::cli::hook::{
    coordination_event, forward, resolve_hook_agent_session_id, runtime_state, HookAgentSessionId,
    HookError, RawHookEvent,
};

mod hook_delivery;
#[cfg(unix)]
pub(crate) use hook_delivery::move_untold_state;
pub(crate) use hook_delivery::tell_untold_state;
pub use hook_delivery::{hook_live_delivery_health, HookLiveDeliveryHealth};

/// Per-attempt budget of a hook-live POST. Tests that assert delivery pin it
/// (SPEC #4740): hook-live is fail-open, so an attempt that outlives the
/// budget on a loaded host drops the event. Issue #5542 measured ordinary
/// Windows failure wall times up to 476ms; keep those within a bounded
/// attempt while the stricter prompt/SessionStart outer deadlines still win.
pub const HOOK_LIVE_ATTEMPT_BUDGET: DeadlineBudget =
    DeadlineBudget::new("HOOK_LIVE_ATTEMPT", Duration::from_millis(500));
/// Overall budget of a SessionStart readiness delivery, retries included.
pub const HOOK_LIVE_READINESS_BUDGET: DeadlineBudget =
    DeadlineBudget::new("HOOK_LIVE_READINESS", Duration::from_millis(1_000));
const HOOK_LIVE_RETRY_DELAY_MS: u64 = 25;
/// Share of the aggregate UserPromptSubmit budget hook-live may consume.
pub const USER_PROMPT_SUBMIT_HOOK_LIVE_BUDGET: DeadlineBudget =
    DeadlineBudget::new("USER_PROMPT_SUBMIT_HOOK_LIVE", Duration::from_millis(25));
/// A loaded Windows Host can take 40 seconds to validate Work materialization.
/// Keep the wait finite, with headroom beyond that observed delay (Issue #6301).
pub(crate) const WORK_MATERIALIZATION_PROBE_BUDGET: DeadlineBudget =
    DeadlineBudget::new("WORK_MATERIALIZATION_PROBE", Duration::from_secs(60));
const AGENT_BRIDGE_ERROR_BODY_MAX_BYTES: u64 = 64 * 1024;

static HOOK_LIVE_HTTP_CLIENT: OnceLock<reqwest::blocking::Client> = OnceLock::new();

#[derive(Debug, Clone, Copy)]
struct HookLiveRetryPolicy {
    per_attempt_timeout: Duration,
    overall_deadline: Duration,
    retry_delay: Duration,
}

impl HookLiveRetryPolicy {
    fn production() -> Self {
        Self {
            per_attempt_timeout: HOOK_LIVE_ATTEMPT_BUDGET.resolve(),
            overall_deadline: HOOK_LIVE_READINESS_BUDGET.resolve(),
            retry_delay: Duration::from_millis(HOOK_LIVE_RETRY_DELAY_MS),
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum HookLiveAttemptFailure {
    Timeout,
    Transport,
    Http(reqwest::StatusCode),
}

impl HookLiveAttemptFailure {
    fn is_retryable(self) -> bool {
        match self {
            Self::Timeout | Self::Transport => true,
            Self::Http(status) => {
                status == reqwest::StatusCode::REQUEST_TIMEOUT
                    || status == reqwest::StatusCode::TOO_MANY_REQUESTS
                    || status.is_server_error()
            }
        }
    }

    fn diagnostic(self) -> String {
        match self {
            Self::Timeout => "hook live event transport timed out".to_string(),
            Self::Transport => "hook live event transport failed".to_string(),
            Self::Http(status) => {
                format!(
                    "hook live endpoint returned http_status={}",
                    status.as_u16()
                )
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgentBridgeFailureReason {
    TransportFailure,
    AuthorityMismatch,
    ReceiptMismatch,
    WorkspaceEnsureRequired,
    OperationRejected,
}

impl AgentBridgeFailureReason {
    fn as_str(self) -> &'static str {
        match self {
            Self::TransportFailure => "transport_failure",
            Self::AuthorityMismatch => "authority_mismatch",
            Self::ReceiptMismatch => "receipt_mismatch",
            Self::WorkspaceEnsureRequired => "workspace_ensure_required",
            Self::OperationRejected => "operation_rejected",
        }
    }
}

const WORKSPACE_BRIDGE_UNREACHABLE: &str =
    "Host workspace bridge is unreachable; the update was not delivered and no local fallback was attempted";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AgentBridgeFailure {
    reason: AgentBridgeFailureReason,
    http_status: Option<reqwest::StatusCode>,
    error_code: Option<crate::AgentWorkspaceUpdateErrorCode>,
    terminal_work_details: Option<Box<gwt_core::workspace_projection::WorkTerminalDiagnosis>>,
    bridge_code: Option<String>,
    bridge_reason: Option<Box<str>>,
    recovery_operations: RecoveryOperationSet,
    diagnostic_reason: Option<String>,
    mismatched_fields: Box<[String]>,
    exact_workspace_ensure_required: bool,
    message: &'static str,
}

impl AgentBridgeFailure {
    fn new(reason: AgentBridgeFailureReason, message: &'static str) -> Self {
        Self {
            reason,
            http_status: None,
            error_code: None,
            terminal_work_details: None,
            bridge_code: None,
            bridge_reason: None,
            recovery_operations: RecoveryOperationSet::default(),
            diagnostic_reason: None,
            mismatched_fields: Box::default(),
            exact_workspace_ensure_required: false,
            message,
        }
    }

    fn rejected(
        reason: AgentBridgeFailureReason,
        status: reqwest::StatusCode,
        response: Option<&WorkspaceBridgeDiagnosticResponse>,
        exact_workspace_ensure_required: bool,
        message: &'static str,
    ) -> Self {
        let bridge_code = response.and_then(|response| safe_bridge_token(&response.code));
        let bridge_reason = response
            .and_then(|response| safe_bridge_token(&response.reason))
            .map(String::into_boxed_str);
        Self {
            reason,
            http_status: Some(status),
            error_code: bridge_code
                .as_deref()
                .and_then(parse_workspace_update_error_code),
            terminal_work_details: response.and_then(|response| response.details.clone()),
            bridge_code,
            bridge_reason,
            recovery_operations: RecoveryOperationSet::from_response(
                response.and_then(|response| response.recovery_operations.as_ref()),
            ),
            diagnostic_reason: response
                .and_then(|response| safe_bridge_token(&response.diagnostic_reason)),
            mismatched_fields: response
                .and_then(|response| response.mismatched_fields.as_ref())
                .into_iter()
                .flatten()
                .filter(|field| safe_binding_field_name(field))
                .take(16)
                .cloned()
                .collect(),
            exact_workspace_ensure_required,
            message,
        }
    }

    /// A connection that was never established cannot have delivered the update,
    /// so no Host publication can appear for its operation id (#7330).
    pub(crate) fn request_never_delivered(&self) -> bool {
        self.reason == AgentBridgeFailureReason::TransportFailure
            && self.message == WORKSPACE_BRIDGE_UNREACHABLE
    }

    pub(crate) fn reason(&self) -> AgentBridgeFailureReason {
        self.reason
    }

    pub(crate) fn is_exact_workspace_ensure_required(&self) -> bool {
        self.exact_workspace_ensure_required
            && self.reason == AgentBridgeFailureReason::WorkspaceEnsureRequired
            && self.http_status == Some(reqwest::StatusCode::CONFLICT)
            && self.error_code
                == Some(crate::AgentWorkspaceUpdateErrorCode::WorkspaceEnsureRequired)
            && self.bridge_reason.as_deref() == Some("workspace_ensure_required")
    }

    pub(crate) fn error_code(&self) -> Option<crate::AgentWorkspaceUpdateErrorCode> {
        self.error_code
    }

    pub(crate) fn terminal_work_details(
        &self,
    ) -> Option<&gwt_core::workspace_projection::WorkTerminalDiagnosis> {
        self.terminal_work_details.as_deref()
    }

    pub(crate) fn structured_workspace_error(&self) -> Option<crate::AgentWorkspaceUpdateError> {
        Some(crate::AgentWorkspaceUpdateError {
            code: self.error_code()?,
            message: self.to_string(),
            diagnostic_reason: self.diagnostic_reason.clone(),
            mismatched_fields: self.mismatched_fields.to_vec(),
            recovery_operations: self
                .recovery_operations
                .names()
                .map(str::to_string)
                .collect(),
            details: self.terminal_work_details().cloned().map(Box::new),
        })
    }

    pub(crate) fn is_missing_route_rejection(&self) -> bool {
        self.reason == AgentBridgeFailureReason::OperationRejected
            && matches!(
                self.http_status,
                Some(reqwest::StatusCode::NOT_FOUND | reqwest::StatusCode::METHOD_NOT_ALLOWED)
            )
            && self.error_code != Some(crate::AgentWorkspaceUpdateErrorCode::Internal)
    }
}

impl std::fmt::Display for AgentBridgeFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "[{}] {}", self.reason.as_str(), self.message)?;
        // Issue #4443 AC-2: a stuck agent needs the route out, not only the
        // machine tokens, so the recovery operations lead the diagnostic.
        if !self.recovery_operations.is_empty() {
            write!(
                formatter,
                " — run JSON operation {}",
                self.recovery_operations
                    .names()
                    .map(|operation| format!("`{operation}`"))
                    .collect::<Vec<_>>()
                    .join(" or ")
            )?;
        }
        // Keep the Host's free-form cause private. Only our known diagnostic
        // tokens select static guidance to the actual persisted surface.
        match self.diagnostic_reason.as_deref() {
            Some("workspace_operation_in_flight") => formatter.write_str(
                "; another workspace operation is still in flight; the update did not run; retry after its finalizer completes",
            )?,
            Some("workspace_transaction_failed") => formatter.write_str(
                "; inspect ~/.gwt/logs/gwt.log.* for the original cause; do not retry until the cause is resolved",
            )?,
            Some("workspace_transaction_log_unavailable") => formatter.write_str(
                "; diagnostic logging failed; report the unavailable diagnostic to the PM; do not retry without resolving the cause",
            )?,
            _ => {}
        }
        if self.http_status.is_some()
            || self.bridge_code.is_some()
            || self.bridge_reason.is_some()
            || self.diagnostic_reason.is_some()
            || !self.mismatched_fields.is_empty()
        {
            formatter.write_str(" (")?;
            let mut separator = "";
            if let Some(status) = self.http_status {
                write!(formatter, "http_status={}", status.as_u16())?;
                separator = ", ";
            }
            if let Some(code) = self.bridge_code.as_deref() {
                write!(formatter, "{separator}code={code}")?;
                separator = ", ";
            }
            if let Some(reason) = self.bridge_reason.as_deref() {
                write!(formatter, "{separator}bridge_reason={reason}")?;
                separator = ", ";
            }
            if let Some(reason) = self.diagnostic_reason.as_deref() {
                write!(formatter, "{separator}diagnostic_reason={reason}")?;
                separator = ", ";
            }
            if !self.mismatched_fields.is_empty() {
                write!(
                    formatter,
                    "{separator}mismatched_fields={}",
                    self.mismatched_fields.join(",")
                )?;
            }
            formatter.write_str(")")?;
        }
        Ok(())
    }
}

/// HTTP statuses that mean "not now", not "no" (Issue #3696).
///
/// These are the shapes a Host emits while it is restarting, rate limiting, or
/// behind a proxy that timed out. The caller's own retry clears them, so they
/// must classify as transport rather than as a refusal the owner has to settle.
fn is_retryable_bridge_status(status: reqwest::StatusCode) -> bool {
    matches!(
        status,
        reqwest::StatusCode::REQUEST_TIMEOUT
            | reqwest::StatusCode::TOO_MANY_REQUESTS
            | reqwest::StatusCode::BAD_GATEWAY
            | reqwest::StatusCode::SERVICE_UNAVAILABLE
            | reqwest::StatusCode::GATEWAY_TIMEOUT
    )
}

fn read_bounded_agent_bridge_error_body(
    response: reqwest::blocking::Response,
    message: &'static str,
) -> Result<Vec<u8>, AgentBridgeFailure> {
    if response
        .content_length()
        .is_some_and(|length| length > AGENT_BRIDGE_ERROR_BODY_MAX_BYTES)
    {
        return Err(AgentBridgeFailure::new(
            AgentBridgeFailureReason::TransportFailure,
            message,
        ));
    }
    let mut body = Vec::new();
    response
        .take(AGENT_BRIDGE_ERROR_BODY_MAX_BYTES + 1)
        .read_to_end(&mut body)
        .map_err(|_| {
            AgentBridgeFailure::new(AgentBridgeFailureReason::TransportFailure, message)
        })?;
    if body.len() as u64 > AGENT_BRIDGE_ERROR_BODY_MAX_BYTES {
        return Err(AgentBridgeFailure::new(
            AgentBridgeFailureReason::TransportFailure,
            message,
        ));
    }
    Ok(body)
}

/// Issue #4443 AC-2 (and #4396): the recovery operations a Host refusal names,
/// held as one bit per entry of
/// [`crate::cli::execution_state::AGENT_RECOVERY_OPERATIONS`].
///
/// A set of indices rather than strings so an operation that does not exist —
/// `workspace.prune`, which stalled an agent for over an hour — is not merely
/// filtered out but unrepresentable, and so the agent-visible diagnostic keeps
/// the canonical spelling rather than whatever the response wrote.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct RecoveryOperationSet(u32);

impl RecoveryOperationSet {
    fn from_response(values: Option<&Vec<String>>) -> Self {
        let mut bits = 0u32;
        for value in values.into_iter().flatten() {
            if let Some(index) = crate::cli::execution_state::AGENT_RECOVERY_OPERATIONS
                .iter()
                .position(|operation| operation == value)
            {
                bits |= 1 << index;
            }
        }
        Self(bits)
    }

    fn is_empty(self) -> bool {
        self.0 == 0
    }

    fn names(self) -> impl Iterator<Item = &'static str> {
        crate::cli::execution_state::AGENT_RECOVERY_OPERATIONS
            .into_iter()
            .enumerate()
            .filter(move |(index, _)| self.0 & (1 << index) != 0)
            .map(|(_, operation)| operation)
    }
}

fn safe_bridge_token(value: &Option<String>) -> Option<String> {
    value.as_deref().and_then(|value| {
        (!value.is_empty()
            && value.len() <= 128
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.')))
        .then(|| value.to_string())
    })
}

fn safe_binding_field_name(field: &str) -> bool {
    matches!(
        field,
        "schema_version"
            | "session_id"
            | "repo_hash"
            | "owner_kind"
            | "owner_number"
            | "generation_id"
            | "binding_id"
            | "ledger_head_hash"
            | "capability_generation"
            | "project_root"
            | "worktree"
            | "host_instance_id"
    )
}

fn parse_workspace_update_error_code(code: &str) -> Option<crate::AgentWorkspaceUpdateErrorCode> {
    match code {
        "invalid_request" => Some(crate::AgentWorkspaceUpdateErrorCode::InvalidRequest),
        "relaunch_required" => Some(crate::AgentWorkspaceUpdateErrorCode::RelaunchRequired),
        "execution_binding_mismatch" => {
            Some(crate::AgentWorkspaceUpdateErrorCode::ExecutionBindingMismatch)
        }
        "workspace_ensure_required" => {
            Some(crate::AgentWorkspaceUpdateErrorCode::WorkspaceEnsureRequired)
        }
        "provenance_mismatch" => Some(crate::AgentWorkspaceUpdateErrorCode::ProvenanceMismatch),
        "identity_conflict" => Some(crate::AgentWorkspaceUpdateErrorCode::IdentityConflict),
        "transaction_conflict" => Some(crate::AgentWorkspaceUpdateErrorCode::TransactionConflict),
        "primary_actor_required" => {
            Some(crate::AgentWorkspaceUpdateErrorCode::PrimaryActorRequired)
        }
        "terminal_work" => Some(crate::AgentWorkspaceUpdateErrorCode::TerminalWork),
        "internal" => Some(crate::AgentWorkspaceUpdateErrorCode::Internal),
        _ => None,
    }
}

#[derive(Debug, Deserialize)]
struct WorkspaceBridgeDiagnosticResponse {
    #[serde(default)]
    details: Option<Box<gwt_core::workspace_projection::WorkTerminalDiagnosis>>,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    reason: Option<String>,
    /// Issue #4443 AC-2: the recovery operations the caller may actually run.
    /// The Host's free-form `message` stays withheld — it can carry host-side
    /// paths and identifiers — so the route out crosses as canonical operation
    /// names alone, resolved through [`RecoveryOperationSet`].
    #[serde(default)]
    recovery_operations: Option<Vec<String>>,
    #[serde(default)]
    diagnostic_reason: Option<String>,
    #[serde(default)]
    mismatched_fields: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkspaceBridgeErrorResponse {
    code: crate::AgentWorkspaceUpdateErrorCode,
    reason: String,
    #[serde(default, rename = "message")]
    _message: Option<String>,
    #[serde(default, rename = "diagnostic_reason")]
    _diagnostic_reason: Option<String>,
    #[serde(default, rename = "mismatched_fields")]
    _mismatched_fields: Option<Vec<String>>,
    /// Issue #4443 AC-2: read only so `deny_unknown_fields` keeps accepting the
    /// exact `workspace_ensure_required` refusal. That refusal names
    /// `workspace.ensure`, so it now carries this field, and rejecting it here
    /// would silently drop the ensure-required handling this struct exists for.
    #[serde(default, rename = "recovery_operations")]
    _recovery_operations: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeHookEventKind {
    RuntimeState,
    CoordinationEvent,
    Forward,
}

pub const PM_STATUS_CHANGED_SOURCE_EVENT: &str = "PmStatusChanged";
/// Claude Code's own word that the provider refused the turn. gwt registers it
/// for the usage limit only.
pub const TURN_REFUSED_SOURCE_EVENT: &str = "StopFailure";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeHookEvent {
    pub kind: RuntimeHookEventKind,
    #[serde(default)]
    pub source_event: Option<String>,
    #[serde(default)]
    pub gwt_session_id: Option<String>,
    /// Internal one-time Continue work readiness challenge. AppRuntime strips
    /// this field before broadcasting a runtime event to browser clients.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continuation_readiness_nonce: Option<String>,
    /// Internal native turn identity. Public browser events omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_prompt_id: Option<String>,
    /// Internal cause of a turn that an error ended. Public browser events
    /// omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_failure: Option<Box<HookTurnFailure>>,
    #[serde(default)]
    pub agent_session_id: Option<String>,
    #[serde(default)]
    pub project_root: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub tool_name: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
    pub occurred_at: String,
}

/// What a CLI said about the error that ended its turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookTurnFailure {
    /// Its own name for the cause.
    pub cause: String,
    /// The words it shows the person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub said: Option<String>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct HookForwardTarget {
    pub url: String,
    pub token: String,
}

impl std::fmt::Debug for HookForwardTarget {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HookForwardTarget")
            .field("url", &self.url)
            .field("token", &"<redacted>")
            .finish()
    }
}

#[derive(Debug)]
pub(crate) enum AgentBridgeRequestError {
    OperationUnavailable,
    NotSent(String),
    Rejected(crate::AgentWorkspaceUpdateError),
    Unknown(String),
}

impl std::fmt::Display for AgentBridgeRequestError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OperationUnavailable => formatter
                .write_str("Host Work materialization probe endpoint is unavailable (HTTP 404)"),
            Self::NotSent(message) | Self::Unknown(message) => formatter.write_str(message),
            Self::Rejected(error) => write!(
                formatter,
                "Host bridge rejected the request ({:?}); no local fallback was attempted",
                error.code
            ),
        }
    }
}

impl HookForwardTarget {
    pub fn from_env() -> Option<Self> {
        let url = gwt_core::env::var(GWT_HOOK_FORWARD_URL_ENV).ok()?;
        let token = gwt_core::env::var(GWT_HOOK_FORWARD_TOKEN_ENV).ok()?;
        let url = url.trim().to_string();
        let token = token.trim().to_string();
        if url.is_empty() || token.is_empty() {
            return None;
        }
        Some(Self { url, token })
    }

    pub fn from_env_strict() -> Result<Option<Self>, String> {
        let url = gwt_core::env::var(GWT_HOOK_FORWARD_URL_ENV);
        let token = gwt_core::env::var(GWT_HOOK_FORWARD_TOKEN_ENV);
        match (url, token) {
            (Err(std::env::VarError::NotPresent), Err(std::env::VarError::NotPresent)) => Ok(None),
            (Ok(url), Ok(token)) => {
                let target = Self {
                    url: url.trim().to_string(),
                    token: token.trim().to_string(),
                };
                if target.url.is_empty() || target.token.is_empty() {
                    return Err(
                        "agent bridge endpoint and token must both be non-empty; relaunch the Session"
                            .to_string(),
                    );
                }
                target.validate()?;
                Ok(Some(target))
            }
            _ => Err(
                "agent bridge endpoint and token must be provided together; relaunch the Session"
                    .to_string(),
            ),
        }
    }

    fn validate(&self) -> Result<(), String> {
        let url = Url::parse(&self.url).map_err(|err| format!("invalid hook live URL: {err}"))?;
        match url.scheme() {
            "http" | "https" => {}
            other => {
                return Err(format!("unsupported hook live URL scheme: {other}"));
            }
        }

        if !url.username().is_empty() || url.password().is_some() {
            return Err("hook live URL must not contain user credentials".to_string());
        }

        let Some(host) = url.host_str() else {
            return Err("hook live URL is missing a host".to_string());
        };
        if !is_allowed_hook_forward_host(host) {
            return Err(format!(
                "hook live URL must stay on loopback or a reserved container host bridge, got: {host}"
            ));
        }
        if url.port().is_none() {
            return Err("hook live URL must include an explicit port".to_string());
        }
        if url.path() != "/internal/hook-live" || url.query().is_some() || url.fragment().is_some()
        {
            return Err(
                "hook live URL must use the exact /internal/hook-live path without query or fragment"
                    .to_string(),
            );
        }

        Ok(())
    }

    pub fn workspace_update_url(&self) -> Result<Url, String> {
        self.validate()?;
        let mut url =
            Url::parse(&self.url).map_err(|error| format!("invalid agent bridge URL: {error}"))?;
        url.set_path("/internal/workspace-update");
        url.set_query(None);
        url.set_fragment(None);
        Ok(url)
    }

    pub fn workspace_reopen_url(&self) -> Result<Url, String> {
        let mut url = self.workspace_update_url()?;
        url.set_path("/internal/workspace-reopen");
        Ok(url)
    }

    pub fn workspace_close_proof_repair_url(&self) -> Result<Url, String> {
        let mut url = self.workspace_update_url()?;
        url.set_path("/internal/workspace-close-proof-repair");
        Ok(url)
    }

    pub fn work_terminalization_url(&self) -> Result<Url, String> {
        self.validate()?;
        let mut url =
            Url::parse(&self.url).map_err(|error| format!("invalid agent bridge URL: {error}"))?;
        url.set_path("/internal/work-terminalization");
        url.set_query(None);
        url.set_fragment(None);
        Ok(url)
    }

    pub fn work_materialization_probe_url(&self) -> Result<Url, String> {
        self.validate()?;
        let mut url =
            Url::parse(&self.url).map_err(|error| format!("invalid agent bridge URL: {error}"))?;
        url.set_path("/internal/work-materialization-probe");
        url.set_query(None);
        url.set_fragment(None);
        Ok(url)
    }

    pub fn blocked_build_abort_terminalization_url(&self) -> Result<Url, String> {
        self.validate()?;
        let mut url =
            Url::parse(&self.url).map_err(|error| format!("invalid agent bridge URL: {error}"))?;
        url.set_path("/internal/build-abort-terminalization");
        url.set_query(None);
        url.set_fragment(None);
        Ok(url)
    }

    pub fn host_contract_url(&self) -> Result<Url, String> {
        self.validate()?;
        let mut url =
            Url::parse(&self.url).map_err(|error| format!("invalid agent bridge URL: {error}"))?;
        url.set_path("/internal/host-contract");
        url.set_query(None);
        url.set_fragment(None);
        Ok(url)
    }

    pub fn execution_continuation_url(&self) -> Result<Url, String> {
        self.validate()?;
        let mut url =
            Url::parse(&self.url).map_err(|error| format!("invalid agent bridge URL: {error}"))?;
        url.set_path("/internal/execution-continuation");
        url.set_query(None);
        url.set_fragment(None);
        Ok(url)
    }
}

/// Ask the running Host which execution contract it serves (SPEC #3248
/// FR-242).
///
/// Unlike every other bridge call this one never returns an error: the point
/// of a preflight is to *classify* the failure, and collapsing "no Host",
/// "no route" and "wrong Host" into one `Err(String)` would throw away exactly
/// the distinctions AS-220 has to act on. The verdict is
/// [`crate::cli::host_contract::classify`]'s job.
#[must_use]
pub fn fetch_host_contract_via_agent_bridge(
    target: &HookForwardTarget,
    request: &crate::AgentHostContractRequest,
) -> crate::cli::host_contract::HostContractProbe {
    use crate::cli::host_contract::HostContractProbe;

    let url = match target.host_contract_url() {
        Ok(url) => url,
        Err(detail) => return HostContractProbe::Unreachable { detail },
    };
    let client = match reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .build()
    {
        Ok(client) => client,
        Err(error) => {
            return HostContractProbe::Unreachable {
                detail: format!("the Host contract client could not be built: {error}"),
            }
        }
    };
    let response = match client
        .post(url)
        .bearer_auth(&target.token)
        .json(request)
        .send()
    {
        Ok(response) => response,
        Err(error) => {
            return HostContractProbe::Unreachable {
                detail: format!("the Host contract route could not be reached: {error}"),
            }
        }
    };
    let status = response.status();
    if !status.is_success() {
        let detail = read_bounded_agent_bridge_error_body(
            response,
            "the Host contract rejection body could not be read safely",
        )
        .map(|body| {
            serde_json::from_slice::<WorkspaceBridgeDiagnosticResponse>(&body)
                .ok()
                .and_then(|error| error.reason.or(error.diagnostic_reason))
                .unwrap_or_else(|| format!("http_status={}", status.as_u16()))
        })
        .unwrap_or_else(|error| error.to_string());
        return HostContractProbe::Rejected {
            http_status: status.as_u16(),
            detail,
        };
    }
    match response.json::<crate::AgentHostContractReceipt>() {
        Ok(receipt) => HostContractProbe::Answered(Box::new(receipt)),
        Err(error) => HostContractProbe::Malformed {
            detail: format!("the Host contract receipt could not be parsed: {error}"),
        },
    }
}

// A diagnostic lives beside the launch runtime sidecar, so hook rewrites
// cannot erase it. It is evidence only and grants no execution authority.
struct HostBridgeObservation {
    kind: gwt_agent::HostBridgeKind,
    observation: Option<gwt_agent::SessionBridgeObservation>,
}

impl HostBridgeObservation {
    fn begin(kind: gwt_agent::HostBridgeKind) -> Self {
        let observation = gwt_core::env::var_os(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV)
            .zip(gwt_core::env::var(gwt_agent::GWT_SESSION_ID_ENV).ok())
            .and_then(|(path, session_id)| {
                match gwt_agent::SessionBridgeObservation::capture(std::path::Path::new(&path), &session_id) {
                    Ok(observation) => observation,
                    Err(error) => {
                        tracing::warn!(%error, "could not capture launch bridge diagnostic identity");
                        None
                    }
                }
            });
        Self { kind, observation }
    }

    fn record(&self, transport_failed: bool) {
        if let Some(observation) = &self.observation {
            if let Err(error) = observation.record(self.kind, transport_failed) {
                tracing::error!(%error, "could not persist launch bridge diagnostic receipt");
                crate::cli::hook::diagnostics::stderr_line(format_args!(
                    "gwt: launch bridge diagnostic receipt could not be persisted: {error}"
                ));
            }
        }
    }

    fn require_contract(&self, stage: &str) -> std::io::Result<()> {
        match crate::cli::host_contract::preflight(stage) {
            Ok(_) => Ok(()),
            Err(verdict) if !verdict.refuses() => Ok(()),
            Err(verdict) => {
                if matches!(
                    verdict.outcome,
                    crate::cli::host_contract::HostContractOutcome::Unavailable { .. }
                ) {
                    self.record(true);
                }
                Err(std::io::Error::other(format!(
                    "host contract preflight refused `{stage}`: {}",
                    verdict.describe()
                )))
            }
        }
    }
}

pub fn send_execution_adoption_via_agent_bridge(
    target: &HookForwardTarget,
    request: &crate::AgentExecutionAdoptionRequest,
    expected_session: &gwt_agent::Session,
) -> Result<crate::AgentExecutionAdoptionReceipt, String> {
    let observation = HostBridgeObservation::begin(gwt_agent::HostBridgeKind::ExecutionAdoption);
    // SPEC #3248 FR-242: adoption transfers an execution binding and reissues
    // the capability, so the receiving Host proves its contract first.
    observation
        .require_contract("execution-adoption")
        .map_err(|error| error.to_string())?;
    let mut url = target.execution_continuation_url()?;
    url.set_path("/internal/execution-adoption");
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| {
            observation.record(true);
            "Host adoption bridge client is unavailable; no local fallback was attempted"
        })?;
    let response = client.post(url).bearer_auth(&target.token).json(request).send()
        .map_err(|_| { observation.record(true); "Host adoption bridge is unavailable; no local fallback was attempted; inspect execution.status before retrying" })?;
    let status = response.status();
    if !status.is_success() {
        let body = read_bounded_agent_bridge_error_body(response,
            "Host adoption rejection body could not be read safely; no local fallback was attempted")
            .map_err(|error| { observation.record(true); error.to_string() })?;
        let diagnostic = serde_json::from_slice::<WorkspaceBridgeDiagnosticResponse>(&body).ok();
        let reason = if diagnostic.as_ref().and_then(|error| error.code.as_deref())
            == Some("execution_binding_mismatch")
        {
            AgentBridgeFailureReason::AuthorityMismatch
        } else {
            AgentBridgeFailureReason::OperationRejected
        };
        return Err(AgentBridgeFailure::rejected(
            reason,
            status,
            diagnostic.as_ref(),
            false,
            "Host adoption bridge rejected the operation; no local fallback was attempted",
        )
        .to_string());
    }
    let receipt = response.json::<crate::AgentExecutionAdoptionReceipt>()
        .map_err(|_| "Host adoption bridge returned an invalid receipt; inspect execution.status before retrying")?;
    let binding = &receipt.execution_binding;
    if receipt.schema_version != 1
        || binding.schema_version != gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION
        || binding.session_id != expected_session.id
        || Some(binding.owner_number) != expected_session.linked_issue_number
        || Some(&binding.repo_hash) != expected_session.repo_hash.as_ref()
        || binding.capability_generation == 0
        || binding.identity.generation_id.trim().is_empty()
        || binding.identity.binding_id.trim().is_empty()
        || binding.identity.ledger_head_hash.trim().is_empty()
        || expected_session
            .execution_binding
            .as_ref()
            .is_some_and(|previous| {
                binding.owner_kind != previous.owner_kind
                    || binding.capability_generation < previous.capability_generation
            })
    {
        return Err("Host adoption bridge returned mismatched authority evidence".into());
    }
    observation.record(false);
    Ok(receipt)
}

pub fn send_execution_continuation_via_agent_bridge(
    target: &HookForwardTarget,
    request: &crate::AgentExecutionContinuationRequest,
) -> Result<crate::AgentExecutionContinuationReceipt, String> {
    send_execution_continuation_via_agent_bridge_detailed(target, request)
        .map_err(|error| error.to_string())
}

pub(crate) fn send_execution_continuation_via_agent_bridge_detailed(
    target: &HookForwardTarget,
    request: &crate::AgentExecutionContinuationRequest,
) -> Result<crate::AgentExecutionContinuationReceipt, AgentBridgeFailure> {
    let observation =
        HostBridgeObservation::begin(gwt_agent::HostBridgeKind::ExecutionContinuation);
    let result = (|| {
        // SPEC #3248 FR-242: this request asks the Host to mint a successor
        // generation, bind the Session to it and issue the capability. The
        // contract is proven first, so a Host that cannot carry that authority is
        // never asked to create it.
        observation
            .require_contract("execution-continuation")
            .map_err(|error| {
                let mut failure = AgentBridgeFailure::new(
                    AgentBridgeFailureReason::AuthorityMismatch,
                    "the running Host does not serve the required execution contract",
                );
                failure.diagnostic_reason = Some(error.to_string());
                failure
            })?;
        let url = target.execution_continuation_url().map_err(|_| {
            AgentBridgeFailure::new(
                AgentBridgeFailureReason::TransportFailure,
                "Host continuation bridge target is invalid",
            )
        })?;
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| {
                AgentBridgeFailure::new(
                    AgentBridgeFailureReason::TransportFailure,
                    "failed to build the Host continuation bridge client",
                )
            })?;
        let response = client
            .post(url)
            .bearer_auth(&target.token)
            .json(request)
            .send()
            .map_err(|_| {
                AgentBridgeFailure::new(
                    AgentBridgeFailureReason::TransportFailure,
                    "Host continuation bridge is unavailable; no local fallback was attempted",
                )
            })?;
        let status = response.status();
        if !status.is_success() {
            let body = read_bounded_agent_bridge_error_body(
            response,
            "Host continuation bridge rejection body could not be read safely; no local fallback was attempted",
        )?;
            let diagnostic =
                serde_json::from_slice::<WorkspaceBridgeDiagnosticResponse>(&body).ok();
            let diagnostic_code = diagnostic
                .as_ref()
                .and_then(|error| safe_bridge_token(&error.code));
            let diagnostic_reason = diagnostic
                .as_ref()
                .and_then(|error| safe_bridge_token(&error.reason));
            let reason = if diagnostic_code.as_deref() == Some("execution_binding_mismatch")
                || diagnostic_reason.as_deref() == Some("authority_mismatch")
            {
                AgentBridgeFailureReason::AuthorityMismatch
            } else if is_retryable_bridge_status(status) {
                // Issue #3696: a Host that is momentarily busy or restarting is not
                // refusing the operation. Reporting these as OperationRejected made
                // them a `permission` escalation — an alarm the owner cannot act on
                // for something the caller clears by retrying.
                AgentBridgeFailureReason::TransportFailure
            } else {
                AgentBridgeFailureReason::OperationRejected
            };
            return Err(AgentBridgeFailure::rejected(
                reason,
                status,
                diagnostic.as_ref(),
                false,
                "Host continuation bridge rejected the operation; no local fallback was attempted",
            ));
        }
        let receipt = response
            .json::<crate::AgentExecutionContinuationReceipt>()
            .map_err(|_| {
                AgentBridgeFailure::new(
                    AgentBridgeFailureReason::ReceiptMismatch,
                    "Host continuation bridge returned an invalid success response",
                )
            })?;
        if receipt.schema_version != crate::AGENT_EXECUTION_CONTINUATION_SCHEMA_VERSION
            || receipt.operation_id != request.operation_id
            || receipt.generation_id != receipt.execution_binding.generation_id
            || receipt.capability_generation == 0
            || !receipt.validated
        {
            return Err(AgentBridgeFailure::new(
                AgentBridgeFailureReason::ReceiptMismatch,
                "Host continuation bridge returned mismatched authority evidence",
            ));
        }
        Ok(receipt)
    })();
    match &result {
        Ok(_) => observation.record(false),
        Err(error) if error.reason() == AgentBridgeFailureReason::TransportFailure => {
            observation.record(true)
        }
        Err(_) => {}
    }
    result
}

pub(crate) fn send_workspace_update_via_agent_bridge_detailed(
    target: &HookForwardTarget,
    request: &crate::AgentWorkspaceUpdateRequest,
) -> Result<crate::AgentWorkspaceUpdateReceipt, AgentBridgeFailure> {
    send_workspace_update_via_agent_bridge_with_operation_id(target, request, None)
}

fn workspace_update_retry_delay(
    error: &AgentBridgeFailure,
    remaining: Duration,
) -> Option<Duration> {
    let delay = Duration::from_secs(5);
    (error.reason == AgentBridgeFailureReason::OperationRejected
        && error.http_status == Some(reqwest::StatusCode::CONFLICT)
        && error.error_code == Some(crate::AgentWorkspaceUpdateErrorCode::TransactionConflict)
        && error.bridge_reason.as_deref() == Some("transaction_conflict")
        && error.diagnostic_reason.as_deref() == Some("workspace_operation_in_flight")
        && remaining > delay)
        .then_some(delay)
}

pub(crate) fn send_workspace_update_via_agent_bridge_with_operation_id(
    target: &HookForwardTarget,
    request: &crate::AgentWorkspaceUpdateRequest,
    operation_id: Option<&str>,
) -> Result<crate::AgentWorkspaceUpdateReceipt, AgentBridgeFailure> {
    let observation = HostBridgeObservation::begin(gwt_agent::HostBridgeKind::WorkspaceUpdate);
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let result = (|| {
        let url = target.workspace_update_url().map_err(|_| {
            AgentBridgeFailure::new(
                AgentBridgeFailureReason::TransportFailure,
                "Host workspace bridge target is invalid",
            )
        })?;
        let client = reqwest::blocking::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .build()
            .map_err(|_| {
                AgentBridgeFailure::new(
                    AgentBridgeFailureReason::TransportFailure,
                    "failed to build the Host workspace bridge client",
                )
            })?;
        let response = loop {
            let mut post = client
                .post(url.clone())
                .bearer_auth(&target.token)
                .json(request)
                .timeout(
                    deadline
                        .saturating_duration_since(std::time::Instant::now())
                        .min(Duration::from_secs(10)),
                );
            if let Some(id) = operation_id {
                post = post.header(crate::workspace_update_receipt::OPERATION_HEADER, id);
            }
            let response = post.send().map_err(|error| {
                AgentBridgeFailure::new(
                    AgentBridgeFailureReason::TransportFailure,
                    if error.is_connect() {
                        WORKSPACE_BRIDGE_UNREACHABLE
                    } else {
                        "Host workspace bridge response is unavailable; no update retry or local fallback was attempted"
                    },
                )
            })?;
            let status = response.status();
            if status.is_success() {
                break response;
            }
            let body = read_bounded_agent_bridge_error_body(
            response,
            "Host workspace bridge rejection body could not be read safely; no local fallback was attempted",
        )?;
            let diagnostic =
                serde_json::from_slice::<WorkspaceBridgeDiagnosticResponse>(&body).ok();
            let strict = serde_json::from_slice::<WorkspaceBridgeErrorResponse>(&body).ok();
            let exact_workspace_ensure_required = strict.as_ref().is_some_and(|error| {
                status == reqwest::StatusCode::CONFLICT
                    && error.code == crate::AgentWorkspaceUpdateErrorCode::WorkspaceEnsureRequired
                    && error.reason == "workspace_ensure_required"
            });
            let diagnostic_code = diagnostic
                .as_ref()
                .and_then(|error| safe_bridge_token(&error.code))
                .as_deref()
                .and_then(parse_workspace_update_error_code);
            let diagnostic_reason = diagnostic
                .as_ref()
                .and_then(|error| safe_bridge_token(&error.reason));
            let reason = if exact_workspace_ensure_required {
                AgentBridgeFailureReason::WorkspaceEnsureRequired
            } else if diagnostic_code
                == Some(crate::AgentWorkspaceUpdateErrorCode::ExecutionBindingMismatch)
                || diagnostic_reason.as_deref() == Some("authority_mismatch")
            {
                AgentBridgeFailureReason::AuthorityMismatch
            } else {
                AgentBridgeFailureReason::OperationRejected
            };
            let error = AgentBridgeFailure::rejected(
                reason,
                status,
                diagnostic.as_ref(),
                exact_workspace_ensure_required,
                "Host workspace bridge rejected the update; no local fallback was attempted",
            );
            if let Some(delay) = workspace_update_retry_delay(
                &error,
                deadline.saturating_duration_since(std::time::Instant::now()),
            ) {
                // Only this typed rejection proves the mutation callback never ran.
                // Reuse the exact request and operation id; never retry an unknown outcome.
                std::thread::sleep(delay);
                if std::time::Instant::now() < deadline {
                    continue;
                }
            }
            return Err(error);
        };
        let body = response.bytes().map_err(|_| AgentBridgeFailure::new(
            AgentBridgeFailureReason::TransportFailure,
            "Host workspace bridge response body was interrupted; no update retry or local fallback was attempted",
        ))?;
        let receipt = serde_json::from_slice::<crate::AgentWorkspaceUpdateReceipt>(&body)
        .map_err(|_| {
            AgentBridgeFailure::new(
                AgentBridgeFailureReason::ReceiptMismatch,
                "Host workspace bridge returned an invalid success response; no local fallback was attempted",
            )
        })?;
        if receipt.schema_version != crate::AGENT_WORKSPACE_UPDATE_SCHEMA_VERSION
            || receipt.work_id.trim().is_empty()
            || receipt.journal_entry_id.trim().is_empty()
        {
            return Err(AgentBridgeFailure::new(
            AgentBridgeFailureReason::ReceiptMismatch,
            "Host workspace bridge returned invalid receipt evidence; no local fallback was attempted",
        ));
        }
        Ok(receipt)
    })();
    match &result {
        Ok(_) => observation.record(false),
        Err(error) if error.reason() == AgentBridgeFailureReason::TransportFailure => {
            observation.record(true)
        }
        Err(_) => {}
    }
    if let (Some(operation_id), Err(error)) = (operation_id, &result) {
        use gwt_core::error_ledger::{ErrorKind, ErrorRecord, ErrorTarget};
        let session = gwt_agent::validate_session_id_path_component(&request.claimed_session_id)
            .ok()
            .and_then(|_| {
                gwt_agent::Session::load(
                    &gwt_core::paths::gwt_sessions_dir()
                        .join(format!("{}.toml", request.claimed_session_id)),
                )
                .ok()
            });
        let endpoint = target.workspace_update_url().ok().map(|mut url| {
            let _ = url.set_username("");
            let _ = url.set_password(None);
            url.set_query(None);
            url.set_fragment(None);
            url.to_string()
        });
        let mut context = std::collections::BTreeMap::from([
            ("operation".to_string(), "workspace.update".to_string()),
            (
                "bridge_reason".to_string(),
                error.reason().as_str().to_string(),
            ),
        ]);
        context.insert("operation_id".into(), operation_id.into());
        if let Some(endpoint) = endpoint {
            context.insert("endpoint".into(), endpoint);
        }
        if let Ok(binary) = std::env::current_exe() {
            context.insert("binary".into(), binary.display().to_string());
        }
        let record = ErrorRecord::new(
            ErrorKind::DaemonFault,
            error.to_string(),
            ErrorTarget {
                issue: session
                    .as_ref()
                    .and_then(|session| session.linked_issue_number),
                session_id: Some(request.claimed_session_id.clone()),
                project_root: Some(
                    session
                        .as_ref()
                        .and_then(|session| session.project_state_root.as_ref())
                        .map_or_else(
                            || request.observation.git_toplevel.clone(),
                            |root| root.display().to_string(),
                        ),
                ),
                ..Default::default()
            },
        )
        .with_context(context);
        if let Err(error) = gwt_core::error_ledger::record(record) {
            tracing::warn!(%error, "could not record workspace bridge health");
        }
    }
    result
}

pub fn send_workspace_update_via_agent_bridge(
    target: &HookForwardTarget,
    request: &crate::AgentWorkspaceUpdateRequest,
) -> Result<crate::AgentWorkspaceUpdateReceipt, String> {
    send_workspace_update_via_agent_bridge_detailed(target, request)
        .map_err(|error| error.to_string())
}

pub fn send_work_terminalization_via_agent_bridge(
    target: &HookForwardTarget,
    request: &crate::AgentWorkTerminalizationRequest,
) -> Result<crate::AgentWorkTerminalizationReceipt, String> {
    let url = target.work_terminalization_url()?;
    send_terminalization_via_agent_bridge(
        target,
        url,
        request,
        gwt_agent::HostBridgeKind::WorkTerminalization,
    )
    .map_err(|error| error.to_string())
}

pub(crate) fn send_blocked_build_abort_terminalization_via_agent_bridge(
    target: &HookForwardTarget,
    request: &crate::AgentBuildAbortTerminalizationRequest,
) -> Result<crate::AgentWorkTerminalizationReceipt, AgentBridgeFailure> {
    let url = target
        .blocked_build_abort_terminalization_url()
        .map_err(|_| {
            AgentBridgeFailure::new(
                AgentBridgeFailureReason::TransportFailure,
                "Host build abort terminalization bridge target is invalid",
            )
        })?;
    send_terminalization_via_agent_bridge(
        target,
        url,
        request,
        gwt_agent::HostBridgeKind::BuildAbortTerminalization,
    )
}

fn require_primary_bridge_claim(claim: Option<&str>) -> Result<(), AgentBridgeFailure> {
    if claim.is_some_and(|claim| !claim.trim().is_empty()) {
        return Ok(());
    }
    let mut failure = AgentBridgeFailure::new(
        AgentBridgeFailureReason::AuthorityMismatch,
        "a primary actor claim is required before contacting the Host",
    );
    failure.error_code = Some(crate::AgentWorkspaceUpdateErrorCode::PrimaryActorRequired);
    failure.bridge_code = Some("primary_actor_required".to_string());
    Err(failure)
}

pub(crate) fn send_workspace_reopen_via_agent_bridge(
    target: &HookForwardTarget,
    request: &crate::AgentWorkspaceReopenRequest,
) -> Result<crate::AgentWorkspaceReopenReceipt, AgentBridgeFailure> {
    require_primary_bridge_claim(request.primary_provider_session_id.as_deref())?;
    let url = target.workspace_reopen_url().map_err(|_| {
        AgentBridgeFailure::new(
            AgentBridgeFailureReason::TransportFailure,
            "Host workspace reopen target is invalid",
        )
    })?;
    let client = reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|_| {
            AgentBridgeFailure::new(
                AgentBridgeFailureReason::TransportFailure,
                "failed to build the Host workspace reopen client",
            )
        })?;
    let response = client.post(url).bearer_auth(&target.token).json(request).send()
        .map_err(|_| AgentBridgeFailure::new(
            AgentBridgeFailureReason::TransportFailure,
            "Host workspace reopen is unavailable; no local fallback was attempted and its outcome may be unknown",
        ))?;
    let status = response.status();
    if !status.is_success() {
        let body = read_bounded_agent_bridge_error_body(
            response,
            "Host workspace reopen rejection could not be read safely; no local fallback was attempted",
        )?;
        let diagnostic = serde_json::from_slice::<WorkspaceBridgeDiagnosticResponse>(&body).ok();
        return Err(AgentBridgeFailure::rejected(
            AgentBridgeFailureReason::OperationRejected,
            status,
            diagnostic.as_ref(),
            false,
            "Host rejected workspace reopen; no local fallback was attempted",
        ));
    }
    let receipt = response.json::<crate::AgentWorkspaceReopenReceipt>().map_err(|_| {
        AgentBridgeFailure::new(
            AgentBridgeFailureReason::ReceiptMismatch,
            "Host workspace reopen returned an invalid success response; no local fallback was attempted",
        )
    })?;
    if receipt.schema_version != crate::AGENT_WORKSPACE_REOPEN_SCHEMA_VERSION
        || receipt.work_id.trim().is_empty()
        || receipt.reopen_event_id.trim().is_empty()
    {
        return Err(AgentBridgeFailure::new(
            AgentBridgeFailureReason::ReceiptMismatch,
            "Host workspace reopen returned invalid receipt evidence; no local fallback was attempted",
        ));
    }
    Ok(receipt)
}

pub(crate) fn send_workspace_close_proof_repair_via_agent_bridge(
    target: &HookForwardTarget,
    request: &crate::AgentWorkspaceCloseProofRepairRequest,
) -> Result<crate::AgentWorkspaceCloseProofRepairReceipt, AgentBridgeFailure> {
    require_primary_bridge_claim(request.primary_provider_session_id.as_deref())?;
    let url = target.workspace_close_proof_repair_url().map_err(|_| {
        AgentBridgeFailure::new(
            AgentBridgeFailureReason::TransportFailure,
            "Host close proof repair target is invalid",
        )
    })?;
    let client = reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        // A complete multi-worktree replay can take longer than a small mutation.
        .timeout(Duration::from_secs(300))
        .build()
        .map_err(|_| {
            AgentBridgeFailure::new(
                AgentBridgeFailureReason::TransportFailure,
                "failed to build the Host close proof repair client",
            )
        })?;
    let response = client.post(url).bearer_auth(&target.token).json(request).send()
        .map_err(|_| AgentBridgeFailure::new(
            AgentBridgeFailureReason::TransportFailure,
            "Host close proof repair is unavailable; no local fallback was attempted and its outcome may be unknown",
        ))?;
    let status = response.status();
    if !status.is_success() {
        let body = read_bounded_agent_bridge_error_body(
            response,
            "Host close proof repair rejection could not be read safely; no local fallback was attempted",
        )?;
        let diagnostic = serde_json::from_slice::<WorkspaceBridgeDiagnosticResponse>(&body).ok();
        return Err(AgentBridgeFailure::rejected(
            AgentBridgeFailureReason::OperationRejected,
            status,
            diagnostic.as_ref(),
            false,
            "Host rejected close proof repair; no local fallback was attempted",
        ));
    }
    let receipt = response.json::<crate::AgentWorkspaceCloseProofRepairReceipt>().map_err(|_| {
        AgentBridgeFailure::new(
            AgentBridgeFailureReason::ReceiptMismatch,
            "Host close proof repair returned an invalid success response; no local fallback was attempted",
        )
    })?;
    if receipt.schema_version != crate::AGENT_WORKSPACE_CLOSE_PROOF_REPAIR_SCHEMA_VERSION
        || receipt.work_id.trim().is_empty()
    {
        return Err(AgentBridgeFailure::new(
            AgentBridgeFailureReason::ReceiptMismatch,
            "Host close proof repair returned invalid receipt evidence; no local fallback was attempted",
        ));
    }
    Ok(receipt)
}

fn send_terminalization_via_agent_bridge(
    target: &HookForwardTarget,
    url: Url,
    request: &impl Serialize,
    bridge: gwt_agent::HostBridgeKind,
) -> Result<crate::AgentWorkTerminalizationReceipt, AgentBridgeFailure> {
    let observation = HostBridgeObservation::begin(bridge);
    let result = (|| {
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| {
                AgentBridgeFailure::new(
                    AgentBridgeFailureReason::TransportFailure,
                    "failed to build the Host Work terminalization bridge client",
                )
            })?;
        let response = client
        .post(url)
        .bearer_auth(&target.token)
        .json(request)
        .send()
        .map_err(|_| {
            AgentBridgeFailure::new(
                AgentBridgeFailureReason::TransportFailure,
                "Host Work terminalization bridge is unavailable; the close was not retried locally and its outcome may be unknown",
            )
        })?;
        let status = response.status();
        if !status.is_success() {
            let body = read_bounded_agent_bridge_error_body(
            response,
            "Host Work terminalization bridge rejection body could not be read safely; no local fallback was attempted",
        )?;
            let diagnostic =
                serde_json::from_slice::<WorkspaceBridgeDiagnosticResponse>(&body).ok();
            let diagnostic_code = diagnostic
                .as_ref()
                .and_then(|error| safe_bridge_token(&error.code))
                .as_deref()
                .and_then(parse_workspace_update_error_code);
            let diagnostic_reason = diagnostic
                .as_ref()
                .and_then(|error| safe_bridge_token(&error.reason));
            let reason = if diagnostic_code
                == Some(crate::AgentWorkspaceUpdateErrorCode::ExecutionBindingMismatch)
                || diagnostic_reason.as_deref() == Some("authority_mismatch")
            {
                AgentBridgeFailureReason::AuthorityMismatch
            } else {
                AgentBridgeFailureReason::OperationRejected
            };
            return Err(AgentBridgeFailure::rejected(
            reason,
            status,
            diagnostic.as_ref(),
            false,
            "Host Work terminalization bridge rejected the close; no local fallback was attempted",
        ));
        }
        let receipt = response
        .json::<crate::AgentWorkTerminalizationReceipt>()
        .map_err(|_| {
            AgentBridgeFailure::new(
                AgentBridgeFailureReason::ReceiptMismatch,
                "Host Work terminalization bridge returned an invalid success response; no local fallback was attempted",
            )
        })?;
        if receipt.schema_version != crate::AGENT_WORK_TERMINALIZATION_SCHEMA_VERSION {
            return Err(AgentBridgeFailure::new(
            AgentBridgeFailureReason::ReceiptMismatch,
            "Host Work terminalization bridge returned an unsupported response schema; no local fallback was attempted",
        ));
        }
        Ok(receipt)
    })();
    match &result {
        Ok(_) => observation.record(false),
        Err(error) if error.reason() == AgentBridgeFailureReason::TransportFailure => {
            observation.record(true)
        }
        Err(_) => {}
    }
    result
}

// Host contract compatibility policy: checkout clients can be newer than the
// installed Host. Distinguish explicit operation absence from authentication,
// server and transport failures. Absence never proves the requested invariant:
// a caller may continue only through an equivalent, bounded validation path,
// with durable evidence identifying that path. Otherwise refuse with recovery
// guidance. Never infer success or retry a mutation locally from a missing API.
pub(crate) fn send_work_materialization_probe_via_agent_bridge(
    target: &HookForwardTarget,
    request: &crate::AgentWorkMaterializationProbeRequest,
) -> Result<crate::AgentWorkMaterializationProbeReceipt, AgentBridgeRequestError> {
    let observation = HostBridgeObservation::begin(gwt_agent::HostBridgeKind::WorkMaterialization);
    let url = target
        .work_materialization_probe_url()
        .map_err(AgentBridgeRequestError::NotSent)?;
    let timeout = WORK_MATERIALIZATION_PROBE_BUDGET.resolve();
    let client = reqwest::blocking::Client::builder()
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| {
            observation.record(true);
            AgentBridgeRequestError::NotSent(
                "failed to build the Host Work materialization probe client".to_string(),
            )
        })?;
    let response = client
        .post(url)
        .bearer_auth(&target.token)
        .json(request)
        .send()
        .map_err(|error| {
            observation.record(true);
            let reason = if error.is_timeout() {
                format!(
                    "Host Work materialization probe timed out after {} ms waiting for the Host response; the Host may be overloaded; no build lifecycle state was created",
                    timeout.as_millis()
                )
            } else {
                "Host Work materialization probe is unavailable; no build lifecycle state was created"
                    .to_string()
            };
            AgentBridgeRequestError::Unknown(reason)
        })?;
    let status = response.status();
    if status == reqwest::StatusCode::NOT_FOUND {
        return Err(AgentBridgeRequestError::OperationUnavailable);
    }
    if !status.is_success() {
        let body = read_bounded_agent_bridge_error_body(
            response,
            "Host Work materialization probe rejection body could not be read safely; no build lifecycle state was created",
        )
        .map_err(|error| { observation.record(true); AgentBridgeRequestError::Unknown(error.to_string()) })?;
        return match serde_json::from_slice::<WorkspaceBridgeErrorResponse>(&body) {
            Ok(error) => Err(AgentBridgeRequestError::Rejected(
                crate::AgentWorkspaceUpdateError::new(
                    error.code,
                    "Host Work materialization probe rejected the request; no build lifecycle state was created",
                ),
            )),
            Err(_) => Err(AgentBridgeRequestError::Unknown(format!(
                "Host Work materialization probe failed with HTTP {status}; no build lifecycle state was created"
            ))),
        };
    }
    let receipt = response
        .json::<crate::AgentWorkMaterializationProbeReceipt>()
        .map_err(|_| {
            AgentBridgeRequestError::Unknown(
                "Host Work materialization probe returned an invalid success response; no build lifecycle state was created"
                    .to_string(),
            )
        })?;
    if receipt.schema_version != crate::AGENT_WORK_MATERIALIZATION_PROBE_SCHEMA_VERSION
        || receipt.owner_number != request.owner_number
        || receipt.work_id.trim().is_empty()
    {
        return Err(AgentBridgeRequestError::Unknown(
            "Host Work materialization probe returned an unsupported or incomplete receipt; no build lifecycle state was created"
                .to_string(),
        ));
    }
    observation.record(false);
    Ok(receipt)
}

pub fn handle_runtime_state(event: &str, input: &str) -> Result<(), HookError> {
    handle_runtime_state_prepared(event, input).map(|_| ())
}

pub(crate) fn handle_runtime_state_prepared(
    event: &str,
    input: &str,
) -> Result<Option<Session>, HookError> {
    if gwt_core::env::var_os(GWT_SESSION_RUNTIME_PATH_ENV).is_none() {
        return Ok(None);
    }
    let session = runtime_state::handle_with_input_prepared(event, input)?;
    emit_runtime_state_notice(event, input, session.clone());
    Ok(session)
}

pub(crate) fn handle_runtime_state_owned(
    event: &str,
    input: &str,
    completion: Option<&runtime_state::HookCompletionContext>,
) -> Result<Option<Session>, HookError> {
    let session = runtime_state::handle_with_input_owned(event, input, completion)?;
    if completion.is_some_and(runtime_state::HookCompletionContext::runtime_was_published) {
        emit_runtime_state_notice(event, input, session.clone());
    }
    Ok(session)
}

fn emit_runtime_state_notice(event: &str, input: &str, session: Option<Session>) {
    crate::cli::hook::diagnostics::record_handler_duration(
        event,
        "hook-live/budget-entry",
        Duration::ZERO,
        "ok",
    );
    let live_started = Instant::now();
    let notice = RuntimeHookEvent::from_hook(
        RuntimeHookEventKind::RuntimeState,
        Some(event),
        runtime_state::status_for_event(event).map(str::to_string),
        None,
        session,
        parse_hook_event_best_effort(input),
    );
    crate::cli::hook::diagnostics::record_handler_duration(
        event,
        "hook-live/event-build",
        live_started.elapsed(),
        "ok",
    );
    emit_live_event_fail_open(Some(event), notice);
    crate::cli::hook::diagnostics::record_handler_duration(
        event,
        "runtime-state/live-emit",
        live_started.elapsed(),
        "ok",
    );
}

pub(crate) fn handle_blocked_stop_runtime_state_owned(
    input: &str,
    completion: Option<&runtime_state::HookCompletionContext>,
) -> Result<(), HookError> {
    let Some(completion) = completion else {
        return Ok(());
    };
    let Some(session) = completion.finish_stop(true)? else {
        return Ok(());
    };
    emit_live_event_fail_open(
        Some("Stop"),
        RuntimeHookEvent::from_hook(
            RuntimeHookEventKind::RuntimeState,
            Some("Stop"),
            Some("Running".into()),
            Some("blocked-stop".into()),
            Some(session),
            parse_hook_event_best_effort(input),
        ),
    );
    Ok(())
}

pub fn handle_blocked_stop_runtime_state(input: &str) -> Result<(), HookError> {
    if gwt_core::env::var_os(GWT_SESSION_RUNTIME_PATH_ENV).is_none() {
        return Ok(());
    }
    runtime_state::record_blocked_stop_from_env()?;
    emit_live_event_fail_open(
        Some("Stop"),
        RuntimeHookEvent::from_hook(
            RuntimeHookEventKind::RuntimeState,
            Some("Stop"),
            Some("Running".to_string()),
            Some("blocked-stop".to_string()),
            current_session_from_env(),
            parse_hook_event_best_effort(input),
        ),
    );
    Ok(())
}

pub fn handle_coordination_event(event: &str, input: &str) -> Result<(), HookError> {
    coordination_event::handle(event)?;
    emit_live_event_fail_open(
        Some(event),
        RuntimeHookEvent::from_hook(
            RuntimeHookEventKind::CoordinationEvent,
            Some(event),
            None,
            Some(format!("coordination:{event}")),
            current_session_from_env(),
            parse_hook_event_best_effort(input),
        ),
    );
    Ok(())
}

pub(crate) fn notify_pm_status_changed() {
    let Some(session) = current_session_from_env() else {
        return;
    };
    emit_live_event_fail_open(
        Some(PM_STATUS_CHANGED_SOURCE_EVENT),
        RuntimeHookEvent::from_hook(
            RuntimeHookEventKind::CoordinationEvent,
            Some(PM_STATUS_CHANGED_SOURCE_EVENT),
            None,
            Some(format!("coordination:{PM_STATUS_CHANGED_SOURCE_EVENT}")),
            Some(session),
            None,
        ),
    );
}

pub fn handle_forward(input: &str) -> Result<(), HookError> {
    forward_with_diagnostic_event(None, input)
}

/// [`handle_forward`] that knows which hook event it serves, so a fail-open
/// transport failure can be attributed in the error ledger (Issue #3541). The
/// live payload itself is unchanged: `Forward` events keep `source_event`
/// empty so the receiver's SessionStart readiness policy is not triggered.
pub fn handle_forward_for_event(event: &str, input: &str) -> Result<(), HookError> {
    forward_with_diagnostic_event(Some(event), input)
}

/// Tell the Host that an error ended this turn, and which one. It carries no
/// status: what the pane shows follows from the cause.
pub(crate) fn handle_turn_refused(input: &str) {
    let failure =
        parse_hook_event_best_effort(input).and_then(|event| event.turn_failure().cloned());
    let mut notice = RuntimeHookEvent::from_hook(
        RuntimeHookEventKind::Forward,
        Some(TURN_REFUSED_SOURCE_EVENT),
        None,
        None,
        current_session_from_env(),
        parse_hook_event_best_effort(input),
    );
    notice.turn_failure = failure.map(Box::new);
    // Exact, so that the Host knows this news when it hears it again.
    notice.occurred_at = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_millis();
    emit_live_event_fail_open(Some(TURN_REFUSED_SOURCE_EVENT), notice);
}

fn forward_with_diagnostic_event(event: Option<&str>, input: &str) -> Result<(), HookError> {
    forward::handle_with_input(input)?;
    emit_live_event_fail_open(
        event,
        RuntimeHookEvent::from_hook(
            RuntimeHookEventKind::Forward,
            None,
            None,
            None,
            current_session_from_env(),
            parse_hook_event_best_effort(input),
        ),
    );
    Ok(())
}

impl RuntimeHookEvent {
    fn from_hook(
        kind: RuntimeHookEventKind,
        source_event: Option<&str>,
        status: Option<String>,
        message: Option<String>,
        session: Option<Session>,
        hook_event: Option<RawHookEvent>,
    ) -> Self {
        let project_root = session
            .as_ref()
            .map(|session| session.worktree_path.display().to_string())
            .or_else(|| {
                hook_event
                    .as_ref()
                    .and_then(|event| event.cwd().map(str::to_string))
            });
        let branch = session.as_ref().map(|session| session.branch.clone());
        let agent_session_id =
            live_event_agent_session_id(&kind, source_event, session.as_ref(), hook_event.as_ref());

        Self {
            kind,
            source_event: source_event.map(str::to_string),
            gwt_session_id: gwt_core::env::var(GWT_SESSION_ID_ENV).ok(),
            continuation_readiness_nonce: gwt_core::env::var(
                gwt_agent::GWT_CONTINUE_WORK_READY_NONCE_ENV,
            )
            .ok(),
            agent_session_id,
            native_prompt_id: hook_event
                .as_ref()
                .and_then(RawHookEvent::native_prompt_id)
                .map(str::to_string),
            turn_failure: None,
            project_root,
            branch,
            status,
            tool_name: hook_event
                .as_ref()
                .and_then(|event| event.tool_name().map(str::to_string)),
            message,
            occurred_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds(),
        }
    }
}

fn live_event_agent_session_id(
    kind: &RuntimeHookEventKind,
    source_event: Option<&str>,
    session: Option<&Session>,
    hook_event: Option<&RawHookEvent>,
) -> Option<String> {
    match resolve_hook_agent_session_id(session, hook_event) {
        HookAgentSessionId::Provided(agent_session_id) => {
            return Some(agent_session_id.into_string());
        }
        HookAgentSessionId::MissingRequiredForCodex => {
            // Codex omits a usable session_id on tool-use events; fall back to
            // the persisted resume id (captured at SessionStart). Only warn when
            // there is genuinely nothing to fall back to, so the common case
            // does not spam stderr on every tool call.
            if session
                .and_then(gwt_agent::Session::exact_resume_session_id)
                .is_none()
            {
                let gwt_session_id =
                    gwt_core::env::var(GWT_SESSION_ID_ENV).unwrap_or_else(|_| "-".to_string());
                let source_event = source_event.unwrap_or("-");
                let tool_name = hook_event.and_then(RawHookEvent::tool_name).unwrap_or("-");
                crate::cli::hook::diagnostics::stderr_line(format_args!(
                    "gwtd hook live event: missing Codex hook session_id kind={kind:?} source_event={source_event} gwt_session_id={gwt_session_id} persisted_agent_session_id=- tool_name={tool_name}"
                ));
            }
        }
        HookAgentSessionId::MissingOptional => {}
    }

    session
        .and_then(gwt_agent::Session::exact_resume_session_id)
        .map(str::to_string)
}

/// Live forwarding never fails the hook (non-policy fail-open contract), but
/// Issue #3541 requires the failure to stay observable: record it in the host
/// error ledger with event/handler context and say so on stderr.
fn emit_live_event_fail_open(diagnostic_event: Option<&str>, event: RuntimeHookEvent) {
    use gwt_core::error_ledger::{sanitize_error_message, ErrorKind, ErrorTarget};

    let Err(error) = emit_live_event(&event) else {
        return;
    };
    let handler = match event.kind {
        RuntimeHookEventKind::RuntimeState => "runtime-state/live-forward",
        RuntimeHookEventKind::CoordinationEvent => "coordination-event/live-forward",
        RuntimeHookEventKind::Forward => "forward/live-forward",
    };
    let source_event = diagnostic_event
        .or(event.source_event.as_deref())
        .unwrap_or("unknown");
    let detail = sanitize_error_message(&error);
    let linked_issue = runtime_state::linked_issue_from_env();
    let context = std::collections::BTreeMap::from([
        ("event".to_string(), source_event.to_string()),
        ("handler".to_string(), handler.to_string()),
        ("exit_status".to_string(), "0".to_string()),
        ("fail_open".to_string(), "true".to_string()),
    ]);
    let recorded = crate::error_report::report_error_and_publish_with_context(
        ErrorKind::HookFailure,
        format!("{source_event}/{handler} (fail-open): {detail}"),
        ErrorTarget {
            issue: linked_issue,
            session_id: event.gwt_session_id.clone(),
            project_root: event.project_root.clone(),
            ..ErrorTarget::default()
        },
        context,
    );
    let diagnostic = match recorded {
        Some(record) => format!("errors.list id={}", record.id),
        None => {
            "errors.list (row not appended: recent duplicate or ledger unavailable)".to_string()
        }
    };
    let report_target = linked_issue
        .map(|number| format!("Board/Issue #{number}"))
        .unwrap_or_else(|| "Board/owning Issue".to_string());
    crate::cli::hook::diagnostics::stderr_line(format_args!(
        "gwtd hook live event: {source_event}/{handler} failed (fail-open): {detail} | diagnostic={diagnostic} report_status=not_sent report_target={report_target}"
    ));
}

fn emit_live_event(event: &RuntimeHookEvent) -> Result<(), String> {
    let Some(target) = HookForwardTarget::from_env() else {
        return Ok(());
    };
    let send = |event: &RuntimeHookEvent| {
        emit_live_event_with_policy(event, &target, HookLiveRetryPolicy::production())
    };
    match gwt_core::env::var_os(GWT_SESSION_RUNTIME_PATH_ENV) {
        Some(path) => hook_delivery::deliver(&PathBuf::from(path), event, send),
        None => send(event),
    }
}

fn is_readiness_delivery(event: &RuntimeHookEvent) -> bool {
    event.source_event.as_deref() == Some("SessionStart")
        && event.continuation_readiness_nonce.is_some()
}

fn emit_live_event_with_policy(
    event: &RuntimeHookEvent,
    target: &HookForwardTarget,
    policy: HookLiveRetryPolicy,
) -> Result<(), String> {
    profile_hook_live_phase(event, "hook-live/target-validation", || target.validate())?;

    let readiness_delivery = is_readiness_delivery(event);
    let overall_timeout = if readiness_delivery {
        policy.overall_deadline
    } else {
        policy.per_attempt_timeout
    };
    let started = Instant::now();
    let deadline = started.checked_add(overall_timeout).unwrap_or(started);
    let outer_deadline = gwt_core::operation_deadline::current();
    let deadline = outer_deadline.map_or(deadline, |outer| outer.min(deadline));
    let bounded_user_prompt_submit =
        event.source_event.as_deref() == Some("UserPromptSubmit") && outer_deadline.is_some();
    // Hooks are short-lived processes: a process-local reqwest pool cannot
    // amortize its runtime/proxy initialization. Reuse the existing bounded
    // socket path for every local HTTP hook, not just UserPromptSubmit.
    let use_bounded_plain_http = Url::parse(&target.url).is_ok_and(|url| url.scheme() == "http");
    let client = if use_bounded_plain_http {
        None
    } else {
        Some(profile_hook_live_phase(
            event,
            "hook-live/client-init",
            || {
                if bounded_user_prompt_submit {
                    hook_live_http_client_with_deadline(deadline)
                } else {
                    hook_live_http_client()
                }
            },
        )?)
    };
    run_hook_live_retry(
        event,
        policy,
        deadline,
        |attempt_timeout| {
            if use_bounded_plain_http {
                return bounded_plain_http_hook_live_attempt(event, target, attempt_timeout);
            }
            profile_hook_live_phase(event, "hook-live/transport", || {
                match client
                    .expect("reqwest client is present outside bounded plain HTTP")
                    .post(&target.url)
                    .bearer_auth(&target.token)
                    .json(event)
                    .timeout(attempt_timeout)
                    .send()
                {
                    Ok(response) if response.status().is_success() => Ok(()),
                    Ok(response) => Err(HookLiveAttemptFailure::Http(response.status())),
                    Err(error) if error.is_timeout() => Err(HookLiveAttemptFailure::Timeout),
                    Err(_) => Err(HookLiveAttemptFailure::Transport),
                }
            })
        },
        Instant::now,
        std::thread::sleep,
    )
    .map_err(|error| format!("{error}; endpoint={}", target.url))
}

fn profile_hook_live_phase<T, E>(
    event: &RuntimeHookEvent,
    phase: &str,
    operation: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    let started = Instant::now();
    let result = operation();
    crate::cli::hook::diagnostics::record_handler_duration(
        event.source_event.as_deref().unwrap_or("unknown"),
        phase,
        started.elapsed(),
        if result.is_ok() { "ok" } else { "error" },
    );
    result
}

fn run_hook_live_retry(
    event: &RuntimeHookEvent,
    policy: HookLiveRetryPolicy,
    deadline: Instant,
    mut attempt: impl FnMut(Duration) -> Result<(), HookLiveAttemptFailure>,
    mut now: impl FnMut() -> Instant,
    mut wait: impl FnMut(Duration),
) -> Result<(), String> {
    crate::cli::hook::diagnostics::record_handler_duration(
        event.source_event.as_deref().unwrap_or("unknown"),
        "hook-live/attempt-entry",
        Duration::ZERO,
        "ok",
    );
    let started = now();
    let diagnostic = |message: String, attempts: usize, at: Instant| {
        format!(
            "{message}; attempts={attempts} elapsed_ms={} attempt_budget_ms={} overall_budget_ms={}",
            at.saturating_duration_since(started).as_millis(),
            policy.per_attempt_timeout.as_millis(),
            deadline.saturating_duration_since(started).as_millis(),
        )
    };
    let readiness_delivery = is_readiness_delivery(event);
    let mut attempts = 0usize;
    loop {
        let remaining = deadline.saturating_duration_since(now());
        if remaining.is_zero() {
            let message = if readiness_delivery {
                format!("hook live readiness delivery exhausted its bounded deadline after {attempts} attempts")
            } else {
                "hook live event deadline expired before transport attempt".to_string()
            };
            return Err(diagnostic(message, attempts, now()));
        }
        attempts += 1;
        let attempt_timeout = policy.per_attempt_timeout.min(remaining);
        let failure = match attempt(attempt_timeout) {
            Ok(()) => return Ok(()),
            Err(failure) => failure,
        };

        if !readiness_delivery || !failure.is_retryable() {
            return Err(diagnostic(failure.diagnostic(), attempts, now()));
        }
        let remaining = deadline.checked_duration_since(now()).unwrap_or_default();
        if remaining <= policy.retry_delay {
            return Err(diagnostic(format!(
                "hook live readiness delivery exhausted its bounded deadline after {attempts} attempts: {}",
                failure.diagnostic()
            ), attempts, now()));
        }
        let wait_started = now();
        wait(policy.retry_delay);
        crate::cli::hook::diagnostics::record_handler_duration(
            event.source_event.as_deref().unwrap_or("unknown"),
            "hook-live/readiness-wait",
            now().saturating_duration_since(wait_started),
            "ok",
        );
    }
}

fn hook_live_http_client() -> Result<&'static reqwest::blocking::Client, String> {
    if let Some(client) = HOOK_LIVE_HTTP_CLIENT.get() {
        return Ok(client);
    }

    let client = reqwest::blocking::Client::builder()
        .build()
        .map_err(|err| format!("build hook live client failed: {err}"))?;
    let _ = HOOK_LIVE_HTTP_CLIENT.set(client);
    HOOK_LIVE_HTTP_CLIENT
        .get()
        .ok_or_else(|| "hook live client initialization failed".to_string())
}

fn hook_live_http_client_with_deadline(
    deadline: Instant,
) -> Result<&'static reqwest::blocking::Client, String> {
    if let Some(client) = HOOK_LIVE_HTTP_CLIENT.get() {
        return Ok(client);
    }
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err("hook live deadline expired before client initialization".to_string());
    }
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    gwt_core::named_thread::spawn("gwt-http-client", move || {
        let client = reqwest::blocking::Client::builder()
            .build()
            .map_err(|error| format!("build hook live client failed: {error}"));
        let _ = sender.send(client);
    });
    let client = receiver
        .recv_timeout(remaining)
        .map_err(|_| "hook live deadline expired during client initialization".to_string())??;
    let _ = HOOK_LIVE_HTTP_CLIENT.set(client);
    HOOK_LIVE_HTTP_CLIENT
        .get()
        .ok_or_else(|| "hook live client initialization failed".to_string())
}

fn bounded_plain_http_hook_live_attempt(
    event: &RuntimeHookEvent,
    target: &HookForwardTarget,
    timeout: Duration,
) -> Result<(), HookLiveAttemptFailure> {
    let deadline = Instant::now()
        .checked_add(timeout)
        .unwrap_or_else(Instant::now);
    let url = Url::parse(&target.url).map_err(|_| HookLiveAttemptFailure::Transport)?;
    if url.scheme() != "http"
        || target
            .token
            .bytes()
            .any(|byte| !(0x21..=0x7e).contains(&byte))
    {
        return Err(HookLiveAttemptFailure::Transport);
    }
    let host = url
        .host_str()
        .ok_or(HookLiveAttemptFailure::Transport)?
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_string();
    let port = url.port().ok_or(HookLiveAttemptFailure::Transport)?;
    let addresses = profile_hook_live_phase(event, "hook-live/resolve", || {
        resolve_hook_live_addresses(&host, port, deadline)
    })?;
    let mut stream = profile_hook_live_phase(event, "hook-live/connect", || {
        for address in addresses {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(HookLiveAttemptFailure::Timeout);
            }
            if let Ok(connected) = TcpStream::connect_timeout(&address, remaining) {
                return Ok(connected);
            }
        }
        Err(if Instant::now() >= deadline {
            HookLiveAttemptFailure::Timeout
        } else {
            HookLiveAttemptFailure::Transport
        })
    })?;
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(HookLiveAttemptFailure::Timeout);
    }
    stream
        .set_read_timeout(Some(remaining))
        .map_err(|_| HookLiveAttemptFailure::Transport)?;
    stream
        .set_write_timeout(Some(remaining))
        .map_err(|_| HookLiveAttemptFailure::Transport)?;
    let _ = stream.set_nodelay(true);

    let body = serde_json::to_vec(event).map_err(|_| HookLiveAttemptFailure::Transport)?;
    if Instant::now() >= deadline {
        return Err(HookLiveAttemptFailure::Timeout);
    }
    let authority = if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    let headers = format!(
        "POST /internal/hook-live HTTP/1.1\r\nHost: {authority}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        target.token,
        body.len()
    );
    profile_hook_live_phase(event, "hook-live/send", || {
        stream
            .write_all(headers.as_bytes())
            .and_then(|()| stream.write_all(&body))
            .map_err(hook_live_io_failure)
    })?;
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(HookLiveAttemptFailure::Timeout);
    }
    stream
        .set_read_timeout(Some(remaining))
        .map_err(|_| HookLiveAttemptFailure::Transport)?;
    profile_hook_live_phase(event, "hook-live/ack", || {
        let mut status_line = String::new();
        BufReader::new(stream)
            .take(1024)
            .read_line(&mut status_line)
            .map_err(hook_live_io_failure)?;
        let status = status_line
            .split_ascii_whitespace()
            .nth(1)
            .and_then(|value| value.parse::<u16>().ok())
            .and_then(|value| reqwest::StatusCode::from_u16(value).ok())
            .ok_or(HookLiveAttemptFailure::Transport)?;
        if status.is_success() {
            Ok(())
        } else {
            Err(HookLiveAttemptFailure::Http(status))
        }
    })
}

fn hook_live_io_failure(error: std::io::Error) -> HookLiveAttemptFailure {
    if matches!(
        error.kind(),
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
    ) {
        HookLiveAttemptFailure::Timeout
    } else {
        HookLiveAttemptFailure::Transport
    }
}

fn resolve_hook_live_addresses(
    host: &str,
    port: u16,
    deadline: Instant,
) -> Result<Vec<SocketAddr>, HookLiveAttemptFailure> {
    if let Ok(address) = host.parse::<IpAddr>() {
        return Ok(vec![SocketAddr::new(address, port)]);
    }
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(HookLiveAttemptFailure::Timeout);
    }
    let host = host.to_string();
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    gwt_core::named_thread::spawn("gwt-dns", move || {
        let resolved = (host.as_str(), port)
            .to_socket_addrs()
            .map(|addresses| addresses.collect::<Vec<_>>());
        let _ = sender.send(resolved);
    });
    match receiver.recv_timeout(remaining) {
        Ok(Ok(addresses)) if !addresses.is_empty() => Ok(addresses),
        Ok(Ok(_)) | Ok(Err(_)) => Err(HookLiveAttemptFailure::Transport),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(HookLiveAttemptFailure::Timeout),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            Err(HookLiveAttemptFailure::Transport)
        }
    }
}

fn parse_hook_event_best_effort(input: &str) -> Option<RawHookEvent> {
    RawHookEvent::read_from_str(input).ok().flatten()
}

fn current_session_from_env() -> Option<Session> {
    let session_id = gwt_core::env::var_os(GWT_SESSION_ID_ENV)?;
    let sessions_dir =
        session_dir_from_runtime_path_env().unwrap_or_else(gwt_core::paths::gwt_sessions_dir);
    let path = sessions_dir.join(format!("{}.toml", session_id.to_string_lossy()));
    if !path.exists() {
        return None;
    }
    match Session::load_and_migrate(&path) {
        Ok(session) => Some(session),
        Err(error) => {
            crate::cli::hook::diagnostics::stderr_line(format_args!(
                "gwtd hook live event: failed to load session metadata {}: {error}",
                path.display()
            ));
            None
        }
    }
}

fn session_dir_from_runtime_path_env() -> Option<PathBuf> {
    let runtime_path = PathBuf::from(gwt_core::env::var_os(GWT_SESSION_RUNTIME_PATH_ENV)?);
    gwt_agent::sessions_dir_from_runtime_path(&runtime_path)
}

fn is_allowed_hook_forward_host(host: &str) -> bool {
    let normalized = host
        .strip_prefix('[')
        .and_then(|candidate| candidate.strip_suffix(']'))
        .unwrap_or(host);
    normalized.eq_ignore_ascii_case("host.docker.internal")
        || normalized.eq_ignore_ascii_case("host.containers.internal")
        || is_loopback_host(normalized)
}

fn is_loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback())
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{
            atomic::{AtomicUsize, Ordering},
            mpsc, Arc,
        },
        time::{Duration, Instant},
    };

    use super::*;
    use axum::{
        extract::State,
        http::{HeaderMap, StatusCode},
        response::IntoResponse,
        routing::post,
        Json, Router,
    };

    fn env_test_lock() -> gwt_core::test_support::EnvLockGuard {
        crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    use gwt_core::test_support::ScopedEnvOverride;
    use tokio::{net::TcpListener, runtime::Runtime, sync::oneshot};

    #[derive(Clone)]
    struct HookLiveTestState {
        attempts: Arc<AtomicUsize>,
        responses: Arc<Vec<(Duration, StatusCode)>>,
    }

    struct HookLiveTestServer {
        // Owns the server task; dropping it stops the fixture.
        _runtime: Runtime,
        shutdown_tx: Option<oneshot::Sender<()>>,
        attempts: Arc<AtomicUsize>,
        forward_url: String,
    }

    impl HookLiveTestServer {
        fn start(responses: Vec<(Duration, StatusCode)>) -> Self {
            assert!(!responses.is_empty(), "at least one response is required");
            let runtime = Runtime::new().expect("hook live test runtime");
            let listener = runtime
                .block_on(TcpListener::bind(("127.0.0.1", 0)))
                .expect("hook live test listener");
            let address = listener.local_addr().expect("hook live test address");
            let attempts = Arc::new(AtomicUsize::new(0));
            let state = HookLiveTestState {
                attempts: Arc::clone(&attempts),
                responses: Arc::new(responses),
            };
            let (shutdown_tx, shutdown_rx) = oneshot::channel();
            let app = Router::new()
                .route(
                    "/internal/hook-live",
                    post(
                        |State(state): State<HookLiveTestState>,
                         Json(_body): Json<RuntimeHookEvent>| async move {
                            let attempt = state.attempts.fetch_add(1, Ordering::SeqCst);
                            let &(delay, status) = state
                                .responses
                                .get(attempt)
                                .unwrap_or_else(|| state.responses.last().expect("response"));
                            tokio::time::sleep(delay).await;
                            status
                        },
                    ),
                )
                .with_state(state);
            runtime.spawn(async move {
                axum::serve(listener, app)
                    .with_graceful_shutdown(async {
                        let _ = shutdown_rx.await;
                    })
                    .await
                    .expect("hook live test server");
            });
            Self {
                _runtime: runtime,
                shutdown_tx: Some(shutdown_tx),
                attempts,
                forward_url: format!("http://127.0.0.1:{}/internal/hook-live", address.port()),
            }
        }

        fn target(&self, token: &str) -> HookForwardTarget {
            HookForwardTarget {
                url: self.forward_url.clone(),
                token: token.to_string(),
            }
        }

        fn attempts(&self) -> usize {
            self.attempts.load(Ordering::SeqCst)
        }
    }

    impl Drop for HookLiveTestServer {
        fn drop(&mut self) {
            if let Some(shutdown_tx) = self.shutdown_tx.take() {
                let _ = shutdown_tx.send(());
            }
        }
    }

    fn hook_live_test_event(source_event: &str, readiness_nonce: Option<&str>) -> RuntimeHookEvent {
        RuntimeHookEvent {
            kind: RuntimeHookEventKind::RuntimeState,
            source_event: Some(source_event.to_string()),
            gwt_session_id: Some("gwt-session-test".to_string()),
            continuation_readiness_nonce: readiness_nonce.map(str::to_string),
            native_prompt_id: None,
            turn_failure: None,
            agent_session_id: Some("agent-session-test".to_string()),
            project_root: Some("/tmp/project".to_string()),
            branch: Some("work/issue-3480".to_string()),
            status: Some("Running".to_string()),
            tool_name: None,
            message: None,
            occurred_at: "2026-08-15T00:00:00Z".to_string(),
        }
    }

    #[test]
    fn issue_3706_native_turn_stop_keeps_its_prompt_identity() {
        let temp = tempfile::tempdir().unwrap();
        let session = Session::new(
            temp.path(),
            "work/issue-3706",
            gwt_agent::AgentId::GrokBuild,
        );
        for (source, input, expected) in [
            (
                "Stop",
                r#"{"sessionId":"grok-session","promptId":"grok-turn"}"#,
                Some("grok-turn"),
            ),
            ("Stop", r#"{"sessionId":"grok-session"}"#, None),
            (
                "Stop",
                r#"{"sessionId":"grok-session","promptId":"  "}"#,
                None,
            ),
            (
                "PreToolUse",
                r#"{"sessionId":"grok-session","toolName":"read_file"}"#,
                None,
            ),
        ] {
            let event = RuntimeHookEvent::from_hook(
                RuntimeHookEventKind::RuntimeState,
                Some(source),
                Some("Idle".into()),
                None,
                Some(session.clone()),
                RawHookEvent::read_from_str(input).unwrap(),
            );
            let encoded = serde_json::to_value(event).unwrap();
            assert_eq!(encoded["native_prompt_id"].as_str(), expected, "{source}");
        }
    }

    #[test]
    fn live_forward_failure_without_project_does_not_borrow_process_cwd() {
        let _lock = env_test_lock();
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let _url = ScopedEnvOverride::set(GWT_HOOK_FORWARD_URL_ENV, "unsupported://local");
        let _token = ScopedEnvOverride::set(GWT_HOOK_FORWARD_TOKEN_ENV, "test-token");
        let mut event = hook_live_test_event("Stop", None);
        event.project_root = None;

        emit_live_event_fail_open(Some("Stop"), event);

        let rows = gwt_core::error_ledger::list_since(None).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].scope, gwt_core::error_ledger::ErrorScope::Unknown);
        assert!(rows[0].target.project_root.is_none());
    }

    fn short_hook_live_retry_policy() -> HookLiveRetryPolicy {
        HookLiveRetryPolicy {
            // test-hygiene: allow-short-duration Scripted clock data only; no real sleep or IO.
            per_attempt_timeout: Duration::from_millis(40),
            overall_deadline: Duration::from_millis(250),
            // test-hygiene: allow-short-duration Scripted clock data only; no real sleep or IO.
            retry_delay: Duration::from_millis(5),
        }
    }

    fn hook_live_status_retry_policy() -> HookLiveRetryPolicy {
        HookLiveRetryPolicy {
            per_attempt_timeout: Duration::from_secs(2),
            overall_deadline: Duration::from_secs(5),
            // test-hygiene: allow-short-duration Retry delay the client under test consumes; the scripted server responses decide.
            retry_delay: Duration::from_millis(5),
        }
    }

    #[test]
    fn hook_live_failure_retryability_matches_transport_and_http_contract() {
        assert!(HookLiveAttemptFailure::Timeout.is_retryable());
        assert!(HookLiveAttemptFailure::Transport.is_retryable());
        assert!(HookLiveAttemptFailure::Http(StatusCode::REQUEST_TIMEOUT).is_retryable());
        assert!(HookLiveAttemptFailure::Http(StatusCode::TOO_MANY_REQUESTS).is_retryable());
        assert!(HookLiveAttemptFailure::Http(StatusCode::INTERNAL_SERVER_ERROR).is_retryable());
        assert!(!HookLiveAttemptFailure::Http(StatusCode::BAD_REQUEST).is_retryable());
        assert!(!HookLiveAttemptFailure::Http(StatusCode::UNAUTHORIZED).is_retryable());
    }

    #[test]
    fn readiness_hook_retries_after_first_attempt_timeout_and_succeeds_within_deadline() {
        let event = hook_live_test_event("SessionStart", Some("private-readiness-nonce"));
        let policy = short_hook_live_retry_policy();
        let started = Instant::now();
        let clock = std::cell::Cell::new(started);
        let mut attempts = Vec::new();
        let mut waits = Vec::new();
        let mut outcomes = [Err(HookLiveAttemptFailure::Timeout), Ok(())].into_iter();

        run_hook_live_retry(
            &event,
            policy,
            started + policy.overall_deadline,
            |timeout| {
                attempts.push(timeout);
                let outcome = outcomes.next().expect("only two attempts are needed");
                if outcome.is_err() {
                    clock.set(clock.get() + timeout);
                }
                outcome
            },
            || clock.get(),
            |delay| {
                waits.push(delay);
                clock.set(clock.get() + delay);
            },
        )
        .expect("readiness hook should recover within its bounded deadline");

        assert_eq!(attempts, vec![policy.per_attempt_timeout; 2]);
        assert_eq!(waits, vec![policy.retry_delay]);
        assert_eq!(
            clock.get().duration_since(started),
            policy.per_attempt_timeout + policy.retry_delay
        );
    }

    #[test]
    fn readiness_hook_stops_retrying_at_overall_deadline_without_exposing_secrets() {
        let event = hook_live_test_event("SessionStart", Some("private-readiness-nonce"));
        let policy = HookLiveRetryPolicy {
            // test-hygiene: allow-short-duration Scripted clock data only; no real sleep or IO.
            per_attempt_timeout: Duration::from_millis(30),
            overall_deadline: Duration::from_millis(120),
            // test-hygiene: allow-short-duration Scripted clock data only; no real sleep or IO.
            retry_delay: Duration::from_millis(10),
        };
        let started = Instant::now();
        let clock = std::cell::Cell::new(started);
        let mut attempts = Vec::new();
        let mut waits = Vec::new();

        let error = run_hook_live_retry(
            &event,
            policy,
            started + policy.overall_deadline,
            |timeout| {
                attempts.push(timeout);
                assert!(attempts.len() <= 3, "the overall deadline stops retries");
                clock.set(clock.get() + timeout);
                Err(HookLiveAttemptFailure::Timeout)
            },
            || clock.get(),
            |delay| {
                waits.push(delay);
                clock.set(clock.get() + delay);
            },
        )
        .expect_err("all scripted readiness attempts time out");

        assert_eq!(attempts, vec![policy.per_attempt_timeout; 3]);
        assert_eq!(waits, vec![policy.retry_delay; 2]);
        assert_eq!(
            clock.get().duration_since(started),
            policy.per_attempt_timeout * 3 + policy.retry_delay * 2
        );
        assert!(error.contains("after 3 attempts"), "{error}");
        assert!(!error.contains("private-readiness-nonce"), "{error}");
    }

    #[test]
    fn ordinary_hook_does_not_retry_after_attempt_timeout() {
        let event = hook_live_test_event("PreToolUse", None);
        let policy = short_hook_live_retry_policy();
        let started = Instant::now();
        let clock = std::cell::Cell::new(started);
        let mut attempts = Vec::new();

        let error = run_hook_live_retry(
            &event,
            policy,
            started + policy.per_attempt_timeout,
            |timeout| {
                attempts.push(timeout);
                assert_eq!(attempts.len(), 1, "ordinary hooks cannot retry");
                clock.set(clock.get() + timeout);
                Err(HookLiveAttemptFailure::Timeout)
            },
            || clock.get(),
            |_| panic!("ordinary hooks cannot wait for a retry"),
        )
        .expect_err("ordinary hook remains a single fail-open transport attempt");

        assert_eq!(attempts, vec![policy.per_attempt_timeout]);
        assert_eq!(
            clock.get().duration_since(started),
            policy.per_attempt_timeout
        );
        assert!(
            error.contains(&HookLiveAttemptFailure::Timeout.diagnostic()),
            "{error}"
        );
        assert!(error.contains("elapsed_ms=40"), "{error}");
        assert!(error.contains("attempt_budget_ms=40"), "{error}");
    }

    #[test]
    fn ordinary_hook_expiry_before_attempt_is_not_readiness_failure() {
        let event = hook_live_test_event("PostToolUse", None);
        let at = Instant::now();
        let error = run_hook_live_retry(
            &event,
            short_hook_live_retry_policy(),
            at,
            |_| panic!("expired budget must not start a POST"),
            || at,
            |_| panic!("ordinary hook must not retry"),
        )
        .unwrap_err();
        assert!(error.contains("attempts=0"), "{error}");
        assert!(error.contains("before transport attempt"), "{error}");
        assert!(!error.contains("readiness"), "{error}");
    }

    #[test]
    fn ordinary_http_hook_profiles_connection_send_and_ack_without_content() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("profile.jsonl");
        let _profile = ScopedEnvOverride::set("GWT_HOOK_PROFILE_PATH", &path);
        let server = HookLiveTestServer::start(vec![(Duration::ZERO, StatusCode::NO_CONTENT)]);
        let event = hook_live_test_event("PreToolUse", Some("private-readiness-nonce"));
        emit_live_event_with_policy(
            &event,
            &server.target("private-forward-token"),
            hook_live_status_retry_policy(),
        )
        .unwrap();
        assert_eq!(server.attempts(), 1);
        let raw = std::fs::read_to_string(path).expect("phase profile");
        let rows: Vec<serde_json::Value> = raw
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        for phase in ["hook-live/connect", "hook-live/send", "hook-live/ack"] {
            assert!(
                rows.iter().any(|row| row["handler"] == phase
                    && row["status"] == "ok"
                    && row["duration_ms"].is_number()),
                "{raw}"
            );
        }
        for private in [
            "private-forward-token",
            "private-readiness-nonce",
            &server.forward_url,
        ] {
            assert!(!raw.contains(private), "profile leaked {private}");
        }
        assert!(
            !raw.contains("hook-live/client-init"),
            "HTTP must avoid cold client initialization"
        );
    }

    #[test]
    fn plain_http_hook_ack_timeout_is_reported_as_timeout() {
        let server =
            HookLiveTestServer::start(vec![(Duration::from_secs(2), StatusCode::NO_CONTENT)]);
        let result = bounded_plain_http_hook_live_attempt(
            &hook_live_test_event("PostToolUse", None),
            &server.target("private-forward-token"),
            Duration::from_millis(100),
        );
        assert!(
            matches!(result, Err(HookLiveAttemptFailure::Timeout)),
            "{result:?}"
        );
    }

    #[test]
    fn plain_http_hook_ipv6_preserves_the_host_header() {
        let listener = match std::net::TcpListener::bind((std::net::Ipv6Addr::LOCALHOST, 0)) {
            Ok(listener) => listener,
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::AddrNotAvailable | std::io::ErrorKind::Unsupported
                ) =>
            {
                eprintln!("IPv6 loopback unavailable: {error}");
                return;
            }
            Err(error) => panic!("IPv6 loopback bind: {error}"),
        };
        listener.set_nonblocking(true).unwrap();
        let (stop_tx, stop_rx) = mpsc::channel();
        let address = listener.local_addr().unwrap();
        let event = hook_live_test_event("PreToolUse", None);
        let body_len = serde_json::to_vec(&event).unwrap().len();
        let receiver = std::thread::spawn(move || {
            let stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        if stop_rx.try_recv() != Err(mpsc::TryRecvError::Empty) {
                            return None;
                        }
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    Err(error) => panic!("IPv6 accept: {error}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = std::io::BufReader::new(stream);
            let mut headers = String::new();
            loop {
                let mut line = String::new();
                std::io::BufRead::read_line(&mut reader, &mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                assert!(!line.is_empty(), "sender closed before headers");
                headers.push_str(&line);
            }
            std::io::Read::read_exact(&mut reader, &mut vec![0; body_len]).unwrap();
            std::io::Write::write_all(
                reader.get_mut(),
                b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n",
            )
            .unwrap();
            Some(headers)
        });
        let result = bounded_plain_http_hook_live_attempt(
            &event,
            &HookForwardTarget {
                url: format!("http://{address}/internal/hook-live"),
                token: "test-token".into(),
            },
            Duration::from_secs(5),
        );
        // Always join the owned receiver before asserting delivery.
        let _ = stop_tx.send(());
        let headers = receiver.join().unwrap();
        result.unwrap();
        let headers = headers.expect("receiver accepted the hook POST");
        assert!(
            headers.contains(&format!("Host: {address}\r\n")),
            "{headers}"
        );
    }

    #[test]
    fn bounded_user_prompt_uses_plain_http_without_a_process_warm_client() {
        let server = HookLiveTestServer::start(vec![(Duration::ZERO, StatusCode::NO_CONTENT)]);
        let event = hook_live_test_event("UserPromptSubmit", None);
        let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
            gwt_core::test_support::hang_deadline(),
        );

        emit_live_event_with_policy(
            &event,
            &server.target("private-forward-token"),
            HookLiveRetryPolicy {
                per_attempt_timeout: gwt_core::deadline_budget::HANG_GUARD,
                overall_deadline: gwt_core::deadline_budget::HANG_GUARD,
                retry_delay: Duration::ZERO,
            },
        )
        .expect("bounded UserPromptSubmit must deliver through the cold plain HTTP path");

        assert_eq!(server.attempts(), 1);
    }

    /// Run only in an isolated child process; the measurement driver supplies
    /// its own loopback receiver and never uses a managed Session capability.
    #[test]
    #[ignore = "Issue #5542 cold-process measurement helper"]
    fn issue_5542_cold_hook_measurement_child() {
        let target = HookForwardTarget {
            url: std::env::var("GWT_MEASURE_HOOK_URL").expect("measurement receiver"),
            token: "measurement-only".into(),
        };
        let mode = std::env::var("GWT_MEASURE_HOOK_MODE").unwrap_or_default();
        let event = hook_live_test_event(
            if mode == "journal" {
                "UserPromptSubmit"
            } else {
                "PreToolUse"
            },
            None,
        );
        crate::cli::hook::diagnostics::begin_event();
        let started = Instant::now();
        let result = if mode == "journal" {
            let home = tempfile::tempdir().unwrap();
            let runtime_path = home.path().join("runtime/123/gwt-session-test.json");
            let _aggregate = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
                // test-hygiene: allow-wall-clock-deadline Measure the real unchanged UserPromptSubmit aggregate deadline.
                Instant::now() + Duration::from_millis(200),
            );
            hook_delivery::deliver(&runtime_path, &event, |event| {
                emit_live_event_with_policy(event, &target, HookLiveRetryPolicy::production())
            })
            .and_then(|()| {
                let health = hook_live_delivery_health(&runtime_path).unwrap();
                if health.pending_runtime_state || health.last_success_at.is_none() {
                    Err("journal did not record the transport ACK".into())
                } else {
                    Ok(())
                }
            })
        } else if mode == "plain" {
            bounded_plain_http_hook_live_attempt(
                &event,
                &target,
                HOOK_LIVE_ATTEMPT_BUDGET.resolve(),
            )
            .map_err(HookLiveAttemptFailure::diagnostic)
        } else {
            emit_live_event_with_policy(&event, &target, HookLiveRetryPolicy::production())
        };
        let elapsed = started.elapsed();
        crate::cli::hook::diagnostics::record_event_total(
            event.source_event.as_deref().unwrap(),
            elapsed,
            if result.is_ok() { "ok" } else { "error" },
            crate::cli::hook::diagnostics::event_metrics(0),
        );
        println!(
            "MEASUREMENT {}",
            serde_json::json!({
                "elapsed_ms": elapsed.as_secs_f64() * 1000.0,
                "ok": result.is_ok(),
                "error": result.err(),
            })
        );
    }

    #[test]
    fn readiness_hook_does_not_retry_permanent_client_error() {
        let server = HookLiveTestServer::start(vec![
            (Duration::ZERO, StatusCode::BAD_REQUEST),
            (Duration::ZERO, StatusCode::NO_CONTENT),
        ]);
        let event = hook_live_test_event("SessionStart", Some("private-readiness-nonce"));

        let error = emit_live_event_with_policy(
            &event,
            &server.target("private-forward-token"),
            hook_live_status_retry_policy(),
        )
        .expect_err("permanent client error must fail immediately");

        assert_eq!(server.attempts(), 1);
        assert!(
            error.contains(&format!("endpoint={}", server.forward_url)),
            "{error}"
        );
        assert!(!error.contains("private-forward-token"), "{error}");
        assert!(!error.contains("private-readiness-nonce"), "{error}");
    }

    #[test]
    fn readiness_hook_retries_transient_http_statuses() {
        for status in [
            StatusCode::REQUEST_TIMEOUT,
            StatusCode::TOO_MANY_REQUESTS,
            StatusCode::INTERNAL_SERVER_ERROR,
            StatusCode::SERVICE_UNAVAILABLE,
        ] {
            let server = HookLiveTestServer::start(vec![
                (Duration::ZERO, status),
                (Duration::ZERO, StatusCode::NO_CONTENT),
            ]);
            let event = hook_live_test_event("SessionStart", Some("private-readiness-nonce"));

            emit_live_event_with_policy(
                &event,
                &server.target("private-forward-token"),
                hook_live_status_retry_policy(),
            )
            .unwrap_or_else(|error| panic!("{status} should be retried: {error}"));

            assert_eq!(server.attempts(), 2, "status={status}");
        }
    }

    struct BindingProbeServer {
        // Owns the server task; dropping it stops the fixture.
        _runtime: Runtime,
        shutdown_tx: Option<oneshot::Sender<()>>,
        rx: mpsc::Receiver<(HeaderMap, serde_json::Value)>,
        redirect_rx: mpsc::Receiver<HeaderMap>,
        forward_url: String,
        workspace_responses:
            Arc<std::sync::Mutex<std::collections::VecDeque<(StatusCode, String)>>>,
    }

    #[derive(Clone)]
    struct BindingProbeState {
        tx: mpsc::Sender<(HeaderMap, serde_json::Value)>,
        status: StatusCode,
        body: String,
        redirect_location: Option<String>,
        redirect_tx: mpsc::Sender<HeaderMap>,
        workspace_responses:
            Arc<std::sync::Mutex<std::collections::VecDeque<(StatusCode, String)>>>,
    }

    impl BindingProbeServer {
        fn start(status: StatusCode, body: serde_json::Value) -> Self {
            Self::start_inner(status, body, None)
        }

        fn start_redirect() -> Self {
            Self::start_inner(
                StatusCode::TEMPORARY_REDIRECT,
                serde_json::Value::Null,
                Some("/redirected-continuation".to_string()),
            )
        }

        fn start_inner(
            status: StatusCode,
            body: serde_json::Value,
            redirect_location: Option<String>,
        ) -> Self {
            let runtime = Runtime::new().expect("binding probe runtime");
            let listener = runtime
                .block_on(TcpListener::bind(("127.0.0.1", 0)))
                .expect("binding probe listener");
            let address = listener.local_addr().expect("binding probe address");
            let (tx, rx) = mpsc::channel();
            let (redirect_tx, redirect_rx) = mpsc::channel();
            let (shutdown_tx, shutdown_rx) = oneshot::channel();
            let workspace_responses =
                Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
            let app = Router::new()
                .route(
                    "/internal/execution-binding-probe",
                    post(
                        |headers: HeaderMap,
                         State(state): State<BindingProbeState>,
                         Json(body): Json<serde_json::Value>| async move {
                            state
                                .tx
                                .send((headers, body))
                                .expect("capture binding probe request");
                            (
                                state.status,
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                state.body,
                            )
                                .into_response()
                        },
                    ),
                )
                .route(
                    "/internal/workspace-update",
                    post(
                        |headers: HeaderMap,
                         State(state): State<BindingProbeState>,
                         Json(body): Json<serde_json::Value>| async move {
                            state
                                .tx
                                .send((headers, body))
                                .expect("capture workspace update request");
                            let (status, body) = state
                                .workspace_responses
                                .lock()
                                .unwrap()
                                .pop_front()
                                .unwrap_or((state.status, state.body));
                            (
                                status,
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                body,
                            )
                                .into_response()
                        },
                    ),
                )
                .route(
                    "/internal/work-materialization-probe",
                    post(
                        |headers: HeaderMap,
                         State(state): State<BindingProbeState>,
                         Json(body): Json<serde_json::Value>| async move {
                            state
                                .tx
                                .send((headers, body))
                                .expect("capture materialization probe request");
                            (
                                state.status,
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                state.body,
                            )
                                .into_response()
                        },
                    ),
                )
                .route(
                    "/internal/execution-continuation",
                    post(
                        |headers: HeaderMap,
                         State(state): State<BindingProbeState>,
                         Json(body): Json<serde_json::Value>| async move {
                            state
                                .tx
                                .send((headers, body))
                                .expect("capture execution continuation request");
                            let mut response = (
                                state.status,
                                [(axum::http::header::CONTENT_TYPE, "application/json")],
                                state.body,
                            )
                                .into_response();
                            if let Some(location) = state.redirect_location.as_deref() {
                                response.headers_mut().insert(
                                    axum::http::header::LOCATION,
                                    axum::http::HeaderValue::from_str(location)
                                        .expect("valid redirect location"),
                                );
                            }
                            response
                        },
                    ),
                )
                .route(
                    "/redirected-continuation",
                    post(
                        |headers: HeaderMap, State(state): State<BindingProbeState>| async move {
                            state
                                .redirect_tx
                                .send(headers)
                                .expect("capture redirected execution continuation request");
                            StatusCode::OK
                        },
                    ),
                )
                .with_state(BindingProbeState {
                    tx,
                    status,
                    body: body.to_string(),
                    redirect_location,
                    redirect_tx,
                    workspace_responses: Arc::clone(&workspace_responses),
                });
            runtime.spawn(async move {
                axum::serve(listener, app)
                    .with_graceful_shutdown(async {
                        let _ = shutdown_rx.await;
                    })
                    .await
                    .expect("binding probe server");
            });
            Self {
                _runtime: runtime,
                shutdown_tx: Some(shutdown_tx),
                rx,
                redirect_rx,
                forward_url: format!("http://127.0.0.1:{}/internal/hook-live", address.port()),
                workspace_responses,
            }
        }

        fn receive(&self) -> (HeaderMap, serde_json::Value) {
            // The handler captures the request before returning the HTTP response.
            // Every caller has already received that response, so no wait is needed.
            self.rx.try_recv().expect("binding probe request")
        }

        fn assert_no_redirect(&self) {
            assert!(
                matches!(self.redirect_rx.try_recv(), Err(mpsc::TryRecvError::Empty)),
                "execution continuation client must not follow redirects"
            );
        }
    }

    impl Drop for BindingProbeServer {
        fn drop(&mut self) {
            if let Some(shutdown_tx) = self.shutdown_tx.take() {
                let _ = shutdown_tx.send(());
            }
        }
    }

    #[test]
    fn workspace_update_retry_requires_exact_rejection_and_remaining_budget() {
        let response: WorkspaceBridgeDiagnosticResponse =
            serde_json::from_value(serde_json::json!({
                "code": "transaction_conflict", "reason": "transaction_conflict",
                "diagnostic_reason": "workspace_operation_in_flight"
            }))
            .unwrap();
        let error = AgentBridgeFailure::rejected(
            AgentBridgeFailureReason::OperationRejected,
            StatusCode::CONFLICT,
            Some(&response),
            false,
            "test rejection",
        );
        assert_eq!(
            workspace_update_retry_delay(&error, Duration::from_secs(30)),
            Some(Duration::from_secs(5))
        );
        assert_eq!(
            workspace_update_retry_delay(&error, Duration::from_secs(5)),
            None
        );
        let mut generic = error.clone();
        generic.diagnostic_reason = Some("workspace_transaction_failed".into());
        assert_eq!(
            workspace_update_retry_delay(&generic, Duration::from_secs(30)),
            None
        );
        let mut authority = error.clone();
        authority.error_code = Some(crate::AgentWorkspaceUpdateErrorCode::ExecutionBindingMismatch);
        assert_eq!(
            workspace_update_retry_delay(&authority, Duration::from_secs(30)),
            None
        );
        let mut unknown_outcome = error;
        unknown_outcome.reason = AgentBridgeFailureReason::TransportFailure;
        assert_eq!(
            workspace_update_retry_delay(&unknown_outcome, Duration::from_secs(30)),
            None
        );
    }

    #[test]
    fn workspace_update_retries_only_precommit_in_flight_with_the_same_operation() {
        let server = BindingProbeServer::start(
            StatusCode::CONFLICT,
            serde_json::json!({
                "code": "transaction_conflict", "reason": "transaction_conflict",
                "diagnostic_reason": "workspace_operation_in_flight"
            }),
        );
        server.workspace_responses.lock().unwrap().extend([
            (
                StatusCode::CONFLICT,
                serde_json::json!({
                    "code": "transaction_conflict", "reason": "transaction_conflict",
                    "diagnostic_reason": "workspace_operation_in_flight"
                })
                .to_string(),
            ),
            (
                StatusCode::OK,
                serde_json::json!({
                    "schema_version": 1, "work_id": "work", "journal_entry_id": "entry"
                })
                .to_string(),
            ),
        ]);
        let request = crate::AgentWorkspaceUpdateRequest {
            primary_provider_session_id: None,
            schema_version: crate::AGENT_WORKSPACE_UPDATE_SCHEMA_VERSION,
            claimed_session_id: "session-workspace-busy".into(),
            observation: crate::AgentRuntimeObservation {
                cwd: "/workspace/repo".into(),
                git_toplevel: "/workspace/repo".into(),
                repo_hash: "repo".into(),
                branch: "work/test".into(),
            },
            intent: crate::AgentWorkspaceUpdateIntent::default(),
        };
        let operation_id = uuid::Uuid::new_v4().to_string();
        let receipt = send_workspace_update_via_agent_bridge_with_operation_id(
            &HookForwardTarget {
                url: server.forward_url.clone(),
                token: "private-token".into(),
            },
            &request,
            Some(&operation_id),
        )
        .expect("a definitely uncommitted in-flight rejection must wait and recover");
        assert_eq!(receipt.journal_entry_id, "entry");
        for _ in 0..2 {
            let (headers, body) = server.receive();
            assert_eq!(
                headers[crate::workspace_update_receipt::OPERATION_HEADER],
                operation_id
            );
            assert_eq!(body, serde_json::to_value(&request).unwrap());
        }
        assert!(matches!(
            server.rx.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
    }

    #[test]
    fn runtime_hook_event_captures_continue_work_readiness_only_for_internal_delivery() {
        let _env_lock = env_test_lock();
        let _nonce = ScopedEnvOverride::set(
            gwt_agent::GWT_CONTINUE_WORK_READY_NONCE_ENV,
            "continue-ready-private",
        );

        let event = RuntimeHookEvent::from_hook(
            RuntimeHookEventKind::RuntimeState,
            Some("SessionStart"),
            Some("Running".to_string()),
            None,
            None,
            None,
        );

        assert_eq!(
            event.continuation_readiness_nonce.as_deref(),
            Some("continue-ready-private")
        );
    }

    #[test]
    fn loopback_target_rejects_remote_hosts() {
        let target = HookForwardTarget {
            url: "http://example.com/hook-live".to_string(),
            token: "secret".to_string(),
        };

        let err = target.validate().expect_err("remote host should fail");
        assert!(err.contains("loopback"));
    }

    #[test]
    fn loopback_target_accepts_localhost() {
        let target = HookForwardTarget {
            url: "http://127.0.0.1:8787/internal/hook-live".to_string(),
            token: "secret".to_string(),
        };

        target.validate().expect("loopback target");
    }

    #[test]
    fn hook_forward_target_debug_redacts_bearer() {
        let target = HookForwardTarget {
            url: "http://127.0.0.1:8787/internal/hook-live".to_string(),
            token: "agent-capability-secret-sentinel".to_string(),
        };

        let debug = format!("{target:?}");
        assert!(!debug.contains("agent-capability-secret-sentinel"));
        assert!(debug.contains("<redacted>"));
    }

    #[test]
    fn execution_continuation_never_follows_redirects_or_forwards_its_bearer() {
        let _env_lock = env_test_lock();
        let _url = ScopedEnvOverride::unset(GWT_HOOK_FORWARD_URL_ENV);
        let _token = ScopedEnvOverride::unset(GWT_HOOK_FORWARD_TOKEN_ENV);
        let server = BindingProbeServer::start_redirect();
        let target = HookForwardTarget {
            url: server.forward_url.clone(),
            token: "continuation-redirect-secret".to_string(),
        };
        let request = crate::AgentExecutionContinuationRequest {
            readiness_nonce: None,
            schema_version: crate::AGENT_EXECUTION_CONTINUATION_SCHEMA_VERSION,
            operation_id: "continuation-redirect".to_string(),
        };

        let error = send_execution_continuation_via_agent_bridge(&target, &request)
            .expect_err("redirected continuation bridge response must fail closed");

        assert!(!error.contains("continuation-redirect-secret"), "{error}");
        let (headers, body) = server.receive();
        assert_eq!(
            headers
                .get(axum::http::header::AUTHORIZATION)
                .and_then(|value| value.to_str().ok()),
            Some("Bearer continuation-redirect-secret")
        );
        assert_eq!(body["operation_id"], "continuation-redirect");
        server.assert_no_redirect();
    }

    #[test]
    fn strict_agent_bridge_env_rejects_partial_pair_without_fallback() {
        let _env_lock = env_test_lock();
        let _url = ScopedEnvOverride::set(
            GWT_HOOK_FORWARD_URL_ENV,
            "http://127.0.0.1:8787/internal/hook-live",
        );
        let _token = ScopedEnvOverride::unset(GWT_HOOK_FORWARD_TOKEN_ENV);

        let error = HookForwardTarget::from_env_strict()
            .expect_err("partial agent bridge environment must fail closed");
        assert!(error.contains("provided together"), "{error}");
    }

    #[test]
    fn mutation_urls_accept_only_reserved_bridge_hosts_and_exact_hook_path() {
        for host in [
            "127.0.0.1",
            "localhost",
            "host.docker.internal",
            "host.containers.internal",
        ] {
            let target = HookForwardTarget {
                url: format!("http://{host}:45123/internal/hook-live"),
                token: "secret".to_string(),
            };
            assert_eq!(
                target
                    .workspace_update_url()
                    .unwrap_or_else(|error| panic!("{host}: {error}"))
                    .as_str(),
                format!("http://{host}:45123/internal/workspace-update")
            );
            assert_eq!(
                target
                    .work_terminalization_url()
                    .unwrap_or_else(|error| panic!("{host}: {error}"))
                    .as_str(),
                format!("http://{host}:45123/internal/work-terminalization")
            );
            assert_eq!(
                target
                    .work_materialization_probe_url()
                    .unwrap_or_else(|error| panic!("{host}: {error}"))
                    .as_str(),
                format!("http://{host}:45123/internal/work-materialization-probe")
            );
            assert_eq!(
                target
                    .blocked_build_abort_terminalization_url()
                    .unwrap_or_else(|error| panic!("{host}: {error}"))
                    .as_str(),
                format!("http://{host}:45123/internal/build-abort-terminalization")
            );
            assert_eq!(
                target
                    .execution_continuation_url()
                    .unwrap_or_else(|error| panic!("{host}: {error}"))
                    .as_str(),
                format!("http://{host}:45123/internal/execution-continuation")
            );
        }

        for url in [
            "http://example.com:45123/internal/hook-live",
            "http://127.0.0.1/internal/hook-live",
            "http://127.0.0.1:45123/healthz",
            "http://127.0.0.1:45123/internal/hook-live?token=forbidden",
        ] {
            let error = HookForwardTarget {
                url: url.to_string(),
                token: "secret".to_string(),
            }
            .workspace_update_url()
            .expect_err("non-canonical bridge target must fail closed");
            assert!(!error.contains("secret"));
            let error = HookForwardTarget {
                url: url.to_string(),
                token: "secret".to_string(),
            }
            .work_terminalization_url()
            .expect_err("non-canonical terminal bridge target must fail closed");
            assert!(!error.contains("secret"));
            let error = HookForwardTarget {
                url: url.to_string(),
                token: "secret".to_string(),
            }
            .work_materialization_probe_url()
            .expect_err("non-canonical materialization probe target must fail closed");
            assert!(!error.contains("secret"));
        }
    }

    #[test]
    fn workspace_transaction_diagnostic_guidance_keeps_bridge_causes_private() {
        let response: WorkspaceBridgeDiagnosticResponse =
            serde_json::from_value(serde_json::json!({
                "code": "transaction_conflict",
                "message": "private original cause sentinel",
                "diagnostic_reason": "workspace_transaction_failed",
                "recovery_operations": ["execution.status"]
            }))
            .unwrap();
        let failure = AgentBridgeFailure::rejected(
            AgentBridgeFailureReason::OperationRejected,
            StatusCode::CONFLICT,
            Some(&response),
            false,
            "Host Work terminalization bridge rejected the close; no local fallback was attempted",
        );
        let output = failure.to_string();
        assert!(output.contains("~/.gwt/logs/gwt.log.*"), "{output}");
        assert!(output.contains("do not retry"), "{output}");
        assert!(
            output.contains("run JSON operation `execution.status`"),
            "{output}"
        );
        assert!(!output.contains("sentinel"), "{output}");
    }

    #[test]
    fn execution_continuation_preserves_bounded_safe_rejection_diagnostics() {
        let _env_lock = env_test_lock();
        let _url = ScopedEnvOverride::unset(GWT_HOOK_FORWARD_URL_ENV);
        let _token = ScopedEnvOverride::unset(GWT_HOOK_FORWARD_TOKEN_ENV);
        let server = BindingProbeServer::start(
            StatusCode::CONFLICT,
            serde_json::json!({
                "code": "execution_binding_mismatch",
                "reason": "authority_mismatch",
                "diagnostic_reason": "host_binding_stale",
                "mismatched_fields": ["ledger_head_hash", "capability_generation", "private-value-sentinel"],
                "message": "private-message-sentinel",
                // Issue #4443 AC-2 / #4396: the real operation crosses, the
                // one that does not exist is discarded.
                "recovery_operations": [
                    "execution.continue", "workspace.prune", "execution.settle_delivered",
                    "pr.create_from_ci", "verify.run"
                ]
            }),
        );
        let request = crate::AgentExecutionContinuationRequest {
            readiness_nonce: Some("private-readiness-sentinel".to_string()),
            schema_version: crate::AGENT_EXECUTION_CONTINUATION_SCHEMA_VERSION,
            operation_id: "continuation-diagnostics".to_string(),
        };
        let target = HookForwardTarget {
            url: server.forward_url.clone(),
            token: "private-token-sentinel".to_string(),
        };
        let error = send_execution_continuation_via_agent_bridge(&target, &request)
            .expect_err("stale continuation must retain actionable diagnostics");
        for expected in [
            "http_status=409",
            "code=execution_binding_mismatch",
            "bridge_reason=authority_mismatch",
            "diagnostic_reason=host_binding_stale",
            "mismatched_fields=ledger_head_hash,capability_generation",
            "run JSON operation `execution.settle_delivered`",
            "`pr.create_from_ci`",
            "`execution.continue`",
            "`verify.run`",
        ] {
            assert!(error.contains(expected), "missing {expected}: {error}");
        }
        assert!(!error.contains("sentinel"), "{error}");
        assert!(
            !error.contains("workspace.prune"),
            "a recovery operation that does not exist reached the agent: {error}"
        );
        let (_, captured) = server.receive();
        assert_eq!(captured["readiness_nonce"], "private-readiness-sentinel");
        assert!(!format!("{request:?}").contains("private-readiness-sentinel"));

        let unsafe_server = BindingProbeServer::start(
            StatusCode::CONFLICT,
            serde_json::json!({
                "code": "execution_binding_mismatch",
                "reason": "authority_mismatch",
                "diagnostic_reason": "private value sentinel",
                "mismatched_fields": ["C:/private/path", "session_id=private-session"]
            }),
        );
        let unsafe_target = HookForwardTarget {
            url: unsafe_server.forward_url.clone(),
            token: "private-token-sentinel".to_string(),
        };
        let error = send_execution_continuation_via_agent_bridge(&unsafe_target, &request)
            .expect_err("unsafe diagnostics must be discarded");
        assert!(error.contains("http_status=409"), "{error}");
        assert!(!error.contains("private"), "{error}");
        unsafe_server.receive();

        let oversized_server = BindingProbeServer::start(
            StatusCode::CONFLICT,
            serde_json::Value::String("x".repeat(64 * 1024 + 1)),
        );
        let oversized_target = HookForwardTarget {
            url: oversized_server.forward_url.clone(),
            token: "private-token-sentinel".to_string(),
        };
        let error = send_execution_continuation_via_agent_bridge(&oversized_target, &request)
            .expect_err("oversized continuation diagnostics must fail closed");
        assert!(error.contains("transport_failure"), "{error}");
        oversized_server.receive();
    }

    #[test]
    fn work_materialization_probe_preserves_host_wire_rejection_code() {
        // SPEC #4740: the verdict is the typed rejection, not the reply latency.
        let _probe_budget = gwt_core::deadline_budget::ScopedDeadlineBudget::hang_guard(
            &WORK_MATERIALIZATION_PROBE_BUDGET,
        );
        let server = BindingProbeServer::start(
            StatusCode::CONFLICT,
            serde_json::json!({
                "code": "workspace_ensure_required",
                "reason": "workspace_ensure_required",
                "message": "private-host-message-sentinel; run workspace.ensure",
                "recovery_operations": ["workspace.ensure"]
            }),
        );
        let target = HookForwardTarget {
            url: server.forward_url.clone(),
            token: "probe-private-token".to_string(),
        };
        let request = crate::AgentWorkMaterializationProbeRequest {
            schema_version: crate::AGENT_WORK_MATERIALIZATION_PROBE_SCHEMA_VERSION,
            claimed_session_id: "session-materialization-rejection".to_string(),
            owner_number: 3403,
            observation: crate::AgentRuntimeObservation {
                cwd: "/workspace/repo".to_string(),
                git_toplevel: "/workspace/repo".to_string(),
                repo_hash: "repo-hash".to_string(),
                branch: "work/issue-3403".to_string(),
            },
        };
        let error = send_work_materialization_probe_via_agent_bridge(&target, &request)
            .expect_err("real Host rejection must remain a typed refusal");
        assert!(
            matches!(&error, AgentBridgeRequestError::Rejected(error)
                if error.code == crate::AgentWorkspaceUpdateErrorCode::WorkspaceEnsureRequired),
            "{error:?}"
        );
        assert!(!error.to_string().contains("private-host-message-sentinel"));
        assert!(!error.to_string().contains("probe-private-token"));
        server.receive();
    }

    #[test]
    fn workspace_bridge_transport_receipt_clears_after_validated_success() {
        let _lock = env_test_lock();
        let dir = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(dir.path());
        let mut session =
            gwt_agent::Session::new(dir.path(), "work/test", gwt_agent::AgentId::Codex);
        session.repo_hash = Some("repo".into());
        session.linked_issue_number = Some(4774);
        session
            .set_execution_binding(Some(gwt_agent::SessionExecutionBinding {
                schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
                session_id: session.id.clone(),
                repo_hash: "repo".into(),
                owner_kind: "issue".into(),
                owner_number: 4774,
                capability_generation: 1,
                identity: gwt_agent::ExecutionBindingIdentity {
                    generation_id: "generation".into(),
                    binding_id: "binding".into(),
                    ledger_head_hash: "head".into(),
                },
            }))
            .unwrap();
        session.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
        let identity = gwt_agent::SessionExecutionIdentity::from_session(&session)
            .unwrap()
            .unwrap();
        let path = gwt_agent::runtime_state_path(dir.path(), &session.id);
        let runtime = gwt_agent::SessionRuntimeState::for_execution_process(
            gwt_agent::AgentStatus::Running,
            &identity,
            7,
            100,
            123,
            101,
        );
        runtime.save(&path).unwrap();
        let _session = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, &session.id);
        let _path = ScopedEnvOverride::set(GWT_SESSION_RUNTIME_PATH_ENV, &path);
        let request = crate::AgentWorkspaceUpdateRequest {
            primary_provider_session_id: None,
            schema_version: crate::AGENT_WORKSPACE_UPDATE_SCHEMA_VERSION,
            claimed_session_id: session.id.clone(),
            observation: crate::AgentRuntimeObservation {
                cwd: "/workspace/repo".into(),
                git_toplevel: "/workspace/repo".into(),
                repo_hash: "repo".into(),
                branch: "work/test".into(),
            },
            intent: crate::AgentWorkspaceUpdateIntent::default(),
        };
        let unavailable = HookForwardTarget {
            url: "http://127.0.0.1:1/internal/hook-live".into(),
            token: "workspace-ledger-secret-sentinel".into(),
        };
        let operation_id = uuid::Uuid::new_v4().to_string();
        assert!(send_workspace_update_via_agent_bridge_with_operation_id(
            &unavailable,
            &request,
            Some(&operation_id)
        )
        .is_err());
        let errors = gwt_core::error_ledger::list_since(None).unwrap();
        let failure = errors
            .iter()
            .find(|record| record.context.get("operation_id") == Some(&operation_id))
            .expect("bridge fault is queryable through errors.list");
        assert_eq!(failure.context["bridge_reason"], "transport_failure");
        assert_eq!(
            failure.target.session_id.as_deref(),
            Some(session.id.as_str())
        );
        assert_eq!(failure.target.issue, Some(4774));
        assert!(failure.target.project_root.is_some());
        assert_eq!(
            failure.context["endpoint"],
            "http://127.0.0.1:1/internal/workspace-update"
        );
        assert!(!serde_json::to_string(failure)
            .unwrap()
            .contains(&unavailable.token));
        assert!(gwt_agent::has_unresolved_host_bridge_fault(&path, &runtime).unwrap());
        let success = BindingProbeServer::start(
            StatusCode::OK,
            serde_json::json!({
                "schema_version": crate::AGENT_WORKSPACE_UPDATE_SCHEMA_VERSION,
                "work_id": "work", "journal_entry_id": "entry",
            }),
        );
        let target = HookForwardTarget {
            url: success.forward_url.clone(),
            token: "test".into(),
        };
        send_workspace_update_via_agent_bridge_detailed(&target, &request).unwrap();
        success.receive();
        assert!(!gwt_agent::has_unresolved_host_bridge_fault(&path, &runtime).unwrap());
    }

    #[test]
    fn operation_local_bridge_failures_have_stable_reason_codes() {
        let _env_lock = env_test_lock();
        let _url = ScopedEnvOverride::unset(GWT_HOOK_FORWARD_URL_ENV);
        let _token = ScopedEnvOverride::unset(GWT_HOOK_FORWARD_TOKEN_ENV);
        let request = crate::AgentWorkspaceUpdateRequest {
            primary_provider_session_id: None,
            schema_version: crate::AGENT_WORKSPACE_UPDATE_SCHEMA_VERSION,
            claimed_session_id: "session-reason-codes".to_string(),
            observation: crate::AgentRuntimeObservation {
                cwd: "/workspace/repo".to_string(),
                git_toplevel: "/workspace/repo".to_string(),
                repo_hash: "repo-hash".to_string(),
                branch: "work/reason-codes".to_string(),
            },
            intent: crate::AgentWorkspaceUpdateIntent::default(),
        };

        let unavailable = HookForwardTarget {
            url: "http://127.0.0.1:1/internal/hook-live".to_string(),
            token: "transport-secret".to_string(),
        };
        let transport = send_workspace_update_via_agent_bridge(&unavailable, &request)
            .expect_err("unreachable Host must be typed");
        assert!(transport.contains("transport_failure"), "{transport}");

        let oversized_server = BindingProbeServer::start(
            StatusCode::NOT_FOUND,
            serde_json::Value::String("x".repeat(64 * 1024 + 1)),
        );
        let oversized_target = HookForwardTarget {
            url: oversized_server.forward_url.clone(),
            token: "oversized-secret".to_string(),
        };
        let oversized =
            send_workspace_update_via_agent_bridge_detailed(&oversized_target, &request)
                .expect_err("oversized Host diagnostic must fail closed as transport");
        assert_eq!(
            oversized.reason,
            AgentBridgeFailureReason::TransportFailure,
            "oversized rejection bodies are not authoritative diagnostics: {oversized}"
        );
        oversized_server.receive();

        let authority_server = BindingProbeServer::start(
            StatusCode::CONFLICT,
            serde_json::json!({
                "code": "execution_binding_mismatch",
                "reason": "authority_mismatch",
                "message": "current authority does not match"
            }),
        );
        let authority_target = HookForwardTarget {
            url: authority_server.forward_url.clone(),
            token: "authority-secret".to_string(),
        };
        let authority = send_workspace_update_via_agent_bridge(&authority_target, &request)
            .expect_err("authority mismatch must be typed");
        assert!(authority.contains("authority_mismatch"), "{authority}");
        authority_server.receive();

        let ensure_server = BindingProbeServer::start(
            StatusCode::CONFLICT,
            serde_json::json!({
                "code": "workspace_ensure_required",
                "reason": "workspace_ensure_required",
                "diagnostic_reason": "workspace_ensure_required",
                "mismatched_fields": [],
                "message": "old Host uses the legacy WorkItems scope",
                // Issue #4443 AC-2: the real refusal names `workspace.ensure`,
                // so it carries this field. The strict `deny_unknown_fields`
                // parser behind `is_exact_workspace_ensure_required` must keep
                // accepting it.
                "recovery_operations": ["workspace.ensure"]
            }),
        );
        let ensure_target = HookForwardTarget {
            url: ensure_server.forward_url.clone(),
            token: "ensure-secret".to_string(),
        };
        let ensure = send_workspace_update_via_agent_bridge_detailed(&ensure_target, &request)
            .expect_err("exact ensure-required rejection must stay typed");
        assert_eq!(ensure.http_status, Some(StatusCode::CONFLICT));
        assert_eq!(
            ensure.error_code,
            Some(crate::AgentWorkspaceUpdateErrorCode::WorkspaceEnsureRequired)
        );
        assert_eq!(
            ensure.bridge_reason.as_deref(),
            Some("workspace_ensure_required")
        );
        assert!(
            ensure.is_exact_workspace_ensure_required(),
            "exact 409/code/reason must retain the bounded compatibility signal: {ensure}"
        );
        let ensure_diagnostic = ensure.to_string();
        assert!(
            ensure_diagnostic.contains("http_status=409"),
            "{ensure_diagnostic}"
        );
        assert!(
            ensure_diagnostic.contains("code=workspace_ensure_required"),
            "{ensure_diagnostic}"
        );
        assert!(
            ensure_diagnostic.contains("bridge_reason=workspace_ensure_required"),
            "{ensure_diagnostic}"
        );
        ensure_server.receive();

        let lookalike_server = BindingProbeServer::start(
            StatusCode::CONFLICT,
            serde_json::json!({
                "code": "workspace_ensure_required",
                "reason": "different_reason",
                "message": "must remain a diagnostic, never compatibility authority"
            }),
        );
        let lookalike_target = HookForwardTarget {
            url: lookalike_server.forward_url.clone(),
            token: "lookalike-secret".to_string(),
        };
        let lookalike =
            send_workspace_update_via_agent_bridge_detailed(&lookalike_target, &request)
                .expect_err("a non-exact typed rejection must fail closed");
        assert!(!lookalike.is_exact_workspace_ensure_required());
        let lookalike_diagnostic = lookalike.to_string();
        assert!(
            lookalike_diagnostic.contains("http_status=409"),
            "{lookalike_diagnostic}"
        );
        assert!(
            lookalike_diagnostic.contains("code=workspace_ensure_required"),
            "{lookalike_diagnostic}"
        );
        assert!(
            lookalike_diagnostic.contains("bridge_reason=different_reason"),
            "{lookalike_diagnostic}"
        );
        lookalike_server.receive();

        let future_server = BindingProbeServer::start(
            StatusCode::CONFLICT,
            serde_json::json!({
                "code": "future_workspace_state",
                "reason": "future_host_reason",
                "message": "rolling-version diagnostic",
                "future_field": true
            }),
        );
        let future_target = HookForwardTarget {
            url: future_server.forward_url.clone(),
            token: "future-secret".to_string(),
        };
        let future = send_workspace_update_via_agent_bridge_detailed(&future_target, &request)
            .expect_err("an unknown rolling-version rejection must stay diagnostic");
        assert!(!future.is_exact_workspace_ensure_required());
        let future_diagnostic = future.to_string();
        assert!(
            future_diagnostic.contains("http_status=409"),
            "{future_diagnostic}"
        );
        assert!(
            future_diagnostic.contains("code=future_workspace_state"),
            "{future_diagnostic}"
        );
        assert!(
            future_diagnostic.contains("bridge_reason=future_host_reason"),
            "{future_diagnostic}"
        );
        future_server.receive();

        let receipt_server = BindingProbeServer::start(
            StatusCode::OK,
            serde_json::json!({
                "schema_version": crate::AGENT_WORKSPACE_UPDATE_SCHEMA_VERSION + 1,
                "work_id": "work-receipt",
                "journal_entry_id": "journal-receipt"
            }),
        );
        let receipt_target = HookForwardTarget {
            url: receipt_server.forward_url.clone(),
            token: "receipt-secret".to_string(),
        };
        let receipt = send_workspace_update_via_agent_bridge(&receipt_target, &request)
            .expect_err("mismatched receipt must be typed");
        assert!(receipt.contains("receipt_mismatch"), "{receipt}");
        receipt_server.receive();

        let continuation_request = crate::AgentExecutionContinuationRequest {
            readiness_nonce: None,
            schema_version: crate::AGENT_EXECUTION_CONTINUATION_SCHEMA_VERSION,
            operation_id: "continuation-reason-codes".to_string(),
        };
        for status in [
            StatusCode::REQUEST_TIMEOUT,
            StatusCode::TOO_MANY_REQUESTS,
            StatusCode::SERVICE_UNAVAILABLE,
        ] {
            let transient_server = BindingProbeServer::start(
                status,
                serde_json::json!({
                    "code": "temporarily_unavailable",
                    "reason": "retry_later",
                    "message": "the Host is temporarily unavailable"
                }),
            );
            let refusal = send_execution_continuation_via_agent_bridge_detailed(
                &HookForwardTarget {
                    url: transient_server.forward_url.clone(),
                    token: "continuation-transient-secret".to_string(),
                },
                &continuation_request,
            )
            .expect_err("transient continuation rejection must stay typed");
            assert_eq!(
                refusal.reason(),
                AgentBridgeFailureReason::TransportFailure,
                "{status} is retryable transport, not a human permission decision: {refusal}"
            );
            transient_server.receive();
        }

        let permission_server = BindingProbeServer::start(
            StatusCode::BAD_REQUEST,
            serde_json::json!({
                "code": "invalid_request",
                "reason": "operation_rejected",
                "message": "the continuation operation is structurally refused"
            }),
        );
        let permission = send_execution_continuation_via_agent_bridge_detailed(
            &HookForwardTarget {
                url: permission_server.forward_url.clone(),
                token: "continuation-permission-secret".to_string(),
            },
            &continuation_request,
        )
        .expect_err("stable 400 continuation refusal must stay typed");
        assert_eq!(
            permission.reason(),
            AgentBridgeFailureReason::OperationRejected
        );
        permission_server.receive();
    }

    #[test]
    fn terminal_authority_bridge_rejection_keeps_typed_code() {
        for code in ["terminal_work", "primary_actor_required"] {
            let diagnostic: WorkspaceBridgeDiagnosticResponse =
                serde_json::from_value(serde_json::json!({
                    "code": code,
                    "reason": code,
                    "diagnostic_reason": "host_binding_stale",
                    "mismatched_fields": ["capability_generation", "private-field-sentinel"],
                    "recovery_operations": ["workspace.reopen", "private-operation-sentinel"],
                    "message": "private-message-sentinel"
                }))
                .expect("parse authority diagnostic");
            let failure = AgentBridgeFailure::rejected(
                AgentBridgeFailureReason::OperationRejected,
                StatusCode::CONFLICT,
                Some(&diagnostic),
                false,
                "Host rejected the mutation",
            );
            assert!(
                failure.error_code.is_some(),
                "authority rejection must retain typed code {code}"
            );
            assert!(!failure.is_exact_workspace_ensure_required());
            let structured = failure
                .structured_workspace_error()
                .expect("typed workspace error");
            assert_eq!(structured.code, failure.error_code().unwrap());
            assert_eq!(
                structured.diagnostic_reason.as_deref(),
                Some("host_binding_stale")
            );
            assert_eq!(structured.mismatched_fields, ["capability_generation"]);
            assert_eq!(structured.recovery_operations, ["workspace.reopen"]);
            assert!(!serde_json::to_string(&structured)
                .unwrap()
                .contains("sentinel"));
        }
    }

    #[test]
    fn terminal_work_bridge_retains_recovery_details_over_http() {
        let details = serde_json::json!({
            "work_id": "work-terminal", "event_id": "done-event",
            "event_time": "2026-09-11T00:00:00Z",
            "source_operation": "workspace.update", "authority_class": null,
            "execution_generation": null, "terminal_kind": "done",
            "recoverable": true, "recovery_operation": "workspace.reopen"
        });
        let server = BindingProbeServer::start(
            StatusCode::CONFLICT,
            serde_json::json!({
                "code": "terminal_work", "reason": "terminal_work", "details": details
            }),
        );
        let target = HookForwardTarget {
            url: server.forward_url.clone(),
            token: "secret".into(),
        };
        let request = crate::AgentWorkspaceUpdateRequest {
            schema_version: crate::AGENT_WORKSPACE_UPDATE_SCHEMA_VERSION,
            claimed_session_id: "session-terminal".into(),
            primary_provider_session_id: None,
            observation: crate::AgentRuntimeObservation {
                cwd: "/repo".into(),
                git_toplevel: "/repo".into(),
                repo_hash: "repo".into(),
                branch: "work/terminal".into(),
            },
            intent: crate::AgentWorkspaceUpdateIntent::default(),
        };
        let error = send_workspace_update_via_agent_bridge_detailed(&target, &request)
            .expect_err("terminal Work must be a typed rejection");
        assert_eq!(
            error.error_code(),
            Some(crate::AgentWorkspaceUpdateErrorCode::TerminalWork)
        );
        assert_eq!(
            serde_json::to_value(
                error
                    .structured_workspace_error()
                    .unwrap()
                    .details
                    .expect("recovery details")
            )
            .unwrap(),
            details
        );
        assert!(!error.is_exact_workspace_ensure_required());
        server.receive();
    }

    #[test]
    fn legacy_done_update_without_native_claim_reaches_host() {
        // Provider classification belongs to the caller and authenticated Host.
        // Absence of Codex evidence is not proof of a delegated Codex actor.
        let server = BindingProbeServer::start(
            StatusCode::OK,
            serde_json::json!({
                "schema_version": crate::AGENT_WORKSPACE_UPDATE_SCHEMA_VERSION,
                "work_id": "legacy-work", "journal_entry_id": "done-event"
            }),
        );
        let target = HookForwardTarget {
            url: server.forward_url.clone(),
            token: "secret".into(),
        };
        let request = crate::AgentWorkspaceUpdateRequest {
            schema_version: crate::AGENT_WORKSPACE_UPDATE_SCHEMA_VERSION,
            claimed_session_id: "legacy-session".into(),
            primary_provider_session_id: None,
            observation: crate::AgentRuntimeObservation {
                cwd: "/repo".into(),
                git_toplevel: "/repo".into(),
                repo_hash: "repo".into(),
                branch: "work/legacy".into(),
            },
            intent: crate::AgentWorkspaceUpdateIntent {
                status_category: Some(
                    gwt_core::workspace_projection::WorkspaceStatusCategory::Done,
                ),
                ..Default::default()
            },
        };
        let receipt = send_workspace_update_via_agent_bridge_detailed(&target, &request)
            .expect("legacy or unknown provider must reach authenticated Host validation");
        assert_eq!(receipt.journal_entry_id, "done-event");
        let (_, body) = server.receive();
        assert!(body.get("primary_provider_session_id").is_none());
        assert_eq!(body["intent"]["status_category"], "done");
    }

    #[test]
    fn workspace_reopen_missing_route_and_missing_primary_fail_closed() {
        let server = BindingProbeServer::start(StatusCode::OK, serde_json::json!({}));
        let target = HookForwardTarget {
            url: server.forward_url.clone(),
            token: "secret".into(),
        };
        let mut request = crate::AgentWorkspaceReopenRequest {
            schema_version: crate::AGENT_WORKSPACE_REOPEN_SCHEMA_VERSION,
            claimed_session_id: "session-reopen".into(),
            primary_provider_session_id: None,
            observation: crate::AgentRuntimeObservation {
                cwd: "/repo".into(),
                git_toplevel: "/repo".into(),
                repo_hash: "repo".into(),
                branch: "work/reopen".into(),
            },
            reason: "continue unfinished work".into(),
            observed_done_event_id: "done-event".into(),
        };
        let missing_claim = send_workspace_reopen_via_agent_bridge(&target, &request)
            .expect_err("missing claim must be rejected before HTTP");
        assert_eq!(
            missing_claim.error_code(),
            Some(crate::AgentWorkspaceUpdateErrorCode::PrimaryActorRequired)
        );
        assert!(missing_claim.http_status.is_none());
        request.primary_provider_session_id = Some("private-primary-id".into());
        let missing_route = send_workspace_reopen_via_agent_bridge(&target, &request)
            .expect_err("older Host without reopen must fail closed");
        assert!(missing_route.is_missing_route_rejection());
        assert!(!missing_route.is_exact_workspace_ensure_required());
        assert!(!format!("{missing_route:?}").contains("private-primary-id"));
        assert!(
            server.rx.try_recv().is_err(),
            "must not fall back to another mutation route"
        );
    }

    #[test]
    fn workspace_close_proof_repair_missing_route_and_missing_primary_fail_closed() {
        let server = BindingProbeServer::start(StatusCode::OK, serde_json::json!({}));
        let target = HookForwardTarget {
            url: server.forward_url.clone(),
            token: "secret".into(),
        };
        let mut request = crate::AgentWorkspaceCloseProofRepairRequest {
            schema_version: crate::AGENT_WORKSPACE_CLOSE_PROOF_REPAIR_SCHEMA_VERSION,
            claimed_session_id: "session-reopen".into(),
            primary_provider_session_id: None,
            observation: crate::AgentRuntimeObservation {
                cwd: "/repo".into(),
                git_toplevel: "/repo".into(),
                repo_hash: "repo".into(),
                branch: "work/reopen".into(),
            },
            reason: "continue unfinished work".into(),
        };
        let missing_claim = send_workspace_close_proof_repair_via_agent_bridge(&target, &request)
            .expect_err("missing claim must be rejected before HTTP");
        assert_eq!(
            missing_claim.error_code(),
            Some(crate::AgentWorkspaceUpdateErrorCode::PrimaryActorRequired)
        );
        assert!(missing_claim.http_status.is_none());
        request.primary_provider_session_id = Some("private-primary-id".into());
        let missing_route = send_workspace_close_proof_repair_via_agent_bridge(&target, &request)
            .expect_err("older Host without proof repair must fail closed");
        assert!(missing_route.is_missing_route_rejection());
        assert!(!missing_route.is_exact_workspace_ensure_required());
        assert!(!format!("{missing_route:?}").contains("private-primary-id"));
        assert!(
            server.rx.try_recv().is_err(),
            "must not fall back to another mutation route"
        );
    }

    #[test]
    fn legacy_terminal_request_schema_rejects_additive_primary_claim() {
        // Preserve the pre-#3725 Host decoder: a new client must never have its
        // primary claim silently ignored by an older Host.
        #[derive(Debug, Deserialize)]
        #[serde(deny_unknown_fields)]
        struct LegacyTerminalRequest {
            schema_version: u32,
            claimed_session_id: String,
            observation: crate::AgentRuntimeObservation,
            terminal_kind: crate::AgentWorkTerminalKind,
        }
        let mut payload = serde_json::json!({
            "schema_version": 1,
            "claimed_session_id": "session-legacy",
            "observation": {
                "cwd": "/repo", "git_toplevel": "/repo",
                "repo_hash": "repo-hash", "branch": "work/legacy"
            },
            "terminal_kind": "done"
        });
        let legacy: LegacyTerminalRequest =
            serde_json::from_value(payload.clone()).expect("legacy request remains valid");
        assert_eq!(legacy.schema_version, 1);
        assert_eq!(legacy.claimed_session_id, "session-legacy");
        assert_eq!(legacy.observation.branch, "work/legacy");
        assert_eq!(legacy.terminal_kind, crate::AgentWorkTerminalKind::Done);
        payload["primary_provider_session_id"] = serde_json::json!("private-primary-id");
        let error = serde_json::from_value::<LegacyTerminalRequest>(payload)
            .expect_err("legacy Host must fail closed on a primary claim");
        assert!(error.to_string().contains("unknown field"));
        assert!(!error.to_string().contains("private-primary-id"));
    }

    #[test]
    fn forward_hook_ignores_corrupt_session_metadata() {
        let _env_lock = env_test_lock();
        let dir = tempfile::tempdir().expect("tempdir");
        let sessions_dir = dir.path().join("sessions");
        std::fs::create_dir_all(&sessions_dir).expect("sessions dir");
        std::fs::write(sessions_dir.join("session-1.toml"), "odex\"")
            .expect("corrupt session file");
        let runtime_path = sessions_dir
            .join("runtime")
            .join("42")
            .join("session-1.json");
        let _session_id = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, "session-1");
        let _runtime_path = ScopedEnvOverride::set(GWT_SESSION_RUNTIME_PATH_ENV, &runtime_path);
        let _forward_url = ScopedEnvOverride::unset(GWT_HOOK_FORWARD_URL_ENV);
        let _forward_token = ScopedEnvOverride::unset(GWT_HOOK_FORWARD_TOKEN_ENV);

        handle_forward("{}").expect("forward hook remains fail-open");
    }
}
