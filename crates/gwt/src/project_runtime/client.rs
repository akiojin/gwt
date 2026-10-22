//! Rust GUI client for the daemon-owned project runtime.

use super::owner::{
    CloseExactRequest, ContinueRequest, InputRequest, LaunchReceipt, LaunchRequest, ShellRequest,
};
use gwt_core::{daemon::DaemonEndpoint, repo_hash::ProjectKey};
use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
    time::Duration,
};
use tokio_tungstenite::{
    tungstenite::{client::IntoClientRequest, http::header::AUTHORIZATION},
    MaybeTlsStream, WebSocketStream,
};

pub type ProjectSocket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);

/// Credentials stay in Rust; browser payloads never receive the admin token.
#[derive(Clone)]
pub struct ProjectClient {
    base_url: reqwest::Url,
    token: Arc<str>,
    http: reqwest::Client,
}

impl ProjectClient {
    pub fn new(endpoint: &DaemonEndpoint) -> Result<Self, String> {
        let base_url = reqwest::Url::parse(
            endpoint
                .project_transport_url
                .as_deref()
                .ok_or("project daemon transport is unavailable")?,
        )
        .map_err(|error| error.to_string())?;
        let loopback = base_url
            .host_str()
            .and_then(|host| {
                host.trim_matches(['[', ']'])
                    .parse::<std::net::IpAddr>()
                    .ok()
            })
            .is_some_and(|host| host.is_loopback());
        if base_url.scheme() != "http"
            || !loopback
            || !base_url.username().is_empty()
            || base_url.password().is_some()
            || endpoint.auth_token.is_empty()
        {
            return Err("project daemon transport must be authenticated loopback HTTP".into());
        }
        let http = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(Duration::from_secs(125))
            .build()
            .map_err(|error| error.to_string())?;
        Ok(Self {
            base_url,
            token: Arc::from(endpoint.auth_token.as_str()),
            http,
        })
    }

    fn url(&self, path: &str) -> reqwest::Url {
        let mut url = self.base_url.clone();
        url.set_path(path);
        url.set_query(None);
        url.set_fragment(None);
        url
    }

    async fn post<T: serde::Serialize, R: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        request: &T,
    ) -> Result<R, String> {
        let response = self
            .http
            .post(self.url(path))
            .bearer_auth(self.token.as_ref())
            .json(request)
            .send()
            .await
            .map_err(|error| error.to_string())?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!(
                "project daemon request failed ({status}): {}",
                response.text().await.unwrap_or_default()
            ));
        }
        response.json().await.map_err(|error| error.to_string())
    }

    pub async fn launch(&self, request: &LaunchRequest) -> Result<LaunchReceipt, String> {
        self.post("/internal/project/launch", request).await
    }

    pub async fn recover_startup(&self, request: &super::startup::StartupRecoveryRequest) -> Result<(), String> {
        self.post("/internal/project/recover-startup", request).await
    }

    pub async fn close_work(&self, request: &super::owner::WorkCloseRequest) -> Result<(), String> {
        self.post("/internal/project/work-close", request).await
    }

    pub async fn monitor_preparation_failed(&self, request: &super::monitor::MonitorPreparationFailure) -> Result<(), String> {
        self.post("/internal/project/monitor-preparation-failed", request).await
    }

    pub async fn monitor_launch(&self, request: &LaunchRequest) -> Result<Option<LaunchReceipt>, String> {
        self.post("/internal/project/monitor-launch", request).await
    }

    pub async fn monitor_presentation(&self, request: &super::monitor::MonitorPresentationRequest) -> Result<(), String> {
        self.post("/internal/project/monitor-presentation", request).await
    }

    pub async fn shell(&self, request: &ShellRequest) -> Result<LaunchReceipt, String> {
        self.post("/internal/project/shell", request).await
    }

    pub async fn continue_work(&self, request: &ContinueRequest) -> Result<Option<LaunchReceipt>, String> {
        self.post("/internal/project/continue", request).await
    }

    pub async fn monitor_window_snapshot(&self, snapshot: crate::IssueMonitorWindowSnapshot, targets: Vec<CloseExactRequest>) -> Result<(), String> {
        self.post("/internal/project/monitor-window-snapshot", &super::monitor_usage::MonitorWindowSnapshotRequest { snapshot, targets }).await
    }

    pub async fn usage_snapshot(&self, accounts: &[gwt_core::usage::ProviderUsage]) -> Result<(), String> {
        self.post("/internal/project/usage", &super::monitor_usage::ProviderUsageSnapshot { accounts: accounts.to_vec() }).await
    }

    pub async fn input(&self, request: &InputRequest) -> Result<(), String> {
        self.post("/internal/project/input", request).await
    }

    pub async fn stop(&self, request: &CloseExactRequest) -> Result<(), String> {
        self.post("/internal/project/stop", request).await
    }

    pub async fn pm_wake(&self, request: &super::pm_delivery::PmWakeRequest) -> Result<super::pm_delivery::PmWakeWrite, String> {
        self.post("/internal/project/pm-wake", request).await
    }
    pub async fn projection_close_result(&self, result: &super::agent_frontend::ProjectionCloseResult) -> Result<(), String> {
        self.post("/internal/project/projection-close-result",result).await
    }

    pub async fn close(&self, request: &CloseExactRequest) -> Result<(), String> {
        self.post("/internal/project/close", request).await
    }

    async fn socket(&self, path: &str, client_id: &str) -> Result<ProjectSocket, String> {
        let mut url = self.url(path);
        url.set_scheme("ws")
            .map_err(|_| "invalid project websocket URL")?;
        url.query_pairs_mut().append_pair("client_id", client_id);
        let mut request = url
            .as_str()
            .into_client_request()
            .map_err(|error| error.to_string())?;
        request.headers_mut().insert(
            AUTHORIZATION,
            format!("Bearer {}", self.token)
                .parse()
                .map_err(|_| "invalid project daemon token")?,
        );
        let (socket, _) =
            tokio::time::timeout(CONNECT_TIMEOUT, tokio_tungstenite::connect_async(request))
                .await
                .map_err(|_| "project daemon connection timed out".to_string())?
                .map_err(|error| error.to_string())?;
        Ok(socket)
    }

    pub async fn browser_socket(&self, client_id: &str) -> Result<ProjectSocket, String> {
        self.socket("/internal/project/ws", client_id).await
    }

    /// Held by the Rust project tab lifecycle, independently of browser reloads.
    pub async fn presence_socket(&self, client_id: &str) -> Result<ProjectSocket, String> {
        self.socket("/internal/project/presence", client_id).await
    }
}

