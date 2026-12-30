//! `pane.*` JSON operations for live agent-pane inspection.

use std::{
    collections::{HashMap, HashSet},
    path::Path,
    time::Duration,
};

use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use gwt_agent::{session::GWT_SESSION_ID_ENV, GWT_PANE_WS_URL_ENV};
use gwt_github::{ApiError, SpecOpsError};
use serde_json::{json, Value};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{
        client::IntoClientRequest,
        error::ProtocolError,
        http::{header::AUTHORIZATION, HeaderValue},
        protocol::{frame::coding::CloseCode, CloseFrame},
        Error as WebSocketError, Message,
    },
};

use crate::{
    persistence::{PersistedWindowState, WindowState},
    pm_registry,
    preset::WindowPreset,
};

#[cfg(test)]
use crate::persistence::WindowPlacement;
#[cfg(test)]
use crate::persistence::WindowWorktreeForm;

use super::{CliEnv, CliParseError, PaneCommand};

const DEFAULT_READ_LINES: usize = 50;
const PROJECT_ROOT_ENV: &str = "GWT_PROJECT_ROOT";
/// How long one pane request waits for the GUI to answer.
///
/// Every `pane.*` reply is produced on the GUI's single event loop, so the
/// wait is dominated by whatever that loop is doing rather than by the size
/// of the reply: measured round trips are ~5ms while the loop is idle, and
/// they run past seconds while it drives a Work/branch scan that spawns tens
/// of `git` processes per second. A two-second budget therefore turned an
/// ordinary stall into a hard failure (#3510). The budget covers the stall
/// instead, and the idle case is unaffected because it never waits.
const BACKEND_RESPONSE_TIMEOUT: Duration = Duration::from_secs(15);
const NAME_ASKED_AGAIN: usize = 3;
const NAME_ASKED_AGAIN_AFTER: Duration = Duration::from_millis(300);
/// Wait for explicit process-exit confirmation; window removal only accepts
/// teardown and therefore cannot establish a completed peer close.
const PANE_CLOSE_RESULT_DEADLINE: Duration = BACKEND_RESPONSE_TIMEOUT;
const PM_MESSAGE_RESULT_DEADLINE: Duration = Duration::from_secs(7);
const PM_MESSAGE_SEND_DEADLINE: Duration = Duration::from_secs(18);
const SCHEDULER_SCAN_RESULT_DEADLINE: Duration = Duration::from_secs(5);
const PM_TARGET_REFUSAL: &str =
    "pm.message.send refused: target is not an authorized live agent pane";

type PaneWebSocket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

#[derive(Debug, thiserror::Error)]
enum PaneRequestError {
    #[error("{0}")]
    Operation(String),
    #[error("{0}")]
    Network(String),
}

impl PaneRequestError {
    fn from_websocket_error(message: String, error: &WebSocketError) -> Self {
        if matches!(
            error,
            WebSocketError::Io(_)
                | WebSocketError::Tls(_)
                | WebSocketError::ConnectionClosed
                | WebSocketError::AlreadyClosed
                | WebSocketError::Protocol(ProtocolError::ResetWithoutClosingHandshake)
        ) || matches!(error, WebSocketError::Http(response) if response.status().is_server_error())
        {
            Self::Network(message)
        } else {
            Self::Operation(message)
        }
    }
}

impl From<PaneRequestError> for SpecOpsError {
    fn from(error: PaneRequestError) -> Self {
        match error {
            PaneRequestError::Operation(message) => Self::Operation(message),
            PaneRequestError::Network(message) => ApiError::Network(message).into(),
        }
    }
}

/// SPEC-3431 FR-124: ask the authenticated GUI authority for one project
/// Monitor scan. The request intentionally carries no project path; the
/// agent WebSocket principal is the sole scope authority.
#[cfg_attr(unix, allow(dead_code))]
pub(super) fn request_scheduler_scan_now(
    project_root: &Path,
    launch_now: Option<u64>,
) -> Result<(), String> {
    let ws_url = pane_websocket_url_from_env().map_err(|error| {
        tracing::warn!(%error, "Issues GUI command endpoint is unavailable");
        "gui_command_unavailable".to_string()
    })?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| {
            tracing::warn!(%error, "failed to create Issues GUI command runtime");
            "gui_command_unavailable".to_string()
        })?;
    let expected_project_scope = gwt_core::paths::project_scope_hash(project_root);
    runtime.block_on(request_scheduler_scan_now_async(
        &ws_url,
        expected_project_scope.as_str(),
        launch_now,
    ))
}

async fn request_scheduler_scan_now_async(
    ws_url: &str,
    expected_project_scope: &str,
    launch_now: Option<u64>,
) -> Result<(), String> {
    let request = pane_websocket_request(ws_url).map_err(|error| {
        tracing::warn!(%error, "Issues GUI command request is unavailable");
        "gui_command_unavailable".to_string()
    })?;
    let mut socket = connect_async(request)
        .await
        .map(|(socket, _)| socket)
        .map_err(|error| {
            let code = scheduler_scan_connect_error(&error);
            tracing::warn!(%error, code, "Issues GUI command connection failed");
            code.to_string()
        })?;
    let mut event = json!({
        "kind": "agent_issue_monitor_scan_now",
        "expected_project_scope": expected_project_scope,
    });
    if let Some(number) = launch_now {
        event["launch_now"] = json!(number);
    }
    send_frontend_event(&mut socket, event)
        .await
        .map_err(|error| {
            tracing::warn!(%error, "Issues GUI scan request failed");
            "scan_delivery_unknown".to_string()
        })?;
    tokio::time::timeout(SCHEDULER_SCAN_RESULT_DEADLINE, async {
        loop {
            let value = next_scheduler_scan_json(&mut socket).await?;
            let Some(reply) = parse_scheduler_scan_result(&value).map_err(|error| {
                tracing::warn!(%error, "Issues GUI scan response was invalid");
                "scan_delivery_unknown".to_string()
            })?
            else {
                continue;
            };
            return if reply.accepted {
                Ok(())
            } else {
                Err(reply
                    .reason
                    .unwrap_or_else(|| "scan_request_rejected".to_string()))
            };
        }
    })
    .await
    .map_err(|_| "scan_delivery_unknown".to_string())?
}

fn scheduler_scan_connect_error(error: &WebSocketError) -> &'static str {
    match error {
        WebSocketError::Http(response) if matches!(response.status().as_u16(), 401 | 403 | 409) => {
            "gui_capability_rejected"
        }
        WebSocketError::Http(response) if response.status().as_u16() == 503 => {
            "gui_execution_authority_unavailable"
        }
        _ => "gui_command_unavailable",
    }
}

async fn next_scheduler_scan_json(socket: &mut PaneWebSocket) -> Result<Value, String> {
    let message = socket
        .next()
        .await
        .ok_or_else(|| "scan_delivery_unknown".to_string())?
        .map_err(|error| {
            tracing::warn!(%error, "Issues GUI scan response failed");
            "scan_delivery_unknown".to_string()
        })?;
    match message {
        Message::Text(text) => serde_json::from_str(text.as_ref()).map_err(|error| {
            tracing::warn!(%error, "Issues GUI scan response was invalid JSON");
            "scan_delivery_unknown".to_string()
        }),
        Message::Binary(bytes) => serde_json::from_slice(&bytes).map_err(|error| {
            tracing::warn!(%error, "Issues GUI scan response was invalid JSON");
            "scan_delivery_unknown".to_string()
        }),
        Message::Close(Some(frame)) if frame.code == CloseCode::Policy => {
            Err("gui_capability_rejected".to_string())
        }
        Message::Close(_) => Err("scan_delivery_unknown".to_string()),
        _ => Err("scan_delivery_unknown".to_string()),
    }
}

pub fn parse(args: &[String]) -> Result<PaneCommand, CliParseError> {
    let Some((head, rest)) = args.split_first() else {
        return Ok(PaneCommand::List);
    };

    match head.as_str() {
        "list" => {
            ensure_no_args(rest)?;
            Ok(PaneCommand::List)
        }
        "health" => {
            if rest.len() > 1 {
                return Err(CliParseError::Usage);
            }
            Ok(PaneCommand::Health {
                id: rest.first().cloned(),
            })
        }
        "read" => {
            let (id, rest) = rest.split_first().ok_or(CliParseError::Usage)?;
            Ok(PaneCommand::Read {
                id: id.clone(),
                lines: parse_lines(rest)?,
            })
        }
        "close" | "stop" => {
            let (id, rest) = rest.split_first().ok_or(CliParseError::Usage)?;
            ensure_no_args(rest)?;
            Ok(PaneCommand::Close { id: id.clone() })
        }
        "send" => {
            let (id, text) = parse_send_args(rest)?;
            Ok(PaneCommand::Send { id, text })
        }
        id => Ok(PaneCommand::Read {
            id: id.to_string(),
            lines: parse_lines(rest)?,
        }),
    }
}

pub(super) fn run<E: CliEnv>(
    env: &mut E,
    command: PaneCommand,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let project_root = project_root_for_pane(env.repo_path());
    if let PaneCommand::Health { id } = &command {
        out.push_str(
            &read_pane_health(
                Path::new(&project_root),
                id.as_deref(),
                gwt_core::pane_health::STANDING_CHILD_SECS,
            )
            .map_err(config_error)?,
        );
        return Ok(0);
    }
    let ws_url = pane_websocket_url_from_env().map_err(config_error)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| config_error(format!("failed to create pane runtime: {err}")))?;

    // Only the registered PM keeps a message log. The server refuses every
    // other caller, so there is nothing to follow up.
    let message_log = super::pm::registered_pm_message_log(env.repo_path());
    let output = runtime
        .block_on(run_async(
            &ws_url,
            &project_root,
            message_log.as_deref(),
            command,
        ))
        .map_err(config_error)?;
    out.push_str(&output);
    Ok(0)
}

/// Existing durable pane/runtime projections keep this census independent of
/// the GUI event loop and terminal snapshot locks. This path never writes them.
fn read_pane_health(
    project_root: &Path,
    requested_id: Option<&str>,
    standing_child_secs: u64,
) -> Result<String, String> {
    use gwt_core::{
        pane_health::{classify, PaneState, PromptKind, TailSignal},
        process_tree::observation::ProcessSnapshot,
    };
    let scope = gwt_core::paths::project_scope_hash(project_root);
    let mut workspace = crate::persistence::load_workspace_state(
        &crate::persistence::workspace_state_path(project_root),
    )
    .map_err(|error| format!("pane health workspace unavailable: {error}"))?;
    for window in &mut workspace.windows {
        window.id = format!("{scope}::{}", window.id);
    }
    workspace.windows.retain(is_agent_pane);
    if let Some(id) = requested_id {
        let resolved = resolve_window_id(&workspace.windows, id)
            .ok_or_else(|| "pane health target not found in this project".to_string())?
            .to_string();
        workspace.windows.retain(|window| window.id == resolved);
    }
    let sessions_dir = gwt_core::paths::gwt_sessions_dir();
    let session_ids: HashSet<_> = workspace
        .windows
        .iter()
        .filter_map(|w| w.session_id.as_deref())
        .collect();
    let mut runtimes: HashMap<String, Vec<gwt_agent::SessionRuntimeState>> = HashMap::new();
    // Read sidecars before the OS snapshot, so newly published children are
    // never compared against an older process table. Missing/corrupt evidence
    // stays unknown and cannot recommend stopping a pane.
    if let Ok(hosts) = std::fs::read_dir(sessions_dir.join("runtime")) {
        for host in hosts.flatten() {
            let Some(pid) = host
                .file_name()
                .to_str()
                .and_then(|s| s.parse::<u32>().ok())
            else {
                continue;
            };
            let Some(started) = crate::process::host_process_start_time(pid).filter(|s| *s > 0)
            else {
                continue;
            };
            for id in &session_ids {
                if gwt_agent::validate_session_id_path_component(id).is_err() {
                    continue;
                }
                if let Ok(runtime) =
                    gwt_agent::SessionRuntimeState::load(&host.path().join(format!("{id}.json")))
                {
                    if runtime.host_started_at == Some(started) {
                        runtimes.entry((*id).to_string()).or_default().push(runtime);
                    }
                }
            }
        }
    }
    let snapshot = ProcessSnapshot::capture();
    let now = gwt_core::timestamp::UtcTimestamp::now();
    let directory_trust_windows: HashSet<_> = crate::load_scheduler_prefs(
        &crate::scheduler::scheduler_prefs_path_for_repo_path(project_root),
    )
    .ok()
    .into_iter()
    .flat_map(|prefs| prefs.failed_issues)
    .filter(|failure| failure.message == gwt_core::pane_health::CODEX_DIRECTORY_TRUST_PROMPT_REASON)
    .filter_map(|failure| failure.window_id)
    .map(|id| {
        if id.contains("::") {
            id
        } else {
            format!("{scope}::{id}")
        }
    })
    .collect();
    let panes: Vec<_> = workspace
        .windows
        .iter()
        .map(|window| {
            let persisted_state = match window.status {
                WindowState::Running => PaneState::Running,
                WindowState::Idle => PaneState::Idle,
                WindowState::Waiting => PaneState::Waiting,
                WindowState::Stopped => PaneState::Stopped,
                WindowState::Interrupted => PaneState::Interrupted,
                WindowState::Error => PaneState::Error,
                WindowState::Starting => PaneState::Starting,
            };
            let observation = (|| {
                let snapshot = snapshot.as_ref().ok()?;
                let id = window.session_id.as_deref()?;
                gwt_agent::validate_session_id_path_component(id).ok()?;
                let session =
                    gwt_agent::Session::load(&sessions_dir.join(format!("{id}.toml"))).ok()?;
                let session_root = session
                    .project_state_root
                    .as_deref()
                    .unwrap_or(&session.worktree_path);
                if session.id != id || gwt_core::paths::project_scope_hash(session_root) != scope {
                    return None;
                }
                let [runtime] = runtimes.get(id)?.as_slice() else {
                    return None;
                };
                if let Some(identity) = &runtime.execution_identity {
                    if gwt_agent::session::SessionExecutionIdentity::from_session(&session)
                        .ok()
                        .flatten()
                        .as_ref()
                        != Some(identity)
                    {
                        return None;
                    }
                }
                let pid = runtime.child_pid.filter(|pid| *pid > 0)?;
                let started = runtime.child_started_at.filter(|started| *started > 0)?;
                // A missing or recycled root does not prove an empty tree:
                // descendants may survive it, including in a Windows Job.
                if !snapshot.contains_pid(pid)
                    || crate::process::host_process_start_time(pid) != Some(started)
                {
                    return None;
                }
                // Preserve composed approval/launch-error state over old hooks.
                // Historical Session exit receipts never describe this live root.
                let state = if matches!(window.status, WindowState::Error | WindowState::Waiting) {
                    persisted_state
                } else {
                    match runtime.status {
                        gwt_agent::AgentStatus::Idle => PaneState::Idle,
                        gwt_agent::AgentStatus::WaitingInput => PaneState::Waiting,
                        gwt_agent::AgentStatus::Stopped => PaneState::Stopped,
                        gwt_agent::AgentStatus::Interrupted => PaneState::Interrupted,
                        gwt_agent::AgentStatus::Running => PaneState::Running,
                        gwt_agent::AgentStatus::Unknown => persisted_state,
                    }
                };
                let signal = if runtime.source_event.as_deref() == Some("PermissionRequest") {
                    TailSignal::Approval(PromptKind::Permission)
                } else {
                    TailSignal::None
                };
                let mut working = snapshot.later_descendants(pid, standing_child_secs);
                // While the agent waits for an answer, only what began since is
                // work: the command that was just allowed, never a server that
                // it had left running.
                if runtime.status == gwt_agent::AgentStatus::WaitingInput {
                    let waited = (now - runtime.updated_at).whole_seconds();
                    working.retain(|child| {
                        i64::try_from(child.elapsed_secs).is_ok_and(|elapsed| elapsed <= waited)
                    });
                }
                Some((state, signal, working))
            })();
            let (state, mut signal, children) = match observation {
                Some((state, signal, children)) => (state, signal, Some(children)),
                None => (persisted_state, TailSignal::None, None),
            };
            if directory_trust_windows.contains(&window.id) {
                signal = TailSignal::Approval(PromptKind::DirectoryTrust);
            }
            let health = classify(state, signal, children.as_deref());
            json!({
                "id": window.id,
                "session_id": window.session_id,
                "classification": health.classification,
                "reason_code": health.reason_code,
                "recommended_action": health.recommended_action,
                "prompt_kind": health.prompt_kind,
                "processes": health.processes,
            })
        })
        .collect();
    serde_json::to_string(
        &json!({"schema_version":1,"observed_at":gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),"panes":panes}),
    )
    .map(|value| format!("{value}\n"))
    .map_err(|error| error.to_string())
}

/// Close one Work through the capability-authenticated Host connection.
pub(super) fn close_work(work_id: &str, close_kind: &str) -> Result<Value, SpecOpsError> {
    let ws_url = pane_websocket_url_from_env().map_err(SpecOpsError::Operation)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| {
            SpecOpsError::Operation(format!("failed to create Work close runtime: {err}"))
        })?;
    runtime.block_on(close_work_async(&ws_url, work_id, close_kind))
}

async fn close_work_async(
    ws_url: &str,
    work_id: &str,
    close_kind: &str,
) -> Result<Value, SpecOpsError> {
    let mut socket = connect_pane_websocket_typed(ws_url).await?;
    send_frontend_event_typed(
        &mut socket,
        json!({"kind":"close_work","work_id":work_id,"close_kind":close_kind}),
    )
    .await?;
    tokio::time::timeout(BACKEND_RESPONSE_TIMEOUT, async {
        loop {
            let result = next_backend_json_unbounded_typed(&mut socket).await?;
            if result["kind"] != "work_close_result"
                || result["work_id"] != work_id
                || result["close_kind"] != close_kind
            {
                continue;
            }
            if result["ok"].as_bool().is_none()
                || (result["ok"] == true && result["changed"].as_bool().is_none())
            {
                return Err(SpecOpsError::Operation(
                    "invalid Host Work close result; inspect Work state before retrying".into(),
                ));
            }
            return Ok(result);
        }
    })
    .await
    .map_err(|_| {
        ApiError::Network(
            "Work close outcome unavailable; inspect Work state before retrying".to_string(),
        )
    })?
}

pub(super) fn live_windows(
    default_project_root: &Path,
) -> Result<Vec<PersistedWindowState>, String> {
    let ws_url = pane_websocket_url_from_env()?;
    let project_root = project_root_for_pane(default_project_root);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| format!("failed to create pane runtime: {err}"))?;
    runtime.block_on(request_window_list(&ws_url, &project_root))
}

/// Admission companions use the existing self-only authenticated route. A
/// busy pane is left alone; an ambiguous send is never retried automatically.
pub(super) fn notify_verification_resume(
    worktree: &Path,
    session: &str,
    text: &str,
    still_current: impl Fn() -> bool,
) -> Result<bool, String> {
    if gwt_core::env::var(GWT_SESSION_ID_ENV).ok().as_deref() != Some(session) {
        return Err("verification resume Session changed".to_string());
    }
    let ws_url = pane_websocket_url_from_env()?;
    let project_root = project_root_for_pane(worktree);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    runtime.block_on(async {
        send_pane_input_guarded(&ws_url, &project_root, None, text, &|window| {
            window.status == WindowState::Idle && still_current()
        })
        .await
        .map(|sent| sent.is_some())
    })
}

async fn run_async(
    ws_url: &str,
    project_root: &str,
    message_log: Option<&Path>,
    command: PaneCommand,
) -> Result<String, String> {
    match command {
        PaneCommand::Health { .. } => Err("pane.health uses the independent local census".into()),
        PaneCommand::List => {
            let windows = request_window_list(ws_url, project_root).await?;
            Ok(render_pane_list(&windows))
        }
        PaneCommand::Name { candidate } => name_pane(ws_url, &candidate).await,
        PaneCommand::Read { id, lines } => {
            read_pane_snapshot(ws_url, project_root, &id, lines).await
        }
        PaneCommand::Close { id } => close_pane(ws_url, project_root, &id).await,
        PaneCommand::Recover {
            started_after,
            started_before,
            apply,
        } => recover_panes(ws_url, project_root, &started_after, &started_before, apply).await,
        PaneCommand::Send { id, text } => {
            send_pane_input(ws_url, project_root, id.as_deref(), &text).await
        }
        PaneCommand::PmSend {
            project_root: explicit_project_root,
            to,
            text,
            operation_id,
            reply_timeout_secs,
            replaces,
        } => {
            let tracking = message_log.map(|receipt_path| PmMessageTracking {
                receipt_path,
                reply_timeout_secs,
                replaces: replaces.as_deref(),
                for_issue: None,
            });
            match to {
                PmMessageTarget::Agent(id) => {
                    send_pm_pane_input(
                        ws_url,
                        explicit_project_root.as_deref(),
                        &id,
                        &text,
                        operation_id.as_deref(),
                        tracking,
                    )
                    .await
                }
                PmMessageTarget::AgentOfIssue(issue) => {
                    let tracking = tracking.ok_or_else(|| {
                        "pm.message.send with issue requires this project's registered PM"
                            .to_string()
                    })?;
                    send_pm_message_to_issue(
                        ws_url,
                        project_root,
                        issue,
                        &text,
                        operation_id,
                        tracking,
                    )
                    .await
                }
            }
        }
    }
}

/// Who `pm.message.send` is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PmMessageTarget {
    /// The agent of this pane.
    Agent(String),
    /// The agent at work on this Issue, or its next one (Issue #9163).
    AgentOfIssue(u64),
}

