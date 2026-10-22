//! Capability-authenticated pane requests executed by the project owner.

use super::owner::{
    CloseExactRequest, ProjectRuntime, ProjectRuntimeCommand, ProjectRuntimeOutput,
};
use crate::{
    agent_capability::*, project_transport::OutboundEvent, BackendEvent, WindowProcessStatus,
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

pub(super) struct PendingAgentSelfClose {
    target: CloseExactRequest,
    ticket: AgentSelfCloseCapabilityTicket,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ProjectionCloseRequest {
    pub request_id: String,
    pub window_id: String,
    pub session_id: Option<String>,
}
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ProjectionCloseResult {
    pub request: ProjectionCloseRequest,
    pub closed: bool,
}
pub(super) struct PendingProjectionClose {
    request: ProjectionCloseRequest,
    client_id: String,
    deadline: Instant,
}

/// Agents whose missing-binary launch failure should be rewritten into an
/// actionable install hint instead of leaking the raw PTY/PATH error. Each
/// entry maps the spawn command token that appears in the raw error
/// (`Unable to spawn <command>`) to the user-facing guidance.
///
/// SPEC-3151 FR-003: OpenCode joined the table so a missing `opencode` binary
/// with no available package runner surfaces install guidance rather than
/// `No viable candidates found in PATH`.
/// Recovery route appended to the owner-mismatch binding refusal.
///
/// Issue #3489: the refusal fails the launch before the PTY starts, so the pane
/// shows this one line and nothing else. The refusal itself names the Session
/// and both owners; this names what to do next so the window is not a dead end.
const EXECUTION_BINDING_OWNER_MISMATCH_RECOVERY: &str = concat!(
    ". Run the execution.status JSON operation for the exact recovery route, ",
    "then use Continue work on the owner's Work to create a successor, ",
    "or start a fresh launch for that owner."
);

const MISSING_BINARY_INSTALL_HINTS: &[(&str, &str)] = &[
    (
        "agy",
        concat!(
            "Antigravity CLI (`agy`) was not found in PATH. ",
            "Install it with: curl -fsSL https://antigravity.google/cli/install.sh | bash. ",
            "If it is already installed, ensure ~/.local/bin or the install directory is on PATH and ",
            "restart gwt."
        ),
    ),
    (
        "opencode",
        concat!(
            "OpenCode (`opencode`) was not found and no npm package runner (bunx/npx) is available. ",
            "Select a non-`Installed` version in the Launch wizard to run it via bunx/npx, ",
            "or install it with: npm i -g opencode-ai ",
            "(or: curl -fsSL https://opencode.ai/install | bash, ",
            "or: brew install anomalyco/tap/opencode). ",
            "If it is already installed, ensure the install directory is on PATH and restart gwt."
        ),
    ),
];

pub fn user_facing_launch_error_detail(detail: &str) -> String {
    if let Some(hint) = missing_binary_install_hint(detail) {
        return hint.to_string();
    }
    if detail.contains(gwt_agent::EXECUTION_BINDING_OWNER_MISMATCH) {
        return format!("{detail}{EXECUTION_BINDING_OWNER_MISMATCH_RECOVERY}");
    }
    detail.to_string()
}

fn missing_binary_install_hint(detail: &str) -> Option<&'static str> {
    MISSING_BINARY_INSTALL_HINTS
        .iter()
        .find(|(command, _)| {
            is_missing_binary_error(detail, command)
                || is_unresolved_preflight_runner_error(detail, command)
        })
        .map(|(_, hint)| *hint)
}

/// SPEC-3864 FR-008: the preflight health check
/// (`resolve_host_runner_health_checked`) fails before any PTY spawn with
/// `<Display name> installed runner failed its health check ... direct
/// runner executable not resolved ...`. That is the same "binary is
/// missing" condition as `Unable to spawn <command>`, so the install
/// guidance must fire for it too — but only when no package fallback
/// could stand in (a resolvable-but-broken fallback is a different
/// failure whose diagnostic must stay visible).
fn is_unresolved_preflight_runner_error(detail: &str, command: &str) -> bool {
    let Some(descriptor) = gwt_agent::builtin_agent_descriptor_for_command(command) else {
        return false;
    };
    detail.contains(&format!(
        "{} installed runner failed its health check",
        descriptor.display_name
    )) && detail.contains("direct runner executable not resolved")
        && (detail.contains("No runtime package route is available")
            || detail.contains("could not be resolved"))
}

fn is_missing_binary_error(detail: &str, command: &str) -> bool {
    detail.contains(&format!("Unable to spawn {command}"))
        && (detail.contains("No viable candidates found in PATH")
            || detail.contains("command not found")
            || detail.contains("No such file or directory"))
}

pub fn launch_error_terminal_bytes(detail: &str) -> Vec<u8> {
    let mut message = String::from("\r\n[gwt] Launch failed before PTY started.\r\n");
    let detail = detail.trim();
    if !detail.is_empty() {
        message.push_str("[gwt] ");
        message.push_str(detail);
        message.push_str("\r\n");
    }
    message.into_bytes()
}

impl ProjectRuntime {
    pub(super) fn handle_agent_frontend(
        &mut self,
        client_id: String,
        grant: AgentCapabilityGrant,
        request: AgentFrontendRequest,
    ) {
        let Some(issuer) = self.agent_capability_issuer.clone() else {
            return;
        };
        let close = |this: &Self, frame| {
            let _ = this.outbound.send(ProjectRuntimeOutput::CloseClient {
                client_id: client_id.clone(),
                frame,
            });
        };
        if !grant
            .principal()
            .authorizes_project_root(&self.project_root)
            || !issuer.grant_is_current(&grant)
            || (request.requires_producing_authority()
                && !grant.principal().authorizes_producing_mutation())
        {
            close(self, crate::project_transport::AGENT_STALE_BINDING_CLOSE);
            return;
        }
        if grant.principal().authorizes_producing_mutation() && request.mutates_host_state() {
            match issuer.durable_authority(&grant) {
                AgentDurableAuthority::Current => {}
                AgentDurableAuthority::Unavailable => {
                    close(
                        self,
                        crate::project_transport::AGENT_AUTHORITY_UNAVAILABLE_CLOSE,
                    );
                    return;
                }
                _ => {
                    close(self, crate::project_transport::AGENT_STALE_BINDING_CLOSE);
                    return;
                }
            }
            #[cfg(test)]
            if let Some(hook) = self.agent_after_durable_check.take() {
                hook();
            }
            if request.requires_producing_authority() {
                let binding = grant
                    .principal()
                    .active_execution_binding()
                    .expect("producing binding")
                    .clone();
                let sessions_dir = self.sessions_dir.clone();
                let result =
                    crate::cli::execution_state::with_current_active_execution_binding_lease_wait(
                        &sessions_dir,
                        &binding,
                        Duration::ZERO,
                        || self.dispatch_agent_frontend(client_id.clone(), grant, request),
                    );
                match result {
                    Ok(Some(())) => {}
                    Ok(None) => close(self, crate::project_transport::AGENT_STALE_BINDING_CLOSE),
                    Err(_) => close(
                        self,
                        crate::project_transport::AGENT_AUTHORITY_UNAVAILABLE_CLOSE,
                    ),
                }
                return;
            }
        }
        self.dispatch_agent_frontend(client_id, grant, request);
    }

    fn dispatch_agent_frontend(
        &mut self,
        client_id: String,
        grant: AgentCapabilityGrant,
        request: AgentFrontendRequest,
    ) {
        let Some(issuer) = self.agent_capability_issuer.clone() else {
            return;
        };
        // Acceptance releases the capability registry lock before lifecycle
        // mutations acquire a target handoff reservation.
        let Some(principal) = issuer.accept_current_grant(&grant) else {
            let _ = self.outbound.send(ProjectRuntimeOutput::CloseClient {
                client_id,
                frame: crate::project_transport::AGENT_STALE_BINDING_CLOSE,
            });
            return;
        };
        match request {
            AgentFrontendRequest::Ready | AgentFrontendRequest::ListWindows => {
                let ready = matches!(request, AgentFrontendRequest::Ready);
                let workspace = self.agent_workspace_projection(ready);
                let ids = workspace
                    .tabs
                    .iter()
                    .flat_map(|tab| tab.workspace.windows.iter().map(|window| window.id.clone()))
                    .collect::<Vec<_>>();
                self.publish(vec![OutboundEvent::reply(
                    &client_id,
                    BackendEvent::WindowCanvasState { workspace },
                )]);
                if ready {
                    let mut empty_window_ids = Vec::new();
                    let mut busy_window_ids = Vec::new();
                    let mut unavailable_window_ids = Vec::new();
                    let mut failed_window_ids = Vec::new();
                    for id in ids {
                        let Some(runtime) = self.panes.get(&id) else {
                            if self.window_pty_statuses.get(&id)
                                == Some(&WindowProcessStatus::Error)
                            {
                                if let Some(detail) = self.window_details.get(&id) {
                                    use base64::Engine;
                                    self.publish(vec![OutboundEvent::reply(
                                        &client_id,
                                        BackendEvent::TerminalSnapshot {
                                            id,
                                            data_base64: base64::engine::general_purpose::STANDARD
                                                .encode(launch_error_terminal_bytes(&user_facing_launch_error_detail(detail))),
                                        },
                                    )]);
                                    continue;
                                }
                            }
                            unavailable_window_ids.push(id);
                            continue;
                        };
                        match runtime.pane.try_lock() {
                            Ok(pane) => {
                                let bytes = pane.snapshot_bytes();
                                if bytes.is_empty() {
                                    empty_window_ids.push(id);
                                } else {
                                    use base64::Engine;
                                    self.publish(vec![OutboundEvent::reply(
                                        &client_id,
                                        BackendEvent::TerminalSnapshot {
                                            id,
                                            data_base64: base64::engine::general_purpose::STANDARD
                                                .encode(bytes),
                                        },
                                    )
                                    .with_terminal_stream_seq(Some(pane.output_seq()))]);
                                }
                            }
                            Err(std::sync::TryLockError::WouldBlock) => busy_window_ids.push(id),
                            Err(std::sync::TryLockError::Poisoned(_)) => failed_window_ids.push(id),
                        }
                    }
                    self.publish(vec![OutboundEvent::reply(
                        client_id,
                        BackendEvent::PaneSyncComplete {
                            empty_window_ids,
                            busy_window_ids,
                            unavailable_window_ids,
                            failed_window_ids,
                        },
                    )]);
                }
            }
            AgentFrontendRequest::CloseWindow {
                id,
                request_id: Some(request_id),
                responder: Some(responder),
            } => {
                self.accept_agent_self_close(grant, id, request_id, responder);
            }
            AgentFrontendRequest::CloseWindow {
                id,
                request_id: None,
                responder: None,
            } => {
                self.agent_peer_close(client_id, &principal, id);
            }
            AgentFrontendRequest::CloseWindow { id, .. } => self.agent_close_reply(
                client_id,
                id,
                Err("a correlated self-close was not routed with its response channel".into()),
            ),
            AgentFrontendRequest::RecoverRestoredWindow {
                id,
                session_id,
                child_pid,
                child_started_at,
            } => {
                let valid = self.panes.get(&id).is_some_and(|runtime| {
                    runtime.session.as_ref().is_some_and(|session| {
                        session.id == session_id
                            && session.launch_origin
                                == gwt_agent::SessionLaunchOrigin::AutomaticRestore
                            && session
                                .restore_source_session_id
                                .as_deref()
                                .is_some_and(|source| !source.is_empty())
                    }) && runtime
                        .pane
                        .lock()
                        .ok()
                        .is_some_and(|pane| pane.shared_pty().process_id() == Some(child_pid))
                        && crate::process::host_process_start_time(child_pid)
                            == Some(child_started_at)
                });
                if valid {
                    self.agent_peer_close(client_id, &principal, id);
                } else {
                    self.agent_close_reply(
                        client_id,
                        id,
                        Err("window Session or exact automatic-restore process changed".into()),
                    );
                }
            }
            AgentFrontendRequest::SendInput { text } => {
                self.agent_send_input(client_id, grant, text)
            }
            AgentFrontendRequest::PmSendInput {
                operation_id,
                window_id,
                text,
                responder,
            } => {
                let events = self.authenticated_pm_pane_send_input_events(
                    &issuer,
                    client_id,
                    grant,
                    &operation_id,
                    &window_id,
                    &text,
                    responder,
                );
                self.publish(events);
            }
            AgentFrontendRequest::IssueMonitorScanNow {
                expected_project_scope,
            } => {
                self.agent_issue_monitor_scan_now(client_id, &principal, &expected_project_scope);
            }
        }
    }

    fn agent_projection_status(&self, id: &str) -> Option<WindowProcessStatus> {
        let Some(runtime) = self.panes.get(id) else {
            return self.window_pty_statuses.get(id).copied();
        };
        let physical = self
            .window_pty_statuses
            .get(id)
            .copied()
            .or_else(|| {
                runtime
                    .pane
                    .try_lock()
                    .ok()
                    .map(|pane| match pane.status() {
                        gwt_terminal::PaneStatus::Running => WindowProcessStatus::Running,
                        gwt_terminal::PaneStatus::Completed(_) => WindowProcessStatus::Stopped,
                        gwt_terminal::PaneStatus::Error(_) => WindowProcessStatus::Error,
                    })
            })
            .unwrap_or(WindowProcessStatus::Starting);
        Some(self.observed_window_status(
            id,
            crate::window_state::compose_window_state_with_active_session(
                physical,
                if runtime.session.is_some() {
                    crate::WindowPreset::Agent
                } else {
                    crate::WindowPreset::Shell
                },
                self.window_hook_states.get(id).copied(),
                self.active_agent_sessions.contains_key(id),
            ),
        ))
    }
    fn agent_workspace_projection(&self, resolve: bool) -> crate::AppStateView {
        let pm_session = crate::pm_registry::load_pm_prefs(
            &crate::pm_registry::pm_prefs_path_for_repo_path(&self.project_root),
        )
        .ok()
        .and_then(|prefs| prefs.registration)
        .map(|registration| registration.session_id);
        let state = crate::load_session_state(&gwt_core::paths::gwt_session_state_path()).ok();
        let mut tabs = state
            .into_iter()
            .flat_map(|state| state.tabs)
            .filter(|tab| {
                gwt_core::repo_hash::detect_repo_hash(&tab.project_root).as_ref()
                    == Some(&self.project_key)
            })
            .map(|tab| {
                let mut workspace =
                    crate::load_workspace_state(&crate::workspace_state_path(&tab.project_root))
                        .unwrap_or_else(|_| crate::empty_workspace_state());
                for window in &mut workspace.windows {
                    window.id = format!("{}::{}", tab.id, window.id);
                    match &mut window.placement {
                        crate::WindowPlacement::AgentKanban { board_id, .. } => {
                            *board_id = format!("{}::{}", tab.id, board_id)
                        }
                        crate::WindowPlacement::IssuePreview {
                            issue_window_id, ..
                        } => *issue_window_id = format!("{}::{}", tab.id, issue_window_id),
                        crate::WindowPlacement::Canvas => {}
                    }
                    if let Some(status) = self.agent_projection_status(&window.id) {
                        window.status = status;
                    }
                    window.is_pm = window
                        .session_id
                        .as_ref()
                        .is_some_and(|session| Some(session) == pm_session.as_ref());
                    window.runtime_started_at_ms =
                        self.panes.get(&window.id).map(|pane| pane.started_at_ms);
                    if resolve {
                        window.worktree_form = self
                            .active_agent_sessions
                            .get(&window.id)
                            .map(|session| {
                                if super::workspace::session_uses_ephemeral_worktree_for_project(
                                    Some(&self.project_root),
                                    session,
                                ) {
                                    crate::WindowWorktreeForm::Ephemeral
                                } else {
                                    crate::WindowWorktreeForm::BranchBacked
                                }
                            })
                            .unwrap_or(crate::WindowWorktreeForm::Unknown);
                    }
                }
                let running_agents = workspace
                    .windows
                    .iter()
                    .filter(|window| {
                        matches!(
                            window.preset,
                            crate::WindowPreset::Agent
                                | crate::WindowPreset::Claude
                                | crate::WindowPreset::Codex
                        ) && window.status == WindowProcessStatus::Running
                    })
                    .map(|window| crate::RunningAgentSummary {
                        display_name: window
                            .dynamic_title
                            .clone()
                            .or_else(|| window.purpose_title.clone())
                            .unwrap_or_else(|| window.title.clone()),
                        branch: window.dynamic_title_detail.clone(),
                    })
                    .collect::<Vec<_>>();
                crate::ProjectTabView {
                    id: tab.id,
                    title: tab.title,
                    project_root: tab.project_root.display().to_string(),
                    project_key: self.project_key.to_string(),
                    project_scope: self.project_key.to_string(),
                    kind: tab.kind,
                    running_agent_count: running_agents.len() as u32,
                    running_agents,
                    workspace: crate::WorkspaceView {
                        viewport: workspace.viewport,
                        windows: workspace.windows,
                        work_items: Vec::new(),
                    },
                }
            })
            .collect::<Vec<_>>();
        // A launched process can ask for its pane before the GUI receives
        // its receipt and saves the layout. Project only actual owned panes;
        // this view never creates a GUI window or writes a workspace.
        for (id, pane) in &self.panes {
            if tabs
                .iter()
                .any(|tab| tab.workspace.windows.iter().any(|window| &window.id == id))
            {
                continue;
            }
            let tab_id = id
                .rsplit_once("::")
                .map(|(tab, _)| tab)
                .unwrap_or(self.project_key.as_str());
            let index = tabs
                .iter()
                .position(|tab| tab.id == tab_id)
                .unwrap_or_else(|| {
                    tabs.push(crate::ProjectTabView {
                        id: tab_id.into(),
                        title: crate::project_title_from_path(&self.project_root),
                        project_root: self.project_root.display().to_string(),
                        project_key: self.project_key.to_string(),
                        project_scope: self.project_key.to_string(),
                        kind: crate::ProjectKind::NonRepo,
                        running_agent_count: 0,
                        running_agents: Vec::new(),
                        workspace: crate::WorkspaceView {
                            viewport: crate::empty_workspace_state().viewport,
                            windows: Vec::new(),
                            work_items: Vec::new(),
                        },
                    });
                    tabs.len() - 1
                });
            let mut canvas =
                crate::WindowCanvasState::from_persisted(crate::empty_workspace_state());
            let preset = if pane.session.is_some() {
                crate::WindowPreset::Agent
            } else {
                crate::WindowPreset::Shell
            };
            let mut window = canvas.add_window(
                preset,
                crate::WindowGeometry {
                    x: 0.0,
                    y: 0.0,
                    width: 860.0,
                    height: 520.0,
                },
            );
            window.id = id.clone();
            window.session_id = pane.session.as_ref().map(|session| session.id.clone());
            window.agent_id = pane
                .session
                .as_ref()
                .map(|session| session.agent_id.to_string());
            window.status = self
                .agent_projection_status(id)
                .unwrap_or(WindowProcessStatus::Starting);
            if let Some(active) = self.active_agent_sessions.get(id) {
                window.title = active.display_name.clone();
            }
            window.is_pm = window
                .session_id
                .as_ref()
                .is_some_and(|session| Some(session) == pm_session.as_ref());
            window.runtime_started_at_ms = Some(pane.started_at_ms);
            if window.status == WindowProcessStatus::Running && pane.session.is_some() {
                tabs[index].running_agent_count += 1;
                tabs[index].running_agents.push(crate::RunningAgentSummary {
                    display_name: window.title.clone(),
                    branch: window.dynamic_title_detail.clone(),
                });
            }
            tabs[index].workspace.windows.push(window);
        }
        crate::AppStateView {
            app_version: env!("CARGO_PKG_VERSION").into(),
            active_tab_id: tabs.first().map(|tab| tab.id.clone()),
            tabs,
            recent_projects: Vec::new(),
        }
    }

    fn exact_agent_pane(
        &self,
        principal: &AgentSessionPrincipal,
    ) -> Result<CloseExactRequest, String> {
        let mut matches = self.panes.iter().filter(|(_, pane)| {
            pane.session
                .as_ref()
                .is_some_and(|session| session.id == principal.session_id())
        });
        let (id, pane) = matches
            .next()
            .ok_or("authenticated session is not bound to this project")?;
        if matches.next().is_some() {
            return Err("authenticated session has multiple panes in this project".into());
        }
        Ok(CloseExactRequest {
            pane_id: id.clone(),
            incarnation: pane.incarnation,
            session_id: Some(principal.session_id().into()),
            identity: pane.identity.clone(),
        })
    }
    pub(super) fn agent_close_reply(&self, client_id: String, id: String, result: Result<(), String>) {
        self.publish(vec![OutboundEvent::reply(
            client_id,
            BackendEvent::PaneCloseResult {
                ok: result.is_ok(),
                window_id: id,
                reason: result.err(),
            },
        )]);
    }
    fn agent_peer_close(
        &mut self,
        client_id: String,
        principal: &AgentSessionPrincipal,
        id: String,
    ) {
        if self.pending_closes.contains_key(&id) {
            self.agent_close_reply(client_id, id, Err("pane close is already in progress".into()));
            return;
        }
        if let Some(pane) = self.panes.get(&id) {
            if pane
                .session
                .as_ref()
                .is_some_and(|session| session.id == principal.session_id())
            {
                self.agent_close_reply(
                    client_id,
                    id,
                    Err(
                        "closing the calling session requires a correlated acceptance (request_id)"
                            .into(),
                    ),
                );
                return;
            }
            let target = CloseExactRequest {
                pane_id: id.clone(),
                incarnation: pane.incarnation,
                session_id: pane.session.as_ref().map(|session| session.id.clone()),
                identity: pane.identity.clone(),
            };
            self.begin_close(target, super::runtime_events::CloseResponse::Peer(client_id));
            return;
        }
        let workspace = self.agent_workspace_projection(false);
        let Some(window) = workspace
            .tabs
            .iter()
            .flat_map(|tab| &tab.workspace.windows)
            .find(|window| window.id == id)
        else {
            self.agent_close_reply(
                client_id,
                id,
                Err("window is outside the authenticated project scope".into()),
            );
            return;
        };
        if window.session_id.as_deref() == Some(principal.session_id()) {
            self.agent_close_reply(
                client_id,
                id,
                Err(
                    "closing the calling session requires a correlated acceptance (request_id)"
                        .into(),
                ),
            );
            return;
        }
        let request = ProjectionCloseRequest {
            request_id: uuid::Uuid::new_v4().to_string(),
            window_id: id,
            session_id: window.session_id.clone(),
        };
        self.pending_projection_closes.insert(
            request.request_id.clone(),
            PendingProjectionClose {
                request: request.clone(),
                client_id,
                deadline: Instant::now() + Duration::from_secs(10),
            },
        );
        let _ = self
            .outbound
            .send(ProjectRuntimeOutput::ProjectionClose(request));
    }
    pub(super) fn projection_close_result(&mut self, result: ProjectionCloseResult) {
        let Some(pending) = self
            .pending_projection_closes
            .get(&result.request.request_id)
        else {
            return;
        };
        if pending.request.window_id != result.request.window_id
            || pending.request.session_id != result.request.session_id
        {
            return;
        }
        let pending = self
            .pending_projection_closes
            .remove(&result.request.request_id)
            .expect("pending projection close");
        self.agent_close_reply(
            pending.client_id,
            pending.request.window_id,
            if result.closed {
                Ok(())
            } else {
                Err("the backend did not remove the window record".into())
            },
        );
    }
    pub(super) fn next_projection_close_deadline(&self) -> Option<Instant> {
        self.pending_projection_closes
            .values()
            .map(|pending| pending.deadline)
            .min()
    }
    pub(super) fn expire_projection_closes(&mut self) {
        let now = Instant::now();
        let expired = self
            .pending_projection_closes
            .iter()
            .filter(|(_, pending)| pending.deadline <= now)
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        for id in expired {
            if let Some(pending) = self.pending_projection_closes.remove(&id) {
                self.agent_close_reply(
                    pending.client_id,
                    pending.request.window_id,
                    Err("GUI window close acknowledgement timed out".into()),
                );
            }
        }
    }
    fn accept_agent_self_close(
        &mut self,
        grant: AgentCapabilityGrant,
        id: String,
        request_id: String,
        responder: AgentSelfCloseResponder,
    ) {
        if uuid::Uuid::parse_str(&request_id)
            .ok()
            .is_none_or(|parsed| parsed.hyphenated().to_string() != request_id)
        {
            return;
        }
        let Ok(target) = self.exact_agent_pane(grant.principal()) else {
            return;
        };
        if target.pane_id != id {
            return;
        }
        let Some(issuer) = self.agent_capability_issuer.clone() else {
            return;
        };
        let Some(ticket) = issuer.begin_self_close_if_current(&grant) else {
            return;
        };
        self.pending_agent_self_closes.insert(
            ticket.id().into(),
            PendingAgentSelfClose {
                target,
                ticket: ticket.clone(),
            },
        );
        let sender = self.sender.clone();
        let acceptance = AgentSelfCloseDirectAcceptance::new(
            request_id,
            id,
            ticket,
            Arc::new(move |ticket| {
                let _ = sender.send(ProjectRuntimeCommand::CommitAgentSelfClose { ticket });
            }),
        );
        if let Err(acceptance) = responder.send(acceptance) {
            let ticket = acceptance.disarm();
            self.pending_agent_self_closes.remove(ticket.id());
            issuer.rollback_self_close(&ticket);
        }
    }
    pub(super) fn commit_agent_self_close(&mut self, ticket: AgentSelfCloseCapabilityTicket) {
        let Some(pending) = self.pending_agent_self_closes.remove(ticket.id()) else {
            return;
        };
        self.begin_close(pending.target, super::runtime_events::CloseResponse::SelfClose(pending.ticket));
    }

    fn agent_issue_monitor_scan_now(
        &mut self,
        client_id: String,
        principal: &AgentSessionPrincipal,
        expected_scope: &str,
    ) {
        let refuse = |reason: &str| {
            self.publish(vec![OutboundEvent::reply(
                &client_id,
                BackendEvent::IssueMonitorScanRequestResult {
                    accepted: false,
                    reason: Some(reason.into()),
                },
            )])
        };
        let scope = gwt_core::paths::project_scope_hash(&self.project_root);
        if !crate::agent_capability::constant_time_token_eq(expected_scope, scope.as_str()) {
            refuse("project_scope_mismatch");
            return;
        }
        let registered = crate::pm_registry::load_pm_prefs(
            &crate::pm_registry::pm_prefs_path_for_repo_path(&self.project_root),
        )
        .ok()
        .and_then(|prefs| prefs.registration)
        .is_some_and(|registration| {
            registration.session_id == principal.session_id()
                && self.exact_agent_pane(principal).is_ok_and(|target| {
                    matches!(
                        self.window_status(&target.pane_id),
                        Some(
                            WindowProcessStatus::Running
                                | WindowProcessStatus::Idle
                                | WindowProcessStatus::Waiting
                        )
                    )
                })
        });
        if !registered {
            refuse("caller_not_registered_pm");
            return;
        }
        match crate::load_issue_monitor_prefs(&crate::issue_monitor_prefs_path_for_repo_path(
            &self.project_root,
        )) {
            Ok(prefs) if prefs.enabled => {}
            Ok(_) => {
                refuse("monitor_disabled");
                return;
            }
            Err(_) => {
                refuse("monitor_state_unavailable");
                return;
            }
        }
        let project_root = self.project_root.clone();
        let output = self.outbound.clone();
        let _ = std::thread::Builder::new()
            .name("agent-monitor-scan".into())
            .spawn(move || {
                let result = crate::daemon_publisher::publish_issue_monitor_control(
                    &project_root,
                    serde_json::json!({"scan_now":{}}),
                );
                let _ = output.send(ProjectRuntimeOutput::Frontend(OutboundEvent::reply(
                    client_id,
                    BackendEvent::IssueMonitorScanRequestResult {
                        accepted: result.is_ok(),
                        reason: result.err().map(|error| format!("{error:?}")),
                    },
                )));
            });
    }

    fn agent_send_input(&mut self, client_id: String, grant: AgentCapabilityGrant, text: String) {
        let result = self.exact_agent_pane(grant.principal()).and_then(|target| {
            self.panes
                .get(&target.pane_id)
                .ok_or("pane disappeared".into())
                .and_then(|runtime| {
                    runtime
                        .pane
                        .lock()
                        .map(|pane| (target, pane.shared_pty()))
                        .map_err(|error| error.to_string())
                })
        });
        let (target, pty) = match result {
            Ok(value) => value,
            Err(error) => {
                self.publish(vec![OutboundEvent::reply(
                    client_id,
                    BackendEvent::PaneSendResult {
                        ok: false,
                        window_id: None,
                        error: Some(error),
                    },
                )]);
                return;
            }
        };
        let id = target.pane_id.clone();
        let resolves_approval = crate::window_state::is_approval_resolution_input(&text);
        if resolves_approval {
            self.begin_runtime_approval_resolution(&id);
        }
        let failure_id = id.clone();
        let failure_client = client_id.clone();
        let sender = self.sender.clone();
        let issuer = self
            .agent_capability_issuer
            .clone()
            .expect("authenticated issuer");
        let sessions_dir = self.sessions_dir.clone();
        let output = self.outbound.clone();
        #[cfg(test)]
        let mut physical_hook = self.agent_leased_physical_write.take();
        let worker = std::thread::Builder::new().name("agent-pane-input".into()).spawn(move || {
            let result = (|| -> Result<(),String> {
                let binding = grant.principal().active_execution_binding().ok_or("producing binding unavailable")?;
                let reservation = pty.reserve_input_transaction().map_err(|error|error.to_string())?;
                #[allow(unused_mut)]
                let mut write = |bytes:&[u8]| reservation.write_input_authorized(bytes,|commit| {
                    let result = crate::cli::execution_state::with_current_active_execution_binding_lease_wait(&sessions_dir,binding,Duration::ZERO,|| {
                        issuer.with_current_grant(&grant,|| {
                            #[cfg(test)]
                            if let Some(hook) = physical_hook.take() { hook(); }
                            commit(&mut || {})
                        })
                    }).map_err(|error|gwt_terminal::TerminalError::PtyIoError { details:error.to_string() })?;
                    result.flatten().ok_or_else(||gwt_terminal::TerminalError::PtyIoError { details:"agent capability changed before physical input".into() })?
                }).map_err(|error|error.to_string());
                let (body,submit) = ["\r\n","\r","\n"].iter().find_map(|suffix|text.strip_suffix(suffix).map(|body|(body,Some(*suffix)))).unwrap_or((&text,None));
                if !body.is_empty() { write(body.as_bytes())?; }
                if let Some(submit) = submit { std::thread::sleep(Duration::from_millis(400)); write(submit.as_bytes())?; }
                Ok(())
            })();
            let (reply, _) = tokio::sync::oneshot::channel();
            let _ = sender.send(ProjectRuntimeCommand::InputCompleted { target,result:result.clone(),reply,resolves_approval });
            let _ = output.send(ProjectRuntimeOutput::Frontend(OutboundEvent::reply(client_id,BackendEvent::PaneSendResult { ok:result.is_ok(),window_id:Some(id),error:result.err() })));
        });
        match worker {
            Ok(worker) => {
                self.input_workers.retain(|worker| !worker.is_finished());
                self.input_workers.push(worker);
            }
            Err(error) => {
                if resolves_approval {
                    self.cancel_runtime_approval_resolution(&failure_id);
                }
                self.publish(vec![OutboundEvent::reply(
                    failure_client,
                    BackendEvent::PaneSendResult {
                        ok: false,
                        window_id: Some(failure_id),
                        error: Some(error.to_string()),
                    },
                )]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{agent_capability::*, project_runtime::owner::*, project_transport::*, *};

    struct PaneCleanup(Arc<gwt_terminal::PtyHandle>);
    impl Drop for PaneCleanup {
        fn drop(&mut self) {
            let _ = crate::session_finalizer::kill_and_reap(&self.0, "agent-test");
            self.0.release_descriptors();
        }
    }
    fn init_project(root: &std::path::Path) {
        for args in [
            vec!["init", "-q"],
            vec![
                "remote",
                "add",
                "origin",
                "https://github.com/example/frontend-owner.git",
            ],
        ] {
            assert!(gwt_core::process::hidden_command("git")
                .args(args)
                .current_dir(root)
                .output()
                .unwrap()
                .status
                .success());
        }
    }
    fn self_close_owner(
        root: &std::path::Path,
    ) -> (
        ProjectRuntime,
        std::sync::mpsc::Receiver<ProjectRuntimeCommand>,
        AgentCapabilityIssuer,
        AgentCapabilityGrant,
        CloseExactRequest,
        PaneCleanup,
    ) {
        std::fs::create_dir_all(root).unwrap();
        init_project(root);
        let issuer = AgentCapabilityIssuer::for_test(
            "http://127.0.0.1/hook",
            "ws://127.0.0.1/ws",
            "ws://127.0.0.1/agent",
        );
        let session = gwt_agent::Session::new(root, "main", gwt_agent::AgentId::ClaudeCode);
        let sessions = gwt_core::paths::gwt_sessions_dir();
        session.save(&sessions).unwrap();
        let capability = issuer.issue(root, &session.id).unwrap();
        let grant = issuer.grant_for_test(&capability.token).unwrap();
        let (outbound, _) = tokio::sync::mpsc::unbounded_channel();
        let (mut owner, commands) = ProjectRuntime::initialize(
            ProjectRuntimeConfig {
                project_root: root.into(),
                sessions_dir: sessions,
                profile_config_path: root.join("config.toml"),
            },
            issuer.clone(),
            outbound,
        )
        .unwrap();
        let (command, args) = if cfg!(windows) {
            (
                "cmd",
                vec!["/d".into(), "/c".into(), "set /p input=".into()],
            )
        } else {
            ("/bin/cat", Vec::new())
        };
        let pane = crate::project_runtime::spawn_unbound_pane(
            "tab::self",
            gwt_terminal::pty::SpawnConfig {
                command: command.into(),
                args,
                cols: 80,
                rows: 24,
                env: std::collections::HashMap::new(),
                remove_env: Vec::new(),
                cwd: Some(root.into()),
            },
            None,
            1,
            Some((&owner.sessions_dir, &session.id)),
        )
        .unwrap();
        let cleanup = PaneCleanup(pane.shared_pty());
        owner.install_owned_pane("tab::self", 1, pane, Some(session.clone()), None);
        owner
            .agent_capability_tokens
            .insert("tab::self".into(), capability.token);
        let target = CloseExactRequest {
            pane_id: "tab::self".into(),
            session_id: Some(session.id),
            incarnation: 1,
            identity: None,
        };
        (owner, commands, issuer, grant, target, cleanup)
    }
    fn finish_owner_closes(owner: &mut ProjectRuntime, commands: &std::sync::mpsc::Receiver<ProjectRuntimeCommand>) {
        while !owner.pending_closes.is_empty() {
            match commands.recv_timeout(Duration::from_secs(5)).expect("captured close completion") {
                ProjectRuntimeCommand::CloseCompleted(completion) => {
                    let result = completion.result.clone();
                    owner.complete_close(*completion);
                    assert!(result.is_ok(), "exact close failed: {result:?}");
                },
                ProjectRuntimeCommand::Pane(event) => owner.handle_pane_event(event),
                _ => panic!("unexpected command during exact close"),
            }
        }
        for worker in owner.close_workers.drain(..) { worker.join().unwrap(); }
    }

    #[test]
    fn accepted_agent_self_close_waits_for_direct_ack_then_commits_exactly_once() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (mut owner, commands, issuer, grant, target, _cleanup) =
            self_close_owner(&temp.path().join("project"));
        let (responder, mut response) = AgentSelfCloseResponder::channel();
        owner.handle_agent_frontend(
            "client".into(),
            grant.clone(),
            AgentFrontendRequest::CloseWindow {
                id: target.pane_id.clone(),
                request_id: Some(uuid::Uuid::new_v4().to_string()),
                responder: Some(responder),
            },
        );
        let acceptance = response.try_recv().expect("direct acceptance");
        assert!(owner.panes.contains_key(&target.pane_id));
        assert!(!issuer.grant_is_current(&grant));
        assert!(issuer
            .issue(&owner.project_root, target.session_id.as_deref().unwrap())
            .is_err());
        drop(acceptance);
        let ticket = loop {
            if let ProjectRuntimeCommand::CommitAgentSelfClose { ticket } =
                commands.recv_timeout(Duration::from_secs(3)).unwrap()
            {
                break ticket;
            }
        };
        owner.commit_agent_self_close(ticket.clone());
        finish_owner_closes(&mut owner, &commands);
        assert!(!owner.panes.contains_key(&target.pane_id));
        assert!(owner.pending_agent_self_closes.is_empty());
        owner.commit_agent_self_close(ticket);
        finish_owner_closes(&mut owner, &commands);
        assert!(issuer
            .issue(&owner.project_root, target.session_id.as_deref().unwrap())
            .is_ok());
        let session = gwt_agent::Session::load(
            &owner
                .sessions_dir
                .join(format!("{}.toml", target.session_id.unwrap())),
        )
        .unwrap();
        assert_eq!(session.status, gwt_agent::AgentStatus::Stopped);
        assert!(!session.restore_window_on_startup);
    }
    #[test]
    fn queued_agent_pane_request_rechecks_generation_before_runtime_dispatch() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (mut owner, _, issuer, stale, target, _cleanup) =
            self_close_owner(&temp.path().join("project"));
        let (output, mut events) = tokio::sync::mpsc::unbounded_channel();
        owner.outbound = output;
        let current = issuer
            .issue(&owner.project_root, target.session_id.as_deref().unwrap())
            .unwrap();
        owner.handle_agent_frontend("caller".into(), stale.clone(), AgentFrontendRequest::Ready);
        assert!(matches!(
            events.try_recv().unwrap(),
            ProjectRuntimeOutput::CloseClient { .. }
        ));
        let (responder, mut acceptance) = AgentSelfCloseResponder::channel();
        owner.handle_agent_frontend(
            "caller".into(),
            stale,
            AgentFrontendRequest::CloseWindow {
                id: target.pane_id.clone(),
                request_id: Some(uuid::Uuid::new_v4().to_string()),
                responder: Some(responder),
            },
        );
        assert!(matches!(
            events.try_recv().unwrap(),
            ProjectRuntimeOutput::CloseClient { .. }
        ));
        assert!(acceptance.try_recv().is_err());
        assert!(owner.pending_agent_self_closes.is_empty());
        assert!(owner.panes.contains_key(&target.pane_id));
        owner.handle_agent_frontend(
            "caller".into(),
            issuer.grant_for_test(&current.token).unwrap(),
            AgentFrontendRequest::Ready,
        );
        assert!(matches!(
            events.try_recv().unwrap(),
            ProjectRuntimeOutput::Frontend(OutboundEvent {
                event: BackendEvent::WindowCanvasState { .. },
                ..
            })
        ));
    }
    #[test]
    fn settled_grant_observes_scoped_state_but_mutation_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (mut owner, _, issuer, _, target, _cleanup) =
            self_close_owner(&temp.path().join("project"));
        let session_id = target.session_id.as_deref().unwrap();
        let binding = gwt_agent::SessionExecutionBinding {
            schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
            session_id: session_id.into(),
            repo_hash: "repo-settled".into(),
            owner_kind: "issue".into(),
            owner_number: 3667,
            identity: gwt_agent::ExecutionBindingIdentity {
                generation_id: "generation-settled".into(),
                binding_id: "binding-settled".into(),
                ledger_head_hash: "head-settled".into(),
            },
            capability_generation: 1,
        };
        let capability = issuer
            .issue_bound(&owner.project_root, session_id, binding)
            .unwrap();
        let grant = issuer.grant_for_test(&capability.token).unwrap();
        let (output, mut events) = tokio::sync::mpsc::unbounded_channel();
        owner.outbound = output;
        owner.handle_agent_frontend("caller".into(), grant.clone(), AgentFrontendRequest::Ready);
        assert!(matches!(
            events.try_recv().unwrap(),
            ProjectRuntimeOutput::Frontend(OutboundEvent {
                event: BackendEvent::WindowCanvasState { .. },
                ..
            })
        ));
        while events.try_recv().is_ok() {}
        owner.handle_agent_frontend(
            "caller".into(),
            grant,
            AgentFrontendRequest::SendInput {
                text: "must-not-reach-pty\r".into(),
            },
        );
        assert!(matches!(
            events.try_recv().unwrap(),
            ProjectRuntimeOutput::CloseClient {
                frame: crate::project_transport::AGENT_STALE_BINDING_CLOSE,
                ..
            }
        ));
        assert!(
            owner.input_workers.is_empty(),
            "stale durable authority must refuse before physical input dispatch"
        );
    }
    #[test]
    fn agent_pane_close_bypasses_a_contended_pane_lock() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (mut owner, commands, issuer, _, mut target, _cleanup) =
            self_close_owner(&temp.path().join("project"));
        bind_owned_pane(&mut owner, &issuer, &mut target);
        let busy = owner.panes[&target.pane_id].pane.clone();
        let pty = busy.lock().unwrap().shared_pty();
        let (held_tx, held_rx) = std::sync::mpsc::sync_channel(1);
        let (release_tx, release_rx) = std::sync::mpsc::sync_channel(1);
        let holder = std::thread::spawn(move || {
            let _lock = busy.lock().unwrap();
            held_tx.send(()).unwrap();
            release_rx.recv_timeout(Duration::from_secs(3)).is_ok()
        });
        held_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        let caller = AgentSessionPrincipal::for_test(&owner.project_root, "closer").unwrap();
        let (output, mut events) = tokio::sync::mpsc::unbounded_channel();
        owner.outbound = output;
        owner.agent_peer_close("caller".into(), &caller, target.pane_id.clone());
        let _ = release_tx.send(());
        let returned_while_contended = holder.join().unwrap();
        assert!(
            returned_while_contended,
            "pane.close must queue finalization before the held pane mutex releases"
        );
        finish_owner_closes(&mut owner, &commands);
        assert!(
            std::iter::from_fn(|| events.try_recv().ok()).any(|event| matches!(
                event,
                ProjectRuntimeOutput::Frontend(OutboundEvent {
                    event: BackendEvent::PaneCloseResult { ok: true, .. },
                    ..
                })
            ))
        );
        assert!(!owner.panes.contains_key(&target.pane_id));
        assert!(pty.try_wait().unwrap().is_some());
        let proof = gwt_agent::SessionRuntimeState::load(&gwt_agent::runtime_state_path(
            &owner.sessions_dir,
            target.session_id.as_deref().unwrap(),
        ))
        .unwrap();
        assert_eq!(proof.status, gwt_agent::AgentStatus::Stopped);
        assert_eq!(proof.execution_identity, target.identity);
        assert_eq!(proof.runtime_incarnation, Some(target.incarnation));
    }
    #[test]
    fn agent_pane_close_reports_uncorrelated_self_close_refusal() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (mut owner, _, _, grant, target, _cleanup) =
            self_close_owner(&temp.path().join("project"));
        let (output, mut events) = tokio::sync::mpsc::unbounded_channel();
        owner.outbound = output;
        owner.agent_peer_close("caller".into(), grant.principal(), target.pane_id.clone());
        assert!(
            matches!(events.try_recv().unwrap(), ProjectRuntimeOutput::Frontend(OutboundEvent {
            target: DispatchTarget::Client(client), event: BackendEvent::PaneCloseResult { ok: false, window_id, reason: Some(reason) }, ..
        }) if client == "caller" && window_id == target.pane_id && reason.contains("correlated"))
        );
        assert!(owner.panes.contains_key(&target.pane_id));
    }
    #[test]
    fn correlated_agent_self_close_rejects_same_project_peer_window() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (mut owner, _, issuer, grant, target, _cleanup) =
            self_close_owner(&temp.path().join("project"));
        let peer_session =
            gwt_agent::Session::new(&owner.project_root, "peer", gwt_agent::AgentId::ClaudeCode);
        let (command, args) = if cfg!(windows) {
            (
                "cmd",
                vec!["/d".into(), "/c".into(), "set /p input=".into()],
            )
        } else {
            ("/bin/cat", Vec::new())
        };
        let pane = gwt_terminal::Pane::new(
            "tab::peer".into(),
            command.into(),
            args,
            80,
            24,
            std::collections::HashMap::new(),
            Some(owner.project_root.clone()),
        )
        .unwrap();
        let _peer_cleanup = PaneCleanup(pane.shared_pty());
        owner.install_owned_pane("tab::peer", 2, pane, Some(peer_session), None);
        let (responder, mut acceptance) = AgentSelfCloseResponder::channel();
        owner.handle_agent_frontend(
            "client".into(),
            grant.clone(),
            AgentFrontendRequest::CloseWindow {
                id: "tab::peer".into(),
                request_id: Some(uuid::Uuid::new_v4().to_string()),
                responder: Some(responder),
            },
        );
        assert!(acceptance.try_recv().is_err());
        assert!(issuer.grant_is_current(&grant));
        assert!(owner.panes.contains_key(&target.pane_id));
        assert!(owner.panes.contains_key("tab::peer"));
        assert!(owner.pending_agent_self_closes.is_empty());
    }
    #[test]
    fn correlated_agent_self_close_fails_closed_for_ambiguous_session_windows() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (mut owner, _, issuer, grant, target, _cleanup) =
            self_close_owner(&temp.path().join("project"));
        let session = owner.panes[&target.pane_id].session.clone().unwrap();
        let (command, args) = if cfg!(windows) {
            (
                "cmd",
                vec!["/d".into(), "/c".into(), "set /p input=".into()],
            )
        } else {
            ("/bin/cat", Vec::new())
        };
        let pane = gwt_terminal::Pane::new(
            "tab::duplicate".into(),
            command.into(),
            args,
            80,
            24,
            std::collections::HashMap::new(),
            Some(owner.project_root.clone()),
        )
        .unwrap();
        let _duplicate_cleanup = PaneCleanup(pane.shared_pty());
        owner.install_owned_pane("tab::duplicate", 2, pane, Some(session), None);
        let (responder, mut acceptance) = AgentSelfCloseResponder::channel();
        owner.handle_agent_frontend(
            "client".into(),
            grant.clone(),
            AgentFrontendRequest::CloseWindow {
                id: target.pane_id,
                request_id: Some(uuid::Uuid::new_v4().to_string()),
                responder: Some(responder),
            },
        );
        assert!(acceptance.try_recv().is_err());
        assert!(issuer.grant_is_current(&grant));
        assert_eq!(owner.panes.len(), 2);
        assert!(owner.pending_agent_self_closes.is_empty());
    }
    fn bind_owned_pane(
        owner: &mut ProjectRuntime,
        issuer: &AgentCapabilityIssuer,
        target: &mut CloseExactRequest,
    ) -> AgentCapabilityGrant {
        let key = crate::cli::execution_state::ExecutionOwnerKey {
            kind: crate::cli::execution_state::ExecutionOwnerKind::Issue,
            number: 42,
        };
        let mut session = owner.panes[&target.pane_id].session.clone().unwrap();
        session.project_state_root = Some(owner.project_root.clone());
        session.linked_issue_number = Some(key.number);
        session.status = gwt_agent::AgentStatus::Running;
        session.save(&owner.sessions_dir).unwrap();
        crate::cli::execution_state::materialize_at_launch(
            &owner.project_root,
            key.kind,
            key.number,
            &session.id,
            "gwt-execute",
            false,
        )
        .unwrap();
        crate::cli::execution_state::ensure_generation_ledger(
            &owner.project_root,
            key,
            crate::cli::execution_state::LegacyActiveDisposition::Live,
        )
        .unwrap();
        let binding = gwt_agent::SessionExecutionBinding {
            schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
            session_id: session.id.clone(),
            repo_hash: session.repo_hash.clone().unwrap(),
            owner_kind: key.kind.as_str().into(),
            owner_number: key.number,
            identity: crate::cli::execution_state::current_execution_binding(
                &owner.project_root,
                key,
            )
            .unwrap()
            .unwrap(),
            capability_generation: 1,
        };
        session
            .set_execution_binding(Some(binding.clone()))
            .unwrap();
        session.save(&owner.sessions_dir).unwrap();
        let identity = gwt_agent::SessionExecutionIdentity::from_session(&session)
            .unwrap()
            .unwrap();
        issuer.revoke_token(owner.agent_capability_tokens.get(&target.pane_id).unwrap());
        let capability = issuer
            .issue_bound(&owner.project_root, &session.id, binding)
            .unwrap();
        let grant = issuer.grant_for_test(&capability.token).unwrap();
        owner
            .agent_capability_tokens
            .insert(target.pane_id.clone(), capability.token.clone());
        let runtime = owner.panes.get_mut(&target.pane_id).unwrap();
        runtime.session = Some(session.clone());
        runtime.identity = Some(identity.clone());
        target.identity = Some(identity.clone());
        let pty = owner.pty_writers.read().unwrap()[&target.pane_id].clone();
        let child = pty.process_id().unwrap();
        gwt_agent::SessionRuntimeState::for_execution_process(gwt_agent::AgentStatus::Running,
            &identity, target.incarnation, crate::process::host_process_start_time(std::process::id()).unwrap(),
            child, crate::process::host_process_start_time(child).unwrap())
            .save(&gwt_agent::runtime_state_path(&owner.sessions_dir, &session.id)).unwrap();
        grant
    }
    #[test]
    fn bound_agent_pane_rotation_after_precheck_rejects_before_pty_write() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (mut owner, _, issuer, _, mut target, _cleanup) =
            self_close_owner(&temp.path().join("project"));
        let grant = bind_owned_pane(&mut owner, &issuer, &mut target);
        let sessions = owner.sessions_dir.clone();
        let session_id = target.session_id.clone().unwrap();
        owner.agent_after_durable_check = Some(Box::new(move || {
            gwt_agent::rotate_session_execution_capability(&sessions, &session_id).unwrap();
        }));
        let (output, mut events) = tokio::sync::mpsc::unbounded_channel();
        owner.outbound = output;
        owner.handle_agent_frontend(
            "caller".into(),
            grant,
            AgentFrontendRequest::SendInput {
                text: "must-not-reach-pty\r".into(),
            },
        );
        assert!(matches!(
            events.try_recv().unwrap(),
            ProjectRuntimeOutput::CloseClient {
                frame: crate::project_transport::AGENT_STALE_BINDING_CLOSE,
                ..
            }
        ));
        assert!(owner.input_workers.is_empty());
    }
    #[test]
    fn bound_agent_pane_dispatch_does_not_wait_for_a_contended_session_lease() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (mut owner, _, issuer, _, mut target, _cleanup) =
            self_close_owner(&temp.path().join("project"));
        let grant = bind_owned_pane(&mut owner, &issuer, &mut target);
        let sessions = owner.sessions_dir.clone();
        let session_id = target.session_id.clone().unwrap();
        let (held_tx, held_rx) = std::sync::mpsc::sync_channel(1);
        let (release_tx, release_rx) = std::sync::mpsc::sync_channel(1);
        let holder = std::thread::spawn(move || {
            gwt_agent::with_session_path_lease_wait(
                &sessions,
                &session_id,
                Duration::from_secs(3),
                |_| {
                    held_tx.send(()).unwrap();
                    Ok(release_rx.recv_timeout(Duration::from_secs(3)).is_ok())
                },
            )
            .unwrap()
        });
        held_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        let (output, mut events) = tokio::sync::mpsc::unbounded_channel();
        owner.outbound = output;
        owner.handle_agent_frontend(
            "caller".into(),
            grant,
            AgentFrontendRequest::SendInput {
                text: "must-not-block-owner".into(),
            },
        );
        let _ = release_tx.send(());
        assert!(
            holder.join().unwrap(),
            "dispatch must finish while the Session lease remains held"
        );
        assert!(matches!(
            events.try_recv().unwrap(),
            ProjectRuntimeOutput::CloseClient {
                frame: crate::project_transport::AGENT_AUTHORITY_UNAVAILABLE_CLOSE,
                ..
            }
        ));
        assert!(owner.input_workers.is_empty());
    }
    #[test]
    fn bound_agent_pane_write_holds_epoch_lease_until_actual_pty_mutation_finishes() {
        let _env_lock = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _environment_home = gwt_core::test_support::ScopedEnvVar::set("HOME", temp.path());
        let _environment_profile =
            gwt_core::test_support::ScopedEnvVar::set("USERPROFILE", temp.path());
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (mut owner, _, issuer, _, mut target, _cleanup) =
            self_close_owner(&temp.path().join("project"));
        let grant = bind_owned_pane(&mut owner, &issuer, &mut target);
        let before = grant
            .principal()
            .active_execution_binding()
            .unwrap()
            .capability_generation;
        let sessions = owner.sessions_dir.clone();
        let session_id = target.session_id.clone().unwrap();
        let (started_tx, started_rx) = std::sync::mpsc::sync_channel(1);
        let (rotated_tx, rotated_rx) = std::sync::mpsc::sync_channel(1);
        let rotated_rx = Arc::new(std::sync::Mutex::new(rotated_rx));
        let observer = Arc::clone(&rotated_rx);
        owner.agent_leased_physical_write = Some(Box::new(move || {
            std::thread::spawn(move || {
                started_tx.send(()).unwrap();
                rotated_tx
                    .send(gwt_agent::rotate_session_execution_capability(
                        &sessions,
                        &session_id,
                    ))
                    .unwrap();
            });
            started_rx.recv_timeout(Duration::from_secs(3)).unwrap();
            assert!(
                observer
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_millis(100))
                    .is_err(),
                "rotation must wait for the physical write lease"
            );
        }));
        let (output, mut events) = tokio::sync::mpsc::unbounded_channel();
        owner.outbound = output;
        owner.handle_agent_frontend(
            "caller".into(),
            grant,
            AgentFrontendRequest::SendInput {
                text: "linearized-input".into(),
            },
        );
        for worker in owner.input_workers.drain(..) {
            worker.join().unwrap();
        }
        assert!(matches!(
            events.try_recv().unwrap(),
            ProjectRuntimeOutput::Frontend(OutboundEvent {
                event: BackendEvent::PaneSendResult { ok: true, .. },
                ..
            })
        ));
        let rotated = rotated_rx
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
            .unwrap();
        assert_eq!(rotated.capability_generation, before + 1);
    }
    #[test]
    fn agent_peer_close_does_not_wait_for_a_contended_pane() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (mut owner, commands, _, _, target, _cleanup) = self_close_owner(&temp.path().join("project"));
        let principal = AgentSessionPrincipal::for_test(&owner.project_root, "another-session").unwrap();
        let pane = owner.panes[&target.pane_id].pane.clone();
        let (locked, lock_ready) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel();
        let (timed_out, timeout_result) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            let _pane = pane.lock().unwrap();
            locked.send(()).unwrap();
            let expired = released.recv_timeout(Duration::from_secs(3)).is_err();
            let _ = timed_out.send(expired);
        });
        lock_ready.recv().unwrap();
        owner.agent_peer_close("peer-client".into(), &principal, target.pane_id.clone());
        let waited_for_pane = timeout_result.try_recv().ok() == Some(true);
        let _ = release.send(());
        holder.join().unwrap();
        assert!(!waited_for_pane, "peer close must return to the owner mailbox while the pane is held");
        finish_owner_closes(&mut owner, &commands);
        assert!(!owner.panes.contains_key(&target.pane_id));
        let saved = gwt_agent::Session::load(&owner.sessions_dir.join(format!("{}.toml", target.session_id.unwrap()))).unwrap();
        assert_eq!(saved.status, gwt_agent::AgentStatus::Stopped);
        assert!(!saved.restore_window_on_startup);
    }

    #[test]
    fn accepted_bound_self_close_finalizes_after_exact_external_stop() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (mut owner, commands, issuer, _, mut target, _cleanup) =
            self_close_owner(&temp.path().join("project"));
        let grant = bind_owned_pane(&mut owner, &issuer, &mut target);
        let identity = target.identity.clone().unwrap();
        let session = owner.panes[&target.pane_id].session.clone().unwrap();
        let capability_token = owner.agent_capability_tokens[&target.pane_id].clone();
        let (responder, mut response) = AgentSelfCloseResponder::channel();
        owner.handle_agent_frontend(
            "client".into(),
            grant,
            AgentFrontendRequest::CloseWindow {
                id: target.pane_id.clone(),
                request_id: Some(uuid::Uuid::new_v4().to_string()),
                responder: Some(responder),
            },
        );
        let acceptance = response
            .try_recv()
            .expect("accepted exact bound self-close");
        let pty = owner.panes[&target.pane_id]
            .pane
            .lock()
            .unwrap()
            .shared_pty();
        assert!(crate::session_finalizer::kill_and_reap(&pty, &target.pane_id).unwrap());
        gwt_agent::SessionRuntimeState::for_execution_process(
            gwt_agent::AgentStatus::Stopped,
            &identity,
            target.incarnation,
            crate::process::host_process_start_time(std::process::id()).unwrap(),
            pty.process_id().unwrap(),
            1,
        )
        .save(&gwt_agent::runtime_state_path_for_pid(
            &owner.sessions_dir,
            std::process::id(),
            &session.id,
        ))
        .unwrap();
        issuer.revoke_token(&capability_token);
        drop(acceptance);
        let ticket = loop {
            if let ProjectRuntimeCommand::CommitAgentSelfClose { ticket } =
                commands.recv_timeout(Duration::from_secs(3)).unwrap()
            {
                break ticket;
            }
        };
        owner.commit_agent_self_close(ticket);
        finish_owner_closes(&mut owner, &commands);
        assert!(
            !owner.panes.contains_key(&target.pane_id),
            "accepted close must finish its exact already-stopped pane"
        );
        let saved =
            gwt_agent::Session::load(&owner.sessions_dir.join(format!("{}.toml", session.id)))
                .unwrap();
        assert!(!saved.restore_window_on_startup);
    }
    #[test]
    fn agent_self_close_disconnect_before_acceptance_rolls_back_the_grant() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (mut owner, _commands, issuer, grant, target, _cleanup) =
            self_close_owner(&temp.path().join("project"));
        let (responder, response) = AgentSelfCloseResponder::channel();
        drop(response);
        owner.handle_agent_frontend(
            "client".into(),
            grant.clone(),
            AgentFrontendRequest::CloseWindow {
                id: target.pane_id.clone(),
                request_id: Some(uuid::Uuid::new_v4().to_string()),
                responder: Some(responder),
            },
        );
        assert!(issuer.grant_is_current(&grant));
        assert!(owner.panes.contains_key(&target.pane_id));
        assert!(owner.pending_agent_self_closes.is_empty());
    }
    #[test]
    fn accepted_agent_self_close_does_not_remove_same_address_same_session_successor() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (mut owner, commands, _issuer, grant, target, _cleanup) =
            self_close_owner(&temp.path().join("project"));
        let (responder, mut response) = AgentSelfCloseResponder::channel();
        owner.handle_agent_frontend(
            "client".into(),
            grant,
            AgentFrontendRequest::CloseWindow {
                id: target.pane_id.clone(),
                request_id: Some(uuid::Uuid::new_v4().to_string()),
                responder: Some(responder),
            },
        );
        let acceptance = response.try_recv().unwrap();
        owner.panes.get_mut(&target.pane_id).unwrap().incarnation = 2;
        drop(acceptance);
        let ticket = loop {
            if let ProjectRuntimeCommand::CommitAgentSelfClose { ticket } =
                commands.recv_timeout(Duration::from_secs(3)).unwrap()
            {
                break ticket;
            }
        };
        owner.commit_agent_self_close(ticket);
        finish_owner_closes(&mut owner, &commands);
        assert_eq!(owner.panes[&target.pane_id].incarnation, 2);
        assert!(owner.panes[&target.pane_id]
            .pane
            .lock()
            .unwrap()
            .shared_pty()
            .try_wait()
            .unwrap()
            .is_none());
    }
    // Issue #3816: the actual authenticated socket and production owner loop
    // retain close, failed re-close, list, read and input on one connection.
    #[test]
    fn real_agent_pane_websocket_stays_responsive_after_peer_close() {
        use base64::Engine;
        use futures_util::{SinkExt, Stream, StreamExt};
        use tokio_tungstenite::{
            connect_async,
            tungstenite::{
                client::IntoClientRequest, Error as WebSocketError, Message as WebSocketMessage,
            },
        };
        async fn next_test_agent_websocket_event<S>(
            socket: &mut S,
            expected_kind: &str,
            deadline: Duration,
        ) -> serde_json::Value
        where
            S: Stream<Item = Result<WebSocketMessage, WebSocketError>> + Unpin,
        {
            tokio::time::timeout(deadline, async {
                loop {
                    match socket.next().await {
                        Some(Ok(WebSocketMessage::Text(payload))) => {
                            let value: serde_json::Value = serde_json::from_str(payload.as_ref())
                                .expect("agent WebSocket JSON");
                            if value.get("kind").and_then(serde_json::Value::as_str)
                                == Some(expected_kind)
                            {
                                return value;
                            }
                        }
                        Some(Ok(
                            WebSocketMessage::Ping(_)
                            | WebSocketMessage::Pong(_)
                            | WebSocketMessage::Binary(_)
                            | WebSocketMessage::Frame(_),
                        )) => {}
                        Some(Ok(WebSocketMessage::Close(frame))) => {
                            panic!("agent WebSocket closed before {expected_kind}: {frame:?}")
                        }
                        Some(Err(error)) => {
                            panic!("agent WebSocket failed before {expected_kind}: {error}")
                        }
                        None => panic!("agent WebSocket ended before {expected_kind}"),
                    }
                }
            })
            .await
            .unwrap_or_else(|_| {
                panic!("agent WebSocket did not return {expected_kind} within {deadline:?}")
            })
        }

        let _env_lock = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedEnvVar::set("HOME", temp.path());
        let _userprofile = gwt_core::test_support::ScopedEnvVar::set("USERPROFILE", temp.path());
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (mut owner, commands, _, _, mut target, _caller_cleanup) =
            self_close_owner(&temp.path().join("project"));
        let tokio = tokio::runtime::Runtime::new().unwrap();
        let listener = tokio
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .unwrap();
        let address = listener.local_addr().unwrap();
        let registry = AgentCapabilityRegistry::default();
        let issuer = AgentCapabilityIssuer::new(
            format!("http://{address}/internal/hook-live"),
            format!("ws://{address}/ws"),
            format!("ws://{address}/internal/pane-ws"),
            registry.clone(),
        );
        owner.agent_capability_issuer = Some(issuer.clone());
        let key = crate::cli::execution_state::ExecutionOwnerKey {
            kind: crate::cli::execution_state::ExecutionOwnerKind::Issue,
            number: 42,
        };
        let mut session = owner.panes[&target.pane_id].session.clone().unwrap();
        session.project_state_root = Some(owner.project_root.clone());
        session.linked_issue_number = Some(key.number);
        session.status = gwt_agent::AgentStatus::Running;
        session.save(&owner.sessions_dir).unwrap();
        crate::cli::execution_state::materialize_at_launch(
            &owner.project_root,
            key.kind,
            key.number,
            &session.id,
            "gwt-execute",
            false,
        )
        .unwrap();
        crate::cli::execution_state::ensure_generation_ledger(
            &owner.project_root,
            key,
            crate::cli::execution_state::LegacyActiveDisposition::Live,
        )
        .unwrap();
        let binding = gwt_agent::SessionExecutionBinding {
            schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
            session_id: session.id.clone(),
            repo_hash: session.repo_hash.clone().unwrap(),
            owner_kind: key.kind.as_str().into(),
            owner_number: key.number,
            identity: crate::cli::execution_state::current_execution_binding(
                &owner.project_root,
                key,
            )
            .unwrap()
            .unwrap(),
            capability_generation: 1,
        };
        session
            .set_execution_binding(Some(binding.clone()))
            .unwrap();
        session.save(&owner.sessions_dir).unwrap();
        let identity = gwt_agent::SessionExecutionIdentity::from_session(&session)
            .unwrap()
            .unwrap();
        issuer.revoke_token(owner.agent_capability_tokens.get(&target.pane_id).unwrap());
        let capability = issuer
            .issue_bound(&owner.project_root, &session.id, binding)
            .unwrap();
        owner
            .agent_capability_tokens
            .insert(target.pane_id.clone(), capability.token.clone());
        let runtime = owner.panes.get_mut(&target.pane_id).unwrap();
        runtime.session = Some(session.clone());
        runtime.identity = Some(identity.clone());
        target.identity = Some(identity.clone());

        let caller = capability;
        let caller_window_id = target.pane_id.clone();
        let caller_session_id = target.session_id.clone().unwrap();
        let target_window_id = "tab::peer".to_string();
        let mut peer_session =
            gwt_agent::Session::new(&owner.project_root, "peer", gwt_agent::AgentId::ClaudeCode);
        peer_session.status = gwt_agent::AgentStatus::Running;
        peer_session.save(&owner.sessions_dir).unwrap();
        let (command, args) = if cfg!(windows) {
            (
                "cmd",
                vec!["/d".into(), "/c".into(), "set /p input=".into()],
            )
        } else {
            ("/bin/cat", Vec::new())
        };
        let peer = crate::project_runtime::spawn_unbound_pane(
            &target_window_id,
            gwt_terminal::pty::SpawnConfig {
                command: command.into(),
                args,
                cols: 80,
                rows: 24,
                env: std::collections::HashMap::new(),
                remove_env: Vec::new(),
                cwd: Some(owner.project_root.clone()),
            },
            None,
            2,
            Some((&owner.sessions_dir, &peer_session.id)),
        )
        .unwrap();
        let _peer_cleanup = PaneCleanup(peer.shared_pty());
        owner.install_owned_pane(&target_window_id, 2, peer, Some(peer_session), None);
        for id in [&caller_window_id, &target_window_id] {
            let runtime = &owner.panes[id];
            let session = runtime.session.as_ref().unwrap();
            owner.active_agent_sessions.insert(
                id.clone(),
                super::super::workspace::ActiveAgentSession {
                    window_id: id.clone(),
                    session_id: session.id.clone(),
                    agent_id: "claude".into(),
                    branch_name: "main".into(),
                    display_name: "Claude".into(),
                    worktree_path: owner.project_root.clone(),
                    agent_project_root: owner.project_root.display().to_string(),
                    runtime_target: gwt_agent::LaunchRuntimeTarget::Host,
                    tab_id: "tab".into(),
                },
            );
        }
        let caller_pane = owner.panes[&caller_window_id].pane.clone();
        caller_pane
            .lock()
            .unwrap()
            .process_bytes(b"caller snapshot remains readable after peer close\n");
        let pty = caller_pane.lock().unwrap().shared_pty();
        gwt_agent::SessionRuntimeState::for_execution_process(
            gwt_agent::AgentStatus::Running,
            target.identity.as_ref().unwrap(),
            target.incarnation,
            crate::process::host_process_start_time(std::process::id()).unwrap(),
            pty.process_id().unwrap(),
            crate::process::host_process_start_time(pty.process_id().unwrap()).unwrap(),
        )
        .save(&gwt_agent::runtime_state_path_for_pid(
            &owner.sessions_dir,
            std::process::id(),
            &caller_session_id,
        ))
        .unwrap();
        let clients = crate::project_transport::ClientHub::default();
        let (output, mut events) = tokio::sync::mpsc::unbounded_channel();
        owner.outbound = output;
        let sender = owner.sender.clone();
        let transport_sender = sender.clone();
        let transport = crate::project_transport::TransportState::new(
            clients.clone(),
            registry,
            "test-browser".into(),
            Arc::new(move |event| {
                let _ = transport_sender.send(ProjectRuntimeCommand::Transport(event));
            }),
        );
        let router = crate::project_transport::agent_router(
            transport,
            crate::project_transport::AccessLogSink::default(),
        );
        let server = tokio.spawn(async move {
            axum::serve(
                listener,
                router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await
            .unwrap();
        });
        let publish = tokio.spawn(async move {
            while let Some(event) = events.recv().await {
                super::super::transport::forward_owner_output(
                    event,
                    &clients,
                    &|_, _| {},
                    std::process::id(),
                );
            }
        });
        struct OwnerDriver {
            sender: std::sync::mpsc::Sender<ProjectRuntimeCommand>,
            thread: Option<std::thread::JoinHandle<Result<(), String>>>,
        }
        impl Drop for OwnerDriver {
            fn drop(&mut self) {
                let _ = self.sender.send(ProjectRuntimeCommand::Shutdown);
                if let Some(thread) = self.thread.take() {
                    let _ = thread.join();
                }
            }
        }
        let driver_home = temp.path().to_path_buf();
        let driver = OwnerDriver {
            sender,
            thread: Some(std::thread::spawn(move || {
                let _home = gwt_core::test_support::ScopedGwtHome::set(&driver_home);
                owner.run(commands)
            })),
        };
        let pane_url = issuer.agent_pane_websocket_url().to_string();
        tokio.block_on(async {
            let mut request = pane_url
                .as_str()
                .into_client_request()
                .expect("agent pane WebSocket request");
            request.headers_mut().insert(
                axum::http::header::AUTHORIZATION,
                format!("Bearer {}", caller.token)
                    .parse()
                    .expect("bearer header"),
            );
            let (mut socket, _) = connect_async(request)
                .await
                .expect("real agent pane WebSocket");

            socket
                .send(WebSocketMessage::Text(
                    r#"{"kind":"list_windows"}"#.to_string().into(),
                ))
                .await
                .expect("seed authenticated pane scope");
            let _ = next_test_agent_websocket_event(
                &mut socket,
                "workspace_state",
                Duration::from_secs(1),
            )
            .await;

            let close_started = Instant::now();
            socket
                .send(WebSocketMessage::Text(
                    serde_json::json!({"kind": "close_window", "id": target_window_id})
                        .to_string()
                        .into(),
                ))
                .await
                .expect("send peer close");
            let close = next_test_agent_websocket_event(
                &mut socket,
                "pane_close_result",
                Duration::from_millis(400),
            )
            .await;
            assert_eq!(close["ok"], true);
            assert_eq!(close["window_id"], target_window_id);
            assert!(
                close_started.elapsed() < Duration::from_millis(400),
                "real WebSocket peer close exceeded the bridge budget"
            );

            let reclose_started = Instant::now();
            socket
                .send(WebSocketMessage::Text(
                    serde_json::json!({"kind": "close_window", "id": target_window_id})
                        .to_string()
                        .into(),
                ))
                .await
                .expect("send failed peer re-close");
            let reclose = next_test_agent_websocket_event(
                &mut socket,
                "pane_close_result",
                Duration::from_millis(400),
            )
            .await;
            assert_eq!(reclose["ok"], false);
            assert!(
                reclose_started.elapsed() < Duration::from_millis(400),
                "real WebSocket failed peer re-close exceeded the bridge budget"
            );

            socket
                .send(WebSocketMessage::Text(
                    r#"{"kind":"list_windows"}"#.to_string().into(),
                ))
                .await
                .expect("send list after failed close");
            let listed = next_test_agent_websocket_event(
                &mut socket,
                "workspace_state",
                Duration::from_secs(1),
            )
            .await;
            let listed_windows = listed["workspace"]["tabs"][0]["workspace"]["windows"]
                .as_array()
                .expect("listed windows");
            assert!(listed_windows
                .iter()
                .any(|window| window["id"] == caller_window_id));
            assert!(listed_windows
                .iter()
                .all(|window| window["id"] != target_window_id));

            socket
                .send(WebSocketMessage::Text(
                    r#"{"kind":"frontend_ready"}"#.to_string().into(),
                ))
                .await
                .expect("send read sync after peer close");
            let snapshot = next_test_agent_websocket_event(
                &mut socket,
                "terminal_snapshot",
                Duration::from_secs(1),
            )
            .await;
            assert_eq!(snapshot["id"], caller_window_id);
            let snapshot_bytes = base64::engine::general_purpose::STANDARD
                .decode(snapshot["data_base64"].as_str().expect("snapshot base64"))
                .expect("decode caller snapshot");
            assert!(String::from_utf8_lossy(&snapshot_bytes)
                .contains("caller snapshot remains readable after peer close"));

            socket
                .send(WebSocketMessage::Text(
                    serde_json::json!({
                        "kind": "pane_send_input",
                        "session_id": caller_session_id,
                        "text": "status after peer close"
                    })
                    .to_string()
                    .into(),
                ))
                .await
                .expect("send caller pane input after peer close");
            let sent = next_test_agent_websocket_event(
                &mut socket,
                "pane_send_result",
                Duration::from_secs(1),
            )
            .await;
            assert_eq!(sent["ok"], true);
            assert_eq!(sent["window_id"], caller_window_id);
            socket.close(None).await.expect("close test WebSocket");
        });

        drop(driver);
        server.abort();
        publish.abort();
    }
    #[test]
    fn owner_workspace_projects_runtime_clock_and_pm_identity_without_persisting_them() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let before = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let (owner, _, _, _, target, _cleanup) = self_close_owner(&temp.path().join("project"));
        let after = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        crate::pm_registry::try_register_pm(
            &crate::pm_registry::pm_prefs_path_for_repo_path(&owner.project_root),
            crate::pm_registry::PmRegistration {
                session_id: target.session_id.clone().unwrap(),
                agent_id: "claude".into(),
                worktree_path: owner.project_root.display().to_string(),
                created_at: None,
                consecutive_crashes: 0,
                next_not_before: None,
            },
            |_| false,
        )
        .unwrap();
        let view = owner.agent_workspace_projection(false);
        let window = view
            .tabs
            .iter()
            .flat_map(|tab| &tab.workspace.windows)
            .find(|window| window.id == target.pane_id)
            .unwrap();
        let started = window
            .runtime_started_at_ms
            .expect("owned runtime retains its physical start clock");
        assert!((before..=after).contains(&started));
        assert!(window.is_pm);
        assert!(
            !workspace_state_path(&owner.project_root).exists(),
            "owner presentation must not write GUI layout"
        );
    }
    #[test]
    fn agent_ready_skips_contended_runtime_and_replays_pre_pty_failure() {
        use base64::Engine;
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (mut owner, _, _, grant, target, _cleanup) =
            self_close_owner(&temp.path().join("project"));
        save_session_state(
            &gwt_core::paths::gwt_session_state_path(),
            &PersistedSessionState {
                tabs: vec![PersistedSessionTabState {
                    id: "tab".into(),
                    title: "Own".into(),
                    project_root: owner.project_root.clone(),
                    kind: ProjectKind::Git,
                }],
                legacy_active_tab_id: None,
                recent_projects: Vec::new(),
            },
        )
        .unwrap();
        let mut canvas = WindowCanvasState::from_persisted(empty_workspace_state());
        let mut error_window = canvas.add_window(
            WindowPreset::Agent,
            WindowGeometry {
                x: 0.0,
                y: 0.0,
                width: 800.0,
                height: 600.0,
            },
        );
        error_window.id = "failed".into();
        error_window.status = WindowProcessStatus::Error;
        let mut workspace = empty_workspace_state();
        workspace.windows.push(error_window);
        save_workspace_state(&workspace_state_path(&owner.project_root), &workspace).unwrap();
        let result = owner.install_prepared_launch(
            "tab::failed",
            80,
            24,
            Err("Unable to spawn agy: No viable candidates found in PATH".into()),
        );
        assert!(result.is_err());
        let (output, mut observed) = tokio::sync::mpsc::unbounded_channel();
        owner.outbound = output;
        let pane = owner.panes[&target.pane_id].pane.clone();
        let (locked, acquired) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel();
        let watchdog_released = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let watched = watchdog_released.clone();
        let holder = std::thread::spawn(move || {
            let _held = pane.lock().unwrap();
            locked.send(()).unwrap();
            if released.recv_timeout(Duration::from_secs(3)).is_err() {
                watched.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        });
        acquired.recv().unwrap();
        owner.handle_transport(TransportEvent::AgentFrontend {
            client_id: "reader".into(),
            grant,
            request: AgentFrontendRequest::Ready,
        });
        let _ = release.send(());
        holder.join().unwrap();
        assert!(
            !watchdog_released.load(std::sync::atomic::Ordering::SeqCst),
            "Ready must not block behind a contended pane"
        );
        let mut replayed = false;
        let mut completed = false;
        while let Ok(ProjectRuntimeOutput::Frontend(event)) = observed.try_recv() {
            match event.event {
                BackendEvent::TerminalSnapshot { id, data_base64 } if id == "tab::failed" => {
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(data_base64)
                        .unwrap();
                    assert!(String::from_utf8_lossy(&bytes)
                        .contains("antigravity.google/cli/install.sh"));
                    replayed = true;
                }
                BackendEvent::PaneSyncComplete {
                    busy_window_ids,
                    unavailable_window_ids,
                    ..
                } => {
                    assert!(busy_window_ids.contains(&target.pane_id));
                    assert!(!unavailable_window_ids.contains(&"tab::failed".to_string()));
                    completed = true;
                }
                _ => {}
            }
        }
        assert!(replayed, "Ready must retain the pre-PTY launch diagnosis");
        assert!(completed);
    }
    #[test]
    fn agent_list_keeps_non_runtime_windows_scoped_without_terminal_snapshots() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let root = temp.path().join("project");
        let foreign = temp.path().join("foreign");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&foreign).unwrap();
        init_project(&root);
        save_session_state(
            &gwt_core::paths::gwt_session_state_path(),
            &PersistedSessionState {
                tabs: vec![
                    PersistedSessionTabState {
                        id: "own-tab".into(),
                        title: "Own".into(),
                        project_root: root.clone(),
                        kind: ProjectKind::NonRepo,
                    },
                    PersistedSessionTabState {
                        id: "foreign-tab".into(),
                        title: "Foreign".into(),
                        project_root: foreign,
                        kind: ProjectKind::NonRepo,
                    },
                ],
                legacy_active_tab_id: None,
                recent_projects: Vec::new(),
            },
        )
        .unwrap();
        let mut canvas = WindowCanvasState::from_persisted(empty_workspace_state());
        let window = canvas.add_window(
            WindowPreset::Work,
            WindowGeometry {
                x: 0.0,
                y: 0.0,
                width: 1200.0,
                height: 800.0,
            },
        );
        save_workspace_state(&workspace_state_path(&root), canvas.persisted()).unwrap();
        let issuer = AgentCapabilityIssuer::for_test(
            "http://127.0.0.1/hook",
            "ws://127.0.0.1/ws",
            "ws://127.0.0.1/agent",
        );
        let target = issuer.issue(&root, "caller").unwrap();
        let grant = issuer.grant_for_test(&target.token).unwrap();
        let (output, mut observed) = tokio::sync::mpsc::unbounded_channel();
        let (mut owner, _) = ProjectRuntime::initialize(
            ProjectRuntimeConfig {
                project_root: root.clone(),
                sessions_dir: gwt_core::paths::gwt_sessions_dir(),
                profile_config_path: temp.path().join("config.toml"),
            },
            issuer,
            output,
        )
        .unwrap();
        owner.handle_transport(TransportEvent::AgentFrontend {
            client_id: "caller-client".into(),
            grant,
            request: AgentFrontendRequest::ListWindows,
        });
        let event = observed
            .try_recv()
            .expect("agent list must be dispatched by the daemon owner");
        let ProjectRuntimeOutput::Frontend(OutboundEvent {
            target: DispatchTarget::Client(client),
            event: BackendEvent::WindowCanvasState { workspace },
            ..
        }) = event
        else {
            panic!("expected workspace reply")
        };
        assert_eq!(client, "caller-client");
        assert_eq!(workspace.tabs.len(), 1);
        assert_eq!(workspace.tabs[0].project_root, root.to_string_lossy());
        assert_eq!(workspace.tabs[0].workspace.windows.len(), 1);
        assert_eq!(
            workspace.tabs[0].workspace.windows[0].id,
            format!("own-tab::{}", window.id)
        );
        assert_eq!(
            workspace.tabs[0].workspace.windows[0].preset,
            WindowPreset::Work
        );
        assert!(workspace.recent_projects.is_empty());
        assert!(
            observed.try_recv().is_err(),
            "ListWindows must not serialize terminal snapshots"
        );
    }
}