#[derive(Clone, Default)]
pub enum ProjectConnectionState {
    #[default]
    Missing,
    Connecting,
    Ready(ProjectClient),
    Degraded {
        reason: String,
    },
}

/// Rust tabs publish their connection state; an absent client is never a
/// license for the browser adapter to execute runtime requests locally.
type ConnectionStateCell = Arc<RwLock<ProjectConnectionState>>;

#[derive(Clone, Default)]
pub struct ProjectClientRegistry(Arc<RwLock<HashMap<ProjectKey, ConnectionStateCell>>>);
impl ProjectClientRegistry {
    pub fn state(&self, key: &ProjectKey) -> ProjectConnectionState {
        let cell = self
            .0
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(key)
            .cloned();
        cell.map(|cell| {
            cell.read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        })
        .unwrap_or_default()
    }
    pub fn set_connecting(&self, key: ProjectKey) {
        self.set(key, ProjectConnectionState::Connecting);
    }
    pub fn set_ready(&self, key: ProjectKey, client: ProjectClient) {
        self.set(key, ProjectConnectionState::Ready(client));
    }
    pub fn set_degraded(&self, key: ProjectKey, reason: impl Into<String>) {
        self.set(
            key,
            ProjectConnectionState::Degraded {
                reason: reason.into(),
            },
        );
    }
    pub fn remove(&self, key: &ProjectKey) {
        self.0
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(key);
    }
    fn set(&self, key: ProjectKey, state: ProjectConnectionState) {
        let cell = self
            .0
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(key)
            .or_insert_with(|| Arc::new(RwLock::new(ProjectConnectionState::Missing)))
            .clone();
        publish_state(&cell, state);
    }
    fn begin_connection(&self, key: ProjectKey) -> ConnectionStateCell {
        // This cell is only a GUI connection-state projection, never execution
        // authority. A cancelled task may finish updating its old cell but
        // cannot reinsert a removed project or overwrite a replacement task.
        let cell = Arc::new(RwLock::new(ProjectConnectionState::Connecting));
        self.0
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key, cell.clone());
        cell
    }
}

fn publish_state(cell: &ConnectionStateCell, state: ProjectConnectionState) {
    *cell
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = state;
}

type EndpointResolver =
    Arc<dyn Fn(&std::path::Path) -> Result<Option<DaemonEndpoint>, String> + Send + Sync>;

