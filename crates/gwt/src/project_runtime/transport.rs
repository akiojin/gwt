//! Private authenticated connection from the Rust GUI to its project daemon.
use super::{lifetime::ProjectLifetime, owner::ProjectRuntimeHandle};
use crate::project_transport::TransportState;
use std::sync::Arc;

#[derive(Clone)]
pub struct ProjectTransportState {
    pub transport: TransportState,
    pub project_key: gwt_core::repo_hash::ProjectKey,
    pub admin_token: Arc<str>,
    pub lifetime: Arc<ProjectLifetime>,
    pub owner: ProjectRuntimeHandle,
}

pub fn project_router(state: ProjectTransportState) -> axum::Router {
    use axum::{
        middleware,
        routing::{get, post},
    };
    axum::Router::new()
        .route("/internal/project/launch", post(launch))
        .route("/internal/project/recover-startup", post(recover_startup))
        .route("/internal/project/monitor-launch", post(monitor_launch))
        .route("/internal/project/monitor-preparation-failed", post(monitor_preparation_failed))
        .route("/internal/project/monitor-presentation", post(monitor_presentation))
        .route("/internal/project/monitor-window-snapshot", post(monitor_window_snapshot))
        .route("/internal/project/continue", post(continue_work))
        .route("/internal/project/shell", post(shell))
        .route("/internal/project/close", post(close))
        .route("/internal/project/work-close", post(work_close))
        .route("/internal/project/projection-close-result", post(projection_close_result))
        .route("/internal/project/pm-wake", post(pm_wake))
        .route("/internal/project/stop", post(stop))
        .route("/internal/project/input", post(input))
        .route("/internal/project/usage", post(usage_snapshot))
        .route("/internal/project/presence", get(presence))
        .route("/internal/project/ws", get(browser))
        .route_layer(middleware::from_fn_with_state(state.clone(), authenticate))
        .with_state(state)
}

async fn authenticate(
    axum::extract::State(state): axum::extract::State<ProjectTransportState>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::{
        http::{header, StatusCode},
        response::IntoResponse,
    };
    let token = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    if !token.is_some_and(|token| {
        !token.is_empty()
            && crate::agent_capability::constant_time_token_eq(token, &state.admin_token)
    }) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if request.headers().contains_key(header::ORIGIN) {
        return StatusCode::FORBIDDEN.into_response();
    }
    next.run(request).await
}