/// Issue #9163: deliver to the agent at work on `issue`. When there is none,
/// keep the message for the one that starts or goes on next.
async fn send_pm_message_to_issue(
    ws_url: &str,
    project_root: &str,
    issue: u64,
    text: &str,
    operation_id: Option<String>,
    tracking: PmMessageTracking<'_>,
) -> Result<String, String> {
    use pm_registry::messages;
    let now = gwt_core::timestamp::UtcTimestamp::now();
    let refused = |error: std::io::Error| format!("pm.message.send refused: {error}");
    let kept = |message: &messages::PmMessage| {
        let what = match message.state {
            messages::PmMessageState::Held => format!(
                "pm message kept for Issue #{issue}: no agent is at work on it. Its next agent gets it once, with its first input. Keeping it starts nobody"
            ),
            _ => format!(
                "pm message for Issue #{issue} is no longer kept; read it with pm.message.read"
            ),
        };
        format!("{what} (operation {})\n", message.operation_id)
    };
    // The Issue is looked up by one folder and the message kept by the other.
    if crate::cli::message_receipts_path(Path::new(project_root)) != tracking.receipt_path {
        return Err(
            "pm.message.send refused: this session's folder and GWT_PROJECT_ROOT name different projects".into(),
        );
    }
    if let Some(operation_id) = &operation_id {
        // Asked again: what is kept stays kept, though an agent came since.
        if let Ok(message) = messages::read_pm_message(tracking.receipt_path, operation_id, now) {
            if message.held_for == Some(issue) {
                return Ok(kept(&message));
            }
            // It went to an agent then; what became of it is told from there.
            if message.held_for.is_none() {
                return send_pm_pane_input(
                    ws_url,
                    Some(project_root),
                    &message.target_window_id,
                    text,
                    Some(operation_id),
                    Some(tracking),
                )
                .await;
            }
        }
    }
    match crate::pm_held_messages::issue_state(Path::new(project_root), issue) {
        Some(gwt_github::client::IssueState::Open) => {}
        Some(gwt_github::client::IssueState::Closed) => {
            return Err(format!(
                "pm.message.send refused: Issue #{issue} is closed, so no agent will take it"
            ))
        }
        None => {
            return Err(format!(
                "pm.message.send refused: this project has no Issue #{issue} that gwt has read"
            ))
        }
    }
    let windows = request_window_list(ws_url, project_root).await?;
    match agents_of_issue(&windows, issue).as_slice() {
        [] => {
            // A message in the log speaks with the PM's voice later on, so gwt
            // vouches for the sender first, as it does for a live one.
            prove_registered_pm(ws_url).await?;
            messages::hold_pm_message(
                tracking.receipt_path,
                issue,
                &messages::PmMessageRequest {
                    operation_id: operation_id
                        .unwrap_or_else(|| uuid::Uuid::new_v4().hyphenated().to_string()),
                    target_window_id: String::new(),
                    text: text.to_string(),
                    reply_timeout_secs: tracking.reply_timeout_secs,
                    replaces: tracking.replaces.map(str::to_string),
                },
                now,
            )
            .map(|message| kept(&message))
            .map_err(refused)
        }
        [window] => {
            send_pm_pane_input(
                ws_url,
                Some(project_root),
                &window.id,
                text,
                operation_id.as_deref(),
                Some(PmMessageTracking {
                    for_issue: Some(issue),
                    ..tracking
                }),
            )
            .await
        }
        several => Err(format!(
            "pm.message.send refused: Issue #{issue} has {} live agents; name one with id: {}",
            several.len(),
            several
                .iter()
                .map(|window| window.id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

/// Ask the running gwt whether this connection is the project's PM. It knows
/// that from the pane the connection was made for, not from what the caller
/// says of itself. Nothing is sent to any pane.
async fn prove_registered_pm(ws_url: &str) -> Result<(), String> {
    let mut socket = connect_pane_websocket(ws_url).await?;
    let operation_id = uuid::Uuid::new_v4().hyphenated().to_string();
    send_frontend_event(
        &mut socket,
        json!({
            "kind": "pm_pane_send_input",
            "operation_id": operation_id,
            "window_id": "",
            "text": "\r",
        }),
    )
    .await?;
    let reply =
        wait_for_pm_message_send_result(&mut socket, &operation_id, "", PM_MESSAGE_RESULT_DEADLINE)
            .await?;
    if reply.status == pm_registry::messages::PM_SENDER_IS_PM {
        return Ok(());
    }
    Err(format!(
        "pm.message.send refused: {}",
        reply
            .reason
            .unwrap_or_else(|| "gwt did not recognize the project's PM".to_string())
    ))
}

/// The live agents that work on `issue`; its reviewers do not. One whose tool
/// takes no message counts only when no other works there: the send then names
/// the tool, and nothing says that nobody is at work.
fn agents_of_issue(windows: &[PersistedWindowState], issue: u64) -> Vec<&PersistedWindowState> {
    let (receives, takes_none): (Vec<_>, Vec<_>) = windows
        .iter()
        .filter(|window| {
            window.linked_issue_number == Some(issue)
                && !window.is_pm
                && is_live_pm_send_target(window)
                && !window
                    .session_id
                    .as_deref()
                    .and_then(crate::criteria_notice::load_session)
                    .is_some_and(|session| session.review_dispatch)
        })
        .partition(|window| {
            crate::pm_registry::window_receives_pm_messages(
                window.preset,
                window.agent_id.as_deref(),
            )
        });
    if receives.is_empty() {
        takes_none
    } else {
        receives
    }
}

/// An agent at work, whether or not gwt can type a message into it.
fn is_live_pm_send_target(window: &PersistedWindowState) -> bool {
    let receives =
        crate::pm_registry::window_receives_pm_messages(window.preset, window.agent_id.as_deref());
    (receives || (window.preset == WindowPreset::Agent && window.agent_id.is_some()))
        && matches!(
            window.status,
            WindowState::Running | WindowState::Idle | WindowState::Waiting
        )
        && window.session_id.as_deref().is_some_and(|session_id| {
            gwt_agent::validate_session_id_path_component(session_id).is_ok()
        })
}

/// The first call of a new agent can cross the moment its launch becomes the
/// current one: gwt took it in before and looks at it after. It asks again, and
/// gwt decides on every call anew. The name is given once.
async fn name_pane(ws_url: &str, candidate: &str) -> Result<String, String> {
    let refusal = format!(
        "pane.name refused: {}",
        crate::project_transport::AGENT_CAPABILITY_REFUSAL
    );
    for _ in 0..NAME_ASKED_AGAIN {
        match name_pane_once(ws_url, candidate).await {
            Err(error) if error == refusal => tokio::time::sleep(NAME_ASKED_AGAIN_AFTER).await,
            result => return result,
        }
    }
    name_pane_once(ws_url, candidate).await
}

async fn name_pane_once(ws_url: &str, candidate: &str) -> Result<String, String> {
    tokio::time::timeout(BACKEND_RESPONSE_TIMEOUT, async {
        let mut socket = connect_pane_websocket(ws_url).await?;
        let request_id = uuid::Uuid::new_v4().to_string();
        send_frontend_event(&mut socket, json!({
            "kind": "pane_name", "candidate": candidate, "request_id": request_id,
        })).await?;
        loop {
            let value = next_backend_json_unbounded(&mut socket).await?;
            if value.get("kind").and_then(Value::as_str) != Some("pane_name_result")
                || value.get("request_id").and_then(Value::as_str) != Some(request_id.as_str())
            {
                continue;
            }
            let ok = value.get("ok").and_then(Value::as_bool)
                .ok_or_else(|| "pane_name_result missing ok".to_string())?;
            if !ok {
                let error = value.get("error").and_then(Value::as_str)
                    .unwrap_or("backend returned no rejection reason");
                return Err(format!("pane.name refused: {error}"));
            }
            let assigned_name = value.get("agent_name").and_then(Value::as_str)
                .filter(|name| !name.trim().is_empty())
                .ok_or_else(|| "pane_name_result missing the assigned agent_name".to_string())?;
            return Ok(format!("{assigned_name}\n"));
        }
    }).await.map_err(|_| {
        "pane.name timed out waiting for its assigned name; run execution.status to check current producing authority, then retry pane.name (assignment is idempotent)".to_string()
    })?
}

/// How the PM follows up one message, and where that is recorded (#9152).
struct PmMessageTracking<'a> {
    receipt_path: &'a Path,
    reply_timeout_secs: Option<u64>,
    replaces: Option<&'a str>,
    /// The Issue the pane was picked for; the pane may work on another by now.
    for_issue: Option<u64>,
}

/// SPEC-3431 FR-111 (T-206): PM-privileged delivery into another agent pane
/// of the same project. Not a loosened `pane.send`: the SPEC-3050 self-only
/// contract stays intact for every ordinary agent, and this path exists only
/// for the live registered PM. The authenticated WebSocket principal is the
/// sole caller identity; all registration and target authority checks remain
/// server-side and the terminal result returns on this same connection.
async fn send_pm_pane_input(
    ws_url: &str,
    project_root: Option<&str>,
    requested_id: &str,
    text: &str,
    requested_operation_id: Option<&str>,
    tracking: Option<PmMessageTracking<'_>>,
) -> Result<String, String> {
    let operation_id = requested_operation_id
        .map(str::to_string)
        .unwrap_or_else(|| uuid::Uuid::new_v4().hyphenated().to_string());
    // PM delivery uses CR as its transport terminator. A trailing LF belongs
    // to the prompt body, just like any other embedded line break.
    let instruction = tracking
        .as_ref()
        .and_then(|tracking| tracking.reply_timeout_secs)
        .map(|seconds| pm_registry::messages::pm_message_reply_instruction(&operation_id, seconds))
        .unwrap_or_default();
    let payload = format!("{}{instruction}\r", text.strip_suffix('\r').unwrap_or(text));
    let mut recorded = false;
    let mut expected_window_id = None::<String>;
    let result = tokio::time::timeout(PM_MESSAGE_SEND_DEADLINE, async {
        let mut response_loss = None::<String>;
        for attempt in 0..2 {
            let mut socket = connect_pane_websocket(ws_url).await?;
            send_frontend_event(&mut socket, json!({ "kind": "frontend_ready" })).await?;
            let windows = next_pm_workspace_windows(&mut socket, project_root).await?;
            if let Some(issue) = tracking.as_ref().and_then(|tracking| tracking.for_issue) {
                if !recorded
                    && windows.iter().any(|window| {
                        window.id == requested_id && window.linked_issue_number != Some(issue)
                    })
                {
                    return Err(format!(
                        "pm.message.send refused: {requested_id} no longer works on Issue #{issue}; nothing was sent, so send it again"
                    ));
                }
            }
            let window_id = if let Some(expected) = expected_window_id.as_deref() {
                expected.to_string()
            } else if requested_operation_id.is_some()
                && requested_id
                    .split_once("::")
                    .is_some_and(|(tab, window)| !tab.is_empty() && !window.is_empty())
            {
                // Receipt readback must survive target teardown. Only an exact
                // saved identity bypasses live resolution; the server still
                // checks its principal, target Session and body hash.
                requested_id.to_string()
            } else {
                resolve_pm_send_target(&windows, requested_id)?.id.clone()
            };
            if expected_window_id
                .as_deref()
                .is_some_and(|expected| expected != window_id)
            {
                return Err(
                    "pm.message.send target changed before same-operation replay".to_string(),
                );
            }
            expected_window_id.get_or_insert_with(|| window_id.clone());
            // Recorded before the pane sees it, so no crash can leave a
            // delivered message that nobody follows up.
            if let Some(tracking) = tracking.as_ref().filter(|_| !recorded) {
                pm_registry::messages::record_pm_message(
                    tracking.receipt_path,
                    &pm_registry::messages::PmMessageRequest {
                        operation_id: operation_id.clone(),
                        target_window_id: window_id.clone(),
                        text: text.to_string(),
                        reply_timeout_secs: tracking.reply_timeout_secs,
                        replaces: tracking.replaces.map(str::to_string),
                    },
                    gwt_core::timestamp::UtcTimestamp::now(),
                )
                .map_err(|error| format!("pm.message.send refused: {error}"))?;
                recorded = true;
            }
            if let Err(error) = send_frontend_event(
                &mut socket,
                json!({
                    "kind": "pm_pane_send_input",
                    "operation_id": operation_id,
                    "window_id": window_id,
                    "text": payload,
                }),
            )
            .await
            {
                if attempt == 0 {
                    response_loss = Some(error);
                    continue;
                }
                return Err(format!(
                    "pm.message.send request transmission was lost after same-operation replay: {error}"
                ));
            }

            let reply = match wait_for_pm_message_send_result(
                &mut socket,
                &operation_id,
                &window_id,
                PM_MESSAGE_RESULT_DEADLINE,
            )
            .await
            {
                Ok(reply) => Some(reply),
                Err(error) if attempt == 0 => {
                    response_loss = Some(error);
                    None
                }
                Err(error) => {
                    return Err(format!(
                        "pm.message.send response was lost after same-operation replay: {error}"
                    ))
                }
            };
            let Some(reply) = reply else {
                continue;
            };
            return match reply.status.as_str() {
                "delivered" => Ok(format!("pm message delivered to {window_id}")),
                "queued" => Ok(format!("pm message queued for {window_id}")),
                // Older peers call the same unresolved result `unverified`.
                // Neither spelling proves that the target acted on the prompt.
                "unconfirmed" | "unverified" => Ok(format!(
                    "pm message delivery is unconfirmed for {window_id}: {}",
                    reply.reason.unwrap_or_else(|| "no target acknowledgement".to_string())
                )),
                "lost" => Err(format!(
                    "pm message replay is unavailable (lost): {}",
                    reply.reason.unwrap_or_else(|| "unknown reason".to_string())
                )),
                "refused" => Err(format!(
                    "pm message refused: {}",
                    reply.reason.unwrap_or_else(|| "unknown reason".to_string())
                )),
                "failed" => Err(format!(
                    "pm message failed: {}",
                    reply.reason.unwrap_or_else(|| "unknown reason".to_string())
                )),
                status => Err(format!(
                    "pm_message_send_result has invalid status {status}"
                )),
            };
        }
        Err(format!(
            "pm.message.send response was lost: {}",
            response_loss.unwrap_or_else(|| "unknown transport error".to_string())
        ))
    })
    .await
    .unwrap_or_else(|_| {
        Err(format!(
            "pm.message.send timed out after {} seconds",
            PM_MESSAGE_SEND_DEADLINE.as_secs()
        ))
    });
    if let (Err(error), true, Some(tracking)) = (&result, recorded, &tracking) {
        if let Err(error) = pm_registry::messages::record_pm_message_failure(
            tracking.receipt_path,
            &operation_id,
            error,
            gwt_core::timestamp::UtcTimestamp::now(),
        ) {
            tracing::warn!(%error, operation_id, "failed PM message was not recorded");
        }
    }
    result
        .map(|output| format!("{output} (operation {operation_id})\n"))
        .map_err(|error| {
            let target = match expected_window_id.as_deref() {
                Some(target) => format!("target {target}"),
                None => format!("requested target {requested_id}"),
            };
            format!("{error} (operation {operation_id}) ({target})")
        })
}

/// SPEC-3050 FR-001/FR-002: queue one line into the calling agent's own pane.
/// The injected line is submitted by the runtime once the agent's current
/// turn ends, which is what the gwt-discussion "Goal Start" step relies on.
async fn send_pane_input(
    ws_url: &str,
    project_root: &str,
    requested_id: Option<&str>,
    text: &str,
) -> Result<String, String> {
    send_pane_input_guarded(ws_url, project_root, requested_id, text, &|_| true)
        .await?
        .ok_or_else(|| "pane send was withheld".to_string())
}

async fn send_pane_input_guarded(
    ws_url: &str,
    project_root: &str,
    requested_id: Option<&str>,
    text: &str,
    can_send: &dyn Fn(&PersistedWindowState) -> bool,
) -> Result<Option<String>, String> {
    let session_id = gwt_core::env::var(GWT_SESSION_ID_ENV)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| {
            crate::cli::error_mapping::missing_session("pane.send", GWT_SESSION_ID_ENV)
        })?;

    // What is typed into the overall PM's pane counts as the owner's words and
    // may be passed on to every project (#8152).
    if crate::overall_pm::session_is_overall_pm(&session_id).unwrap_or(false) {
        return Err("the overall PM cannot type into its own pane".into());
    }

    let windows = request_window_list(ws_url, project_root).await?;
    let window_id = resolve_send_target(&windows, requested_id, &session_id)?;
    let line = ensure_trailing_submit(text);

    let mut socket = connect_pane_websocket(ws_url).await?;
    send_frontend_event(&mut socket, json!({ "kind": "frontend_ready" })).await?;
    let scoped_windows = next_workspace_windows(&mut socket, project_root, "pane send").await?;
    let scoped_window_id = resolve_send_target(&scoped_windows, requested_id, &session_id)?;
    if scoped_window_id != window_id {
        return Err("pane send target changed while establishing the authenticated scope".into());
    }
    if !scoped_windows
        .iter()
        .any(|window| window.id == scoped_window_id && can_send(window))
    {
        return Ok(None);
    }
    send_frontend_event(
        &mut socket,
        json!({ "kind": "pane_send_input", "session_id": session_id, "text": line }),
    )
    .await?;

    for _ in 0..128 {
        let value = next_backend_json(&mut socket).await?;
        let Some(reply) = parse_pane_send_result(&value)? else {
            continue;
        };
        return if reply.ok {
            Ok(Some(format!(
                "sent input to {}\n",
                reply.window_id.unwrap_or(window_id)
            )))
        } else {
            Err(format!(
                "pane send rejected: {}",
                reply.error.unwrap_or_else(|| "unknown error".to_string())
            ))
        };
    }
    Err("pane send: backend did not return pane_send_result".to_string())
}

async fn request_window_list(
    ws_url: &str,
    project_root: &str,
) -> Result<Vec<PersistedWindowState>, String> {
    request_window_list_with_timeout(
        ws_url,
        project_root,
        BACKEND_RESPONSE_TIMEOUT,
        BACKEND_RESPONSE_TIMEOUT,
    )
    .await
}

/// Fleet requests have one short absolute budget and never fall back to a
/// legacy listing or close, whose runtime identity is not strong enough.
pub(super) fn fleet_windows(project_root: &str) -> Result<Vec<Value>, String> {
    let ws_url = pane_websocket_url_from_env()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(2), async {
            let mut socket = connect_pane_websocket(&ws_url).await?;
            send_frontend_event(&mut socket, json!({"kind":"list_fleet_panes"})).await?;
            loop {
                let value = next_backend_json_unbounded(&mut socket).await?;
                if value["kind"] == "fleet_pane_list" {
                    let observed_root = value["project_root"]
                        .as_str()
                        .filter(|root| !root.is_empty())
                        .ok_or_else(|| {
                            "fleet pane snapshot omitted its project scope".to_string()
                        })?;
                    // Issue #7350: the backend reports its principal root (a
                    // workspace home) while the caller resolves the bare main
                    // root; both are one project when their scope hashes match.
                    let expected_root =
                        gwt_core::paths::resolve_main_worktree_root(Path::new(project_root));
                    if !same_pane_scope_path(Path::new(observed_root), &expected_root)
                        && gwt_core::paths::project_scope_hash(Path::new(observed_root))
                            != gwt_core::paths::project_scope_hash(&expected_root)
                    {
                        return Err("fleet pane snapshot belongs to a different project".into());
                    }
                    return value["panes"]
                        .as_array()
                        .cloned()
                        .ok_or_else(|| "invalid fleet pane snapshot".to_string());
                }
            }
        })
        .await
        .map_err(|_| {
            "fleet pane snapshot unavailable: backend timed out or lacks fleet support".to_string()
        })?
    })
}

pub(super) fn fleet_close(
    id: &str,
    session_id: &str,
    child_pid: Option<u32>,
    child_started_at: Option<u64>,
) -> Result<Value, String> {
    let ws_url = pane_websocket_url_from_env()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    runtime.block_on(async {
        tokio::time::timeout(BACKEND_RESPONSE_TIMEOUT, async {
            let mut socket = connect_pane_websocket(&ws_url).await?;
            // The scoped fleet snapshot primes this connection's target
            // allowlist. A new socket has no authorized peer window IDs.
            send_frontend_event(&mut socket,json!({"kind":"list_fleet_panes"})).await?;
            loop {
                let value = next_backend_json_unbounded(&mut socket).await?;
                if value["kind"] != "fleet_pane_list" { continue; }
                if !value["panes"].as_array().is_some_and(|panes| panes.iter().any(|pane| pane["window_id"]==id)) {
                    return Err("fleet target is absent from the authenticated project snapshot".into());
                }
                break;
            }
            let request_id = uuid::Uuid::new_v4().to_string();
            send_frontend_event(&mut socket,json!({
                "kind":"close_fleet_pane","request_id":request_id,"id":id,
                "session_id":session_id,"child_pid":child_pid,"child_started_at":child_started_at,
            })).await?;
            loop {
                let value = next_backend_json_unbounded(&mut socket).await?;
                if let Some(result) = fleet_close_reply(&value,&request_id,id) {
                    let mut receipt = result?;
                    if let (Some(pid),Some(started_at)) = (child_pid,child_started_at) {
                        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
                        while crate::process::exact_pty_process_tree_is_alive(pid,started_at) {
                            if tokio::time::Instant::now() >= deadline {
                                return Err("pane removed, but process-tree termination is unconfirmed; re-inventory before retry".into());
                            }
                            tokio::time::sleep(Duration::from_millis(100)).await;
                        }
                        receipt["process_tree_terminated"] = json!(true);
                    }
                    return Ok(receipt);
                }
            }
        }).await.map_err(|_| "fleet close receipt unavailable: outcome unknown; re-inventory before retry (no legacy fallback)".to_string())?
    })
}

fn fleet_close_reply(value: &Value, request_id: &str, id: &str) -> Option<Result<Value, String>> {
    if value["kind"] != "fleet_pane_close_result"
        || value["request_id"] != request_id
        || value["window_id"] != id
    {
        return None;
    }
    Some(if value["ok"].as_bool() == Some(true) {
        Ok(value.clone())
    } else {
        Err(value["reason"]
            .as_str()
            .or_else(|| value["error"].as_str())
            .unwrap_or("fleet close refused without a reason")
            .to_string())
    })
}

/// `response_timeout` bounds the lightweight `list_windows` round and
/// `fallback_timeout` the compatibility round that follows it. Production
/// passes the same budget for both; they are separate so a caller can wait the
/// first round out without also racing the second round's reply.
async fn request_window_list_with_timeout(
    ws_url: &str,
    project_root: &str,
    response_timeout: Duration,
    fallback_timeout: Duration,
) -> Result<Vec<PersistedWindowState>, String> {
    let mut socket = connect_pane_websocket(ws_url).await?;
    send_frontend_event(&mut socket, json!({ "kind": "list_windows" })).await?;

    let listed = next_workspace_windows_with_timeout(
        &mut socket,
        project_root,
        "pane list",
        response_timeout,
    )
    .await;
    match listed {
        Ok(windows) => return Ok(windows),
        Err(error)
            if !error.starts_with("pane list: pane_backend_unresponsive")
                && !error.starts_with("pane list: pane_backend_state_missing") =>
        {
            return Err(error);
        }
        Err(_) => {}
    }

    // `gwtd` runs from the installed bundle while the GUI keeps running the
    // build it was started with, so an in-place upgrade leaves the two on
    // different pane protocols until the app restarts. A backend without the
    // lightweight route drops `list_windows` without replying; the full sync
    // request is understood by every version, so falling back to it keeps
    // `pane.list` answering across that window.
    //
    // The fallback waits out the whole response budget first, which is
    // deliberate: a merely stalled backend answers the light route within the
    // budget, so only a backend that truly ignores the request pays the
    // second round and the heavier reply it triggers.
    send_frontend_event(&mut socket, json!({ "kind": "frontend_ready" })).await?;
    next_workspace_windows_with_timeout(&mut socket, project_root, "pane list", fallback_timeout)
        .await
}

async fn read_pane_snapshot(
    ws_url: &str,
    project_root: &str,
    requested_id: &str,
    lines: usize,
) -> Result<String, String> {
    read_pane_snapshot_with_timeout(
        ws_url,
        project_root,
        requested_id,
        lines,
        BACKEND_RESPONSE_TIMEOUT,
    )
    .await
}