/// One connection per Rust project lifetime. Browser sockets do not own this
/// presence; removing the final tab releases it without killing any pane.
pub struct ProjectConnections {
    runtime: tokio::runtime::Handle,
    registry: ProjectClientRegistry,
    resolver: EndpointResolver,
    tasks: HashMap<ProjectKey, tokio::task::JoinHandle<()>>,
}
impl ProjectConnections {
    pub fn new(
        runtime: tokio::runtime::Handle,
        supervisor: Arc<crate::daemon_supervisor::DaemonSupervisor>,
        registry: ProjectClientRegistry,
    ) -> Self {
        let resolver = Arc::new(move |root: &std::path::Path| {
            let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
                std::time::Instant::now() + CONNECT_TIMEOUT,
            );
            let Some(_reservation) = supervisor.reserve_ensure(root)? else {
                return Ok(None);
            };
            if matches!(
                supervisor.ensure_running(root)?,
                crate::daemon_supervisor::DaemonEnsureOutcome::RetiringStale { .. }
            ) {
                return Ok(None);
            }
            let endpoint = crate::daemon_publisher::resolve_project_daemon_endpoint(root)?;
            if endpoint
                .as_ref()
                .is_some_and(|endpoint| endpoint.daemon_version != env!("CARGO_PKG_VERSION"))
            {
                return Err("project daemon version changed during connection".into());
            }
            Ok(endpoint)
        });
        Self::with_resolver(runtime, registry, resolver)
    }

    fn with_resolver(
        runtime: tokio::runtime::Handle,
        registry: ProjectClientRegistry,
        resolver: EndpointResolver,
    ) -> Self {
        Self {
            runtime,
            registry,
            resolver,
            tasks: HashMap::new(),
        }
    }

    pub fn sync(&mut self, projects: impl IntoIterator<Item = (ProjectKey, std::path::PathBuf)>) {
        let projects: HashMap<_, _> = projects.into_iter().collect();
        self.tasks.retain(|key, task| {
            if projects.contains_key(key) && !task.is_finished() {
                return true;
            }
            task.abort();
            self.registry.remove(key);
            false
        });
        for (key, root) in projects {
            if self.tasks.contains_key(&key) {
                continue;
            }
            let cell = self.registry.begin_connection(key.clone());
            let resolver = self.resolver.clone();
            let task = self.runtime.spawn(async move {
                maintain_presence(root, resolver, cell).await;
            });
            self.tasks.insert(key, task);
        }
    }

    pub fn shutdown(&mut self) {
        for (key, task) in self.tasks.drain() {
            task.abort();
            self.registry.remove(&key);
        }
    }
}
impl Drop for ProjectConnections {
    fn drop(&mut self) {
        self.shutdown();
    }
}