type ControlError = (axum::http::StatusCode, String);
fn unavailable(error: impl std::fmt::Display) -> ControlError {
    (
        axum::http::StatusCode::SERVICE_UNAVAILABLE,
        error.to_string(),
    )
}
async fn response<T>(
    receiver: tokio::sync::oneshot::Receiver<Result<T, String>>,
) -> Result<axum::Json<T>, ControlError> {
    tokio::time::timeout(std::time::Duration::from_secs(120), receiver)
        .await
        .map_err(unavailable)?
        .map_err(unavailable)?
        .map(axum::Json)
        .map_err(|reason| (axum::http::StatusCode::CONFLICT, reason))
}
async fn projection_close_result(
    axum::extract::State(state): axum::extract::State<ProjectTransportState>,
    axum::Json(result): axum::Json<super::agent_frontend::ProjectionCloseResult>,
) -> Result<axum::Json<()>, ControlError> {
    state.owner.sender.send(super::owner::ProjectRuntimeCommand::ProjectionCloseResult(result)).map_err(unavailable)?;
    Ok(axum::Json(()))
}
async fn pm_wake(
    axum::extract::State(state): axum::extract::State<ProjectTransportState>,
    axum::Json(request): axum::Json<super::pm_delivery::PmWakeRequest>,
) -> Result<axum::Json<super::pm_delivery::PmWakeWrite>, ControlError> {
    let (reply, receiver) = tokio::sync::oneshot::channel();
    state.owner.sender.send(super::owner::ProjectRuntimeCommand::PmWake { request, reply }).map_err(unavailable)?;
    response(receiver).await
}
async fn launch(
    axum::extract::State(state): axum::extract::State<ProjectTransportState>,
    axum::Json(request): axum::Json<super::owner::LaunchRequest>,
) -> Result<axum::Json<super::owner::LaunchReceipt>, ControlError> {
    let (reply, receiver) = tokio::sync::oneshot::channel();
    state
        .owner
        .sender
        .send(super::owner::ProjectRuntimeCommand::Launch { request, reply })
        .map_err(unavailable)?;
    response(receiver).await
}
async fn work_close(
    axum::extract::State(state): axum::extract::State<ProjectTransportState>,
    axum::Json(request): axum::Json<super::owner::WorkCloseRequest>,
) -> Result<axum::Json<()>, ControlError> {
    let (reply, receiver) = tokio::sync::oneshot::channel();
    state.owner.sender.send(super::owner::ProjectRuntimeCommand::WorkClose { request, reply })
        .map_err(unavailable)?;
    response(receiver).await
}
async fn recover_startup(
    axum::extract::State(state): axum::extract::State<ProjectTransportState>,
    axum::Json(request): axum::Json<super::startup::StartupRecoveryRequest>,
) -> Result<axum::Json<()>, ControlError> {
    let (reply, receiver) = tokio::sync::oneshot::channel();
    state.owner.sender.send(super::owner::ProjectRuntimeCommand::RecoverStartup { request, reply }).map_err(unavailable)?;
    response(receiver).await
}
async fn monitor_preparation_failed(
    axum::extract::State(state): axum::extract::State<ProjectTransportState>,
    axum::Json(request): axum::Json<super::monitor::MonitorPreparationFailure>,
) -> Result<axum::Json<()>, ControlError> {
    let (reply, receiver) = tokio::sync::oneshot::channel();
    state.owner.sender.send(super::owner::ProjectRuntimeCommand::MonitorPreparationFailed {request,reply}).map_err(unavailable)?;
    response(receiver).await
}
async fn monitor_launch(
    axum::extract::State(state): axum::extract::State<ProjectTransportState>,
    axum::Json(request): axum::Json<super::owner::LaunchRequest>,
) -> Result<axum::Json<Option<super::owner::LaunchReceipt>>, ControlError> {
    let (reply, receiver) = tokio::sync::oneshot::channel();
    state.owner.sender.send(super::owner::ProjectRuntimeCommand::MonitorLaunch { request, reply }).map_err(unavailable)?;
    response(receiver).await
}
async fn monitor_window_snapshot(
    axum::extract::State(state): axum::extract::State<ProjectTransportState>,
    axum::Json(request): axum::Json<super::monitor_usage::MonitorWindowSnapshotRequest>,
) -> Result<axum::Json<()>, ControlError> {
    let (reply, receiver) = tokio::sync::oneshot::channel();
    state.owner.sender.send(super::owner::ProjectRuntimeCommand::MonitorWindowSnapshot { request, reply }).map_err(unavailable)?;
    response(receiver).await
}
async fn monitor_presentation(
    axum::extract::State(state): axum::extract::State<ProjectTransportState>,
    axum::Json(request): axum::Json<super::monitor::MonitorPresentationRequest>,
) -> Result<axum::Json<()>, ControlError> {
    let (reply, receiver) = tokio::sync::oneshot::channel();
    state.owner.sender.send(super::owner::ProjectRuntimeCommand::MonitorPresentation { request, reply }).map_err(unavailable)?;
    response(receiver).await
}
async fn continue_work(
    axum::extract::State(state): axum::extract::State<ProjectTransportState>,
    axum::Json(request): axum::Json<super::owner::ContinueRequest>,
) -> Result<axum::Json<Option<super::owner::LaunchReceipt>>, ControlError> {
    let (reply, receiver) = tokio::sync::oneshot::channel();
    state.owner.sender.send(super::owner::ProjectRuntimeCommand::Continue { request, reply }).map_err(unavailable)?;
    response(receiver).await
}
async fn shell(
    axum::extract::State(state): axum::extract::State<ProjectTransportState>,
    axum::Json(request): axum::Json<super::owner::ShellRequest>,
) -> Result<axum::Json<super::owner::LaunchReceipt>, ControlError> {
    let (reply, receiver) = tokio::sync::oneshot::channel();
    state
        .owner
        .sender
        .send(super::owner::ProjectRuntimeCommand::Shell { request, reply })
        .map_err(unavailable)?;
    response(receiver).await
}
async fn stop(
    axum::extract::State(state): axum::extract::State<ProjectTransportState>,
    axum::Json(request): axum::Json<super::owner::CloseExactRequest>,
) -> Result<axum::Json<()>, ControlError> {
    let (reply, receiver) = tokio::sync::oneshot::channel();
    state.owner.sender.send(super::owner::ProjectRuntimeCommand::StopExact { request, reply }).map_err(unavailable)?;
    response(receiver).await
}
async fn usage_snapshot(
    axum::extract::State(state): axum::extract::State<ProjectTransportState>,
    axum::Json(request): axum::Json<super::monitor_usage::ProviderUsageSnapshot>,
) -> Result<axum::Json<()>, ControlError> {
    let (reply, receiver) = tokio::sync::oneshot::channel();
    state.owner.sender.send(super::owner::ProjectRuntimeCommand::UsageSnapshot { accounts: request.accounts, reply }).map_err(unavailable)?;
    response(receiver).await
}
async fn input(
    axum::extract::State(state): axum::extract::State<ProjectTransportState>,
    axum::Json(request): axum::Json<super::owner::InputRequest>,
) -> Result<axum::Json<()>, ControlError> {
    let (reply, receiver) = tokio::sync::oneshot::channel();
    state.owner.sender.send(super::owner::ProjectRuntimeCommand::Input { request, reply }).map_err(unavailable)?;
    response(receiver).await
}
async fn close(
    axum::extract::State(state): axum::extract::State<ProjectTransportState>,
    axum::Json(request): axum::Json<super::owner::CloseExactRequest>,
) -> Result<axum::Json<()>, ControlError> {
    let (reply, receiver) = tokio::sync::oneshot::channel();
    state
        .owner
        .sender
        .send(super::owner::ProjectRuntimeCommand::CloseExact { request, reply })
        .map_err(unavailable)?;
    response(receiver).await
}
#[derive(serde::Deserialize)]
struct ConnectionQuery {
    client_id: String,
}
async fn presence(
    axum::extract::State(state): axum::extract::State<ProjectTransportState>,
    axum::extract::Query(query): axum::extract::Query<ConnectionQuery>,
    ws: axum::extract::WebSocketUpgrade,
) -> Result<axum::response::Response, ControlError> {
    let guard = state
        .lifetime
        .attach(query.client_id)
        .ok_or_else(|| unavailable("project daemon is stopping"))?;
    Ok(ws.on_upgrade(move |mut socket| async move {
        let _guard = guard;
        while let Some(Ok(message)) = socket.recv().await {
            match message {
                axum::extract::ws::Message::Close(_) => break,
                axum::extract::ws::Message::Ping(bytes) => {
                    if socket
                        .send(axum::extract::ws::Message::Pong(bytes))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                _ => {}
            }
        }
    }))
}
async fn browser(
    axum::extract::State(state): axum::extract::State<ProjectTransportState>,
    axum::extract::Query(query): axum::extract::Query<ConnectionQuery>,
    ws: axum::extract::WebSocketUpgrade,
) -> Result<axum::response::Response, ControlError> {
    uuid::Uuid::parse_str(&query.client_id)
        .map_err(|error| (axum::http::StatusCode::BAD_REQUEST, error.to_string()))?;
    Ok(ws.on_upgrade(move |socket| {
        crate::project_transport::project_client_session(
            socket,
            state.transport,
            state.project_key,
            query.client_id,
        )
    }))
}

/// Listeners are bound before the existing daemon descriptor is published.
/// They are served only after the daemon has acquired its existing lease.
pub(crate) struct BoundProjectTransport {
    admin_listener: tokio::net::TcpListener,
    agent_listener: tokio::net::TcpListener,
    lifetime: Arc<ProjectLifetime>,
}
impl BoundProjectTransport {
    pub(crate) async fn bind(lifetime: Arc<ProjectLifetime>) -> std::io::Result<Self> {
        let admin_listener =
            tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
        let agent_listener =
            tokio::net::TcpListener::bind((crate::project_transport::agent_bridge_bind_ip(), 0))
                .await?;
        Ok(Self {
            admin_listener,
            agent_listener,
            lifetime,
        })
    }
    pub(crate) fn url(&self) -> std::io::Result<String> {
        Ok(format!("http://{}", self.admin_listener.local_addr()?))
    }
    pub(crate) fn start(
        self,
        endpoint: &gwt_core::daemon::DaemonEndpoint,
        publisher: ProjectPublisher,
    ) -> Result<ProjectServer, String> {
        use crate::{
            agent_capability::{AgentCapabilityIssuer, AgentCapabilityRegistry},
            project_transport::{agent_router, AccessLogSink, ClientHub},
        };
        let project_key = gwt_core::repo_hash::ProjectKey::parse(&endpoint.scope.repo_hash)
            .map_err(|error| error.to_string())?;
        let agent_port = self
            .agent_listener
            .local_addr()
            .map_err(|error| error.to_string())?
            .port();
        let admin_port = self
            .admin_listener
            .local_addr()
            .map_err(|error| error.to_string())?
            .port();
        let registry = AgentCapabilityRegistry::default();
        let clients = ClientHub::default();
        let issuer = AgentCapabilityIssuer::new(
            format!("http://127.0.0.1:{agent_port}/internal/hook-live"),
            format!("ws://127.0.0.1:{admin_port}/internal/project/ws"),
            format!("ws://127.0.0.1:{agent_port}/internal/pane-ws"),
            registry.clone(),
        );
        let (outbound, mut events) = tokio::sync::mpsc::unbounded_channel();
        crate::cli::host_contract::mark_host_process();
        let owner = super::owner::ProjectRuntime::spawn(
            super::owner::ProjectRuntimeConfig {
                project_root: endpoint.scope.project_root.clone(),
                sessions_dir: gwt_core::paths::gwt_sessions_dir(),
                profile_config_path: gwt_config::Settings::global_config_path()
                    .ok_or("global settings path is unavailable")?,
            },
            issuer,
            outbound,
        )?;
        let sender = owner.sender.clone();
        let transport = TransportState::new(
            clients.clone(),
            registry,
            uuid::Uuid::new_v4().to_string(),
            Arc::new(move |event| {
                let _ = sender.send(super::owner::ProjectRuntimeCommand::Transport(event));
            }),
        );
        let admin_router = project_router(ProjectTransportState {
            transport: transport.clone(),
            project_key,
            admin_token: Arc::from(endpoint.auth_token.as_str()),
            lifetime: self.lifetime,
            owner: owner.clone(),
        });
        let agent_router = agent_router(transport, AccessLogSink::default());
        let admin = tokio::spawn(async move {
            if let Err(error) = axum::serve(self.admin_listener, admin_router).await {
                tracing::error!(%error, "project control server failed");
            }
        });
        let agent = tokio::spawn(async move {
            if let Err(error) = axum::serve(self.agent_listener, agent_router.into_make_service_with_connect_info::<std::net::SocketAddr>()).await {
                tracing::error!(%error, "project agent server failed");
            }
        });
        let output = tokio::spawn(async move {
            while let Some(event) = events.recv().await {
                forward_owner_output(event, &clients, publisher.as_ref(), std::process::id());
            }
        });
        Ok(ProjectServer {
            owner,
            admin,
            agent,
            output,
        })
    }
}
pub(crate) type ProjectPublisher = Arc<dyn Fn(&str, serde_json::Value) + Send + Sync>;

pub(super) fn forward_owner_output(
    output: super::owner::ProjectRuntimeOutput,
    clients: &crate::project_transport::ClientHub,
    publish: &dyn Fn(&str, serde_json::Value),
    source_pid: u32,
) {
    match output {
        super::owner::ProjectRuntimeOutput::PmEnsureRequested { target } => publish("project_runtime",serde_json::json!({"event":"pm_ensure_requested","target":target})),
        super::owner::ProjectRuntimeOutput::CloseClient { client_id, frame } => clients.unregister_with_close_frame(&client_id,Some(frame)),
        super::owner::ProjectRuntimeOutput::ProjectionClose(request) => publish("project_runtime",serde_json::json!({"event":"projection_close","request":request})),
        super::owner::ProjectRuntimeOutput::Frontend(event) => {
            if let crate::BackendEvent::TerminalStatus { id, status, detail } = &event.event {
                publish(
                    crate::runtime_daemon_events::RUNTIME_STATUS_CHANNEL,
                    crate::runtime_daemon_events::runtime_status_payload(
                        id,
                        *status,
                        detail.clone(),
                        source_pid,
                    ),
                );
            }
            clients.dispatch(vec![event]);
        }
        super::owner::ProjectRuntimeOutput::MonitorPresentationRequired { target, delivery_id } => {
            publish("project_runtime", serde_json::json!({
                "event":"monitor_presentation", "request": {"target":target, "delivery_id":delivery_id},
            }));
        }
        super::owner::ProjectRuntimeOutput::PaneFinalized { target, remove_window, status } => {
            publish("project_runtime", serde_json::json!({
                "event": "pane_finalized", "target": target, "remove_window": remove_window, "status": status,
            }));
        }
        super::owner::ProjectRuntimeOutput::WorkspaceChanged { project_root } => {
            publish(
                "workspace",
                serde_json::json!({"project_root": project_root}),
            );
        }
        super::owner::ProjectRuntimeOutput::Activated { .. } => {}
    }
}

pub(crate) struct ProjectServer {
    owner: ProjectRuntimeHandle,
    admin: tokio::task::JoinHandle<()>,
    agent: tokio::task::JoinHandle<()>,
    output: tokio::task::JoinHandle<()>,
}
impl ProjectServer {
    pub(crate) async fn finished(&mut self) {
        tokio::select! {
            _ = &mut self.admin => {},
            _ = &mut self.agent => {},
            _ = &mut self.output => {},
        }
    }
    pub(crate) async fn shutdown(self) -> Result<(), String> {
        self.admin.abort();
        self.agent.abort();
        let result = tokio::task::spawn_blocking(move || self.owner.shutdown_and_wait())
            .await
            .map_err(|error| error.to_string())?;
        self.output.abort();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        lifetime::DaemonStartupIntent,
        owner::{
            LaunchIntent, LaunchReceipt, LaunchRequest, LaunchSettings, ProjectRuntimeCommand,
        },
    };
    use super::*;
    use crate::agent_capability::AgentCapabilityRegistry;
    use crate::project_transport::ClientHub;

    #[tokio::test]
    async fn only_authenticated_rust_gui_can_deliver_project_launch() {
        let root = tempfile::tempdir().unwrap();
        let project_key = gwt_core::repo_hash::ProjectKey::parse("0123456789abcdef").unwrap();
        let (sender, receiver) = std::sync::mpsc::channel();
        let transport = TransportState::new(
            ClientHub::default(),
            AgentCapabilityRegistry::default(),
            "test".into(),
            Arc::new(|_| {}),
        );
        let router = project_router(ProjectTransportState {
            transport,
            project_key,
            admin_token: Arc::from("private-admin-token"),
            lifetime: ProjectLifetime::new(DaemonStartupIntent::Standalone),
            owner: ProjectRuntimeHandle::with_test_sender(sender),
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!(
            "http://{}/internal/project/launch",
            listener.local_addr().unwrap()
        );
        let server = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        let client = reqwest::Client::new();
        let request = LaunchRequest {
            pane_id: "tab::pane".into(),
            project_root: root.path().into(),
            operation_id: "launch-1".into(),
            cols: 80,
            rows: 24,
            settings: LaunchSettings::try_from(
                gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::ClaudeCode).build(),
            )
            .unwrap(),
            intent: LaunchIntent::Automatic,
            monitor_delivery_id: None,
            restore: None, pm: false,
            workspace_resume_context: None,
        };
        assert_eq!(
            client
                .post(&url)
                .bearer_auth("agent-capability-is-not-admin")
                .json(&request)
                .send()
                .await
                .unwrap()
                .status(),
            reqwest::StatusCode::UNAUTHORIZED
        );
        assert!(receiver.try_recv().is_err());
        // A browser that happens to send an admin bearer still cannot use this
        // Rust-only control surface: it must have no Origin header.
        assert_eq!(
            client
                .post(&url)
                .bearer_auth("private-admin-token")
                .header("Origin", "http://localhost")
                .json(&request)
                .send()
                .await
                .unwrap()
                .status(),
            reqwest::StatusCode::FORBIDDEN
        );
        assert!(receiver.try_recv().is_err());
        let receive = tokio::task::spawn_blocking(move || {
            let ProjectRuntimeCommand::Launch { request, reply } = receiver
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap()
            else {
                panic!("expected launch")
            };
            assert_eq!(request.pane_id, "tab::pane");
            reply
                .send(Ok(LaunchReceipt { started_at_ms: None,
                    pane_id: request.pane_id,
                    session_id: Some("session".into()),
                    incarnation: 1,
                    identity: None,
                }))
                .unwrap();
            let ProjectRuntimeCommand::UsageSnapshot { accounts, reply } = receiver.recv_timeout(std::time::Duration::from_secs(5)).unwrap() else { panic!("expected usage observation"); };
            assert_eq!(accounts.len(), 1);
            assert_eq!(accounts[0].provider, gwt_core::usage::UsageProvider::Codex);
            reply.send(Ok(())).unwrap();
        });
        let mut endpoint = gwt_core::daemon::DaemonEndpoint::new(
            gwt_core::daemon::RuntimeScope::new(
                "repo",
                "tree",
                root.path().into(),
                gwt_core::daemon::RuntimeTarget::Host,
            )
            .unwrap(),
            std::process::id(),
            "unused".into(),
            "private-admin-token".into(),
            env!("CARGO_PKG_VERSION").into(),
        );
        endpoint.project_transport_url =
            Some(url.trim_end_matches("/internal/project/launch").to_string());
        let project_client = super::super::client::ProjectClient::new(&endpoint).unwrap();
        let receipt = project_client.launch(&request).await.unwrap();
        assert_eq!(receipt.pane_id, request.pane_id);
        assert_eq!(receipt.session_id.as_deref(), Some("session"));
        project_client.usage_snapshot(&[gwt_core::usage::ProviderUsage::degraded(
            gwt_core::usage::UsageProvider::Codex, gwt_core::usage::UsageState::NoData,
        )]).await.unwrap();
        receive.await.unwrap();
        server.abort();
    }

    #[test]
    fn owner_status_and_workspace_reach_existing_subscribers_without_a_second_output_stream() {
        use super::super::owner::ProjectRuntimeOutput;
        use crate::project_transport::OutboundEvent;
        use crate::{BackendEvent, WindowProcessStatus};
        let clients = ClientHub::default();
        let key = gwt_core::repo_hash::ProjectKey::parse("0123456789abcdef").unwrap();
        let queue = clients.register_scoped(
            "browser".into(),
            crate::project_transport::ClientScope::Project(key.clone()),
        );
        let published = std::sync::Mutex::new(Vec::new());
        let publish = |channel: &str, payload: serde_json::Value| {
            published
                .lock()
                .unwrap()
                .push((channel.to_string(), payload))
        };
        forward_owner_output(
            ProjectRuntimeOutput::Frontend(OutboundEvent::project(
                key.clone(),
                BackendEvent::TerminalStatus {
                    id: "pane".into(),
                    status: WindowProcessStatus::Stopped,
                    detail: Some("exited".into()),
                },
            )),
            &clients,
            &publish,
            42,
        );
        forward_owner_output(
            ProjectRuntimeOutput::WorkspaceChanged {
                project_root: std::env::temp_dir(),
            },
            &clients,
            &publish,
            42,
        );
        forward_owner_output(
            ProjectRuntimeOutput::Frontend(
                OutboundEvent::project(
                    key,
                    BackendEvent::TerminalOutput {
                        id: "pane".into(),
                        data_base64: "eA==".into(),
                    },
                )
                .with_terminal_stream_seq(Some(7)),
            ),
            &clients,
            &publish,
            42,
        );
        let published = published.into_inner().unwrap();
        assert_eq!(
            published.len(),
            2,
            "terminal bytes use only the daemon browser stream"
        );
        assert_eq!(
            published[0].0,
            crate::runtime_daemon_events::RUNTIME_STATUS_CHANNEL
        );
        assert!(
            matches!(crate::runtime_daemon_events::decode_runtime_daemon_event(&published[0].0, published[0].1.clone(), 99),
            Some(crate::runtime_daemon_events::RuntimeDaemonEvent::Status { id, status: WindowProcessStatus::Stopped, .. }) if id == "pane")
        );
        assert_eq!(published[1].0, "workspace");
        assert!(queue.try_recv().unwrap().contains("terminal_status"));
        assert!(queue.try_recv().unwrap().contains("terminal_output"));
    }
}