async fn read_pane_snapshot_with_timeout(
    ws_url: &str,
    project_root: &str,
    requested_id: &str,
    lines: usize,
    response_timeout: Duration,
) -> Result<String, String> {
    let mut socket = connect_pane_websocket(ws_url).await?;
    send_frontend_event(&mut socket, json!({ "kind": "frontend_ready" })).await?;

    let mut windows = Vec::new();
    let mut snapshots = HashMap::<String, String>::new();
    let mut received = 0usize;
    tokio::time::timeout(response_timeout, async {
        loop {
            let value = next_backend_json_unbounded(&mut socket).await?;
            received += 1;
            if let Some(mut parsed) = parse_workspace_windows(&value, project_root)? {
                windows.append(&mut parsed);
            }
            if let Some((id, snapshot)) = parse_terminal_snapshot(&value)? {
                snapshots.insert(id, snapshot);
            }

            let resolved_id = resolve_window_id(&windows, requested_id).unwrap_or(requested_id);
            if let Some(snapshot) = snapshots.get(resolved_id) {
                return Ok(render_snapshot_lines(snapshot, lines));
            }
            let Some(completion) = parse_pane_sync_completion(&value)? else {
                continue;
            };
            let Some(resolved_id) = resolve_window_id(&windows, requested_id) else {
                let known = windows
                    .iter()
                    .map(|window| window.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(format!(
                    "pane read: unknown pane {requested_id}; known panes: {known}"
                ));
            };
            if completion.empty_window_ids.contains(resolved_id) {
                return Ok(String::new());
            }
            if completion.busy_window_ids.contains(resolved_id) {
                return Err(format!(
                    "pane read: pane_read_busy — pane {resolved_id} is updating its terminal snapshot; retry"
                ));
            }
            if completion.unavailable_window_ids.contains(resolved_id) {
                return Err(format!(
                    "pane read: pane_snapshot_unavailable — pane {resolved_id} has no live or launch-error snapshot"
                ));
            }
            if completion.failed_window_ids.contains(resolved_id) {
                return Err(format!(
                    "pane read: pane_snapshot_failed — pane {resolved_id} snapshot state is poisoned"
                ));
            }
            return Err(format!(
                "pane read: pane_snapshot_unavailable — pane {resolved_id} was absent from the completed sync"
            ));
        }
    })
    .await
    .map_err(|_| {
        if received == 0 {
            pane_backend_silence("pane read", received, response_timeout)
        } else {
            format!(
                "pane read: pane_sync_incomplete — the backend sent {received} message(s) but no snapshot or completion for {requested_id} within {}ms",
                response_timeout.as_millis()
            )
        }
    })?
}

pub(super) fn parse_recovery_bounds(after: &str, before: &str) -> Result<(i64, i64), String> {
    let parse = |value: &str| {
        gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(value)
            .map(|time| time.timestamp())
            .map_err(|_| {
                "pane.recover requires RFC3339 started_after and started_before".to_string()
            })
    };
    let (after, before) = (parse(after)?, parse(before)?);
    if after > before {
        return Err("pane.recover started_after must not exceed started_before".to_string());
    }
    Ok((after, before))
}

#[derive(Debug, serde::Serialize)]
struct PaneRecoveryCandidate {
    window_id: String,
    session_id: String,
    worktree_path: std::path::PathBuf,
    worktree_exists: bool,
    started_at: String,
    child_pid: u32,
    child_started_at: u64,
}

fn plan_pane_recovery(
    windows: &[PersistedWindowState],
    sessions: &[crate::session_inventory::SessionObservation],
    after: i64,
    before: i64,
    caller_session_id: Option<&str>,
) -> Vec<PaneRecoveryCandidate> {
    let mut selected = sessions
        .iter()
        .filter_map(|session| {
            if session.launch_origin != gwt_agent::SessionLaunchOrigin::AutomaticRestore
                || session.restore_source_session_id.is_none()
                || caller_session_id == Some(session.session_id.as_str())
                || sessions
                    .iter()
                    .filter(|other| other.session_id == session.session_id)
                    .count()
                    != 1
                || windows
                    .iter()
                    .filter(|window| window.session_id.as_deref() == Some(&session.session_id))
                    .count()
                    != 1
                || gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(&session.started_at)
                    .ok()
                    .map(|started| started.timestamp())
                    .is_none_or(|started| started < after || started > before)
            {
                return None;
            }
            let window = windows.iter().find(|window| {
                is_agent_pane(window) && window.session_id.as_deref() == Some(&session.session_id)
            })?;
            Some(PaneRecoveryCandidate {
                window_id: window.id.clone(),
                session_id: session.session_id.clone(),
                worktree_path: session.worktree_path.clone(),
                worktree_exists: session.worktree_exists,
                started_at: session.started_at.clone(),
                child_pid: session.child_pid,
                child_started_at: session.child_started_at,
            })
        })
        .collect::<Vec<_>>();
    selected.sort_by(|a, b| {
        (a.worktree_exists, a.child_started_at, &a.session_id).cmp(&(
            b.worktree_exists,
            b.child_started_at,
            &b.session_id,
        ))
    });
    selected
}

async fn recover_panes(
    ws_url: &str,
    project_root: &str,
    started_after: &str,
    started_before: &str,
    apply: bool,
) -> Result<String, String> {
    let (after, before) = parse_recovery_bounds(started_after, started_before)?;
    let windows = request_window_list(ws_url, project_root).await?;
    let inventory = crate::session_inventory::observe_sessions(
        Path::new(project_root),
        &gwt_core::paths::gwt_sessions_dir(),
    );
    let caller = gwt_core::env::var(GWT_SESSION_ID_ENV).ok();
    let candidates = plan_pane_recovery(
        &windows,
        &inventory.sessions,
        after,
        before,
        caller.as_deref(),
    );
    let mut results = Vec::new();
    if apply {
        for candidate in &candidates {
            let result = close_restored_pane(ws_url, project_root, candidate).await;
            results.push(match result {
                Ok(detail) => json!({"window_id": candidate.window_id, "session_id": candidate.session_id, "closed": true, "detail": detail.trim()}),
                Err(reason) => json!({"window_id": candidate.window_id, "session_id": candidate.session_id, "closed": false, "reason": reason}),
            });
        }
    }
    Ok(format!(
        "{}\n",
        json!({
            "apply": apply, "started_after": started_after, "started_before": started_before,
            "selected_count": candidates.len(), "candidates": candidates, "results": results,
            "observation_complete": inventory.uncertainties.is_empty(),
            "uncertainties": inventory.uncertainties,
        })
    ))
}

async fn close_restored_pane(
    ws_url: &str,
    project_root: &str,
    candidate: &PaneRecoveryCandidate,
) -> Result<String, String> {
    let mut socket = connect_pane_websocket(ws_url).await?;
    send_frontend_event(&mut socket, json!({"kind": "frontend_ready"})).await?;
    let windows = next_workspace_windows(&mut socket, project_root, "pane recover").await?;
    if !windows.iter().any(|window| {
        window.id == candidate.window_id
            && window.session_id.as_deref() == Some(&candidate.session_id)
    }) {
        return Err("pane recover: target Session changed or left the project".to_string());
    }
    // The backend repeats this identity/provenance check on its event loop,
    // atomically with teardown, so a reused window ID cannot close a new launch.
    send_frontend_event(
        &mut socket,
        json!({
            "kind": "recover_restored_window", "id": candidate.window_id,
            "session_id": candidate.session_id,
            "child_pid": candidate.child_pid, "child_started_at": candidate.child_started_at,
        }),
    )
    .await?;
    let reply =
        wait_for_pane_close_result(&mut socket, &candidate.window_id, BACKEND_RESPONSE_TIMEOUT)
            .await?
            .ok_or_else(|| "pane recover: no matching backend close result".to_string())?;
    pane_close_verdict(&candidate.window_id, reply)
}

async fn close_pane(
    ws_url: &str,
    project_root: &str,
    requested_id: &str,
) -> Result<String, String> {
    let windows = request_window_list(ws_url, project_root).await?;
    let Some(resolved_id) = resolve_window_id(&windows, requested_id).map(str::to_string) else {
        return Err(format!("pane close: unknown pane {requested_id}"));
    };

    let mut socket = connect_pane_websocket(ws_url).await?;
    send_frontend_event(&mut socket, json!({ "kind": "frontend_ready" })).await?;
    let scoped_windows = next_workspace_windows(&mut socket, project_root, "pane close").await?;
    if resolve_window_id(&scoped_windows, &resolved_id) != Some(resolved_id.as_str()) {
        return Err(format!(
            "pane close: pane {requested_id} left the authenticated project scope"
        ));
    }
    let ambient_session_id = gwt_core::env::var(GWT_SESSION_ID_ENV).ok();
    let ambient_session_id = ambient_session_id
        .as_deref()
        .map(str::trim)
        .filter(|session_id| !session_id.is_empty());
    let closes_calling_session = ambient_session_id.is_some_and(|session_id| {
        scoped_windows.iter().any(|window| {
            window.id == resolved_id && window.session_id.as_deref() == Some(session_id)
        })
    });
    // Issue #4633 AC-4: read before the close, while the pane's session and
    // its lease are both still there to be matched.
    let lease_note = scoped_windows
        .iter()
        .find(|window| window.id == resolved_id)
        .and_then(|window| window.session_id.as_deref())
        .and_then(|session_id| {
            let path = gwt_core::paths::gwt_sessions_dir().join(format!("{session_id}.toml"));
            gwt_agent::Session::load(&path).ok()
        })
        .and_then(|session| {
            crate::cli::verification_lease::closing_pane_lease_note(&session.worktree_path)
        })
        .unwrap_or_default();
    let close_request_id = closes_calling_session.then(|| uuid::Uuid::new_v4().to_string());
    let close_event = match &close_request_id {
        Some(request_id) => {
            json!({ "kind": "close_window", "id": resolved_id, "request_id": request_id })
        }
        None => json!({ "kind": "close_window", "id": resolved_id }),
    };
    send_frontend_event(&mut socket, close_event).await?;
    if let Some(request_id) = close_request_id.as_deref() {
        wait_for_pane_close_acceptance(
            &mut socket,
            request_id,
            &resolved_id,
            // Allow the host's two-second acceptance wait and terminal frame
            // send to finish before the CLI applies its own fallback deadline.
            Duration::from_secs(5),
        )
        .await?;
        return Ok(format!("close requested {requested_id}\n{lease_note}"));
    }

    // The backend reports a peer close only after its captured process tree
    // exits. A workspace snapshot can arrive earlier and is not exit proof.
    if let Some(reply) =
        wait_for_pane_close_result(&mut socket, &resolved_id, PANE_CLOSE_RESULT_DEADLINE).await?
    {
        return pane_close_verdict(requested_id, reply).map(|closed| closed + &lease_note);
    }
    Err(format!(
        "pane close: process-tree exit of {requested_id} was not confirmed by the backend; \
         the close may still be pending"
    ))
}

struct PaneCloseReply {
    ok: bool,
    reason: Option<String>,
    husk_removed: bool,
}

/// Wait up to `deadline_after` for the `pane_close_result` frame that matches
/// `window_id`, skipping unrelated broadcasts. `Ok(None)` means the deadline
/// elapsed without process-exit confirmation; socket failures stay hard errors.
async fn wait_for_pane_close_result(
    socket: &mut PaneWebSocket,
    window_id: &str,
    deadline_after: Duration,
) -> Result<Option<PaneCloseReply>, String> {
    let deadline = tokio::time::Instant::now() + deadline_after;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Ok(None);
        }
        let value = match tokio::time::timeout(remaining, next_backend_json_unbounded(socket)).await
        {
            Err(_) => return Ok(None),
            Ok(Err(error)) => return Err(error),
            Ok(Ok(value)) => value,
        };
        let result_kind = value.get("kind").and_then(Value::as_str);
        if matches!(result_kind, Some("pane_close_result" | "pane_husk_removed"))
            && value.get("window_id").and_then(Value::as_str) == Some(window_id)
        {
            return Ok(Some(PaneCloseReply {
                ok: value.get("ok").and_then(Value::as_bool).unwrap_or(false),
                husk_removed: result_kind == Some("pane_husk_removed"),
                reason: value
                    .get("reason")
                    .and_then(Value::as_str)
                    .map(str::to_string),
            }));
        }
    }
}

fn pane_close_verdict(requested_id: &str, reply: PaneCloseReply) -> Result<String, String> {
    if reply.husk_removed {
        return Ok(format!(
            "removed stopped pane view {requested_id} (process-tree exit unconfirmed)\n"
        ));
    }
    if reply.ok {
        return Ok(format!("closed {requested_id}\n"));
    }
    Err(match reply.reason {
        Some(reason) => format!("pane close: backend refused to close {requested_id}: {reason}"),
        None => format!("pane close: backend reported the close of {requested_id} failed"),
    })
}

async fn connect_pane_websocket(ws_url: &str) -> Result<PaneWebSocket, String> {
    connect_pane_websocket_typed(ws_url)
        .await
        .map_err(|error| error.to_string())
}

async fn connect_pane_websocket_typed(ws_url: &str) -> Result<PaneWebSocket, PaneRequestError> {
    let request = pane_websocket_request(ws_url).map_err(PaneRequestError::Operation)?;
    connect_async(request)
        .await
        .map(|(socket, _)| socket)
        .map_err(|err| {
            PaneRequestError::from_websocket_error(pane_connect_error(ws_url, &err), &err)
        })
}

/// Issue #3667 AC-5: name the two very different conditions behind a failed
/// pane WebSocket handshake. HTTP 409 means the instance is reachable but
/// still refuses a settled session's observation at connect (a backend from
/// before the #3667 fix); everything else reads as the backend being
/// unreachable or rejecting the capability.
fn pane_connect_error(ws_url: &str, error: &WebSocketError) -> String {
    match error {
        WebSocketError::Http(response) if response.status().as_u16() == 409 => format!(
            "pane websocket connect was refused ({ws_url}): HTTP 409 Conflict — the gwt \
             instance is reachable but refuses this settled session's pane observation at \
             connect (behavior fixed by #3667). Restart that gwt instance on an updated \
             build, or relaunch this Session."
        ),
        _ => format!("pane websocket connect failed ({ws_url}): {error}"),
    }
}

/// Issue #3667 AC-3: a close frame during a pane operation is a refusal with
/// a server-provided reason, not an unsupported message. The stale-binding
/// reason additionally spells out that only mutation is refused for a settled
/// session.
fn pane_socket_closed_error(frame: Option<&CloseFrame>) -> String {
    match frame {
        Some(frame) if frame.reason == "execution binding is no longer current" => format!(
            "pane operation was refused by the gwt instance: {} — this session's execution \
             is settled, so pane mutation (close/send/name) is refused while pane observation \
             (list/read) remains available",
            frame.reason
        ),
        Some(frame) => format!(
            "pane websocket was closed by the gwt instance: {} (close code {})",
            frame.reason,
            u16::from(frame.code)
        ),
        None => "pane websocket was closed by the gwt instance without a reason".to_string(),
    }
}

fn pane_websocket_request(
    ws_url: &str,
) -> Result<tokio_tungstenite::tungstenite::http::Request<()>, String> {
    let mut request = ws_url
        .into_client_request()
        .map_err(|_| "invalid pane WebSocket URL".to_string())?;
    if !matches!(request.uri().scheme_str(), Some("ws" | "wss")) || request.uri().query().is_some()
    {
        return Err("pane WebSocket URL must use ws/wss without a query".to_string());
    }
    if request.uri().path() != "/internal/pane-ws" {
        return Err("pane WebSocket URL must use the exact /internal/pane-ws path".to_string());
    }

    let token = gwt_core::env::var(gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV)
        .ok()
        .map(|token| token.trim().to_string())
        .filter(|token| !token.is_empty())
        .ok_or_else(|| {
            format!(
                "{} is not set; relaunch the Session from gwt before using pane.*",
                gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV
            )
        })?;
    let bearer = HeaderValue::from_str(&format!("Bearer {token}"))
        .map_err(|_| "invalid pane capability token".to_string())?;
    request.headers_mut().insert(AUTHORIZATION, bearer);
    Ok(request)
}

async fn send_frontend_event(socket: &mut PaneWebSocket, payload: Value) -> Result<(), String> {
    send_frontend_event_typed(socket, payload)
        .await
        .map_err(|error| error.to_string())
}

async fn send_frontend_event_typed(
    socket: &mut PaneWebSocket,
    payload: Value,
) -> Result<(), PaneRequestError> {
    socket
        .send(Message::Text(payload.to_string().into()))
        .await
        .map_err(|err| {
            PaneRequestError::from_websocket_error(
                format!("pane websocket send failed: {err}"),
                &err,
            )
        })
}

async fn next_backend_json(socket: &mut PaneWebSocket) -> Result<Value, String> {
    next_backend_json_with_timeout(socket, BACKEND_RESPONSE_TIMEOUT).await
}

async fn next_backend_json_with_timeout(
    socket: &mut PaneWebSocket,
    response_timeout: Duration,
) -> Result<Value, String> {
    tokio::time::timeout(response_timeout, next_backend_json_unbounded(socket))
        .await
        .map_err(|_| "pane websocket timed out waiting for backend response".to_string())?
}

async fn next_backend_json_unbounded(socket: &mut PaneWebSocket) -> Result<Value, String> {
    next_backend_json_unbounded_typed(socket)
        .await
        .map_err(|error| error.to_string())
}

async fn next_backend_json_unbounded_typed(
    socket: &mut PaneWebSocket,
) -> Result<Value, PaneRequestError> {
    let message = socket
        .next()
        .await
        .ok_or_else(|| {
            PaneRequestError::Network("pane websocket closed before backend response".to_string())
        })?
        .map_err(|err| {
            PaneRequestError::from_websocket_error(
                format!("pane websocket receive failed: {err}"),
                &err,
            )
        })?;

    match message {
        Message::Text(text) => serde_json::from_str(text.as_ref()).map_err(|err| {
            PaneRequestError::Operation(format!("pane backend returned invalid JSON: {err}"))
        }),
        Message::Binary(bytes) => serde_json::from_slice(&bytes).map_err(|err| {
            PaneRequestError::Operation(format!("pane backend returned invalid JSON: {err}"))
        }),
        Message::Close(frame) => {
            let message = pane_socket_closed_error(frame.as_ref());
            Err(
                if frame.as_ref().is_some_and(|frame| {
                    frame.code == CloseCode::Policy && !frame.reason.is_empty()
                }) {
                    PaneRequestError::Operation(message)
                } else {
                    PaneRequestError::Network(message)
                },
            )
        }
        other => Err(PaneRequestError::Operation(format!(
            "pane backend returned unsupported websocket message: {other:?}"
        ))),
    }
}

async fn wait_for_pm_message_send_result(
    socket: &mut PaneWebSocket,
    expected_operation_id: &str,
    expected_window_id: &str,
    deadline_after: Duration,
) -> Result<PmMessageSendReply, String> {
    tokio::time::timeout(deadline_after, async {
        loop {
            let value = next_backend_json_unbounded(socket).await?;
            if let Some(reply) =
                parse_pm_message_send_result(&value, expected_operation_id, expected_window_id)?
            {
                return Ok::<PmMessageSendReply, String>(reply);
            }
        }
    })
    .await
    .map_err(|_| "pm.message.send timed out waiting for its terminal result".to_string())?
}

async fn next_workspace_windows(
    socket: &mut PaneWebSocket,
    project_root: &str,
    context: &str,
) -> Result<Vec<PersistedWindowState>, String> {
    next_workspace_windows_with_timeout(socket, project_root, context, BACKEND_RESPONSE_TIMEOUT)
        .await
}

/// Issue #3606 AC-3: `response_timeout` is one absolute budget for reaching the
/// project's `workspace_state`, not a per-message one.
///
/// A backend that streams unrelated frames must not be able to hold the caller
/// past the budget it was given (32 messages × 15s was over seven minutes), and
/// a saturated backend has to produce a diagnosis in bounded time.
async fn next_workspace_windows_with_timeout(
    socket: &mut PaneWebSocket,
    project_root: &str,
    context: &str,
    response_timeout: Duration,
) -> Result<Vec<PersistedWindowState>, String> {
    let deadline = tokio::time::Instant::now() + response_timeout;
    let mut received = 0usize;
    loop {
        let Some(remaining) = deadline
            .checked_duration_since(tokio::time::Instant::now())
            .filter(|remaining| !remaining.is_zero())
        else {
            return Err(pane_backend_silence(context, received, response_timeout));
        };
        let value = match tokio::time::timeout(remaining, next_backend_json_unbounded(socket)).await
        {
            Ok(value) => value?,
            Err(_) => return Err(pane_backend_silence(context, received, response_timeout)),
        };
        received += 1;
        if let Some(windows) = parse_workspace_windows(&value, project_root)? {
            return Ok(windows);
        }
    }
}

/// Issue #3606 AC-3: name the condition instead of reporting that the caller
/// gave up.
///
/// "timed out waiting for backend response" tells an operator nothing they can
/// act on — the instance may be dead, saturated, or simply serving a different
/// project. These two conditions have different next moves, so they get
/// different stable codes.
fn pane_backend_silence(context: &str, received: usize, budget: Duration) -> String {
    let budget = format!("{}ms", budget.as_millis());
    if received == 0 {
        format!(
            "{context}: pane_backend_unresponsive — connected to the gwt instance behind this pane \
             WebSocket, but it sent nothing within {budget}. Pane replies come from the GUI event \
             loop, so a single long dispatch holds them. This may be a temporary GUI stall; \
             replies resume when the dispatch finishes. Nothing was changed. Wait 2.5 seconds \
             and retry; if the silence persists, check the gwt log for \
             `gwt.frontend.timing` \"blocked the GUI event loop\" warnings at this time."
        )
    } else {
        format!(
            "{context}: pane_backend_state_missing — the gwt instance sent {received} message(s) \
             in {budget} but no workspace_state for this project. The connection is healthy, so \
             this instance is serving a different project; check which instance owns this worktree."
        )
    }
}

/// Read the project projection from the same authenticated connection used
/// for the PM mutation. When no explicit root is supplied, the server-side
/// capability projection is authoritative and no ambient cwd/env path is
/// consulted.
async fn next_pm_workspace_windows(
    socket: &mut PaneWebSocket,
    project_root: Option<&str>,
) -> Result<Vec<PersistedWindowState>, String> {
    for _ in 0..32 {
        let value = next_backend_json(socket).await?;
        if value.get("kind").and_then(Value::as_str) != Some("workspace_state") {
            continue;
        }
        let tabs = value
            .get("workspace")
            .and_then(|workspace| workspace.get("tabs"))
            .and_then(Value::as_array)
            .ok_or_else(|| "pm.message.send: workspace_state missing tabs".to_string())?;
        let scope_key = |root: &str| {
            gwt_core::paths::project_scope_hash(Path::new(root))
                .as_str()
                .to_string()
        };
        let mut matched = project_root.is_none();
        let mut windows = Vec::new();
        for tab in tabs {
            let tab_root = tab.get("project_root").and_then(Value::as_str);
            let authorized = match (project_root, tab_root) {
                (None, _) => true,
                (Some(requested), Some(root)) => tab_owns_caller(root, requested, &scope_key),
                (Some(_), None) => false,
            };
            if !authorized {
                continue;
            }
            matched = true;
            let Some(tab_windows) = tab
                .get("workspace")
                .and_then(|workspace| workspace.get("windows"))
            else {
                continue;
            };
            let mut parsed = parse_wire_windows(tab_windows, tab_root).map_err(|error| {
                format!("pm.message.send: invalid workspace projection: {error}")
            })?;
            windows.append(&mut parsed);
        }
        if !matched {
            return Err("pm.message.send failed: explicit project_root is outside the authenticated project scope".to_string());
        }
        return Ok(windows);
    }
    Err("pm.message.send: backend did not return workspace_state".to_string())
}

fn parse_send_args(args: &[String]) -> Result<(Option<String>, String), CliParseError> {
    match args {
        [flag, text] if flag == "--text" => Ok((None, text.clone())),
        [id, flag, text] if flag == "--text" => Ok((Some(id.clone()), text.clone())),
        _ => Err(CliParseError::Usage),
    }
}

/// SPEC-3050 FR-002: the send target is always the caller's own pane. An
/// explicit pane id is accepted only when it resolves to the window bound to
/// the caller's `GWT_SESSION_ID`; everything else is rejected client-side
/// (the server re-checks by resolving the session id itself).
fn resolve_send_target(
    windows: &[PersistedWindowState],
    requested_id: Option<&str>,
    session_id: &str,
) -> Result<String, String> {
    let own = windows
        .iter()
        .find(|window| window.session_id.as_deref() == Some(session_id));
    match requested_id {
        Some(requested) => {
            let Some(resolved) = resolve_window_id(windows, requested) else {
                return Err(format!("pane send: unknown pane {requested}"));
            };
            match own {
                Some(own_window) if own_window.id == resolved => Ok(resolved.to_string()),
                _ => Err(format!(
                    "pane send: pane {requested} is not bound to this session (self-only injection)"
                )),
            }
        }
        None => own.map(|window| window.id.clone()).ok_or_else(|| {
            format!("pane send: no pane is bound to session {session_id} (self-only injection)")
        }),
    }
}

#[derive(Debug, PartialEq, Eq)]
struct PaneSendReply {
    ok: bool,
    window_id: Option<String>,
    error: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
struct PmMessageSendReply {
    status: String,
    reason: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
struct SchedulerScanReply {
    accepted: bool,
    reason: Option<String>,
}

fn parse_pane_close_acceptance(
    value: &Value,
    expected_request_id: &str,
    expected_window_id: &str,
) -> Result<bool, String> {
    if value.get("kind").and_then(Value::as_str) == Some("pane_close_result")
        && value.get("window_id").and_then(Value::as_str) == Some(expected_window_id)
        && value.get("ok").and_then(Value::as_bool) == Some(false)
    {
        return Err(value
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("backend refused the correlated self-close")
            .to_string());
    }
    if value.get("kind").and_then(Value::as_str) != Some("pane_close_accepted") {
        return Ok(false);
    }
    let request_id = value
        .get("request_id")
        .and_then(Value::as_str)
        .ok_or_else(|| "pane_close_accepted missing request_id".to_string())?;
    let window_id = value
        .get("window_id")
        .and_then(Value::as_str)
        .ok_or_else(|| "pane_close_accepted missing window_id".to_string())?;
    Ok(request_id == expected_request_id && window_id == expected_window_id)
}

async fn wait_for_pane_close_acceptance(
    socket: &mut PaneWebSocket,
    expected_request_id: &str,
    expected_window_id: &str,
    deadline_after: Duration,
) -> Result<(), String> {
    tokio::time::timeout(deadline_after, async {
        loop {
            let value = next_backend_json(socket).await?;
            if parse_pane_close_acceptance(&value, expected_request_id, expected_window_id)? {
                return Ok::<(), String>(());
            }
        }
    })
    .await
    .map_err(|_| "pane close: backend timed out before matching pane_close_accepted".to_string())?
}

fn parse_pane_send_result(value: &Value) -> Result<Option<PaneSendReply>, String> {
    if value.get("kind").and_then(Value::as_str) != Some("pane_send_result") {
        return Ok(None);
    }
    let ok = value
        .get("ok")
        .and_then(Value::as_bool)
        .ok_or_else(|| "pane_send_result missing ok".to_string())?;
    let window_id = value
        .get("window_id")
        .and_then(Value::as_str)
        .map(str::to_string);
    let error = value
        .get("error")
        .and_then(Value::as_str)
        .map(str::to_string);
    Ok(Some(PaneSendReply {
        ok,
        window_id,
        error,
    }))
}

fn parse_pm_message_send_result(
    value: &Value,
    expected_operation_id: &str,
    expected_window_id: &str,
) -> Result<Option<PmMessageSendReply>, String> {
    if value.get("kind").and_then(Value::as_str) != Some("pm_message_send_result") {
        return Ok(None);
    }
    if value.get("operation_id").and_then(Value::as_str) != Some(expected_operation_id)
        || value.get("window_id").and_then(Value::as_str) != Some(expected_window_id)
    {
        return Ok(None);
    }
    let status = value
        .get("status")
        .and_then(Value::as_str)
        .ok_or_else(|| "pm_message_send_result missing status".to_string())?
        .to_string();
    let reason = value
        .get("reason")
        .and_then(Value::as_str)
        .map(str::to_string);
    Ok(Some(PmMessageSendReply { status, reason }))
}

fn parse_scheduler_scan_result(value: &Value) -> Result<Option<SchedulerScanReply>, String> {
    if value.get("kind").and_then(Value::as_str) != Some("issue_monitor_scan_request_result") {
        return Ok(None);
    }
    let accepted = value
        .get("accepted")
        .and_then(Value::as_bool)
        .ok_or_else(|| "issue_monitor_scan_request_result missing accepted".to_string())?;
    let reason = value
        .get("reason")
        .and_then(Value::as_str)
        .map(str::to_string);
    Ok(Some(SchedulerScanReply { accepted, reason }))
}

/// The injected text must end with a submit key so the runtime actually
/// queues the line instead of leaving it in the composer.
fn ensure_trailing_submit(text: &str) -> String {
    if text.ends_with('\r') || text.ends_with('\n') {
        text.to_string()
    } else {
        format!("{text}\r")
    }
}

fn parse_lines(args: &[String]) -> Result<usize, CliParseError> {
    if args.is_empty() {
        return Ok(DEFAULT_READ_LINES);
    }
    if args.len() != 2 || args[0] != "--lines" {
        return Err(CliParseError::Usage);
    }
    args[1]
        .parse()
        .map_err(|_| CliParseError::InvalidNumber(args[1].clone()))
}

fn ensure_no_args(args: &[String]) -> Result<(), CliParseError> {
    if args.is_empty() {
        Ok(())
    } else {
        Err(CliParseError::Usage)
    }
}

fn pane_websocket_url_from_env() -> Result<String, String> {
    let url = gwt_core::env::var(GWT_PANE_WS_URL_ENV)
        .ok()
        .map(|url| url.trim().to_string())
        .filter(|url| !url.is_empty())
        .ok_or_else(|| crate::cli::error_mapping::missing_session("pane.*", GWT_PANE_WS_URL_ENV))?;
    validate_pane_endpoint_home_scope(&url)?;
    Ok(url)
}

fn validate_pane_endpoint_home_scope(url: &str) -> Result<(), String> {
    let endpoint = reqwest::Url::parse(url)
        .map_err(|error| format!("{GWT_PANE_WS_URL_ENV} is invalid: {error}"))?;
    let host = endpoint
        .host_str()
        .ok_or_else(|| format!("{GWT_PANE_WS_URL_ENV} is missing a host"))?;
    if is_reserved_container_bridge(host) {
        return Ok(());
    }
    let normalized_host = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host);
    if !is_loopback_host(normalized_host) {
        return Err(format!(
            "{GWT_PANE_WS_URL_ENV} uses unsupported host '{host}'; relaunch the Session from gwt"
        ));
    }

    let runtime_path = gwt_core::env::var_os(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV)
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from)
        .ok_or_else(|| {
            format!(
                "{} is not set; relaunch the Session from gwt before using pane.*",
                gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV
            )
        })?;
    let canonical_runtime_path = dunce::canonicalize(&runtime_path).map_err(|error| {
        format!(
            "pane launch runtime path {} is unavailable: {error}; relaunch the Session from gwt",
            runtime_path.display()
        )
    })?;
    let malformed_runtime_error = || {
        format!(
            "pane launch runtime path {} is malformed; relaunch the Session from gwt",
            runtime_path.display()
        )
    };
    if !std::fs::metadata(&canonical_runtime_path)
        .map_err(|error| {
            format!(
                "pane launch runtime path {} is unavailable: {error}; relaunch the Session from gwt",
                runtime_path.display()
            )
        })?
        .is_file()
    {
        return Err(malformed_runtime_error());
    }
    let runtime_sessions =
        pane_runtime_sessions_dir(&canonical_runtime_path).ok_or_else(malformed_runtime_error)?;
    let expected_sessions = gwt_core::paths::gwt_sessions_dir();
    if !same_pane_scope_path(runtime_sessions, &expected_sessions) {
        return Err(format!(
            "pane endpoint belongs to a different GWT home (launch sessions: {}; current sessions: {}); relaunch the Session from the current gwt instance",
            runtime_sessions.display(),
            expected_sessions.display()
        ));
    }
    Ok(())
}