async fn maintain_presence(
    root: std::path::PathBuf,
    resolver: EndpointResolver,
    cell: ConnectionStateCell,
) {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;
    let presence_id = uuid::Uuid::new_v4().to_string();
    loop {
        let resolve = resolver.clone();
        let project_root = root.clone();
        let attempt = async {
            let endpoint = tokio::task::spawn_blocking(move || resolve(&project_root))
                .await
                .map_err(|error| error.to_string())??
                .ok_or("project daemon endpoint is not ready")?;
            let client = ProjectClient::new(&endpoint)?;
            let mut socket = client.presence_socket(&presence_id).await?;
            publish_state(&cell, ProjectConnectionState::Ready(client));
            while let Some(message) = socket.next().await {
                match message.map_err(|error| error.to_string())? {
                    Message::Ping(bytes) => socket
                        .send(Message::Pong(bytes))
                        .await
                        .map_err(|error| error.to_string())?,
                    Message::Close(_) => break,
                    _ => {}
                }
            }
            Err::<(), String>("project daemon presence disconnected".into())
        }
        .await;
        if let Err(reason) = attempt {
            publish_state(&cell, ProjectConnectionState::Degraded { reason });
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        extract::{Query, WebSocketUpgrade},
        http::HeaderMap,
        response::IntoResponse,
        routing::get,
        Router,
    };
    use futures_util::StreamExt;
    use std::collections::HashMap;

    fn endpoint(url: String) -> gwt_core::daemon::DaemonEndpoint {
        let mut endpoint = gwt_core::daemon::DaemonEndpoint::new(
            gwt_core::daemon::RuntimeScope::new(
                "repo",
                "tree",
                std::env::temp_dir(),
                gwt_core::daemon::RuntimeTarget::Host,
            )
            .unwrap(),
            std::process::id(),
            "unused".into(),
            "private-token".into(),
            env!("CARGO_PKG_VERSION").into(),
        );
        endpoint.project_transport_url = Some(url);
        endpoint
    }

    #[tokio::test]
    async fn browser_and_presence_sockets_authenticate_without_origin_and_keep_payload_bytes() {
        async fn upgrade(
            headers: HeaderMap,
            Query(query): Query<HashMap<String, String>>,
            ws: WebSocketUpgrade,
        ) -> impl IntoResponse {
            assert_eq!(headers["authorization"], "Bearer private-token");
            assert!(!headers.contains_key("origin"));
            assert_eq!(query["client_id"], "gui / stable");
            ws.on_upgrade(|mut socket| async move {
                socket.send(axum::extract::ws::Message::Text("{ \"kind\":\"terminal_output\",\"stream_seq\":9007199254740993,\"unknown\":true }".into())).await.unwrap();
            })
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                Router::new()
                    .route("/internal/project/ws", get(upgrade))
                    .route("/internal/project/presence", get(upgrade)),
            )
            .await
            .unwrap();
        });
        let client = ProjectClient::new(&endpoint(format!("http://{address}"))).unwrap();
        for presence in [false, true] {
            let mut socket = if presence {
                client.presence_socket("gui / stable").await
            } else {
                client.browser_socket("gui / stable").await
            }
            .unwrap();
            assert_eq!(
                socket.next().await.unwrap().unwrap().into_text().unwrap(),
                "{ \"kind\":\"terminal_output\",\"stream_seq\":9007199254740993,\"unknown\":true }"
            );
        }
        server.abort();
    }

    #[tokio::test]
    async fn rust_project_lifecycle_coalesces_presence_reconnects_and_releases_on_last_tab() {
        use axum::extract::State;
        use futures_util::SinkExt;
        struct Fixture {
            opened: tokio::sync::mpsc::UnboundedSender<String>,
            closed: tokio::sync::mpsc::UnboundedSender<()>,
            disconnect: tokio::sync::Notify,
        }
        async fn presence(
            State(state): State<Arc<Fixture>>,
            Query(query): Query<HashMap<String, String>>,
            ws: WebSocketUpgrade,
        ) -> impl IntoResponse {
            ws.on_upgrade(move |mut socket| async move {
                state.opened.send(query["client_id"].clone()).unwrap();
                tokio::select! {
                    _ = state.disconnect.notified() => { let _ = socket.close().await; }
                    _ = async { while let Some(Ok(_)) = socket.recv().await {} } => {}
                }
                let _ = state.closed.send(());
            })
        }
        let (opened, mut opened_rx) = tokio::sync::mpsc::unbounded_channel();
        let (closed, mut closed_rx) = tokio::sync::mpsc::unbounded_channel();
        let fixture = Arc::new(Fixture {
            opened,
            closed,
            disconnect: tokio::sync::Notify::new(),
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = endpoint(format!("http://{}", listener.local_addr().unwrap()));
        let app = Router::new()
            .route("/internal/project/presence", get(presence))
            .with_state(fixture.clone());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let registry = ProjectClientRegistry::default();
        let resolver = Arc::new(move |_: &std::path::Path| Ok(Some(endpoint.clone())));
        let mut connections = ProjectConnections::with_resolver(
            tokio::runtime::Handle::current(),
            registry.clone(),
            resolver,
        );
        let key = ProjectKey::parse("0123456789abcdef").unwrap();
        let roots = vec![
            (key.clone(), std::env::temp_dir()),
            (key.clone(), std::env::temp_dir().join("clone")),
        ];
        connections.sync(roots.clone());
        let first = tokio::time::timeout(Duration::from_secs(5), opened_rx.recv())
            .await
            .unwrap()
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while !matches!(registry.state(&key), ProjectConnectionState::Ready(_)) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        connections.sync(roots);
        assert!(opened_rx.try_recv().is_err());
        fixture.disconnect.notify_one();
        tokio::time::timeout(Duration::from_secs(5), closed_rx.recv())
            .await
            .unwrap()
            .unwrap();
        let replacement = tokio::time::timeout(Duration::from_secs(5), opened_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            first, replacement,
            "a Rust project connection keeps its presence identity across reconnects"
        );
        connections.sync(Vec::new());
        assert!(matches!(
            registry.state(&key),
            ProjectConnectionState::Missing
        ));
        tokio::time::timeout(Duration::from_secs(5), closed_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(opened_rx.try_recv().is_err());
        assert!(matches!(
            registry.state(&key),
            ProjectConnectionState::Missing
        ));
        server.abort();
    }
}