#[cfg(test)]
mod install_hint_tests {
    use super::user_facing_launch_error_detail;

    #[test]
    fn raw_spawn_failure_still_maps_to_install_hint() {
        let detail = "Unable to spawn agy: No viable candidates found in PATH";
        let user = user_facing_launch_error_detail(detail);
        assert!(user.contains("antigravity.google/cli/install.sh"), "{user}");
    }

    /// SPEC-3864 FR-008 (AC-7): the preflight health check fails before any
    /// PTY spawn, so the install guidance must also fire on that shape.
    #[test]
    fn preflight_unresolved_runner_maps_to_install_hint() {
        let detail = "Antigravity CLI installed runner failed its health check. Probe detail: direct runner executable not resolved. No runtime package route is available. Setup required: install it with `curl -fsSL https://antigravity.google/cli/install.sh | bash` and relaunch.";
        let user = user_facing_launch_error_detail(detail);
        assert!(user.contains("antigravity.google/cli/install.sh"), "{user}");
        assert!(user.contains("not found in PATH"), "{user}");

        let opencode = "OpenCode installed runner failed its health check. Probe detail: direct runner executable not resolved. Latest package fallback 'opencode-ai@latest' could not be resolved.";
        let user = user_facing_launch_error_detail(opencode);
        assert!(user.contains("npm i -g opencode-ai"), "{user}");
    }

    #[test]
    fn preflight_failure_with_healthy_fallback_route_keeps_raw_detail() {
        // A resolvable-but-broken runner is a different failure; the raw
        // diagnostic must not be replaced by install guidance.
        let detail = "OpenCode installed runner failed its health check. Probe detail: exit status 1; runner broken. Latest package fallback 'opencode-ai@latest' is also unhealthy: bunx exploded";
        assert_eq!(user_facing_launch_error_detail(detail), detail);
    }
}