fn pane_runtime_sessions_dir(runtime_path: &Path) -> Option<&Path> {
    let file_name = runtime_path.file_name()?.to_str()?;
    let session_id = file_name.strip_suffix(".json")?;
    gwt_agent::validate_session_id_path_component(session_id).ok()?;

    let pid_dir = runtime_path.parent()?;
    pid_dir.file_name()?.to_str()?.parse::<u32>().ok()?;
    let runtime_dir = pid_dir.parent()?;
    if runtime_dir.file_name()?.to_str()? != "runtime" {
        return None;
    }
    runtime_dir.parent()
}

fn is_reserved_container_bridge(host: &str) -> bool {
    host.eq_ignore_ascii_case("host.docker.internal")
        || host.eq_ignore_ascii_case("host.containers.internal")
}

fn is_loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback())
}

fn same_pane_scope_path(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }
    match (dunce::canonicalize(left), dunce::canonicalize(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

fn project_root_for_pane(default: &Path) -> String {
    gwt_core::env::var(PROJECT_ROOT_ENV)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| default.to_string_lossy().into_owned())
}

fn parse_workspace_windows(
    value: &Value,
    project_root: &str,
) -> Result<Option<Vec<PersistedWindowState>>, String> {
    parse_workspace_windows_scoped(value, project_root, |root| {
        gwt_core::paths::project_scope_hash(Path::new(root))
            .as_str()
            .to_string()
    })
}

/// Whether `tab_root` is the project that owns the caller sitting at
/// `caller_root`.
///
/// Every launch sets `GWT_PROJECT_ROOT` to the agent's working dir, so a
/// caller's root is always a worktree and never equals a tab's project root.
/// Path equality alone therefore never matched for anyone, and the no-match
/// fallback in [`parse_workspace_windows_scoped`] handed back every window
/// from every open project.
///
/// Ownership has three shapes because gwt materializes worktrees in three
/// places: inside the project container (`work/`, `.intake*`), outside it
/// under `~/.gwt/projects/` (the resident PM), and — when the project root is
/// itself a git repo — anywhere that shares its repo identity.
fn tab_owns_caller(tab_root: &str, caller_root: &str, scope_key: &impl Fn(&str) -> String) -> bool {
    if tab_root == caller_root {
        return true;
    }
    let tab_path = Path::new(tab_root);
    if Path::new(caller_root).starts_with(tab_path) {
        return true;
    }
    if crate::pm_registry::pm_worktree_path_for_repo_path(tab_path) == Path::new(caller_root) {
        return true;
    }
    scope_key(tab_root) == scope_key(caller_root)
}

/// Select the windows the caller is allowed to see, scoped to the project that
/// owns it. `scope_key` maps a path to its repo identity; it is injected so the
/// selection stays testable without real repositories.
fn parse_workspace_windows_scoped(
    value: &Value,
    project_root: &str,
    scope_key: impl Fn(&str) -> String,
) -> Result<Option<Vec<PersistedWindowState>>, String> {
    if value.get("kind").and_then(Value::as_str) != Some("workspace_state") {
        return Ok(None);
    }
    let tabs = value
        .get("workspace")
        .and_then(|workspace| workspace.get("tabs"))
        .and_then(Value::as_array)
        .ok_or_else(|| "invalid pane inventory: workspace_state missing tabs".to_string())?;
    let owns_caller = |tab: &&Value| {
        tab.get("project_root")
            .and_then(Value::as_str)
            .is_some_and(|root| tab_owns_caller(root, project_root, &scope_key))
    };
    let matching_tabs: Vec<_> = tabs.iter().filter(owns_caller).collect();
    let selected_tabs: Vec<_> = if matching_tabs.is_empty() {
        tabs.iter().collect()
    } else {
        matching_tabs
    };
    let mut windows = Vec::new();
    for tab in selected_tabs {
        let tab_windows = tab
            .get("workspace")
            .and_then(|workspace| workspace.get("windows"))
            .ok_or_else(|| "invalid pane inventory: tab missing windows".to_string())?;
        windows.extend(
            parse_wire_windows(tab_windows, tab.get("project_root").and_then(Value::as_str))
                .map_err(|error| format!("invalid pane inventory: {error}"))?,
        );
    }
    Ok(Some(windows))
}

fn parse_terminal_snapshot(value: &Value) -> Result<Option<(String, String)>, String> {
    if value.get("kind").and_then(Value::as_str) != Some("terminal_snapshot") {
        return Ok(None);
    }
    let id = value
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| "terminal_snapshot missing id".to_string())?
        .to_string();
    let data = value
        .get("data_base64")
        .and_then(Value::as_str)
        .ok_or_else(|| "terminal_snapshot missing data_base64".to_string())?;
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|err| format!("terminal_snapshot base64 decode failed: {err}"))?;
    let text = String::from_utf8_lossy(&decoded).to_string();
    Ok(Some((id, text)))
}

#[derive(Debug)]
struct PaneSyncCompletion {
    empty_window_ids: HashSet<String>,
    busy_window_ids: HashSet<String>,
    unavailable_window_ids: HashSet<String>,
    failed_window_ids: HashSet<String>,
}

fn parse_pane_sync_completion(value: &Value) -> Result<Option<PaneSyncCompletion>, String> {
    if value.get("kind").and_then(Value::as_str) != Some("pane_sync_complete") {
        return Ok(None);
    }
    let parse_ids = |field: &str| -> Result<HashSet<String>, String> {
        let values = value
            .get(field)
            .and_then(Value::as_array)
            .ok_or_else(|| format!("pane_sync_complete missing {field}"))?;
        let mut ids = HashSet::with_capacity(values.len());
        for value in values {
            let id = value
                .as_str()
                .ok_or_else(|| format!("pane_sync_complete {field} contains a non-string id"))?;
            if !ids.insert(id.to_string()) {
                return Err(format!(
                    "pane_sync_complete {field} contains duplicate id {id}"
                ));
            }
        }
        Ok(ids)
    };
    let completion = PaneSyncCompletion {
        empty_window_ids: parse_ids("empty_window_ids")?,
        busy_window_ids: parse_ids("busy_window_ids")?,
        unavailable_window_ids: parse_ids("unavailable_window_ids")?,
        failed_window_ids: parse_ids("failed_window_ids")?,
    };
    let outcomes = [
        ("empty_window_ids", &completion.empty_window_ids),
        ("busy_window_ids", &completion.busy_window_ids),
        ("unavailable_window_ids", &completion.unavailable_window_ids),
        ("failed_window_ids", &completion.failed_window_ids),
    ];
    for (left_index, (left_name, left_ids)) in outcomes.iter().enumerate() {
        for (right_name, right_ids) in outcomes.iter().skip(left_index + 1) {
            if let Some(id) = left_ids.intersection(right_ids).min() {
                return Err(format!(
                    "pane_sync_complete contains conflicting outcomes for {id}: {left_name} and {right_name}"
                ));
            }
        }
    }
    Ok(Some(completion))
}

fn render_snapshot_lines(snapshot: &str, lines: usize) -> String {
    let mut selected = snapshot.lines().rev().take(lines).collect::<Vec<_>>();
    selected.reverse();
    let mut out = selected.join("\n");
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Restore runtime hints and durable Session roles without changing disk restoration.
fn parse_wire_windows(
    value: &Value,
    project_root: Option<&str>,
) -> Result<Vec<PersistedWindowState>, serde_json::Error> {
    let mut windows: Vec<PersistedWindowState> = serde_json::from_value(value.clone())?;
    for (window, raw) in windows
        .iter_mut()
        .zip(value.as_array().into_iter().flatten())
    {
        window.is_pm = raw.get("is_pm").and_then(Value::as_bool).unwrap_or(false);
        if !window.is_pm {
            if let Some(session_id) = window.session_id.as_deref() {
                let path = gwt_core::paths::gwt_sessions_dir().join(format!("{session_id}.toml"));
                if let Ok(session) = gwt_agent::Session::load(&path) {
                    if session.id == session_id {
                        window.is_pm = crate::pm_registry::pane_is_pm(
                            project_root
                                .map(Path::new)
                                .unwrap_or(&session.worktree_path),
                            Some(&session.worktree_path),
                            Some(session_id),
                        );
                    }
                }
            }
        }
    }
    Ok(windows)
}

pub(crate) fn render_pane_list(windows: &[PersistedWindowState]) -> String {
    render_pane_list_with_sessions(windows, &gwt_core::paths::gwt_sessions_dir())
}

fn render_pane_list_with_sessions(windows: &[PersistedWindowState], sessions_dir: &Path) -> String {
    let panes = windows.iter().filter(|window| is_agent_pane(window));
    let mut out = String::new();
    for window in panes {
        let current_title = window
            .dynamic_title
            .as_deref()
            .or(window.purpose_title.as_deref())
            .unwrap_or(&window.title);
        let assigned_name = window.agent_name.as_deref().filter(|_| !window.is_pm);
        let title = assigned_name.map_or_else(
            || current_title.to_string(),
            |name| {
                if current_title.is_empty() {
                    name.to_string()
                } else {
                    format!("{name} — {current_title}")
                }
            },
        );
        out.push_str(&format!(
            "{}\t{}\t{}\t{}",
            window.id,
            status_label(window.status),
            window
                .agent_id
                .as_deref()
                .unwrap_or_else(|| preset_label(window.preset)),
            title
        ));
        let mut review_dispatch = false;
        if let Some(session) = window.session_id.as_deref().and_then(|id| {
            gwt_agent::Session::load(&sessions_dir.join(format!("{id}.toml")))
                .ok()
                .filter(|session| session.id == id)
        }) {
            review_dispatch = session.review_dispatch;
            let origin = serde_json::to_value(session.launch_origin)
                .ok()
                .and_then(|value| value.as_str().map(str::to_string))
                .unwrap_or_else(|| "unknown".to_string());
            out.push_str(&format!(
                "\torigin={origin}\tsession_created_at={}\tworktree={}\tsource_session={}",
                session.created_at.to_rfc3339(),
                session.worktree_path.display(),
                session
                    .restore_source_session_id
                    .as_deref()
                    .unwrap_or("none")
            ));
        } else {
            out.push_str("\torigin=unknown");
        }
        if let Some(name) = assigned_name {
            out.push_str(&format!("\tagent_name={name}"));
        }
        out.push_str(if window.is_pm {
            "\trole=pm\n"
        } else if review_dispatch {
            "\trole=review_agent\n"
        } else {
            "\trole=implementation_agent\n"
        });
    }
    if out.is_empty() {
        out.push_str("no active agent panes\n");
    }
    out
}

fn is_agent_pane(window: &PersistedWindowState) -> bool {
    window.agent_id.is_some()
        || matches!(
            window.preset,
            WindowPreset::Agent | WindowPreset::Claude | WindowPreset::Codex
        )
}

fn resolve_window_id<'a>(
    windows: &'a [PersistedWindowState],
    requested_id: &str,
) -> Option<&'a str> {
    windows
        .iter()
        .find(|window| window.id == requested_id)
        .or_else(|| {
            windows
                .iter()
                .find(|window| window.id.ends_with(&format!("::{requested_id}")))
        })
        .map(|window| window.id.as_str())
}

fn resolve_pm_send_target<'a>(
    windows: &'a [PersistedWindowState],
    requested_id: &str,
) -> Result<&'a PersistedWindowState, String> {
    let window = if let Some(exact) = windows.iter().find(|window| window.id == requested_id) {
        exact
    } else {
        let mut suffix_matches = windows
            .iter()
            .filter(|window| window.id.ends_with(&format!("::{requested_id}")));
        let Some(candidate) = suffix_matches.next() else {
            return Err(PM_TARGET_REFUSAL.to_string());
        };
        if suffix_matches.next().is_some() {
            return Err(PM_TARGET_REFUSAL.to_string());
        }
        candidate
    };
    let receives =
        crate::pm_registry::window_receives_pm_messages(window.preset, window.agent_id.as_deref());
    let live_status = matches!(
        window.status,
        WindowState::Running | WindowState::Idle | WindowState::Waiting
    );
    let valid_session = window.session_id.as_deref().is_some_and(|session_id| {
        gwt_agent::validate_session_id_path_component(session_id).is_ok()
    });
    if !live_status || !valid_session {
        return Err(PM_TARGET_REFUSAL.to_string());
    }
    if !receives {
        return Err(match window.agent_id.as_deref() {
            Some(agent) if window.preset == WindowPreset::Agent => {
                crate::pm_registry::unconfirmed_pm_message_refusal(agent)
            }
            _ => PM_TARGET_REFUSAL.to_string(),
        });
    }
    Ok(window)
}

fn status_label(status: WindowState) -> &'static str {
    match status {
        WindowState::Running => "running",
        WindowState::Starting => "starting",
        WindowState::Idle => "idle",
        WindowState::Waiting => "waiting",
        WindowState::Stopped => "stopped",
        WindowState::Error => "error",
        WindowState::Interrupted => "interrupted",
    }
}

fn preset_label(preset: WindowPreset) -> &'static str {
    match preset {
        WindowPreset::Claude => "claude",
        WindowPreset::Codex => "codex",
        WindowPreset::Agent => "agent",
        _ => "unknown",
    }
}

fn config_error(message: String) -> SpecOpsError {
    SpecOpsError::from(ApiError::Network(message))
}

#[cfg(test)]
mod tests {
    use crate::cli::TestEnv;
    use gwt_core::test_support::{ScopedEnvOverride, ScopedGwtHome};

    use super::*;

    /// Upper bound for a wait whose verdict is the outcome, not the elapsed
    /// time. It only keeps a wedged test from hanging.
    const PANE_TEST_HANG_GUARD: Duration = Duration::from_secs(30);

    fn s(value: &str) -> String {
        value.to_string()
    }

    fn persist_runtime_evidence(home: &Path) -> std::path::PathBuf {
        let path = home.join(".gwt/sessions/runtime/123/session.json");
        std::fs::create_dir_all(path.parent().unwrap()).expect("runtime directory");
        std::fs::write(&path, "{}").expect("runtime evidence");
        path
    }

    fn window(id: &str, preset: WindowPreset, agent_id: Option<&str>) -> PersistedWindowState {
        PersistedWindowState {
            id: id.to_string(),
            title: id.to_string(),
            purpose_title: None,
            dynamic_title: None,
            dynamic_title_detail: None,
            preset,
            z_index: 1,
            status: WindowState::Running,
            placement: WindowPlacement::Surface,
            persist: true,
            agent_id: agent_id.map(str::to_string),
            agent_name: None,
            agent_color: None,
            worktree_form: WindowWorktreeForm::Unknown,
            session_id: None,
            linked_issue_number: None,
            runtime_started_at_ms: None,
            released: false,
            at_limit: false,
            surface_owner: None,
            is_pm: false,
            pm_activity: None,
        }
    }

    #[test]
    fn pane_health_reads_ten_panes_without_gui_or_mutating_records() {
        assert!(
            super::super::hook::workflow_policy::is_read_only_json_envelope_operation(
                "pane.health"
            )
        );
        assert!(super::super::operation_catalog::names().any(|name| name == "pane.health"));
        use gwt_core::test_support::ScopedGwtHome;
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let project = temp.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let _root = ScopedEnvOverride::set(PROJECT_ROOT_ENV, &project);
        let _ws = ScopedEnvOverride::set(GWT_PANE_WS_URL_ENV, "ws://127.0.0.1:1/internal/pane-ws");
        let mut workspace = crate::persistence::empty_workspace_state();
        for i in 0..10 {
            let mut pane = window(&format!("agent-{i}"), WindowPreset::Codex, Some("codex"));
            pane.status = WindowState::Error;
            workspace.windows.push(pane);
        }
        let path = crate::persistence::workspace_state_path(&project);
        crate::persistence::save_workspace_state(&path, &workspace).unwrap();
        let before = std::fs::read(&path).unwrap();
        // No GUI is listening: a successful result must not use pane.list/read.
        let mut env = TestEnv::new(project.clone());
        let command =
            super::super::json_envelope::parse_operation("pane.health", &json!({})).unwrap();
        let (_, output) = super::super::run_collect(&mut env, command).unwrap();
        let result: Value = serde_json::from_str(&output).unwrap();
        assert_eq!(result["panes"].as_array().unwrap().len(), 10);
        for pane in result["panes"].as_array().unwrap() {
            assert_eq!(pane["classification"], "blocked");
            assert_eq!(pane["reason_code"], "observation_unavailable");
            assert_eq!(pane["recommended_action"], "none");
        }
        assert_eq!(std::fs::read(&path).unwrap(), before);
        let owner_id = format!("{}::agent-3", gwt_core::paths::project_scope_hash(&project));
        let command =
            super::super::json_envelope::parse_operation("pane.health", &json!({"id":owner_id}))
                .unwrap();
        let (_, output) = super::super::run_collect(&mut env, command).unwrap();
        let result: Value = serde_json::from_str(&output).unwrap();
        assert_eq!(result["panes"].as_array().unwrap().len(), 1);
        assert_eq!(result["panes"][0]["id"], owner_id);
    }

    #[test]
    fn pane_health_live_child_overrides_idle_and_stale_activity() {
        use gwt_agent::{AgentId, AgentStatus, Session, SessionRuntimeState};
        use gwt_core::test_support::ScopedGwtHome;
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let project = temp.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let _root = ScopedEnvOverride::set(PROJECT_ROOT_ENV, &project);
        let mut session = Session::new(&project, "work/health", AgentId::Codex);
        session.status = AgentStatus::Idle;
        let sessions = gwt_core::paths::gwt_sessions_dir();
        session.save(&sessions).unwrap();
        let pid = std::process::id();
        let started = crate::process::host_process_start_time(pid).unwrap();
        let runtime_path =
            gwt_agent::session::runtime_state_path_for_pid(&sessions, pid, &session.id);
        let mut runtime = SessionRuntimeState::new(AgentStatus::Idle);
        runtime.host_started_at = Some(started);
        runtime.child_pid = Some(pid);
        runtime.child_started_at = Some(started);
        runtime.last_activity_at = "2000-01-01T00:00:00Z".parse().unwrap();
        runtime.save(&runtime_path).unwrap();
        let mut workspace = crate::persistence::empty_workspace_state();
        let mut pane = window("agent-health", WindowPreset::Codex, Some("codex"));
        pane.session_id = Some(session.id.clone());
        pane.status = WindowState::Idle;
        workspace.windows.push(pane);
        crate::persistence::save_workspace_state(
            &crate::persistence::workspace_state_path(&project),
            &workspace,
        )
        .unwrap();
        #[cfg(unix)]
        let mut command = gwt_core::process::hidden_command("sleep");
        #[cfg(unix)]
        command.arg("60");
        #[cfg(windows)]
        let mut command = {
            use std::os::windows::process::CommandExt;

            let mut command = gwt_core::process::hidden_command("cmd");
            command.args(["/C", "set /p health="]);
            // Later assertions need a leaf; a hidden console would own conhost.
            command.creation_flags(windows::Win32::System::Threading::DETACHED_PROCESS.0);
            command
        };
        struct OwnedChild(std::process::Child);
        impl Drop for OwnedChild {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let child = OwnedChild(
            command
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap(),
        );
        let mut env = TestEnv::new(project.clone());
        let run = |env: &mut TestEnv| {
            let cmd =
                super::super::json_envelope::parse_operation("pane.health", &json!({})).unwrap();
            let (_, output) = super::super::run_collect(env, cmd).unwrap();
            serde_json::from_str::<Value>(&output).unwrap()
        };
        let before = std::fs::read(&runtime_path).unwrap();
        // The test may just have started itself, so no child counts as part of
        // the agent here.
        let result: Value =
            serde_json::from_str(&read_pane_health(&project, None, 0).unwrap()).unwrap();
        assert_eq!(result["panes"][0]["classification"], "healthy");
        assert_eq!(result["panes"][0]["recommended_action"], "none");
        assert!(result["panes"][0]["processes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["pid"] == child.0.id()));
        assert_eq!(std::fs::read(&runtime_path).unwrap(), before);
        // What ran before the agent began to wait does not hide the question;
        // what began since is the answer at work.
        let now = gwt_core::timestamp::UtcTimestamp::now();
        for (waits_since, classification) in [
            (now + time::Duration::minutes(5), "waiting_for_human"),
            (now - time::Duration::minutes(5), "healthy"),
        ] {
            runtime.status = AgentStatus::WaitingInput;
            runtime.updated_at = waits_since;
            runtime.save(&runtime_path).unwrap();
            let result: Value =
                serde_json::from_str(&read_pane_health(&project, None, 0).unwrap()).unwrap();
            assert_eq!(result["panes"][0]["classification"], classification);
        }
        runtime.status = AgentStatus::Idle;
        runtime.save(&runtime_path).unwrap();
        // A child the agent started with, like the binary below a launcher,
        // does not make a finished turn look like work.
        #[cfg(unix)]
        {
            use std::io::BufRead;
            let mut launcher = gwt_core::process::hidden_command("sh");
            launcher
                .args(["-c", "sh -c 'echo started; read _'; :"])
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped());
            let mut launcher = OwnedChild(launcher.spawn().unwrap());
            let mut started = String::new();
            std::io::BufReader::new(launcher.0.stdout.take().unwrap())
                .read_line(&mut started)
                .unwrap();
            runtime.child_pid = Some(launcher.0.id());
            runtime.child_started_at = crate::process::host_process_start_time(launcher.0.id());
            runtime.save(&runtime_path).unwrap();
            let result = run(&mut env);
            assert_eq!(result["panes"][0]["classification"], "settled_idle");
        }
        // A newer composed Waiting state must survive an older Running hook.
        runtime.child_pid = Some(child.0.id());
        runtime.child_started_at = crate::process::host_process_start_time(child.0.id());
        runtime.status = AgentStatus::Running;
        runtime.source_event = Some("untrusted /private/token-123 --key=secret".into());
        runtime.save(&runtime_path).unwrap();
        workspace.windows[0].status = WindowState::Waiting;
        let workspace_path = crate::persistence::workspace_state_path(&project);
        crate::persistence::save_workspace_state(&workspace_path, &workspace).unwrap();
        let result = run(&mut env);
        assert_eq!(result["panes"][0]["classification"], "waiting_for_human");
        assert_eq!(result["panes"][0]["prompt_kind"], "human_input");
        assert!(!result.to_string().contains("token-123"));
        runtime.status = AgentStatus::Idle;
        runtime.save(&runtime_path).unwrap();
        session.last_exit_signal = Some("SIGTERM".into());
        session.save(&sessions).unwrap();
        workspace.windows[0].status = WindowState::Idle;
        crate::persistence::save_workspace_state(&workspace_path, &workspace).unwrap();
        let result = run(&mut env);
        assert_eq!(result["panes"][0]["classification"], "settled_idle");
        // Directory trust already has a durable, window-scoped receipt.
        runtime.status = AgentStatus::Running;
        runtime.save(&runtime_path).unwrap();
        workspace.windows[0].status = WindowState::Running;
        crate::persistence::save_workspace_state(&workspace_path, &workspace).unwrap();
        let mut prefs = crate::SchedulerPrefs::default();
        prefs.failed_issues.push(crate::SchedulerFailedIssue {
            issue_number: 3834,
            window_id: Some("agent-health".into()),
            message: "Codex requires directory trust confirmation for the managed worktree".into(),
        });
        let prefs_path = crate::scheduler::scheduler_prefs_path_for_repo_path(&project);
        std::fs::create_dir_all(prefs_path.parent().unwrap()).unwrap();
        std::fs::write(&prefs_path, serde_json::to_vec(&prefs).unwrap()).unwrap();
        let result = run(&mut env);
        assert_eq!(result["panes"][0]["classification"], "waiting_for_human");
        assert_eq!(result["panes"][0]["prompt_kind"], "directory_trust");
        assert_eq!(result["panes"][0]["recommended_action"], "report_to_human");
        runtime.child_started_at = runtime.child_started_at.map(|value| value + 1);
        runtime.save(&runtime_path).unwrap();
        let result = run(&mut env);
        assert_eq!(result["panes"][0]["reason_code"], "observation_unavailable");
        assert_eq!(result["panes"][0]["recommended_action"], "none");
        runtime.child_pid = Some(u32::MAX);
        runtime.save(&runtime_path).unwrap();
        let result = run(&mut env);
        assert_eq!(result["panes"][0]["reason_code"], "observation_unavailable");
        assert_eq!(result["panes"][0]["recommended_action"], "none");
    }

    #[test]
    fn parse_supports_agent_skill_modes() {
        assert_eq!(parse(&[]).unwrap(), PaneCommand::List);
        assert_eq!(parse(&[s("list")]).unwrap(), PaneCommand::List);
        assert_eq!(
            parse(&[s("agent-1")]).unwrap(),
            PaneCommand::Read {
                id: "agent-1".to_string(),
                lines: DEFAULT_READ_LINES,
            }
        );
        assert_eq!(
            parse(&[s("read"), s("agent-1"), s("--lines"), s("12")]).unwrap(),
            PaneCommand::Read {
                id: "agent-1".to_string(),
                lines: 12,
            }
        );
        assert_eq!(
            parse(&[s("stop"), s("agent-1")]).unwrap(),
            PaneCommand::Close {
                id: "agent-1".to_string(),
            }
        );
    }

    #[test]
    fn recovery_plan_selects_only_the_restore_burst_and_prioritizes_missing_worktrees() {
        use crate::session_inventory::SessionObservation;
        use gwt_agent::SessionLaunchOrigin;
        let after =
            gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339("2026-09-14T05:00:00Z").unwrap();
        let mut windows = Vec::new();
        let sessions = [
            ("restored", SessionLaunchOrigin::AutomaticRestore, true, 10),
            ("missing", SessionLaunchOrigin::AutomaticRestore, false, 20),
            ("launch", SessionLaunchOrigin::Launch, true, 10),
            ("restart", SessionLaunchOrigin::UserRestart, true, 10),
            ("legacy", SessionLaunchOrigin::Unknown, false, 10),
            ("outside", SessionLaunchOrigin::AutomaticRestore, true, 61),
            ("self", SessionLaunchOrigin::AutomaticRestore, true, 10),
        ]
        .into_iter()
        .map(|(id, origin, exists, offset)| {
            let mut pane = window(id, WindowPreset::Agent, Some("codex"));
            pane.session_id = Some(id.to_string());
            windows.push(pane);
            SessionObservation {
                session_id: id.to_string(),
                issue_number: Some(4305),
                execution_binding_missing: false,
                agent_id: "codex".to_string(),
                worktree_path: "/repo/work/issue-4305".into(),
                worktree_exists: exists,
                host_pid: 1,
                child_pid: 2,
                child_started_at: (after.timestamp() + offset) as u64,
                started_at: (after + time::Duration::seconds(offset)).to_rfc3339(),
                launch_origin: origin,
                launch_entrypoint: None,
                restore_source_session_id: Some("source".to_string()),
            }
        })
        .collect::<Vec<_>>();
        let plan = plan_pane_recovery(
            &windows,
            &sessions,
            after.timestamp(),
            after.timestamp() + 60,
            Some("self"),
        );
        assert_eq!(
            plan.iter()
                .map(|row| row.session_id.as_str())
                .collect::<Vec<_>>(),
            ["missing", "restored"]
        );
        windows[0].session_id = Some("replacement-launch".to_string());
        assert_eq!(
            plan_pane_recovery(
                &windows,
                &sessions,
                after.timestamp(),
                after.timestamp() + 60,
                Some("self")
            )
            .len(),
            1
        );
        assert!(parse_recovery_bounds("invalid", "2026-09-14T05:00:00Z").is_err());
        assert!(parse_recovery_bounds("2026-09-14T06:00:00Z", "2026-09-14T05:00:00Z").is_err());
    }

    #[test]
    fn pane_list_exposes_persisted_restore_origin() {
        let temp = tempfile::tempdir().unwrap();
        let mut session =
            gwt_agent::Session::new(temp.path(), "work/issue-4305", gwt_agent::AgentId::Codex);
        session.launch_origin = gwt_agent::SessionLaunchOrigin::AutomaticRestore;
        session.restore_source_session_id = Some("source-session".to_string());
        session.save(temp.path()).unwrap();
        let mut pane = window("restored", WindowPreset::Agent, Some("codex"));
        pane.session_id = Some(session.id);
        let text = render_pane_list_with_sessions(&[pane], temp.path());
        assert!(text.contains("origin=automatic_restore"), "{text}");
        assert!(text.contains("source_session=source-session"), "{text}");
        assert!(text.contains("session_created_at="), "{text}");
    }

    #[test]
    fn recovery_close_sends_exact_process_identity_and_reports_backend_refusal() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _token = ScopedEnvOverride::set(gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV, "test-token");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let mut pane = window("restored", WindowPreset::Agent, Some("codex"));
            pane.session_id = Some("restored-session".to_string());
            let server = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
                assert_eq!(next_frontend_kind(&mut socket).await, "frontend_ready");
                socket.send(Message::Text(workspace_state_for_test("/repo/test", vec![pane]).to_string().into())).await.unwrap();
                let request = next_frontend_json(&mut socket).await;
                assert_eq!(request, json!({"kind":"recover_restored_window", "id":"restored", "session_id":"restored-session", "child_pid":123, "child_started_at":456}));
                socket.send(Message::Text(json!({"kind":"pane_close_result", "window_id":"restored", "ok":false, "reason":"process identity changed"}).to_string().into())).await.unwrap();
            });
            let candidate = PaneRecoveryCandidate {
                window_id: "restored".to_string(), session_id: "restored-session".to_string(),
                worktree_path: "/repo/test".into(), worktree_exists: true,
                started_at: "1970-01-01T00:07:36Z".to_string(), child_pid: 123, child_started_at: 456,
            };
            let error = close_restored_pane(&format!("ws://{address}/internal/pane-ws"), "/repo/test", &candidate).await.unwrap_err();
            assert!(error.contains("process identity changed"), "{error}");
            server.await.unwrap();
        });
    }

    /// agent-interruption-lifecycle FR-088: only a call that crossed the start of
    /// its agent is asked again, and not for ever.
    #[test]
    fn a_name_that_crossed_the_start_of_the_agent_is_asked_for_again() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _token = ScopedEnvOverride::set(gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV, "test-token");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let ask = |refusals: usize, why: &'static str| {
            runtime.block_on(async move {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let address = listener.local_addr().unwrap();
                let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
                let seen = calls.clone();
                let server = tokio::spawn(async move {
                    loop {
                        let (stream, _) = listener.accept().await.unwrap();
                        let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
                        let request = next_frontend_json(&mut socket).await;
                        assert_eq!(request["candidate"], "Aster");
                        let refused =
                            seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst) < refusals;
                        let mut answer = json!({"kind": "pane_name_result", "ok": !refused, "request_id": request["request_id"]});
                        if refused {
                            answer["error"] = json!(why);
                        } else {
                            answer["agent_name"] = json!("Aster");
                        }
                        let answer = Message::Text(answer.to_string().into());
                        socket.send(answer).await.unwrap();
                    }
                });
                let url = format!("ws://{address}/internal/pane-ws");
                let result = name_pane(&url, "Aster").await;
                server.abort();
                (result, calls.load(std::sync::atomic::Ordering::SeqCst))
            })
        };
        let crossed = crate::project_transport::AGENT_CAPABILITY_REFUSAL;
        assert_eq!(ask(1, crossed), (Ok("Aster\n".into()), 2));
        let (result, calls) = ask(9, crossed);
        assert!(result.unwrap_err().contains(crossed));
        assert_eq!(calls, 1 + NAME_ASKED_AGAIN);
        let (result, calls) = ask(9, "the name is not a word");
        assert!(result.unwrap_err().contains("not a word"));
        assert_eq!(calls, 1);
    }

    #[test]
    fn parse_supports_send_action_with_optional_pane_id() {
        assert_eq!(
            parse(&[s("send"), s("--text"), s("/goal tests pass")]).unwrap(),
            PaneCommand::Send {
                id: None,
                text: "/goal tests pass".to_string(),
            }
        );
        assert_eq!(
            parse(&[s("send"), s("agent-1"), s("--text"), s("/goal x")]).unwrap(),
            PaneCommand::Send {
                id: Some("agent-1".to_string()),
                text: "/goal x".to_string(),
            }
        );
        assert!(parse(&[s("send")]).is_err());
        assert!(parse(&[s("send"), s("agent-1")]).is_err());
        assert!(parse(&[s("send"), s("--text")]).is_err());
    }

    #[test]
    fn resolve_send_target_enforces_self_only_session_binding() {
        let mut own = window("tab-1::claude-1", WindowPreset::Claude, Some("claude"));
        own.session_id = Some("session-a".to_string());
        let mut other = window("tab-1::codex-1", WindowPreset::Codex, Some("codex"));
        other.session_id = Some("session-b".to_string());
        let windows = vec![own, other];

        // 対象省略 = 自 session の pane に解決される。
        assert_eq!(
            resolve_send_target(&windows, None, "session-a").unwrap(),
            "tab-1::claude-1"
        );
        // 明示指定も自 session の pane なら許可 (suffix 解決込み)。
        assert_eq!(
            resolve_send_target(&windows, Some("claude-1"), "session-a").unwrap(),
            "tab-1::claude-1"
        );
        // 他 session の pane 指定は self-only 違反として拒否 (SPEC-3050 AS3)。
        let denied = resolve_send_target(&windows, Some("codex-1"), "session-a").unwrap_err();
        assert!(denied.contains("not bound to this session"));
        // 未知の pane id。
        assert!(resolve_send_target(&windows, Some("ghost-1"), "session-a").is_err());
        // session に紐づく pane が無い場合。
        assert!(resolve_send_target(&windows, None, "session-zzz").is_err());
    }

    #[test]
    fn parse_pane_send_result_extracts_backend_reply() {
        let ok = serde_json::json!({
            "kind": "pane_send_result",
            "ok": true,
            "window_id": "tab-1::claude-1",
            "error": null
        });
        assert_eq!(
            parse_pane_send_result(&ok).unwrap(),
            Some(PaneSendReply {
                ok: true,
                window_id: Some("tab-1::claude-1".to_string()),
                error: None,
            })
        );

        let err = serde_json::json!({
            "kind": "pane_send_result",
            "ok": false,
            "window_id": null,
            "error": "no pane bound to session session-a"
        });
        assert_eq!(
            parse_pane_send_result(&err).unwrap(),
            Some(PaneSendReply {
                ok: false,
                window_id: None,
                error: Some("no pane bound to session session-a".to_string()),
            })
        );

        let unrelated = serde_json::json!({ "kind": "workspace_state" });
        assert_eq!(parse_pane_send_result(&unrelated).unwrap(), None);
    }

    #[test]
    fn parse_scheduler_scan_result_distinguishes_acceptance_from_unavailable() {
        let accepted = serde_json::json!({
            "kind": "issue_monitor_scan_request_result",
            "accepted": true,
            "reason": null,
        });
        assert_eq!(
            parse_scheduler_scan_result(&accepted).unwrap(),
            Some(SchedulerScanReply {
                accepted: true,
                reason: None,
            })
        );

        let unavailable = serde_json::json!({
            "kind": "issue_monitor_scan_request_result",
            "accepted": false,
            "reason": "monitor_disabled",
        });
        assert_eq!(
            parse_scheduler_scan_result(&unavailable).unwrap(),
            Some(SchedulerScanReply {
                accepted: false,
                reason: Some("monitor_disabled".to_string()),
            })
        );
        assert_eq!(
            parse_scheduler_scan_result(&serde_json::json!({"kind": "workspace_state"})).unwrap(),
            None
        );
    }

    #[test]
    fn scheduler_scan_connect_error_preserves_capability_and_authority_diagnostics() {
        let http_error = |status| {
            WebSocketError::Http(Box::new(
                tokio_tungstenite::tungstenite::http::Response::builder()
                    .status(status)
                    .body(None)
                    .expect("HTTP response"),
            ))
        };
        assert_eq!(
            scheduler_scan_connect_error(&http_error(401)),
            "gui_capability_rejected"
        );
        assert_eq!(
            scheduler_scan_connect_error(&http_error(409)),
            "gui_capability_rejected"
        );
        assert_eq!(
            scheduler_scan_connect_error(&http_error(503)),
            "gui_execution_authority_unavailable"
        );
        assert_eq!(
            scheduler_scan_connect_error(&WebSocketError::ConnectionClosed),
            "gui_command_unavailable"
        );
    }

    /// Issue #3667 AC-5: a caller must be able to tell "the instance refuses
    /// this settled session's observation" apart from "the backend is
    /// unreachable" — before the fix both surfaced as the same connect error.
    #[test]
    fn pane_connect_error_distinguishes_settled_refusal_from_unreachable_backend() {
        let http_409 = WebSocketError::Http(Box::new(
            tokio_tungstenite::tungstenite::http::Response::builder()
                .status(409)
                .body(None)
                .expect("HTTP response"),
        ));
        let settled = pane_connect_error("ws://127.0.0.1:52202/internal/pane-ws", &http_409);
        assert!(settled.contains("409"), "{settled}");
        assert!(settled.contains("settled"), "{settled}");
        assert!(settled.contains("reachable"), "{settled}");

        let unreachable = pane_connect_error(
            "ws://127.0.0.1:52202/internal/pane-ws",
            &WebSocketError::ConnectionClosed,
        );
        assert!(unreachable.contains("connect failed"), "{unreachable}");
        assert!(!unreachable.contains("settled"), "{unreachable}");

        assert!(matches!(
            PaneRequestError::from_websocket_error(settled, &http_409),
            PaneRequestError::Operation(_)
        ));
        let http_503 = WebSocketError::Http(Box::new(
            tokio_tungstenite::tungstenite::http::Response::builder()
                .status(503)
                .body(None)
                .expect("HTTP response"),
        ));
        assert!(matches!(
            PaneRequestError::from_websocket_error("Host unavailable".into(), &http_503),
            PaneRequestError::Network(_)
        ));
        assert!(matches!(
            PaneRequestError::from_websocket_error(
                "Host disconnected".into(),
                &WebSocketError::Protocol(ProtocolError::ResetWithoutClosingHandshake)
            ),
            PaneRequestError::Network(_)
        ));
    }

    /// Issue #3667 AC-3: the mutation refusal for a settled session must reach
    /// the caller as an identifiable reason, not as an "unsupported websocket
    /// message" transport error.
    #[test]
    fn pane_socket_close_reports_identifiable_mutation_refusal() {
        let refusal = pane_socket_closed_error(Some(&CloseFrame {
            code: CloseCode::Policy,
            reason: "execution binding is no longer current".into(),
        }));
        assert!(
            refusal.contains("execution binding is no longer current"),
            "{refusal}"
        );
        assert!(refusal.contains("refused"), "{refusal}");
        assert!(refusal.contains("observation"), "{refusal}");

        let other = pane_socket_closed_error(Some(&CloseFrame {
            code: CloseCode::Away,
            reason: "shutting down".into(),
        }));
        assert!(other.contains("shutting down"), "{other}");
        assert!(other.contains("close code"), "{other}");

        assert!(pane_socket_closed_error(None).contains("without a reason"));
    }

    #[test]
    fn ensure_trailing_submit_appends_carriage_return_once() {
        assert_eq!(ensure_trailing_submit("/goal x"), "/goal x\r");
        assert_eq!(ensure_trailing_submit("/goal x\r"), "/goal x\r");
        assert_eq!(ensure_trailing_submit("/goal x\n"), "/goal x\n");
    }

    #[test]
    fn pane_websocket_env_uses_dedicated_browser_listener() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("home");
        let runtime_path = persist_runtime_evidence(home.path());
        let _home = ScopedGwtHome::set(home.path());
        let _runtime =
            ScopedEnvOverride::set(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV, &runtime_path);
        let _pane_url = ScopedEnvOverride::set(GWT_PANE_WS_URL_ENV, "ws://127.0.0.1:46234/ws");
        let _hook_url = ScopedEnvOverride::set(
            gwt_agent::GWT_HOOK_FORWARD_URL_ENV,
            "http://127.0.0.1:45123/internal/hook-live",
        );

        assert_eq!(
            pane_websocket_url_from_env().expect("dedicated pane endpoint"),
            "ws://127.0.0.1:46234/ws"
        );

        let ipv6_url = "ws://[::1]:46234/internal/pane-ws";
        let _pane_url = ScopedEnvOverride::set(GWT_PANE_WS_URL_ENV, ipv6_url);
        assert_eq!(
            pane_websocket_url_from_env().expect("IPv6 loopback pane endpoint"),
            ipv6_url
        );
    }

    #[test]
    fn pane_websocket_env_rejects_foreign_home_host_authority() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let isolated_home = tempfile::tempdir().expect("isolated home");
        let production_home = tempfile::tempdir().expect("production home");
        let production_runtime = persist_runtime_evidence(production_home.path());
        let _home = ScopedGwtHome::set(isolated_home.path());
        let _runtime =
            ScopedEnvOverride::set(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV, &production_runtime);
        let _pane_url =
            ScopedEnvOverride::set(GWT_PANE_WS_URL_ENV, "ws://127.0.0.1:46234/internal/pane-ws");

        let error = pane_websocket_url_from_env()
            .expect_err("foreign-HOME Host pane authority must fail closed");

        assert!(error.contains("different GWT home"), "{error}");
        let normalized_error = if cfg!(windows) {
            error.to_lowercase()
        } else {
            error.clone()
        };
        let normalized_path = |path: &Path| {
            let rendered = path.display().to_string();
            if cfg!(windows) {
                rendered.replace('/', "\\").to_lowercase()
            } else {
                rendered
            }
        };
        let production_sessions = dunce::canonicalize(production_home.path())
            .expect("canonical production home")
            .join(".gwt/sessions");
        assert!(
            normalized_error.contains(&normalized_path(&production_sessions)),
            "{error}"
        );
        assert!(
            normalized_error.contains(&normalized_path(
                &isolated_home.path().join(".gwt/sessions")
            )),
            "{error}"
        );
        assert!(error.contains("relaunch the Session"), "{error}");
    }

    #[test]
    fn pane_websocket_env_requires_well_formed_runtime_evidence_for_host() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("home");
        let _home = ScopedGwtHome::set(home.path());
        let _pane_url =
            ScopedEnvOverride::set(GWT_PANE_WS_URL_ENV, "ws://127.0.0.1:46234/internal/pane-ws");

        let _runtime = ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV);
        let missing = pane_websocket_url_from_env()
            .expect_err("Host pane authority without runtime evidence must fail closed");
        assert!(missing.contains(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV));
        drop(_runtime);

        let malformed_runtime = home
            .path()
            .join(".gwt/sessions/not-runtime/123/session.json");
        std::fs::create_dir_all(malformed_runtime.parent().unwrap())
            .expect("malformed runtime directory");
        std::fs::write(&malformed_runtime, "{}").expect("malformed runtime evidence");
        let _runtime =
            ScopedEnvOverride::set(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV, &malformed_runtime);
        let malformed = pane_websocket_url_from_env()
            .expect_err("malformed Host runtime evidence must fail closed");
        assert!(malformed.contains("malformed"), "{malformed}");
        drop(_runtime);

        let runtime_directory = home.path().join(".gwt/sessions/runtime/123/session.json");
        std::fs::create_dir_all(&runtime_directory).expect("runtime path directory");
        let _runtime =
            ScopedEnvOverride::set(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV, &runtime_directory);
        let non_file = pane_websocket_url_from_env()
            .expect_err("Host runtime evidence must be a regular file");
        assert!(non_file.contains("malformed"), "{non_file}");
    }

    #[test]
    fn pane_websocket_env_preserves_reserved_container_bridge_authority() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("container home");
        let _home = ScopedGwtHome::set(home.path());
        let _runtime = ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV,
            "/Users/host/.gwt/sessions/runtime/123/session.json",
        );

        for bridge in ["host.docker.internal", "host.containers.internal"] {
            let url = format!("ws://{bridge}:46234/internal/pane-ws");
            let _pane_url = ScopedEnvOverride::set(GWT_PANE_WS_URL_ENV, &url);
            assert_eq!(pane_websocket_url_from_env().unwrap(), url);
        }

        let _pane_url = ScopedEnvOverride::set(
            GWT_PANE_WS_URL_ENV,
            "ws://example.test:46234/internal/pane-ws",
        );
        let error = pane_websocket_url_from_env()
            .expect_err("only managed Host and reserved bridge endpoints are valid");
        assert!(error.contains("unsupported host"), "{error}");
    }

    #[test]
    fn every_public_pane_command_rejects_foreign_home_before_connecting() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let isolated_home = tempfile::tempdir().expect("isolated home");
        let production_home = tempfile::tempdir().expect("production home");
        let repo = tempfile::tempdir().expect("repo");
        let _home = ScopedGwtHome::set(isolated_home.path());
        let _runtime = ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV,
            persist_runtime_evidence(production_home.path()),
        );
        let _pane_url =
            ScopedEnvOverride::set(GWT_PANE_WS_URL_ENV, "ws://127.0.0.1:9/internal/pane-ws");
        let _token =
            ScopedEnvOverride::set(gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV, "foreign-capability");
        let commands = [
            PaneCommand::List,
            PaneCommand::Read {
                id: "agent-1".to_string(),
                lines: 1,
            },
            PaneCommand::Close {
                id: "agent-1".to_string(),
            },
            PaneCommand::Send {
                id: Some("agent-1".to_string()),
                text: "status".to_string(),
            },
        ];

        for command in commands {
            let mut env = TestEnv::new(repo.path().to_path_buf());
            let error = run(&mut env, command, &mut String::new())
                .expect_err("foreign-HOME command must fail before WebSocket connection");
            assert!(error.to_string().contains("different GWT home"), "{error}");
        }
    }

    #[test]
    fn pane_websocket_env_never_guesses_a_pane_route_from_the_hook_endpoint() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _pane_url = ScopedEnvOverride::unset(GWT_PANE_WS_URL_ENV);
        let _hook_url = ScopedEnvOverride::set(
            gwt_agent::GWT_HOOK_FORWARD_URL_ENV,
            "http://127.0.0.1:61234/internal/hook-live",
        );

        let error = pane_websocket_url_from_env()
            .expect_err("the explicit pane WebSocket endpoint must remain required");

        assert!(error.contains(GWT_PANE_WS_URL_ENV), "{error}");
    }

    #[test]
    fn pane_websocket_request_carries_the_agent_capability_in_authorization() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _token = ScopedEnvOverride::set(
            gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV,
            "agent-capability-secret-sentinel",
        );

        let request = pane_websocket_request("ws://127.0.0.1:45123/internal/pane-ws")
            .expect("pane WebSocket request");

        assert_eq!(
            request
                .headers()
                .get(AUTHORIZATION)
                .and_then(|value| value.to_str().ok()),
            Some("Bearer agent-capability-secret-sentinel")
        );
        assert!(!request.uri().to_string().contains("secret-sentinel"));
    }

    #[test]
    fn pane_websocket_request_rejects_browser_listener_fallback() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _token = ScopedEnvOverride::set(
            gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV,
            "agent-capability-secret-sentinel",
        );

        let error = pane_websocket_request("ws://127.0.0.1:46234/ws")
            .expect_err("pane.* must never fall back to the browser listener");
        assert!(error.contains("/internal/pane-ws"), "{error}");
        assert!(pane_websocket_request("ws://127.0.0.1:46234/ws?token=forbidden").is_err());
        assert!(pane_websocket_request("ws://127.0.0.1:46234/internal/hook-live").is_err());
    }

    #[test]
    fn pane_name_list_exposes_assigned_name_before_current_purpose() {
        let mut pane = window("tab::agent", WindowPreset::Codex, Some("codex"));
        pane.purpose_title = Some("Resolve queue delay".to_string());
        pane.dynamic_title = Some("Investigating lease contention".to_string());
        let mut raw = serde_json::to_value(pane).unwrap();
        raw["agent_name"] = json!("Aster");
        let pane: PersistedWindowState = serde_json::from_value(raw).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let output = render_pane_list_with_sessions(&[pane], temp.path());
        assert!(
            output.starts_with(
                "tab::agent\trunning\tcodex\tAster — Investigating lease contention\t"
            ),
            "{output}"
        );
        assert!(output.contains("\tagent_name=Aster\t"), "{output}");
    }

    #[test]
    fn pm_pane_list_preserves_wire_role_without_persisting_it() {
        let mut pm = window("tab::pm", WindowPreset::Codex, Some("codex"));
        pm.is_pm = true;
        let agent = window("tab::agent", WindowPreset::Codex, Some("codex"));
        let value = workspace_state_for_test("/repo", vec![pm, agent]);
        let raw = &value["workspace"]["tabs"][0]["workspace"]["windows"][0];
        let restored: PersistedWindowState = serde_json::from_value(raw.clone()).unwrap();
        assert!(
            !restored.is_pm,
            "disk restoration must not trust a stored role"
        );

        let windows = parse_workspace_windows(&value, "/repo").unwrap().unwrap();
        assert!(
            windows[0].is_pm,
            "the wire PM role must survive CLI parsing"
        );
        let rows = render_pane_list(&windows);
        let rows = rows.lines().collect::<Vec<_>>();
        assert!(rows[0].ends_with("\trole=pm"), "{}", rows[0]);
        assert!(
            rows[1].ends_with("\trole=implementation_agent"),
            "{}",
            rows[1]
        );
    }

    #[test]
    fn review_pane_list_uses_durable_session_role() {
        let temp = tempfile::tempdir().unwrap();
        let mut session = gwt_agent::Session::new(temp.path(), "review", gwt_agent::AgentId::Codex);
        session.review_dispatch = true;
        session.save(temp.path()).unwrap();
        let mut review = window("tab::review", WindowPreset::Codex, Some("codex"));
        review.session_id = Some(session.id);
        let rows = render_pane_list_with_sessions(&[review], temp.path());
        assert!(rows.trim_end().ends_with("\trole=review_agent"), "{rows}");
    }

    #[test]
    fn pm_pane_list_recognizes_replaced_pm_session_from_durable_role() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        let worktree = crate::pm_registry::pm_worktree_path_for_repo_path(&repo);
        std::fs::create_dir_all(&worktree).unwrap();
        let session = gwt_agent::Session::new(&worktree, "", gwt_agent::AgentId::Codex);
        session.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
        let mut pm = window("tab::old-pm", WindowPreset::Codex, Some("codex"));
        pm.session_id = Some(session.id);
        assert!(
            !pm.is_pm,
            "the GUI marker identifies only the resident registration"
        );
        let value = workspace_state_for_test(repo.to_str().unwrap(), vec![pm]);
        let windows = parse_workspace_windows(&value, repo.to_str().unwrap())
            .unwrap()
            .unwrap();
        assert!(render_pane_list(&windows).trim_end().ends_with("role=pm"));
    }

    #[test]
    fn render_pane_list_filters_to_agent_terminal_windows() {
        let windows = vec![
            window("tab-1::shell-1", WindowPreset::Shell, None),
            window("tab-1::codex-1", WindowPreset::Codex, Some("codex")),
            window("tab-1::agent-1", WindowPreset::Agent, Some("custom")),
        ];

        let rendered = render_pane_list(&windows);

        assert!(!rendered.contains("shell-1"));
        assert!(rendered.contains("tab-1::codex-1\trunning\tcodex"));
        assert!(rendered.contains("tab-1::agent-1\trunning\tcustom"));
    }

    #[test]
    fn render_pane_list_labels_pre_lifecycle_agents_starting() {
        let mut windows = vec![window("tab-1::codex-1", WindowPreset::Codex, Some("codex"))];
        windows[0].status = WindowState::Starting;

        let rendered = render_pane_list(&windows);

        assert!(rendered.contains("tab-1::codex-1\tstarting\tcodex"));
    }

    #[test]
    fn render_pane_list_keeps_error_panes_in_mixed_state_inventory() {
        let windows = [
            ("running", WindowState::Running),
            ("idle", WindowState::Idle),
            ("stopped", WindowState::Stopped),
            ("error", WindowState::Error),
        ]
        .into_iter()
        .map(|(id, state)| {
            let mut pane = window(id, WindowPreset::Codex, Some("codex"));
            pane.status = state;
            pane
        })
        .collect::<Vec<_>>();
        let temp = tempfile::tempdir().unwrap();
        let rendered = render_pane_list_with_sessions(&windows, temp.path());
        assert_eq!(rendered.lines().count(), 4);
        for state in ["running", "idle", "stopped", "error"] {
            assert!(rendered.contains(&format!("{state}\t{state}\tcodex\t")));
        }
    }

    #[test]
    fn render_pane_list_projects_approval_wait_as_waiting() {
        let mut windows = vec![window("tab-1::agent-1", WindowPreset::Agent, Some("codex"))];
        windows[0].status = WindowState::Waiting;

        let rendered = render_pane_list(&windows);

        assert!(rendered.contains("tab-1::agent-1\twaiting\tcodex"));
    }

    // SPEC-3671 FR-005 / T-012: PM observability must never depend on placement. An
    // Issue-preview window is listed, resolvable, and addressable exactly like a canvas
    // window — losing this is what would take down autonomous operation.
    /// Issue #9163: a stopped agent of the Issue does not count, and neither
    /// does one of another Issue.
    #[test]
    fn a_message_for_an_issue_finds_only_its_live_agents() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let agent = |id: &str, issue: u64, status: WindowState| {
            let mut window = window(id, WindowPreset::Codex, Some("codex"));
            window.session_id = Some(format!("session-{id}"));
            window.linked_issue_number = Some(issue);
            window.status = status;
            window
        };
        let mut pm = agent("pm", 7, WindowState::Running);
        pm.is_pm = true;
        let windows = [
            pm,
            agent("stopped", 7, WindowState::Stopped),
            agent("elsewhere", 8, WindowState::Running),
            agent("live", 7, WindowState::Idle),
        ];
        let found = |issue| {
            agents_of_issue(&windows, issue)
                .into_iter()
                .map(|window| window.id.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(found(7), ["live"]);
        assert!(found(9).is_empty());
        assert!(agents_of_issue(&windows[..2], 7).is_empty());

        // FR-220: a tool that shows no sign of a message is at work all
        // the same. The send refuses with its name, and keeps no message.
        let mut silent = agent("silent", 9, WindowState::Running);
        silent.preset = WindowPreset::Agent;
        silent.agent_id = Some("opencode".into());
        let mut windows = vec![silent, agent("live", 7, WindowState::Idle)];
        let ids = |windows: &[PersistedWindowState]| {
            agents_of_issue(windows, 9)
                .into_iter()
                .map(|window| window.id.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&windows), ["silent"]);
        let refusal = resolve_pm_send_target(&windows, "silent").unwrap_err();
        assert!(refusal.contains("opencode") && refusal.contains("board.post"));
        windows.push(agent("takes-it", 9, WindowState::Running));
        assert_eq!(ids(&windows), ["takes-it"]);
    }

    #[test]
    fn pm_operations_treat_issue_preview_windows_like_canvas_windows() {
        let mut canvas = window("tab-1::agent-1", WindowPreset::Agent, Some("codex"));
        canvas.session_id = Some("01JCANVASSESSION0000000000".to_string());
        let mut preview = window("tab-1::agent-2", WindowPreset::Agent, Some("codex"));
        preview.session_id = Some("01JPREVIEWSESSION0000000000".to_string());
        preview.placement = WindowPlacement::IssuePreview {
            issue_window_id: "tab-1::issue-1".to_string(),
            issue_number: 3671,
        };
        let windows = vec![canvas, preview];

        // pane.list
        let rendered = render_pane_list(&windows);
        assert!(rendered.contains("tab-1::agent-1\trunning\tcodex"));
        assert!(
            rendered.contains("tab-1::agent-2\trunning\tcodex"),
            "issue_preview panes must stay visible to pane.list: {rendered}"
        );

        // pane.read / pane.close target resolution
        assert_eq!(
            resolve_window_id(&windows, "agent-2"),
            Some("tab-1::agent-2")
        );

        // pm.message.send target arbitration
        assert_eq!(
            resolve_pm_send_target(&windows, "tab-1::agent-2")
                .expect("issue_preview pane must accept PM messages")
                .id,
            "tab-1::agent-2"
        );
    }

    #[test]
    fn issue_3706_grok_is_an_exact_prompt_ack_target() {
        let mut grok = window("tab-1::grok", WindowPreset::Agent, Some("grok"));
        grok.session_id = Some("grok-session".into());
        assert!(resolve_pm_send_target(std::slice::from_ref(&grok), "grok").is_ok());

        grok.status = WindowState::Stopped;
        assert!(resolve_pm_send_target(std::slice::from_ref(&grok), "grok").is_err());
        grok.status = WindowState::Running;
        grok.agent_id = Some("unknown".into());
        assert!(resolve_pm_send_target(&[grok], "grok").is_err());
    }

    /// Issue #9164 AC-3.
    #[test]
    fn an_agent_that_confirms_no_message_is_refused_with_another_way() {
        for agent in ["hermes", "opencode", "openclaw", "copilot"] {
            let mut target = window("tab-1::agent", WindowPreset::Agent, Some(agent));
            target.session_id = Some("agent-session".into());
            let reason = resolve_pm_send_target(std::slice::from_ref(&target), "agent")
                .expect_err("nothing confirms the message");
            assert_eq!(
                reason,
                crate::pm_registry::unconfirmed_pm_message_refusal(agent)
            );
            assert!(reason.contains("board.post") && reason.contains(agent));

            // Once it ended, that is the reason, whatever the tool.
            target.status = WindowState::Stopped;
            assert_eq!(
                resolve_pm_send_target(&[target], "agent").unwrap_err(),
                PM_TARGET_REFUSAL
            );
        }
        let mut shell = window("tab-1::shell", WindowPreset::Shell, None);
        shell.session_id = Some("shell-session".into());
        assert_eq!(
            resolve_pm_send_target(&[shell], "shell").unwrap_err(),
            PM_TARGET_REFUSAL
        );
    }

    #[test]
    fn workspace_windows_are_scoped_to_project_root() {
        let value = serde_json::json!({
            "kind": "workspace_state",
            "workspace": {
                "tabs": [
                    {
                        "project_root": "/repo/one",
                        "workspace": {
                            "windows": [window("one::agent-1", WindowPreset::Agent, Some("one"))],
                        },
                    },
                    {
                        "project_root": "/repo/two",
                        "workspace": {
                            "windows": [window("two::agent-1", WindowPreset::Agent, Some("two"))],
                        },
                    },
                ],
            },
        });

        let windows = parse_workspace_windows(&value, "/repo/two")
            .unwrap()
            .unwrap();

        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].id, "two::agent-1");
    }

    #[test]
    fn workspace_windows_keep_empty_matched_project_scoped() {
        let value = serde_json::json!({
            "kind": "workspace_state",
            "workspace": {
                "tabs": [
                    {
                        "project_root": "/repo/empty",
                        "workspace": { "windows": [] },
                    },
                    {
                        "project_root": "/repo/other",
                        "workspace": {
                            "windows": [window("other::agent-1", WindowPreset::Agent, Some("other"))],
                        },
                    },
                ],
            },
        });

        let windows = parse_workspace_windows(&value, "/repo/empty")
            .unwrap()
            .unwrap();

        assert!(windows.is_empty());
    }

    /// Every agent's `GWT_PROJECT_ROOT` is its own worktree, never the tab's
    /// project root, so exact-path matching never matched for anyone and the
    /// no-match fallback handed back every window from every open project.
    /// Verified live: this session's `GWT_PROJECT_ROOT` is a worktree that
    /// matches none of the three open tabs.
    ///
    /// Scoping by project ownership is what makes `pane.list` / `pane.read`
    /// safe to hand to an agent — a worktree resolves to the project that
    /// owns it, and unrelated projects stay invisible.
    #[test]
    fn workspace_windows_from_a_worktree_resolve_to_the_owning_project() {
        // Distinct identities: ownership must come from the path shapes below,
        // never from an accidental hash collision.
        let scope_key = |root: &str| format!("hash-of-{root}");
        let value = two_project_workspace_state();

        // gwt materializes work/intake worktrees inside the project container.
        let windows = parse_workspace_windows_scoped(&value, "/repo/two/work/issue-1", scope_key)
            .unwrap()
            .unwrap();
        assert_eq!(windows.len(), 1, "only the owning project's windows");
        assert_eq!(windows[0].id, "two::agent-1");

        // The resident PM's worktree lives outside the checkout entirely.
        let pm_worktree =
            crate::pm_registry::pm_worktree_path_for_repo_path(Path::new("/repo/two"));
        let windows =
            parse_workspace_windows_scoped(&value, &pm_worktree.to_string_lossy(), scope_key)
                .unwrap()
                .unwrap();
        assert_eq!(windows.len(), 1, "the PM sees only its own project");
        assert_eq!(windows[0].id, "two::agent-1");
    }

    /// When the project root is itself a git repo, a worktree elsewhere on
    /// disk is still the same project.
    #[test]
    fn workspace_windows_match_a_worktree_sharing_the_project_repo_identity() {
        let scope_key = |root: &str| match root {
            "/repo/two" | "/elsewhere/wt" => "same-repo".to_string(),
            other => format!("hash-of-{other}"),
        };

        let windows = parse_workspace_windows_scoped(
            &two_project_workspace_state(),
            "/elsewhere/wt",
            scope_key,
        )
        .unwrap()
        .unwrap();

        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].id, "two::agent-1");
    }

    fn two_project_workspace_state() -> Value {
        json!({
            "kind": "workspace_state",
            "workspace": {
                "tabs": [
                    {
                        "project_root": "/repo/one",
                        "workspace": {
                            "windows": [window("one::agent-1", WindowPreset::Agent, Some("one"))],
                        },
                    },
                    {
                        "project_root": "/repo/two",
                        "workspace": {
                            "windows": [window("two::agent-1", WindowPreset::Agent, Some("two"))],
                        },
                    },
                ],
            },
        })
    }

    #[test]
    fn render_snapshot_lines_keeps_requested_tail() {
        assert_eq!(render_snapshot_lines("a\nb\nc\n", 2), "b\nc\n");
    }

    #[test]
    fn pane_sync_completion_rejects_duplicate_and_conflicting_outcomes() {
        let duplicate = json!({
            "kind": "pane_sync_complete",
            "empty_window_ids": ["tab::pane", "tab::pane"],
            "busy_window_ids": [],
            "unavailable_window_ids": [],
            "failed_window_ids": [],
        });
        let error = parse_pane_sync_completion(&duplicate)
            .expect_err("duplicate completion ids must fail closed");
        assert!(error.contains("duplicate id tab::pane"), "{error}");

        let conflicting = json!({
            "kind": "pane_sync_complete",
            "empty_window_ids": ["tab::pane"],
            "busy_window_ids": ["tab::pane"],
            "unavailable_window_ids": [],
            "failed_window_ids": [],
        });
        let error = parse_pane_sync_completion(&conflicting)
            .expect_err("conflicting completion outcomes must fail closed");
        assert!(
            error.contains("conflicting outcomes for tab::pane"),
            "{error}"
        );
    }

    /// Issue #3755 AC-2: a completed sync that could not inspect the target
    /// mutex is a stable structured outcome, not fifteen seconds of silence.
    #[test]
    fn read_pane_snapshot_reports_a_busy_target_from_the_completion_receipt() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _token = ScopedEnvOverride::set(
            gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV,
            "pane-read-capability",
        );
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build pane read test runtime");

        runtime.block_on(async {
            let project_root = "/repo/project";
            let pane_id = "tab-project::agent-project";
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind pane read mock");
            let address = listener.local_addr().expect("pane read mock address");
            let server = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.expect("accept pane read");
                let mut socket = tokio_tungstenite::accept_async(stream)
                    .await
                    .expect("accept pane read websocket");
                assert_eq!(next_frontend_kind(&mut socket).await, "frontend_ready");
                let state = workspace_state_for_test(
                    project_root,
                    vec![window(pane_id, WindowPreset::Agent, Some("codex"))],
                );
                socket
                    .send(Message::Text(state.to_string().into()))
                    .await
                    .expect("send pane read workspace state");
                socket
                    .send(Message::Text(
                        json!({
                            "kind": "pane_sync_complete",
                            "empty_window_ids": [],
                            "busy_window_ids": [pane_id],
                            "unavailable_window_ids": [],
                            "failed_window_ids": [],
                        })
                        .to_string()
                        .into(),
                    ))
                    .await
                    .expect("send pane read completion");
            });

            let error = read_pane_snapshot(
                &format!("ws://{address}/internal/pane-ws"),
                project_root,
                pane_id,
                DEFAULT_READ_LINES,
            )
            .await
            .expect_err("a busy target is an explicit read error");
            server.await.expect("pane read mock task");

            assert!(error.starts_with("pane read: pane_read_busy"), "{error}");
            assert!(error.contains(pane_id), "{error}");
        });
    }

    /// Issue #3755 AC-2: an idle pane with a legitimately empty terminal is a
    /// successful empty read once the backend says hydration is complete.
    #[test]
    fn read_pane_snapshot_accepts_an_explicitly_empty_target() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _token = ScopedEnvOverride::set(
            gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV,
            "pane-read-capability",
        );
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build pane read test runtime");

        runtime.block_on(async {
            let project_root = "/repo/project";
            let pane_id = "tab-project::agent-project";
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind empty pane read mock");
            let address = listener.local_addr().expect("empty pane read mock address");
            let server = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.expect("accept empty pane read");
                let mut socket = tokio_tungstenite::accept_async(stream)
                    .await
                    .expect("accept empty pane read websocket");
                assert_eq!(next_frontend_kind(&mut socket).await, "frontend_ready");
                let state = workspace_state_for_test(
                    project_root,
                    vec![window(pane_id, WindowPreset::Agent, Some("codex"))],
                );
                socket
                    .send(Message::Text(state.to_string().into()))
                    .await
                    .expect("send empty pane workspace state");
                socket
                    .send(Message::Text(
                        json!({
                            "kind": "pane_sync_complete",
                            "empty_window_ids": [pane_id],
                            "busy_window_ids": [],
                            "unavailable_window_ids": [],
                            "failed_window_ids": [],
                        })
                        .to_string()
                        .into(),
                    ))
                    .await
                    .expect("send empty pane completion");
            });

            let output = read_pane_snapshot(
                &format!("ws://{address}/internal/pane-ws"),
                project_root,
                pane_id,
                DEFAULT_READ_LINES,
            )
            .await
            .expect("explicitly empty pane read");
            server.await.expect("empty pane read mock task");

            assert_eq!(output, "");
        });
    }

    /// Issue #3755 compatibility: an older GUI has no completion receipt,
    /// but its snapshot remains sufficient for a non-empty pane read.
    #[test]
    fn read_pane_snapshot_accepts_a_legacy_snapshot_without_completion() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _token = ScopedEnvOverride::set(
            gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV,
            "pane-read-capability",
        );
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build legacy pane read runtime");

        runtime.block_on(async {
            let project_root = "/repo/project";
            let pane_id = "tab-project::agent-project";
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind legacy pane read mock");
            let address = listener
                .local_addr()
                .expect("legacy pane read mock address");
            let server = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.expect("accept legacy pane read");
                let mut socket = tokio_tungstenite::accept_async(stream)
                    .await
                    .expect("accept legacy pane read websocket");
                assert_eq!(next_frontend_kind(&mut socket).await, "frontend_ready");
                let state = workspace_state_for_test(
                    project_root,
                    vec![window(pane_id, WindowPreset::Agent, Some("codex"))],
                );
                socket
                    .send(Message::Text(state.to_string().into()))
                    .await
                    .expect("send legacy pane workspace state");
                socket
                    .send(Message::Text(
                        json!({
                            "kind": "terminal_snapshot",
                            "id": pane_id,
                            "data_base64": "bGVnYWN5IG91dHB1dAo=",
                        })
                        .to_string()
                        .into(),
                    ))
                    .await
                    .expect("send legacy pane snapshot");
            });

            let output = read_pane_snapshot(
                &format!("ws://{address}/internal/pane-ws"),
                project_root,
                pane_id,
                DEFAULT_READ_LINES,
            )
            .await
            .expect("legacy snapshot pane read");
            server.await.expect("legacy pane read mock task");

            assert_eq!(output, "legacy output\n");
        });
    }

    #[test]
    fn read_pane_snapshot_reports_an_unavailable_target() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _token = ScopedEnvOverride::set(
            gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV,
            "pane-read-capability",
        );
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build unavailable pane read runtime");

        runtime.block_on(async {
            let project_root = "/repo/project";
            let pane_id = "tab-project::agent-project";
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind unavailable pane read mock");
            let address = listener.local_addr().expect("pane read mock address");
            let server = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.expect("accept pane read");
                let mut socket = tokio_tungstenite::accept_async(stream)
                    .await
                    .expect("accept pane read websocket");
                assert_eq!(next_frontend_kind(&mut socket).await, "frontend_ready");
                let state = workspace_state_for_test(
                    project_root,
                    vec![window(pane_id, WindowPreset::Agent, Some("codex"))],
                );
                socket
                    .send(Message::Text(state.to_string().into()))
                    .await
                    .expect("send pane read workspace state");
                socket
                    .send(Message::Text(
                        json!({
                            "kind": "pane_sync_complete",
                            "empty_window_ids": [],
                            "busy_window_ids": [],
                            "unavailable_window_ids": [pane_id],
                            "failed_window_ids": [],
                        })
                        .to_string()
                        .into(),
                    ))
                    .await
                    .expect("send unavailable pane completion");
            });

            let error = read_pane_snapshot(
                &format!("ws://{address}/internal/pane-ws"),
                project_root,
                pane_id,
                DEFAULT_READ_LINES,
            )
            .await
            .expect_err("an unavailable target is explicit");
            server.await.expect("unavailable pane mock task");

            assert!(
                error.starts_with("pane read: pane_snapshot_unavailable"),
                "{error}"
            );
            assert!(error.contains(pane_id), "{error}");
        });
    }

    /// Issue #3755 AC-2: unrelated traffic cannot reset pane.read's response
    /// budget and stretch a structured error into an unbounded wait.
    #[test]
    fn read_pane_snapshot_uses_one_absolute_completion_deadline() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _token = ScopedEnvOverride::set(
            gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV,
            "pane-read-capability",
        );
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build pane deadline runtime");

        runtime.block_on(async {
            let project_root = "/repo/project";
            let pane_id = "tab-project::agent-project";
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind pane deadline mock");
            let address = listener.local_addr().expect("pane deadline mock address");
            let server = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.expect("accept pane deadline");
                let mut socket = tokio_tungstenite::accept_async(stream)
                    .await
                    .expect("accept pane deadline websocket");
                assert_eq!(next_frontend_kind(&mut socket).await, "frontend_ready");
                let state = workspace_state_for_test(
                    project_root,
                    vec![window(pane_id, WindowPreset::Agent, Some("codex"))],
                );
                socket
                    .send(Message::Text(state.to_string().into()))
                    .await
                    .expect("send pane deadline workspace state");
                loop {
                    if socket
                        .send(Message::Text(
                            json!({ "kind": "runtime_health", "snapshot": {} })
                                .to_string()
                                .into(),
                        ))
                        .await
                        .is_err()
                    {
                        break;
                    }
                    // test-hygiene: allow-short-duration Spacing of the fixture's unrelated frames; the client's own deadline decides.
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            });

            // The mock keeps sending unrelated frames until the client hangs
            // up, so a budget that restarted per frame would never expire.
            // Returning at all is the verdict; the outer timeout only turns
            // that hang into a failure.
            // test-hygiene: allow-wall-clock-deadline Hang guard; a per-frame budget never returns under the mock's endless frames.
            let error = tokio::time::timeout(
                PANE_TEST_HANG_GUARD,
                read_pane_snapshot_with_timeout(
                    &format!("ws://{address}/internal/pane-ws"),
                    project_root,
                    pane_id,
                    DEFAULT_READ_LINES,
                    // test-hygiene: allow-short-duration Absolute budget the read waits out; the mock never completes the sync, so a longer value only slows the test.
                    Duration::from_millis(50),
                ),
            )
            .await
            .expect("unrelated frames extended pane.read beyond its budget")
            .expect_err("missing completion must hit the absolute deadline");
            server.await.expect("pane deadline mock task");

            assert!(
                error.starts_with("pane read: pane_sync_incomplete"),
                "{error}"
            );
        });
    }

    fn workspace_state_for_test(project_root: &str, windows: Vec<PersistedWindowState>) -> Value {
        json!({
            "kind": "workspace_state",
            "workspace": {
                "tabs": [{
                    "project_root": project_root,
                    "workspace": { "windows": windows },
                }],
            },
        })
    }

    async fn next_frontend_json(
        socket: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    ) -> Value {
        let message = socket
            .next()
            .await
            .expect("frontend frame")
            .expect("valid frontend frame");
        let Message::Text(text) = message else {
            panic!("frontend frame must be text");
        };
        serde_json::from_str(text.as_ref()).expect("frontend frame JSON")
    }

    async fn next_frontend_kind(
        socket: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    ) -> String {
        let value = next_frontend_json(socket).await;
        value["kind"]
            .as_str()
            .expect("frontend frame kind")
            .to_string()
    }

    async fn spawn_window_list_mock(
        project_root: &'static str,
    ) -> (String, tokio::task::JoinHandle<String>) {
        spawn_window_list_response(workspace_state_for_test(
            project_root,
            vec![window(
                "tab-project::agent-project",
                WindowPreset::Agent,
                Some("codex"),
            )],
        ))
        .await
    }

    async fn spawn_window_list_response(state: Value) -> (String, tokio::task::JoinHandle<String>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind pane list mock");
        let address = listener.local_addr().expect("pane list mock address");
        let server = tokio::spawn(async move {
            let (stream, _) = listener
                .accept()
                .await
                .expect("accept pane list connection");
            let mut socket = tokio_tungstenite::accept_async(stream)
                .await
                .expect("accept pane list websocket");
            let request_kind = next_frontend_kind(&mut socket).await;
            socket
                .send(Message::Text(state.to_string().into()))
                .await
                .expect("send pane list workspace state");
            request_kind
        });

        (format!("ws://{address}/internal/pane-ws"), server)
    }

    #[test]
    fn issue_4193_pane_list_rejects_invalid_inventory_and_accepts_empty() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _token =
            ScopedEnvOverride::set(gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV, "pane-list-token");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("pane test runtime");
        runtime.block_on(async {
            let mut invalid = workspace_state_for_test(
                "/repo/project",
                vec![window("tab::agent", WindowPreset::Agent, Some("codex"))],
            );
            invalid["workspace"]["tabs"][0]["workspace"]["windows"][0]["status"] =
                json!("future_state");
            let (url, server) = spawn_window_list_response(invalid).await;
            let error = request_window_list(&url, "/repo/project")
                .await
                .expect_err("an unreadable inventory must not become an empty pane list");
            assert!(error.contains("invalid pane inventory"), "{error}");
            server.await.expect("pane mock");

            let (url, server) =
                spawn_window_list_response(workspace_state_for_test("/repo/project", vec![])).await;
            assert!(request_window_list(&url, "/repo/project")
                .await
                .unwrap()
                .is_empty());
            server.await.expect("empty pane mock");
        });
    }

    #[test]
    fn request_window_list_uses_lightweight_list_windows_request() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _token = ScopedEnvOverride::set(
            gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV,
            "pane-list-capability",
        );
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build pane list test runtime");

        runtime.block_on(async {
            let project_root = "/repo/project";
            let (ws_url, server) = spawn_window_list_mock(project_root).await;

            let windows = request_window_list(&ws_url, project_root)
                .await
                .expect("pane list response");
            let request_kind = server.await.expect("pane list mock task");

            assert_eq!(request_kind, "list_windows");
            assert_eq!(windows.len(), 1);
            assert_eq!(windows[0].id, "tab-project::agent-project");
        });
    }

    #[test]
    fn request_window_list_recovers_on_retry_after_backend_stall() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _token = ScopedEnvOverride::set(
            gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV,
            "pane-list-capability",
        );
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build pane list test runtime");

        runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind pane list mock");
            let address = listener.local_addr().expect("pane list mock address");
            let (release_tx, release_rx) = tokio::sync::oneshot::channel();
            let server = tokio::spawn(async move {
                let (stream, _) = listener
                    .accept()
                    .await
                    .expect("accept pane list connection");
                let mut socket = tokio_tungstenite::accept_async(stream)
                    .await
                    .expect("accept pane list websocket");
                assert_eq!(next_frontend_kind(&mut socket).await, "list_windows");
                // Model a dispatch holding replies beyond both response budgets.
                release_rx.await.expect("wait for the stall to clear");
                drop(socket);

                // The same backend answers a new request once the dispatch ends.
                let (stream, _) = listener.accept().await.expect("accept pane list retry");
                let mut socket = tokio_tungstenite::accept_async(stream)
                    .await
                    .expect("accept retry websocket");
                assert_eq!(next_frontend_kind(&mut socket).await, "list_windows");
                let state = workspace_state_for_test(
                    "/repo/project",
                    vec![window("tab::agent", WindowPreset::Agent, Some("codex"))],
                );
                socket
                    .send(Message::Text(state.to_string().into()))
                    .await
                    .expect("send recovered pane list");
            });

            let error = request_window_list_with_timeout(
                &format!("ws://{address}/internal/pane-ws"),
                "/repo/project",
                // test-hygiene: allow-short-duration Budget both rounds wait out against a mock that stays silent until released; a longer value only slows the test.
                Duration::from_millis(20),
                // test-hygiene: allow-short-duration Same waited-out budget for the fallback round.
                Duration::from_millis(20),
            )
            .await
            .expect_err("pane list response must time out");
            release_tx.send(()).expect("release pane list mock");
            let windows =
                request_window_list(&format!("ws://{address}/internal/pane-ws"), "/repo/project")
                    .await
                    .expect(
                        "retry must succeed after the stall clears without restarting the backend",
                    );
            server.await.expect("pane list mock task");
            assert_eq!(windows.len(), 1);
            assert_eq!(windows[0].id, "tab::agent");

            // Issue #3606 AC-3: a silent backend is named, not reported as a
            // bare give-up. #3510 raised the budget so a stalled instance still
            // answers; when it does not, the operator needs to know which of
            // the two conditions they are looking at.
            assert!(
                error.starts_with("pane list: pane_backend_unresponsive"),
                "{error}"
            );
        });
    }

    /// Issue #3510: the GUI answers pane requests from its single event loop,
    /// which stalls for seconds at a time while it drives long synchronous
    /// work (a Work/branch scan spawns tens of `git` processes per second).
    /// Measured replies are ~5ms when the loop is idle, so a client budget
    /// that gives up after two seconds turns an ordinary stall into a hard
    /// `pane.list` failure. The budget must outlast a multi-second stall.
    #[test]
    fn request_window_list_outlasts_a_multi_second_backend_stall() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _token = ScopedEnvOverride::set(
            gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV,
            "pane-list-capability",
        );
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build pane list test runtime");

        runtime.block_on(async {
            let project_root = "/repo/project";
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind pane list mock");
            let address = listener.local_addr().expect("pane list mock address");
            let server = tokio::spawn(async move {
                let (stream, _) = listener
                    .accept()
                    .await
                    .expect("accept pane list connection");
                let mut socket = tokio_tungstenite::accept_async(stream)
                    .await
                    .expect("accept pane list websocket");
                assert_eq!(next_frontend_kind(&mut socket).await, "list_windows");
                // The stalled event loop answers late, not never.
                tokio::time::sleep(Duration::from_millis(2_500)).await;
                let state = workspace_state_for_test(
                    project_root,
                    vec![window(
                        "tab-project::agent-project",
                        WindowPreset::Agent,
                        Some("codex"),
                    )],
                );
                socket
                    .send(Message::Text(state.to_string().into()))
                    .await
                    .expect("send pane list workspace state");
                // The caller drops the socket once it has the list, so a Close
                // frame — or nothing at all — means it never fell back.
                // test-hygiene: allow-wall-clock-deadline Observation window for an absence, not a wait: silence passes however long the host takes, and only a text or binary frame fails.
                match tokio::time::timeout(Duration::from_millis(200), socket.next()).await {
                    Err(_) | Ok(None) => true,
                    Ok(Some(frame)) => !matches!(frame, Ok(Message::Text(_) | Message::Binary(_))),
                }
            });

            let windows =
                request_window_list(&format!("ws://{address}/internal/pane-ws"), project_root)
                    .await
                    .expect("pane list must outlast a multi-second backend stall");
            let stayed_on_the_light_route = server.await.expect("pane list mock task");

            assert_eq!(windows.len(), 1);
            assert!(
                stayed_on_the_light_route,
                "a slow backend must not push pane list onto the heavy sync request"
            );
        });
    }

    /// Issue #3510: `gwtd` and the running GUI can disagree about the pane
    /// protocol whenever the app is upgraded in place but not restarted. A
    /// backend from before the lightweight route silently drops
    /// `list_windows`, so `pane.list` must still answer instead of failing
    /// for the whole upgrade window.
    #[test]
    fn request_window_list_falls_back_to_frontend_ready_on_older_backends() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _token = ScopedEnvOverride::set(
            gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV,
            "pane-list-capability",
        );
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build pane list test runtime");

        runtime.block_on(async {
            let project_root = "/repo/project";
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind pane list mock");
            let address = listener.local_addr().expect("pane list mock address");
            let server = tokio::spawn(async move {
                let (stream, _) = listener
                    .accept()
                    .await
                    .expect("accept pane list connection");
                let mut socket = tokio_tungstenite::accept_async(stream)
                    .await
                    .expect("accept pane list websocket");
                // An older backend rejects the unknown request without any
                // reply, exactly as `AgentPaneSessionScope::filter_inbound`
                // used to.
                let mut kinds = vec![next_frontend_kind(&mut socket).await];
                kinds.push(next_frontend_kind(&mut socket).await);
                let state = workspace_state_for_test(
                    project_root,
                    vec![window(
                        "tab-project::agent-project",
                        WindowPreset::Agent,
                        Some("codex"),
                    )],
                );
                socket
                    .send(Message::Text(state.to_string().into()))
                    .await
                    .expect("send pane list workspace state");
                kinds
            });

            let windows = request_window_list_with_timeout(
                &format!("ws://{address}/internal/pane-ws"),
                project_root,
                // test-hygiene: allow-short-duration Light-route budget the client waits out; the old backend never answers `list_windows`, so a longer value only slows the test.
                Duration::from_millis(50),
                // The fallback round's reply is what the test asserts on, so it
                // is bounded by a hang guard, not by the budget waited out above.
                PANE_TEST_HANG_GUARD,
            )
            .await
            .expect("pane list must answer through the compatibility fallback");
            let kinds = server.await.expect("pane list mock task");

            assert_eq!(kinds, vec!["list_windows", "frontend_ready"]);
            assert_eq!(windows.len(), 1);
            assert_eq!(windows[0].id, "tab-project::agent-project");
        });
    }

    #[test]
    fn scheduler_scan_client_sends_pathless_request_and_honors_ack() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _token = ScopedEnvOverride::set(
            gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV,
            "agent-capability-secret-sentinel",
        );
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build scan client test runtime");

        runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind scan client mock");
            let address = listener.local_addr().expect("scan client mock address");
            let server = tokio::spawn(async move {
                for (accepted, reason) in [(true, None), (false, Some("scan_already_in_flight"))] {
                    let (stream, _) = listener.accept().await.expect("accept scan client");
                    let mut socket = tokio_tungstenite::accept_async(stream)
                        .await
                        .expect("accept scan client websocket");
                    let request = next_frontend_json(&mut socket).await;
                    assert_eq!(
                        request,
                        json!({
                            "kind": "agent_issue_monitor_scan_now",
                            "expected_project_scope": "scope-123",
                        })
                    );
                    assert!(
                        request.get("project_root").is_none(),
                        "the client must not claim project scope"
                    );
                    socket
                        .send(Message::Text(
                            json!({
                                "kind": "issue_monitor_scan_request_result",
                                "accepted": accepted,
                                "reason": reason,
                            })
                            .to_string()
                            .into(),
                        ))
                        .await
                        .expect("send scan request result");
                }
            });
            let ws_url = format!("ws://{address}/internal/pane-ws");

            assert_eq!(
                request_scheduler_scan_now_async(&ws_url, "scope-123", None).await,
                Ok(())
            );
            assert_eq!(
                request_scheduler_scan_now_async(&ws_url, "scope-123", None).await,
                Err("scan_already_in_flight".to_string())
            );
            server.await.expect("scan client mock task");
        });
    }

    #[test]
    fn scheduler_scan_client_marks_post_send_response_loss_as_unknown() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _token = ScopedEnvOverride::set(
            gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV,
            "agent-capability-secret-sentinel",
        );
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build scan client test runtime");

        runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind scan client mock");
            let address = listener.local_addr().expect("scan client mock address");
            let server = tokio::spawn(async move {
                for close in [
                    None,
                    Some(tokio_tungstenite::tungstenite::protocol::CloseFrame {
                        code: CloseCode::Policy,
                        reason: "stale capability".into(),
                    }),
                ] {
                    let (stream, _) = listener.accept().await.expect("accept scan client");
                    let mut socket = tokio_tungstenite::accept_async(stream)
                        .await
                        .expect("accept scan client websocket");
                    let request = next_frontend_json(&mut socket).await;
                    assert_eq!(request["expected_project_scope"], "scope-123");
                    socket
                        .close(close)
                        .await
                        .expect("close after accepting request without a result");
                }
            });
            let ws_url = format!("ws://{address}/internal/pane-ws");

            assert_eq!(
                request_scheduler_scan_now_async(&ws_url, "scope-123", None).await,
                Err("scan_delivery_unknown".to_string())
            );
            assert_eq!(
                request_scheduler_scan_now_async(&ws_url, "scope-123", None).await,
                Err("gui_capability_rejected".to_string())
            );
            server.await.expect("scan client mock task");
        });
    }

    #[derive(Clone, Copy)]
    enum SelfCloseMockReply {
        Matching,
        Mismatched,
        UnrelatedThenMatching,
        CloseWithoutReply,
    }

    async fn spawn_close_pane_mock(
        project_root: &'static str,
        target: PersistedWindowState,
        post_close_windows: Option<Vec<PersistedWindowState>>,
        self_close_reply: SelfCloseMockReply,
    ) -> (String, tokio::task::JoinHandle<Vec<String>>) {
        let initial_state = workspace_state_for_test(project_root, vec![target]);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind pane mock");
        let address = listener.local_addr().expect("pane mock address");
        let server = tokio::spawn(async move {
            let mut received_kinds = Vec::new();
            for connection_index in 0..2 {
                let (stream, _) = listener.accept().await.expect("accept pane connection");
                let mut socket = tokio_tungstenite::accept_async(stream)
                    .await
                    .expect("accept pane websocket");

                received_kinds.push(next_frontend_kind(&mut socket).await);
                socket
                    .send(Message::Text(initial_state.to_string().into()))
                    .await
                    .expect("send workspace state");

                if connection_index == 1 {
                    let close = next_frontend_json(&mut socket).await;
                    received_kinds.push(
                        close["kind"]
                            .as_str()
                            .expect("close frontend kind")
                            .to_string(),
                    );
                    if let Some(windows) = post_close_windows.as_ref() {
                        let post_close_state =
                            workspace_state_for_test(project_root, windows.clone());
                        socket
                            .send(Message::Text(post_close_state.to_string().into()))
                            .await
                            .expect("send post-close workspace state");
                        // A removed window is observable while process teardown is
                        // still pending; only an explicit result can confirm exit.
                        // test-hygiene: allow-wall-clock-deadline Keep the mock socket alive until the real CLI confirmation deadline, without asserting elapsed time.
                        if let Ok(Some(Ok(Message::Text(text)))) = tokio::time::timeout(
                            PANE_CLOSE_RESULT_DEADLINE + Duration::from_secs(2),
                            socket.next(),
                        )
                        .await
                        {
                            let value: Value = serde_json::from_str(text.as_ref()).unwrap();
                            received_kinds.push(value["kind"].as_str().unwrap().to_string());
                            socket
                                .send(Message::Text(post_close_state.to_string().into()))
                                .await
                                .unwrap();
                        }
                    } else {
                        let request_id = close["request_id"]
                            .as_str()
                            .expect("self-close request correlation");
                        match self_close_reply {
                            SelfCloseMockReply::Matching
                            | SelfCloseMockReply::Mismatched
                            | SelfCloseMockReply::UnrelatedThenMatching => {
                                let response_request_id = match self_close_reply {
                                    SelfCloseMockReply::Matching
                                    | SelfCloseMockReply::UnrelatedThenMatching => request_id,
                                    SelfCloseMockReply::Mismatched => "wrong-request-id",
                                    SelfCloseMockReply::CloseWithoutReply => unreachable!(),
                                };
                                if matches!(
                                    self_close_reply,
                                    SelfCloseMockReply::UnrelatedThenMatching
                                ) {
                                    socket
                                        .send(Message::Text(
                                            json!({ "kind": "runtime_hook_event" })
                                                .to_string()
                                                .into(),
                                        ))
                                        .await
                                        .expect("send unrelated backend frame");
                                }
                                let accepted = json!({
                                    "kind": "pane_close_accepted",
                                    "request_id": response_request_id,
                                    "window_id": close["id"],
                                });
                                socket
                                    .send(Message::Text(accepted.to_string().into()))
                                    .await
                                    .expect("send self-close acceptance");
                            }
                            SelfCloseMockReply::CloseWithoutReply => {
                                socket.close(None).await.expect("close without acceptance");
                            }
                        }
                    }
                }
            }
            received_kinds
        });

        (format!("ws://{address}/internal/pane-ws"), server)
    }

    /// Issue #3629 backend mock: after `close_window`, reply with the explicit
    /// `pane_close_result` protocol instead of a workspace readback.
    async fn spawn_close_pane_result_mock(
        project_root: &'static str,
        target: PersistedWindowState,
        ok: bool,
        reason: Option<&'static str>,
        result_kind: &'static str,
    ) -> (String, tokio::task::JoinHandle<Vec<String>>) {
        let initial_state = workspace_state_for_test(project_root, vec![target]);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind pane result mock");
        let address = listener.local_addr().expect("pane result mock address");
        let server = tokio::spawn(async move {
            let mut received_kinds = Vec::new();
            for connection_index in 0..2 {
                let (stream, _) = listener.accept().await.expect("accept pane connection");
                let mut socket = tokio_tungstenite::accept_async(stream)
                    .await
                    .expect("accept pane websocket");

                received_kinds.push(next_frontend_kind(&mut socket).await);
                socket
                    .send(Message::Text(initial_state.to_string().into()))
                    .await
                    .expect("send workspace state");

                if connection_index == 1 {
                    let close = next_frontend_json(&mut socket).await;
                    received_kinds.push(
                        close["kind"]
                            .as_str()
                            .expect("close frontend kind")
                            .to_string(),
                    );
                    let result = json!({
                        "kind": result_kind,
                        "ok": ok,
                        "window_id": close["id"],
                        "reason": reason,
                    });
                    socket
                        .send(Message::Text(result.to_string().into()))
                        .await
                        .expect("send pane close result");
                }
            }
            received_kinds
        });

        (format!("ws://{address}/internal/pane-ws"), server)
    }

    /// Issue #3629 AC-12: a backend that answers with `pane_close_result`
    /// settles the close without any workspace readback round.
    #[test]
    fn workspace_close_waits_for_the_exact_host_result_and_propagates_refusal() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _token =
            ScopedEnvOverride::set(gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV, "pm-close-capability");
        let _session = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, "pm-session");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                for (ok, changed) in [(false, json!(false)), (true, json!("unknown")), (true, json!(false))] {
                    let (stream, _) = listener.accept().await.unwrap();
                    let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
                    let request = next_frontend_json(&mut socket).await;
                    assert_eq!(request, json!({"kind":"close_work","work_id":"work-1","close_kind":"discarded"}));
                    socket.send(Message::Text(json!({"kind":"work_close_result","work_id":"other","close_kind":"discarded","ok":true}).to_string().into())).await.unwrap();
                    socket.send(Message::Text(json!({"kind":"work_close_result","work_id":"work-1","close_kind":"discarded","ok":ok,"changed":changed,"retryable":!ok,"error":if ok {None} else {Some("refresh and retry")} }).to_string().into())).await.unwrap();
                }
                let (stream, _) = listener.accept().await.unwrap();
                let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
                next_frontend_json(&mut socket).await;
                socket.send(Message::Text("invalid JSON".into())).await.unwrap();
                for frame in [None, Some(CloseFrame { code: CloseCode::Away, reason: "shutting down".into() }), Some(CloseFrame { code: CloseCode::Policy, reason: "execution binding is no longer current".into() })] {
                    let (stream, _) = listener.accept().await.unwrap();
                    let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
                    next_frontend_json(&mut socket).await;
                    socket.send(Message::Close(frame)).await.unwrap();
                }
            });
            let url = format!("ws://{address}/internal/pane-ws");
            let refusal = close_work_async(&url, "work-1", "discarded").await.unwrap();
            assert_eq!(refusal["ok"], false);
            assert_eq!(refusal["retryable"], true);
            assert_eq!(refusal["error"], "refresh and retry");
            let invalid_result = close_work_async(&url, "work-1", "discarded").await.unwrap_err().to_string();
            assert!(invalid_result.contains("invalid Host"), "{invalid_result}");
            assert!(!invalid_result.starts_with("network error:"), "{invalid_result}");
            assert_eq!(close_work_async(&url, "work-1", "discarded").await.unwrap()["changed"], false);
            let invalid_json = close_work_async(&url, "work-1", "discarded").await.unwrap_err().to_string();
            assert!(invalid_json.contains("invalid JSON"), "{invalid_json}");
            assert!(!invalid_json.starts_with("network error:"), "{invalid_json}");
            for expected in ["without a reason", "shutting down"] {
                let lost_result = close_work_async(&url, "work-1", "discarded").await.unwrap_err().to_string();
                assert!(lost_result.starts_with("network error:"), "{lost_result}");
                assert!(lost_result.contains(expected), "{lost_result}");
            }
            let policy = close_work_async(&url, "work-1", "discarded").await.unwrap_err().to_string();
            assert!(!policy.starts_with("network error:"), "{policy}");
            assert!(policy.contains("execution binding is no longer current"), "{policy}");
            assert!(policy.contains("observation"), "{policy}");
            server.await.unwrap();
            let transport = close_work_async(&url, "work-1", "discarded").await.unwrap_err().to_string();
            assert!(transport.starts_with("network error:"), "{transport}");
        });
    }

    #[test]
    fn fleet_close_accepts_only_matching_correlated_receipts() {
        let unrelated = json!({"kind":"pane_close_result","window_id":"pane-a","ok":true});
        assert!(fleet_close_reply(&unrelated, "request-a", "pane-a").is_none());
        let mismatch = json!({"kind":"fleet_pane_close_result","request_id":"request-b","window_id":"pane-a","ok":true});
        assert!(fleet_close_reply(&mismatch, "request-a", "pane-a").is_none());
        let refusal = json!({"kind":"fleet_pane_close_result","request_id":"request-a","window_id":"pane-a","ok":false,"error":"runtime changed"});
        assert!(fleet_close_reply(&refusal, "request-a", "pane-a")
            .unwrap()
            .unwrap_err()
            .contains("runtime changed"));
        let success = json!({"kind":"fleet_pane_close_result","request_id":"request-a","window_id":"pane-a","ok":true});
        assert!(fleet_close_reply(&success, "request-a", "pane-a")
            .unwrap()
            .is_ok());
    }

    /// Serve one scripted `fleet_pane_list` reply per connection.
    fn serve_fleet_snapshots(
        snapshots: Vec<Value>,
    ) -> (std::net::SocketAddr, std::thread::JoinHandle<()>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let server = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async move {
                let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                for snapshot in snapshots {
                    let (stream, _) =
                    // test-hygiene: allow-wall-clock-deadline Bound fixture startup if the real WebSocket client never connects; scope assertions depend only on the received snapshot.
                        tokio::time::timeout(Duration::from_secs(5), listener.accept())
                            .await
                            .unwrap()
                            .unwrap();
                    let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
                    assert_eq!(next_frontend_kind(&mut socket).await, "list_fleet_panes");
                    socket
                        .send(Message::Text(snapshot.to_string().into()))
                        .await
                        .unwrap();
                }
            });
        });
        (address, server)
    }

    fn fleet_scope_env(home: &Path) -> (ScopedGwtHome, [ScopedEnvOverride; 2]) {
        (
            ScopedGwtHome::set(home),
            [
                ScopedEnvOverride::set(
                    gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV,
                    persist_runtime_evidence(home),
                ),
                ScopedEnvOverride::set(
                    gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV,
                    "fleet-scope-capability",
                ),
            ],
        )
    }

    #[test]
    fn fleet_windows_rejects_foreign_empty_snapshot() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _env = fleet_scope_env(home.path());
        let project = tempfile::tempdir().unwrap();
        let foreign = tempfile::tempdir().unwrap();
        let (address, server) = serve_fleet_snapshots(vec![
            json!({"kind":"fleet_pane_list","project_root":foreign.path(),"panes":[]}),
            json!({"kind":"fleet_pane_list","project_root":project.path(),"panes":[]}),
        ]);
        let _url = ScopedEnvOverride::set(
            GWT_PANE_WS_URL_ENV,
            format!("ws://{address}/internal/pane-ws"),
        );
        let wrong_project = fleet_windows(&project.path().to_string_lossy());
        let own_project = fleet_windows(&project.path().to_string_lossy());
        server.join().unwrap();
        assert!(
            wrong_project.is_err(),
            "an unrelated empty inventory is not a complete pane observation"
        );
        assert!(own_project.unwrap().is_empty());
    }

    /// Issue #7350: in the workspace-home layout (`<home>/<repo>.git` bare plus
    /// worktrees), the caller resolves the bare repository as its main root
    /// while the backend principal reports the workspace home. Both name the
    /// same project, so the snapshot must be accepted.
    #[test]
    fn fleet_windows_accepts_workspace_home_snapshot_for_bare_main_root() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _env = fleet_scope_env(home.path());
        let workspace = tempfile::tempdir().unwrap();
        let seed = workspace.path().join("seed");
        let bare = workspace.path().join("repo.git");
        let worktree = workspace.path().join("work/issue-1");
        let git = |args: &[&str]| {
            let args = [
                &["-c", "user.name=t", "-c", "user.email=t@example.com"],
                args,
            ]
            .concat();
            let output = gwt_core::process::run_git_logged(&args, None).expect("git");
            assert!(output.status.success(), "git {args:?}");
        };
        git(&["init", "-q", seed.to_str().unwrap()]);
        git(&[
            "-C",
            seed.to_str().unwrap(),
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "init",
        ]);
        git(&[
            "clone",
            "-q",
            "--bare",
            seed.to_str().unwrap(),
            bare.to_str().unwrap(),
        ]);
        std::fs::remove_dir_all(&seed).unwrap();
        git(&[
            "-C",
            bare.to_str().unwrap(),
            "worktree",
            "add",
            "-q",
            "-b",
            "work/issue-1",
            worktree.to_str().unwrap(),
        ]);
        let (address, server) = serve_fleet_snapshots(vec![json!({
            "kind":"fleet_pane_list",
            "project_root":workspace.path(),
            "panes":[],
        })]);
        let _url = ScopedEnvOverride::set(
            GWT_PANE_WS_URL_ENV,
            format!("ws://{address}/internal/pane-ws"),
        );
        let observed = fleet_windows(&worktree.to_string_lossy());
        server.join().unwrap();
        assert_eq!(observed, Ok(Vec::new()));
    }

    #[test]
    fn non_self_pane_close_consumes_backend_close_result() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _token = ScopedEnvOverride::set(
            gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV,
            "peer-close-capability",
        );
        let _session = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, "session-self");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build pane test runtime");

        runtime.block_on(async {
            for (result_kind, expected) in [
                ("pane_close_result", "closed agent-peer\n"),
                (
                    "pane_husk_removed",
                    "removed stopped pane view agent-peer (process-tree exit unconfirmed)\n",
                ),
            ] {
                let project_root = "/repo/peer";
                let mut peer = window("tab-peer::agent-peer", WindowPreset::Codex, Some("codex"));
                peer.session_id = Some("session-peer".to_string());
                let (ws_url, server) =
                    spawn_close_pane_result_mock(project_root, peer, true, None, result_kind).await;

                let result = close_pane(&ws_url, project_root, "agent-peer").await;
                let received_kinds = server.await.expect("pane result mock task");

                assert_eq!(result, Ok(expected.to_string()));
                assert_eq!(
                    received_kinds,
                    vec!["list_windows", "frontend_ready", "close_window"],
                    "an explicit close result must settle without a readback round"
                );
            }
        });
    }

    /// Issue #3629 AC-6/AC-12: a backend refusal is reported with the
    /// backend's own reason; the retired session-correlation guess must not
    /// reappear.
    #[test]
    fn non_self_pane_close_reports_backend_refusal_reason() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _token = ScopedEnvOverride::set(
            gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV,
            "peer-close-capability",
        );
        let _session = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, "session-self");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build pane test runtime");

        runtime.block_on(async {
            let project_root = "/repo/peer";
            let mut peer = window("tab-peer::agent-peer", WindowPreset::Codex, Some("codex"));
            peer.session_id = Some("session-peer".to_string());
            let (ws_url, server) = spawn_close_pane_result_mock(
                project_root,
                peer,
                false,
                Some("window is outside the authenticated project scope"),
                "pane_close_result",
            )
            .await;

            let error = close_pane(&ws_url, project_root, "agent-peer")
                .await
                .expect_err("backend refusal must surface as an error");
            server.await.expect("pane result mock task");

            assert!(
                error.contains("window is outside the authenticated project scope"),
                "the backend reason must be relayed verbatim, got: {error}"
            );
            assert!(
                !error.contains("may be this authenticated Session"),
                "the misleading session guess is retired (Issue #3629 AC-6), got: {error}"
            );
        });
    }

    #[test]
    fn self_pane_close_requires_matching_server_acceptance() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _token = ScopedEnvOverride::set(
            gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV,
            "self-close-capability",
        );
        let _session = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, "session-self");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build pane test runtime");

        runtime.block_on(async {
            let project_root = "/repo/self";
            let mut own = window("tab-self::agent-self", WindowPreset::Codex, Some("codex"));
            own.session_id = Some("session-self".to_string());
            let (ws_url, server) =
                spawn_close_pane_mock(project_root, own, None, SelfCloseMockReply::Matching).await;

            let result = close_pane(&ws_url, project_root, "agent-self").await;
            let received_kinds = server.await.expect("pane mock task");

            assert_eq!(result, Ok("close requested agent-self\n".to_string()));
            assert_eq!(
                received_kinds,
                vec!["list_windows", "frontend_ready", "close_window"],
                "self-close must not send a second frontend_ready after revocation"
            );
        });
    }

    #[test]
    fn issue_3713_self_close_rejection_reports_board_read_recovery() {
        let refusal = json!({"kind": "pane_close_result", "window_id": "tab::own", "ok": false,
            "reason": "unread owner evidence; run board.show with all:true"});
        let error = parse_pane_close_acceptance(&refusal, "request", "tab::own")
            .expect_err("a direct self-close refusal must preserve its recovery reason");
        assert!(error.contains("board.show"), "{error}");
        assert_eq!(
            parse_pane_close_acceptance(&refusal, "request", "tab::other"),
            Ok(false)
        );
    }

    #[test]
    fn issue_3713_correlated_self_close_relays_the_direct_socket_refusal() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _token = ScopedEnvOverride::set(
            gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV,
            "self-close-capability",
        );
        let _session = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, "session-self");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let mut own = window("tab::own", WindowPreset::Codex, Some("codex"));
            own.session_id = Some("session-self".into());
            let (url, server) = spawn_close_pane_result_mock(
                "/repo/self",
                own,
                false,
                Some("unread owner evidence; run board.show all:true"),
                "pane_close_result",
            )
            .await;
            let error = close_pane(&url, "/repo/self", "own")
                .await
                .expect_err("read gate must refuse self-close");
            assert!(error.contains("board.show"), "{error}");
            let received = server.await.unwrap();
            assert_eq!(
                received,
                vec!["list_windows", "frontend_ready", "close_window"]
            );
        });
    }

    #[test]
    fn self_pane_close_ignores_unrelated_frames_before_matching_acceptance() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _token = ScopedEnvOverride::set(
            gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV,
            "self-close-capability",
        );
        let _session = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, "session-self");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build pane test runtime");

        runtime.block_on(async {
            let project_root = "/repo/self";
            let mut own = window("tab-self::agent-self", WindowPreset::Codex, Some("codex"));
            own.session_id = Some("session-self".to_string());
            let (ws_url, server) = spawn_close_pane_mock(
                project_root,
                own,
                None,
                SelfCloseMockReply::UnrelatedThenMatching,
            )
            .await;

            let result = close_pane(&ws_url, project_root, "agent-self").await;
            server.await.expect("pane mock task");

            assert_eq!(result, Ok("close requested agent-self\n".to_string()));
        });
    }

    /// Issue #3606 AC-3: a gwt instance can accept the pane WebSocket and then
    /// answer nothing — that is what a saturated backend looks like from here.
    /// "timed out waiting for backend response" says only that the caller gave
    /// up; the operator still has to guess whether the instance is dead, busy,
    /// serving another project, or the wrong instance entirely. The error has
    /// to name the condition.
    #[test]
    fn a_silent_backend_is_named_rather_than_reported_as_a_bare_timeout() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build pane test runtime");

        runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind silent mock");
            let address = listener.local_addr().expect("silent mock address");
            let server = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.expect("accept silent connection");
                let socket = tokio_tungstenite::accept_async(stream)
                    .await
                    .expect("accept silent websocket");
                // Hold the connection open and never answer.
                tokio::time::sleep(Duration::from_secs(30)).await;
                drop(socket);
            });
            let (mut socket, _) = connect_async(format!("ws://{address}/internal/pane-ws"))
                .await
                .expect("connect silent websocket");

            let error = next_workspace_windows_with_timeout(
                &mut socket,
                "/tmp/project",
                "pane list",
                Duration::from_millis(300),
            )
            .await
            .expect_err("a silent backend must be reported");

            assert!(
                error.contains("pane_backend_unresponsive"),
                "the refusal must carry a stable, greppable condition: {error}"
            );
            assert!(
                error.contains("pane list"),
                "the refusal must say which operation gave up: {error}"
            );
            // Issue #4257 AC-2: report what was observed, not a guessed cause.
            // The live case behind "saturated instance" was an idle process
            // whose GUI event loop was held by one long dispatch.
            assert!(
                !error.contains("saturated"),
                "the refusal must not assert a cause it did not observe: {error}"
            );
            assert!(
                error.contains("connected") && error.contains("300ms"),
                "the refusal must state the observed facts (connection, wait): {error}"
            );
            assert!(
                error.contains("gwt.frontend.timing"),
                "the refusal must point at the event-loop stall evidence: {error}"
            );
            assert!(
                error.contains("temporary GUI stall") && error.contains("replies resume"),
                "the refusal must explain that a dispatch stall can recover: {error}"
            );
            assert!(
                error.contains("Wait 2.5 seconds and retry"),
                "the refusal must recommend a concrete retry interval: {error}"
            );
            server.abort();
            let _ = server.await;
        });
    }

    /// Issue #3606 AC-3: a backend that is talking but never sends the project's
    /// `workspace_state` is a different condition from a silent one, and the
    /// operator's next move differs — this instance is serving something else.
    #[test]
    fn a_talkative_backend_without_workspace_state_is_a_distinct_condition() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build pane test runtime");

        runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind chatty mock");
            let address = listener.local_addr().expect("chatty mock address");
            let server = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.expect("accept chatty connection");
                let mut socket = tokio_tungstenite::accept_async(stream)
                    .await
                    .expect("accept chatty websocket");
                loop {
                    if socket
                        .send(Message::Text(
                            json!({ "kind": "runtime_hook_event" }).to_string().into(),
                        ))
                        .await
                        .is_err()
                    {
                        break;
                    }
                    // test-hygiene: allow-short-duration Spacing of the fixture's unrelated frames; the client's own deadline decides.
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            });
            let (mut socket, _) = connect_async(format!("ws://{address}/internal/pane-ws"))
                .await
                .expect("connect chatty websocket");

            let error = next_workspace_windows_with_timeout(
                &mut socket,
                "/tmp/project",
                "pane list",
                Duration::from_millis(300),
            )
            .await
            .expect_err("a backend that never sends workspace_state must be reported");

            assert!(
                error.contains("pane_backend_state_missing"),
                "a talking backend is not an unresponsive one: {error}"
            );
            assert!(
                !error.contains("pane_backend_unresponsive"),
                "the two conditions must not be conflated: {error}"
            );
            drop(socket);
            server.abort();
            let _ = server.await;
        });
    }

    #[test]
    fn self_pane_close_absolute_deadline_is_not_extended_by_unrelated_frames() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build pane test runtime");

        runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind flood mock");
            let address = listener.local_addr().expect("flood mock address");
            let server = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.expect("accept flood connection");
                let mut socket = tokio_tungstenite::accept_async(stream)
                    .await
                    .expect("accept flood websocket");
                loop {
                    if socket
                        .send(Message::Text(
                            json!({ "kind": "runtime_hook_event" }).to_string().into(),
                        ))
                        .await
                        .is_err()
                    {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            });
            let (mut socket, _) = connect_async(format!("ws://{address}/internal/pane-ws"))
                .await
                .expect("connect flood websocket");

            // The mock floods unrelated frames until the client hangs up, so a
            // deadline that restarted per frame would never expire. Returning
            // at all is the verdict; the outer timeout only turns that hang
            // into a failure.
            // test-hygiene: allow-wall-clock-deadline Hang guard; a per-frame deadline never returns under the mock's flood.
            let error = tokio::time::timeout(
                PANE_TEST_HANG_GUARD,
                wait_for_pane_close_acceptance(
                    &mut socket,
                    "expected-request",
                    "tab-self::agent-self",
                    // test-hygiene: allow-short-duration Absolute deadline the wait exhausts; the mock never sends the acceptance, so a longer value only slows the test.
                    Duration::from_millis(50),
                ),
            )
            .await
            .expect("absolute deadline was extended by unrelated traffic")
            .expect_err("unrelated frames must not extend the absolute deadline");

            assert!(error.contains("timed out"), "{error}");
            drop(socket);
            server.abort();
            let _ = server.await;
        });
    }

    #[test]
    fn pm_message_result_wait_covers_the_server_acceptance_window() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build pane test runtime");

        runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind delayed PM result mock");
            let address = listener.local_addr().expect("PM result mock address");
            let server = tokio::spawn(async move {
                let (stream, _) = listener
                    .accept()
                    .await
                    .expect("accept PM result connection");
                let mut socket = tokio_tungstenite::accept_async(stream)
                    .await
                    .expect("accept PM result websocket");
                tokio::time::sleep(Duration::from_millis(2_100)).await;
                socket
                    .send(Message::Text(
                        json!({
                            "kind": "pm_message_send_result",
                            "operation_id": "00000000-0000-4000-8000-000000000001",
                            "status": "delivered",
                            "window_id": "tab::agent",
                            "reason": null,
                        })
                        .to_string()
                        .into(),
                    ))
                    .await
                    .expect("send delayed PM result");
            });
            let (mut socket, _) = connect_async(format!("ws://{address}/internal/pane-ws"))
                .await
                .expect("connect delayed PM result websocket");

            let reply = wait_for_pm_message_send_result(
                &mut socket,
                "00000000-0000-4000-8000-000000000001",
                "tab::agent",
                Duration::from_millis(2_500),
            )
            .await
            .expect("server result inside its acceptance window");

            assert_eq!(reply.status, "delivered");
            server.await.expect("PM result mock task");
        });
    }

    #[test]
    fn pm_message_transport_replay_reuses_exact_operation_and_target() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _token = ScopedEnvOverride::set(gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV, "pm-capability");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build pane test runtime");

        runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind PM replay mock");
            let address = listener.local_addr().expect("PM replay mock address");
            let mut target = window("tab::codex-1", WindowPreset::Codex, Some("codex"));
            target.session_id = Some("codex-session".to_string());
            let workspace = workspace_state_for_test("/repo/pm", vec![target]);
            let server = tokio::spawn(async move {
                let mut mutations = Vec::new();
                for attempt in 0..2 {
                    let (stream, _) = listener.accept().await.expect("accept PM connection");
                    let mut socket = tokio_tungstenite::accept_async(stream)
                        .await
                        .expect("accept PM websocket");
                    assert_eq!(next_frontend_kind(&mut socket).await, "frontend_ready");
                    socket
                        .send(Message::Text(workspace.to_string().into()))
                        .await
                        .expect("send workspace state");
                    let mutation = next_frontend_json(&mut socket).await;
                    mutations.push(mutation.clone());
                    if attempt == 0 {
                        socket.close(None).await.expect("drop first response");
                    } else {
                        socket
                            .send(Message::Text(
                                json!({
                                    "kind": "pm_message_send_result",
                                    "operation_id": mutation["operation_id"],
                                    "status": "delivered",
                                    "window_id": mutation["window_id"],
                                    "reason": null,
                                })
                                .to_string()
                                .into(),
                            ))
                            .await
                            .expect("send replay result");
                    }
                }
                mutations
            });
            let result = send_pm_pane_input(
                &format!("ws://{address}/internal/pane-ws"),
                None,
                "codex-1",
                "same operation\nbody\n",
                None,
                None,
            )
            .await;
            let mutations = server.await.expect("PM replay mock task");
            assert_eq!(mutations[0]["text"], "same operation\nbody\n\r");

            let output = result.expect("replayed delivery succeeds");
            assert!(output.contains("pm message delivered to tab::codex-1"));
            assert!(output.contains(mutations[0]["operation_id"].as_str().unwrap()));
            assert_eq!(mutations.len(), 2);
            assert_eq!(mutations[0]["kind"], "pm_pane_send_input");
            assert_eq!(mutations[0]["operation_id"], mutations[1]["operation_id"]);
            assert_eq!(mutations[0]["window_id"], mutations[1]["window_id"]);
            assert_eq!(mutations[0]["text"], mutations[1]["text"]);
        });
    }

    /// Issue #3897: unresolved delivery and unavailable replay must remain
    /// distinct from refusal and failure, and every result must retain the
    /// identity needed for same-operation recovery.
    #[test]
    fn pm_message_unconfirmed_lost_refused_and_failed_are_distinct_caller_outcomes() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _token = ScopedEnvOverride::set(gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV, "pm-capability");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build pane test runtime");

        runtime.block_on(async {
            let mut outcomes = Vec::new();
            for (status, reason) in [
                ("unconfirmed", "submit was not acknowledged"),
                ("lost", "the original target pane is no longer available"),
                ("failed", "input mutation was refused"),
                (
                    "refused",
                    "self-delivery to PM window tab::codex-1 is refused",
                ),
                ("unverified", "older peer has no target acknowledgement"),
            ] {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                    .await
                    .expect("bind PM outcome mock");
                let address = listener.local_addr().expect("PM outcome mock address");
                let mut target = window("tab::codex-1", WindowPreset::Codex, Some("codex"));
                target.session_id = Some("codex-session".to_string());
                let workspace = workspace_state_for_test("/repo/pm", vec![target]);
                let server = tokio::spawn(async move {
                    let (stream, _) = listener.accept().await.expect("accept PM connection");
                    let mut socket = tokio_tungstenite::accept_async(stream)
                        .await
                        .expect("accept PM websocket");
                    assert_eq!(next_frontend_kind(&mut socket).await, "frontend_ready");
                    socket
                        .send(Message::Text(workspace.to_string().into()))
                        .await
                        .expect("send workspace state");
                    let mutation = next_frontend_json(&mut socket).await;
                    socket
                        .send(Message::Text(
                            json!({
                                "kind": "pm_message_send_result",
                                "operation_id": mutation["operation_id"],
                                "status": status,
                                "window_id": mutation["window_id"],
                                "reason": reason,
                            })
                            .to_string()
                            .into(),
                        ))
                        .await
                        .expect("send PM outcome");
                    mutation["operation_id"].as_str().unwrap().to_string()
                });
                let outcome = send_pm_pane_input(
                    &format!("ws://{address}/internal/pane-ws"),
                    None,
                    "codex-1",
                    "one outcome body",
                    None,
                    None,
                )
                .await;
                let operation_id = server.await.expect("PM outcome mock task");
                assert_eq!(
                    outcome.is_ok(),
                    matches!(status, "unconfirmed" | "unverified")
                );
                outcomes.push(match outcome {
                    Ok(message) => message,
                    Err(error) => error,
                });
                assert!(outcomes.last().unwrap().contains(&operation_id));
            }

            let unconfirmed = &outcomes[0];
            let lost = &outcomes[1];
            let failed = &outcomes[2];
            let refused = &outcomes[3];
            assert!(
                unconfirmed.contains("unconfirmed")
                    && unconfirmed.contains("submit was not acknowledged")
                    && !unconfirmed.contains("pm message failed")
                    && !unconfirmed.contains("pm message delivered")
                    && !unconfirmed.contains("pm message submitted"),
                "{unconfirmed}"
            );
            assert!(
                lost.contains("replay is unavailable")
                    && lost.contains("original target pane")
                    && !lost.contains("undelivered")
                    && !lost.contains("never executed"),
                "{lost}"
            );
            assert!(
                failed.contains("pm message failed") && !failed.contains("unverified"),
                "{failed}"
            );
            assert!(
                refused.contains("pm message refused")
                    && refused.contains("self-delivery")
                    && refused.contains("tab::codex-1")
                    && !refused.contains("invalid status"),
                "{refused}"
            );
            assert!(outcomes[4].contains("unconfirmed"), "{}", outcomes[4]);
        });
    }

    #[test]
    fn pm_message_transport_failure_retains_the_operation_identity() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _token = ScopedEnvOverride::set(gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV, "pm-capability");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build pane test runtime");
        let error = runtime
            .block_on(send_pm_pane_input(
                "ws://127.0.0.1:0/internal/pane-ws",
                None,
                "codex-1",
                "status",
                None,
                None,
            ))
            .expect_err("unreachable transport must not report a delivery");
        let operation_id = error
            .split("(operation ")
            .nth(1)
            .and_then(|tail| tail.split_once(')').map(|(id, _)| id))
            .expect("even a transport error must retain its operation identity");
        assert!(uuid::Uuid::parse_str(operation_id).is_ok(), "{error}");
        assert!(error.contains("requested target codex-1"), "{error}");

        runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let mut target = window("tab::codex-1", WindowPreset::Codex, Some("codex"));
            target.session_id = Some("codex-session".into());
            let workspace = workspace_state_for_test("/repo/pm", vec![target]);
            let server = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
                assert_eq!(next_frontend_kind(&mut socket).await, "frontend_ready");
                socket
                    .send(Message::Text(workspace.to_string().into()))
                    .await
                    .unwrap();
                let mutation = next_frontend_json(&mut socket).await;
                socket.close(None).await.unwrap();
                mutation["operation_id"].as_str().unwrap().to_string()
            });
            let error = send_pm_pane_input(
                &format!("ws://{address}/internal/pane-ws"),
                None,
                "codex-1",
                "status",
                None,
                None,
            )
            .await
            .expect_err("response loss and an unavailable replay remain unresolved");
            let operation_id = server.await.expect("response-loss mock task");
            assert!(error.contains(&operation_id), "{error}");
            assert!(error.contains("(target tab::codex-1)"), "{error}");
        });
    }

    /// Issue #9163: a message for an Issue reaches no agent of another one, and
    /// is looked up and kept in one project.
    #[test]
    fn a_message_for_an_issue_is_refused_when_its_pane_or_project_is_another() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _token = ScopedEnvOverride::set(gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV, "pm-capability");
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        gwt_github::Cache::new(
            crate::issue_cache::issue_cache_root_for_repo_path_or_detached(&repo),
        )
        .write_snapshot(&gwt_github::IssueSnapshot {
            number: gwt_github::IssueNumber(7),
            author_login: None,
            title: "Task".into(),
            body: String::new(),
            labels: Vec::new(),
            state: gwt_github::IssueState::Open,
            updated_at: gwt_github::UpdatedAt::new("t1"),
            comments: Vec::new(),
        })
        .unwrap();
        let root = repo.display().to_string();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("ws://{}/internal/pane-ws", listener.local_addr().unwrap());
            let project = root.clone();
            // The pane is picked for Issue 7 and works on Issue 8 a moment later.
            let server = tokio::spawn(async move {
                for issue in [7, 8] {
                    let mut agent = window("tab::codex-1", WindowPreset::Codex, Some("codex"));
                    agent.session_id = Some("codex-session".into());
                    agent.linked_issue_number = Some(issue);
                    let (stream, _) = listener.accept().await.unwrap();
                    let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
                    next_frontend_kind(&mut socket).await;
                    let workspace = workspace_state_for_test(&project, vec![agent]);
                    socket
                        .send(Message::Text(workspace.to_string().into()))
                        .await
                        .unwrap();
                    // Nothing follows: the caller hangs up.
                    if issue == 8 {
                        assert!(!matches!(socket.next().await, Some(Ok(Message::Text(_)))));
                    }
                }
            });
            let receipts = crate::cli::message_receipts_path(&repo);
            let elsewhere = home.path().join("other/pm-delivery-receipts.jsonl");
            let send = |receipt_path| {
                send_pm_message_to_issue(
                    &url,
                    &root,
                    7,
                    "rebase",
                    None,
                    PmMessageTracking {
                        receipt_path,
                        reply_timeout_secs: None,
                        replaces: None,
                        for_issue: None,
                    },
                )
            };
            let error = send(&elsewhere).await.unwrap_err();
            assert!(error.contains("different projects"), "{error}");
            let error = send(&receipts).await.unwrap_err();
            assert!(error.contains("no longer works on Issue #7"), "{error}");
            server.await.unwrap();
            assert!(!receipts.with_file_name("pm-messages.jsonl").exists());
        });
    }

    #[test]
    fn pm_message_replay_reads_the_receipt_after_the_exact_target_disappears() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _token = ScopedEnvOverride::set(gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV, "pm-capability");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build pane test runtime");
        runtime.block_on(async {
            let operation_id = "72fc3cd4-ad49-43e3-bf3d-d791357643c2";
            let target = "tab::former-codex";
            for status in ["lost", "delivered"] {
                let command = super::super::json_envelope::parse_operation(
                    "pm.message.send",
                    &json!({"id": target, "text": "original body", "operation_id": operation_id}),
                )
                .expect("same-operation replay must be a public input");
                let crate::cli::CliCommand::Pane(command) = command else {
                    panic!("PM message must dispatch to the pane operation");
                };
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                    .await
                    .expect("bind receipt replay mock");
                let address = listener.local_addr().unwrap();
                let workspace = workspace_state_for_test("/repo/pm", vec![]);
                let server = tokio::spawn(async move {
                    let (stream, _) = listener.accept().await.unwrap();
                    let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
                    assert_eq!(next_frontend_kind(&mut socket).await, "frontend_ready");
                    socket.send(Message::Text(workspace.to_string().into())).await.unwrap();
                    let mutation = next_frontend_json(&mut socket).await;
                    assert_eq!(mutation["operation_id"], operation_id);
                    assert_eq!(mutation["window_id"], target);
                    socket.send(Message::Text(json!({
                        "kind": "pm_message_send_result",
                        "operation_id": operation_id,
                        "window_id": target,
                        "status": status,
                        "reason": if status == "lost" { Some("original target is gone") } else { None },
                    }).to_string().into())).await.unwrap();
                });
                let result = run_async(&format!("ws://{address}/internal/pane-ws"), "/repo/pm", None, command).await;
                let output = if status == "delivered" {
                    result.expect("verified receipt is readable after target teardown")
                } else {
                    let error = result.expect_err("unavailable replay must remain a distinct outcome");
                    assert!(error.contains("replay is unavailable"), "{error}");
                    error
                };
                assert!(output.contains(operation_id), "{output}");
                assert!(output.contains(target), "{output}");
                server.await.expect("receipt replay mock task");
            }
        });
    }

    #[test]
    fn own_pane_close_never_reports_success_without_matching_ambient_session() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _token = ScopedEnvOverride::set(
            gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV,
            "self-close-capability",
        );
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build pane test runtime");

        runtime.block_on(async {
            for ambient_session in [None, Some("different-session")] {
                let _session = match ambient_session {
                    Some(session_id) => ScopedEnvOverride::set(GWT_SESSION_ID_ENV, session_id),
                    None => ScopedEnvOverride::unset(GWT_SESSION_ID_ENV),
                };
                let project_root = "/repo/self";
                let mut own = window("tab-self::agent-self", WindowPreset::Codex, Some("codex"));
                own.session_id = Some("session-self".to_string());
                let (ws_url, server) = spawn_close_pane_mock(
                    project_root,
                    own.clone(),
                    Some(vec![own]),
                    SelfCloseMockReply::Matching,
                )
                .await;

                let error = close_pane(&ws_url, project_root, "agent-self")
                    .await
                    .expect_err("rejected uncorrelated self-close must not report success");
                let received_kinds = server.await.expect("pane mock task");

                // Issue #3629 AC-6: without an explicit close result, the CLI
                // reports only the observed fact instead of guessing at
                // session correlation. A current backend names the cause in
                // its `pane_close_result` refusal instead.
                assert!(error.contains("not confirmed"), "{error}");
                assert_eq!(
                    received_kinds,
                    vec!["list_windows", "frontend_ready", "close_window"]
                );
            }
        });
    }

    #[test]
    fn self_pane_close_rejects_disconnect_without_acceptance() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _token = ScopedEnvOverride::set(
            gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV,
            "self-close-capability",
        );
        let _session = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, "session-self");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build pane test runtime");

        runtime.block_on(async {
            let project_root = "/repo/self";
            let mut own = window("tab-self::agent-self", WindowPreset::Codex, Some("codex"));
            own.session_id = Some("session-self".to_string());
            let (ws_url, server) = spawn_close_pane_mock(
                project_root,
                own,
                None,
                SelfCloseMockReply::CloseWithoutReply,
            )
            .await;

            let error = close_pane(&ws_url, project_root, "agent-self")
                .await
                .expect_err("disconnect before acceptance must fail");
            let received_kinds = server.await.expect("pane mock task");

            assert!(error.starts_with("pane "), "{error}");
            assert_eq!(
                received_kinds,
                vec!["list_windows", "frontend_ready", "close_window"]
            );
        });
    }

    #[test]
    fn self_pane_close_rejects_mismatched_acceptance() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _token = ScopedEnvOverride::set(
            gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV,
            "self-close-capability",
        );
        let _session = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, "session-self");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build pane test runtime");

        runtime.block_on(async {
            let project_root = "/repo/self";
            let mut own = window("tab-self::agent-self", WindowPreset::Codex, Some("codex"));
            own.session_id = Some("session-self".to_string());
            let (ws_url, server) =
                spawn_close_pane_mock(project_root, own, None, SelfCloseMockReply::Mismatched)
                    .await;

            let error = close_pane(&ws_url, project_root, "agent-self")
                .await
                .expect_err("mismatched acceptance must fail");
            server.await.expect("pane mock task");

            assert!(error.starts_with("pane "), "{error}");
        });
    }

    #[test]
    fn non_self_pane_close_requires_exit_confirmation_after_window_removal() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _token = ScopedEnvOverride::set(
            gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV,
            "peer-close-capability",
        );
        let _session = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, "session-self");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build pane test runtime");

        runtime.block_on(async {
            let project_root = "/repo/peer";
            let mut peer = window("tab-peer::agent-peer", WindowPreset::Codex, Some("codex"));
            peer.session_id = Some("session-peer".to_string());
            let (ws_url, server) = spawn_close_pane_mock(
                project_root,
                peer,
                Some(Vec::new()),
                SelfCloseMockReply::Matching,
            )
            .await;

            let result = close_pane(&ws_url, project_root, "agent-peer").await;
            let received_kinds = server.await.expect("pane mock task");

            let error = result.expect_err("window removal cannot prove process-tree exit");
            assert!(error.contains("not confirmed"), "{error}");
            assert_eq!(
                received_kinds,
                vec!["list_windows", "frontend_ready", "close_window"],
                "an unconfirmed close must not use window absence as success"
            );
        });
    }
}
