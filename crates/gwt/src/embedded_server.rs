pub(crate) use gwt::agent_capability::AgentDurableAuthority;
#[cfg(test)]
pub(crate) use gwt::agent_capability::AgentExecutionAuthorityKind;
pub(crate) use gwt::agent_capability::{
    AgentCapabilityGrant, AgentCapabilityIssuer, AgentCapabilityRegistry, AgentFrontendRequest,
    AgentPmSendResponder, AgentSelfCloseCapabilityTicket, AgentSelfCloseDirectAcceptance,
    AgentSelfCloseResponder, AgentSessionPrincipal,
};
use gwt::project_transport::{
    access_log_middleware, client_session, AccessLogPolicy,
    AccessLogSink, TransportEvent, TransportState,
};
#[cfg(test)]
pub(crate) use gwt::project_transport::{
    hook_forward_authorized, prepare_outbound_event, ClientQueue,
};
pub(crate) use gwt::project_transport::{
    ClientHub, ClientHubHealthStats, AGENT_AUTHORITY_UNAVAILABLE_CLOSE, AGENT_STALE_BINDING_CLOSE,
};
#[cfg(test)]
use std::{collections::HashMap, sync::RwLock};
use std::{
    net::{IpAddr, SocketAddr},
    num::NonZeroU16,
    path::PathBuf,
    sync::{atomic::AtomicU64, Arc},
    time::{Duration, Instant},
};

use crate::app_runtime::ClientScope;
#[cfg(test)]
use crate::DispatchTarget;
use axum::{
    extract::{ws::WebSocketUpgrade, Query, Request, State},
    http::{
        header::{AUTHORIZATION, HOST, ORIGIN},
        HeaderMap, StatusCode,
    },
    middleware,
    response::{Html, IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use futures_util::{SinkExt, StreamExt};
use gwt::project_runtime::client::{ProjectClientRegistry, ProjectConnectionState, ProjectSocket};
pub(crate) use gwt::project_transport::DrainStep;
use gwt::FrontendEvent;
#[cfg(test)]
use gwt::RuntimeHookEvent;
use gwt_core::repo_hash::ProjectKey;
use serde::{Deserialize, Serialize};
use tokio::{io::AsyncWriteExt, net::TcpListener, runtime::Runtime, sync::oneshot};
use uuid::Uuid;

use crate::{
    embedded_web, AppEventProxy, AttachmentUploadStore, OutboundEvent, UploadedAttachment,
    UserEvent,
};

use crate::PtyWriterRegistry;

#[derive(Clone)]
struct ServerState {
    project_clients: ProjectClientRegistry,
    proxy: AppEventProxy,
    clients: ClientHub,
    host_instance_id: String,
    attachment_upload_token: String,
    attachment_uploads: AttachmentUploadStore,
    /// Issue #4538 AC-4: bearer token for `POST /internal/projects/open`,
    /// published only through the `0600` tray lock file. `None` refuses every
    /// control request.
    control_token: Option<Arc<str>>,
    project_open_timeout: Duration,
    // Held only so the in-process sink stays alive for the lifetime of the
    // server. Read directly through [`EmbeddedServer::access_log`] in tests.
    #[allow(dead_code)]
    access_log: AccessLogSink,
}

impl ServerState {
    fn transport(&self) -> TransportState {
        let state = self.clone();
        TransportState::new(
            self.clients.clone(),
            AgentCapabilityRegistry::default(),
            self.host_instance_id.clone(),
            Arc::new(move |event| match event {
                TransportEvent::WorkspaceProjectionChanged { project_root } => state
                    .proxy
                    .send(UserEvent::WorkspaceProjectionChanged { project_root }),
                TransportEvent::ClientPaneSnapshotRepair {
                    client_id,
                    pane_ids,
                } => state.proxy.send(UserEvent::ClientPaneSnapshotRepair {
                    client_id,
                    pane_ids,
                }),
                TransportEvent::BrowserFrontend {
                    client_id,
                    input_seq,
                    event,
                    received_at,
                } => handle_frontend_message(&state, &client_id, &input_seq, event, received_at),
                _ => {},
            }),
        )
    }
}

/// Upper bound on one `gwt open <path>` round trip through the runtime.
const PROJECT_OPEN_CONTROL_TIMEOUT: Duration = Duration::from_secs(120);

pub struct EmbeddedServer {
    project_clients: ProjectClientRegistry,
    url: String,
    bound_addr: SocketAddr,
    shutdown_tx: Option<oneshot::Sender<()>>,
    // Same rationale as `ServerState::access_log`: tests read it via the
    // `access_log()` accessor; production code (main bootstrap) does not yet
    // surface the sink to the UI.
    #[allow(dead_code)]
    access_log: AccessLogSink,
}

impl EmbeddedServer {
    pub(crate) fn project_clients(&self) -> ProjectClientRegistry {
        self.project_clients.clone()
    }

    /// Loopback (`127.0.0.1`) on an ephemeral port — the original GUI default.
    /// Kept as a thin shim so non-headless callers do not have to know about
    /// the bind/port surface introduced for SPEC-1942 US-14.
    #[cfg(test)]
    pub(super) fn start(
        runtime: &Runtime,
        proxy: AppEventProxy,
        clients: ClientHub,
        pty_writers: PtyWriterRegistry,
        attachment_uploads: AttachmentUploadStore,
    ) -> std::io::Result<Self> {
        Self::start_with_bind(
            runtime,
            IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            0,
            // 0 disables the dedicated fixed-port OAuth listener so parallel
            // tests never contend on a shared loopback port.
            0,
            proxy,
            clients,
            pty_writers,
            attachment_uploads,
        )
    }

    /// Test server that accepts `gwt open` control requests with `token`.
    #[cfg(test)]
    pub(super) fn start_with_control_token(
        runtime: &Runtime,
        proxy: AppEventProxy,
        control_token: &str,
        project_open_timeout: Duration,
    ) -> std::io::Result<Self> {
        let listener = runtime.block_on(TcpListener::bind(SocketAddr::new(
            IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            0,
        )))?;
        Self::start_serving(
            runtime,
            listener.into_std()?,
            0,
            proxy,
            ClientHub::default(),
            Arc::new(RwLock::new(HashMap::new())),
            AttachmentUploadStore::in_system_temp(),
            Some(control_token.to_string()),
            project_open_timeout,
        )
    }

    /// SPEC-1942 FR-095 / FR-098: bind the embedded server to a caller-chosen
    /// IP / port and install the access-log middleware. Used by the current
    /// browser-server route for both loopback defaults and operator-chosen
    /// `--bind` / `--port`.
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn start_with_bind(
        runtime: &Runtime,
        bind: IpAddr,
        port: u16,
        oauth_redirect_port: u16,
        proxy: AppEventProxy,
        clients: ClientHub,
        pty_writers: PtyWriterRegistry,
        attachment_uploads: AttachmentUploadStore,
    ) -> std::io::Result<Self> {
        let listener = runtime.block_on(TcpListener::bind(SocketAddr::new(bind, port)))?;
        let listener = listener.into_std()?;
        Self::start_with_listener(
            runtime,
            listener,
            oauth_redirect_port,
            proxy,
            clients,
            pty_writers,
            attachment_uploads,
            None,
        )
    }

    /// Start serving from a listener that was bound and committed by the
    /// stable-port startup transaction.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn start_with_listener(
        runtime: &Runtime,
        listener: std::net::TcpListener,
        oauth_redirect_port: u16,
        proxy: AppEventProxy,
        clients: ClientHub,
        pty_writers: PtyWriterRegistry,
        attachment_uploads: AttachmentUploadStore,
        control_token: Option<String>,
    ) -> std::io::Result<Self> {
        Self::start_serving(
            runtime,
            listener,
            oauth_redirect_port,
            proxy,
            clients,
            pty_writers,
            attachment_uploads,
            control_token,
            PROJECT_OPEN_CONTROL_TIMEOUT,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn start_serving(
        runtime: &Runtime,
        listener: std::net::TcpListener,
        oauth_redirect_port: u16,
        proxy: AppEventProxy,
        clients: ClientHub,
        _pty_writers: PtyWriterRegistry,
        attachment_uploads: AttachmentUploadStore,
        control_token: Option<String>,
        project_open_timeout: Duration,
    ) -> std::io::Result<Self> {
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        if addr.port() == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AddrNotAvailable,
                "embedded server listener reported bound port 0",
            ));
        }
        let listener = {
            let _runtime_guard = runtime.enter();
            TcpListener::from_std(listener)?
        };
        let (shutdown_tx, shutdown_rx) = oneshot::channel();
        let attachment_upload_token = Uuid::new_v4().to_string();
        let host_instance_id = Uuid::new_v4().to_string();
        let access_log = AccessLogSink::default();
        let project_clients = ProjectClientRegistry::default();
        let server_state = ServerState {
            project_clients: project_clients.clone(),
            proxy,
            clients,
            host_instance_id,
            attachment_upload_token,
            attachment_uploads,
            control_token: control_token.map(Arc::from),
            project_open_timeout,
            access_log: access_log.clone(),
        };

        // SPEC-3016: every embedded frontend asset route (entrypoints, root
        // JS modules, vendor JS/CSS, stylesheets, fonts) is registered from
        // the embedded_web manifest tables.
        let app = route_root_js_modules(route_static_assets(Router::new()))
            .route("/healthz", get(health_handler))
            // SPEC-2963 Phase 5: OAuth redirect target for remote Board provider
            // sign-in. Completes the flow against the process-global session store.
            .route("/oauth/callback", get(oauth_callback_handler))
            .route(
                "/internal/attachment-upload-token",
                get(attachment_upload_token_handler),
            )
            .route(
                "/internal/attachments/upload",
                post(attachment_upload_handler),
            )
            .route("/ws", get(websocket_handler))
            // Issue #4538 AC-1: per-project URLs share the entrypoint.
            .route(
                "/p/{repo_hash}",
                get(
                    |axum::extract::Path(repo_hash): axum::extract::Path<String>| async move {
                        embedded_web::project_route_response(&repo_hash)
                    },
                ),
            )
            .route(
                "/p/{repo_hash}/{*rest}",
                get(|| async { embedded_web::project_not_found_response() }),
            )
            .route(
                gwt::project_open_control::PROJECT_OPEN_CONTROL_PATH,
                post(project_open_control_handler),
            )
            .with_state(server_state)
            .layer(middleware::from_fn_with_state(
                AccessLogPolicy::browser(access_log.clone()),
                access_log_middleware,
            ));

        // SPEC-2963 FR-005: dedicated fixed-port loopback OAuth callback
        // listener. The OAuth redirect_uri must be a stable, pre-registered URL
        // (`http://127.0.0.1:<oauth_redirect_port>/oauth/callback`), but the
        // main server uses an ephemeral / operator-chosen port. Bind the fixed
        // loopback port and serve the same router so `/oauth/callback` is
        // reachable there. Skipped when disabled (`0`, e.g. tests) or when the
        // main server already listens on that port (no double-bind).
        let oauth_listener = if oauth_redirect_port != 0 && oauth_redirect_port != addr.port() {
            match runtime.block_on(TcpListener::bind((
                IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
                oauth_redirect_port,
            ))) {
                Ok(listener) => Some(listener),
                Err(error) => {
                    eprintln!(
                        "gwt: OAuth callback port {oauth_redirect_port} is unavailable \
                         ({error}); remote Board sign-in may fail until it is freed or \
                         changed in Settings."
                    );
                    None
                }
            }
        } else {
            None
        };

        if let Some(oauth_listener) = oauth_listener {
            let oauth_app = app.clone();
            runtime.spawn(async move {
                if let Err(error) = axum::serve(
                    oauth_listener,
                    oauth_app.into_make_service_with_connect_info::<SocketAddr>(),
                )
                .await
                {
                    eprintln!("embedded OAuth callback server error: {error}");
                }
            });
        }

        runtime.spawn(async move {
            let server = axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(async {
                let _ = shutdown_rx.await;
            });
            if let Err(error) = server.await {
                eprintln!("embedded server error: {error}");
            }
        });

        Ok(Self {
            project_clients,
            url: format!("http://{}:{}/", display_host(addr.ip()), addr.port()),
            bound_addr: addr,
            shutdown_tx: Some(shutdown_tx),
            access_log,
        })
    }

    /// Returns the in-memory sink that captures every access log record.
    /// Used by tests and (eventually) by an operator-visible Live tab.
    #[cfg(test)]
    pub(super) fn access_log(&self) -> &AccessLogSink {
        &self.access_log
    }

    pub(super) fn url(&self) -> &str {
        &self.url
    }

    pub(super) fn bound_port(&self) -> NonZeroU16 {
        NonZeroU16::new(self.bound_addr.port())
            .expect("EmbeddedServer validates its bound port before construction")
    }

    pub(super) fn shutdown(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }


}

fn route_root_js_modules(mut router: Router<ServerState>) -> Router<ServerState> {
    for asset in embedded_web::root_js_module_assets() {
        let asset = *asset;
        router = router.route(
            asset.path,
            get(move || async move { embedded_web::root_js_module_response(asset) }),
        );
    }
    router
}

/// Registers one GET route per [`embedded_web::StaticAsset`] manifest entry
/// (SPEC-3016: the manifest is the routing source of truth).
fn route_static_assets(mut router: Router<ServerState>) -> Router<ServerState> {
    for asset in embedded_web::static_assets() {
        router = router.route(
            asset.route,
            get(move || async move { embedded_web::static_asset_response(asset) }),
        );
    }
    router
}

pub async fn health_handler() -> &'static str {
    "ok"
}

/// Query parameters on the OAuth redirect (SPEC-2963 Phase 5).
#[derive(Debug, Deserialize)]
struct OAuthCallbackQuery {
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    error: Option<String>,
}

fn oauth_result_page(title: &str, message: &str) -> Html<String> {
    Html(format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{title}</title></head>\
         <body style=\"font-family:system-ui,sans-serif;padding:2.5rem;max-width:34rem;margin:auto\">\
         <h2>{title}</h2><p>{message}</p>\
         <p style=\"color:#666\">You can close this tab and return to gwt.</p></body></html>"
    ))
}

/// OAuth redirect handler: completes the remote Board provider sign-in against
/// the process-global session store. On success it broadcasts a refreshed
/// [`gwt::BackendEvent::BoardAuthStatus`] to every connected client so the
/// settings UI flips to "Signed in" without a manual Refresh (SPEC-2963
/// FR-012). The token exchange itself is self-contained (global session +
/// token store); only the broadcast needs the shared [`ServerState`].
async fn oauth_callback_handler(
    State(state): State<ServerState>,
    Query(params): Query<OAuthCallbackQuery>,
) -> Html<String> {
    if let Some(error) = params.error.as_deref().filter(|value| !value.is_empty()) {
        return oauth_result_page("Sign-in failed", error);
    }
    let (Some(code), Some(oauth_state)) = (params.code, params.state) else {
        return oauth_result_page("Sign-in failed", "Missing authorization code or state.");
    };
    // The token exchange is blocking (reqwest); run it off the async worker.
    let outcome = tokio::task::spawn_blocking(move || {
        let poster = gwt::board_remote::http::ReqwestHttpClient::new();
        gwt::board_remote::oauth_session::complete_callback(
            gwt::board_remote::signin::sessions(),
            &code,
            &oauth_state,
            &poster,
            &gwt::board_remote::token_store::default_dir(),
            chrono::Utc::now(),
        )
    })
    .await;
    match outcome {
        Ok(Ok(provider_key)) => {
            // Push the refreshed auth/config view to all connected gwt clients
            // so the Settings panel reflects the new sign-in immediately.
            state.clients.dispatch(vec![OutboundEvent::broadcast(
                gwt::system_settings::board_auth_status_event(Some(format!(
                    "Signed in to {provider_key}."
                ))),
            )]);
            oauth_result_page(
                "Signed in",
                &format!("Connected the {provider_key} Board provider."),
            )
        }
        Ok(Err(reason)) => oauth_result_page("Sign-in failed", &reason),
        Err(_) => oauth_result_page("Sign-in failed", "Internal error completing sign-in."),
    }
}

#[derive(Debug, Serialize)]
struct AttachmentUploadTokenResponse {
    token: String,
}

#[derive(Debug, Deserialize)]
struct AttachmentUploadQuery {
    filename: Option<String>,
    mime_type: Option<String>,
    size: Option<u64>,
}

#[derive(Debug, Serialize)]
struct AttachmentUploadResponse {
    upload_id: String,
    filename: String,
    mime_type: Option<String>,
    size: u64,
}

async fn attachment_upload_token_handler(State(state): State<ServerState>) -> impl IntoResponse {
    Json(AttachmentUploadTokenResponse {
        token: state.attachment_upload_token,
    })
}

async fn attachment_upload_handler(
    headers: HeaderMap,
    Query(query): Query<AttachmentUploadQuery>,
    State(state): State<ServerState>,
    request: Request,
) -> Response {
    if !websocket_origin_authorized(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let authorized = headers
        .get("x-gwt-upload-token")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|token| token == state.attachment_upload_token);
    if !authorized {
        return StatusCode::UNAUTHORIZED.into_response();
    }

    let filename = query
        .filename
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("file")
        .to_string();
    let mime_type = query
        .mime_type
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let (upload_id, path) = state.attachment_uploads.allocate_path();

    if let Some(parent) = path.parent() {
        if let Err(error) = tokio::fs::create_dir_all(parent).await {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("failed to create upload directory: {error}"),
            )
                .into_response();
        }
    }

    let mut file = match tokio::fs::File::create(&path).await {
        Ok(file) => file,
        Err(error) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("failed to create upload file: {error}"),
            )
                .into_response();
        }
    };
    let mut total_size = 0_u64;
    let mut stream = request.into_body().into_data_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = match chunk {
            Ok(chunk) => chunk,
            Err(error) => {
                let _ = tokio::fs::remove_file(&path).await;
                return (
                    StatusCode::BAD_REQUEST,
                    format!("failed to read upload: {error}"),
                )
                    .into_response();
            }
        };
        total_size += chunk.len() as u64;
        if let Err(error) = file.write_all(&chunk).await {
            let _ = tokio::fs::remove_file(&path).await;
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("failed to write upload: {error}"),
            )
                .into_response();
        }
    }
    if let Err(error) = file.flush().await {
        let _ = tokio::fs::remove_file(&path).await;
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("failed to flush upload: {error}"),
        )
            .into_response();
    }
    if let Some(declared) = query.size {
        if declared != total_size {
            let _ = tokio::fs::remove_file(&path).await;
            return (
                StatusCode::BAD_REQUEST,
                format!("upload size mismatch: declared {declared}, received {total_size}"),
            )
                .into_response();
        }
    }

    if let Err(error) = state.attachment_uploads.insert(
        upload_id.clone(),
        UploadedAttachment {
            path,
            filename: filename.clone(),
            mime_type: mime_type.clone(),
            size: total_size,
        },
    ) {
        return (StatusCode::INTERNAL_SERVER_ERROR, error).into_response();
    }

    Json(AttachmentUploadResponse {
        upload_id,
        filename,
        mime_type,
        size: total_size,
    })
    .into_response()
}

/// Format an [`IpAddr`] for embedding in a URL: IPv6 addresses are wrapped in
/// `[...]` per RFC 3986, IPv4 / hostnames are emitted verbatim.
fn display_host(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => format!("[{v6}]"),
    }
}

/// Issue #4538 AC-4 / AC-5: `gwt open <path>` asks the runtime to open a
/// Project and answers with its ProjectKey once the async open has committed.
/// Nothing is dispatched to the runtime before authorization and validation.
async fn project_open_control_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    request: Request,
) -> Response {
    use gwt::project_open_control::{
        authorize_control_request, parse_control_request, project_url_path,
        ProjectOpenControlRejection, ProjectOpenControlResponse,
        PROJECT_OPEN_CONTROL_MAX_BODY_BYTES,
    };
    let header_text = |name| headers.get(name).and_then(|value| value.to_str().ok());
    let result = async {
        authorize_control_request(header_text(AUTHORIZATION), state.control_token.as_deref())?;
        let mut body = Vec::new();
        let mut stream = request.into_body().into_data_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|error| {
                ProjectOpenControlRejection::BadRequest(format!("failed to read body: {error}"))
            })?;
            if body.len() + chunk.len() > PROJECT_OPEN_CONTROL_MAX_BODY_BYTES {
                return Err(ProjectOpenControlRejection::PayloadTooLarge);
            }
            body.extend_from_slice(&chunk);
        }
        let path = parse_control_request(header_text(axum::http::header::CONTENT_TYPE), &body)?;
        open_project_through_runtime(&state.proxy, path, state.project_open_timeout).await
    }
    .await;
    match result {
        Ok(project_key) => Json(ProjectOpenControlResponse {
            url_path: project_url_path(project_key.as_str()),
            project_key: project_key.to_string(),
        })
        .into_response(),
        Err(rejection) => (
            StatusCode::from_u16(rejection.status()).unwrap_or(StatusCode::BAD_REQUEST),
            Json(gwt::project_open_control::ProjectOpenControlErrorBody {
                error: rejection.message(),
            }),
        )
            .into_response(),
    }
}

async fn open_project_through_runtime(
    proxy: &AppEventProxy,
    path: PathBuf,
    timeout: Duration,
) -> Result<ProjectKey, gwt::project_open_control::ProjectOpenControlRejection> {
    use crate::app_runtime::{ProjectOpenControlFailure, ProjectOpenReply};
    use gwt::project_open_control::ProjectOpenControlRejection as Rejection;
    let (reply, outcome) = ProjectOpenReply::channel();
    proxy.send(UserEvent::ControlProjectOpen { path, reply });
    match tokio::time::timeout(timeout, outcome).await {
        Err(_) => Err(Rejection::Timeout),
        Ok(Err(_)) => Err(Rejection::Unavailable(
            "gwt is not accepting project requests".to_string(),
        )),
        Ok(Ok(Ok(project_key))) => Ok(project_key),
        Ok(Ok(Err(ProjectOpenControlFailure::Rejected(message)))) => {
            Err(Rejection::Unprocessable(message))
        }
        Ok(Ok(Err(ProjectOpenControlFailure::Unavailable(message)))) => {
            Err(Rejection::Unavailable(message))
        }
    }
}

#[derive(Default, Deserialize)]
struct WebsocketQuery {
    repo_hash: Option<String>,
}

impl WebsocketQuery {
    fn scope(self) -> Result<ClientScope, StatusCode> {
        match self.repo_hash {
            Some(hash) => ProjectKey::parse(&hash)
                .map(ClientScope::Project)
                .map_err(|_| StatusCode::BAD_REQUEST),
            None => Ok(ClientScope::Hub),
        }
    }
}

async fn websocket_handler(
    Query(query): Query<WebsocketQuery>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
    State(state): State<ServerState>,
) -> impl IntoResponse {
    if !websocket_origin_authorized(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let scope = match query.scope() {
        Ok(scope) => scope,
        Err(status) => return status.into_response(),
    };
    match scope {
        ClientScope::Hub => {
            ws.on_upgrade(move |socket| client_session(socket, state.transport(), ClientScope::Hub))
        }
        ClientScope::Project(project_key) => {
            let ProjectConnectionState::Ready(client) = state.project_clients.state(&project_key)
            else {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            };
            let client_id = Uuid::new_v4().to_string();
            let upstream = match client.browser_socket(&client_id).await {
                Ok(socket) => socket,
                Err(error) => {
                    tracing::warn!(%project_key, %error, "project daemon browser connection unavailable");
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
            };
            ws.on_upgrade(move |socket| {
                raw_project_client_session(socket, upstream, state, project_key, client_id)
            })
        }
    }
}

/// One upstream per browser preserves daemon queue ordering and encoded
/// terminal/knowledge metadata. Only the final browser sink is shared with
/// locally produced GUI events.
async fn raw_project_client_session(
    browser: axum::extract::ws::WebSocket,
    upstream: ProjectSocket,
    state: ServerState,
    project_key: ProjectKey,
    client_id: String,
) {
    use axum::extract::ws::Message;
    use tokio_tungstenite::tungstenite::Message as UpstreamMessage;
    struct Registration {
        clients: ClientHub,
        client_id: String,
    }
    impl Drop for Registration {
        fn drop(&mut self) {
            self.clients.unregister(&self.client_id);
        }
    }
    let local = state
        .clients
        .register_scoped(client_id.clone(), ClientScope::Project(project_key));
    let _registration = Registration {
        clients: state.clients.clone(),
        client_id: client_id.clone(),
    };
    let input_seq = AtomicU64::new(0);
    let (mut browser_tx, mut browser_rx) = browser.split();
    let (mut upstream_tx, mut upstream_rx) = upstream.split();
    loop {
        tokio::select! {
            local_event = local.next() => {
                match local_event {
                    DrainStep::Message { payload, repair_panes } => {
                        if browser_tx.send(Message::Text(payload.to_string().into())).await.is_err() { break; }
                        if !repair_panes.is_empty() {
                            state.proxy.send(UserEvent::ClientPaneSnapshotRepair { client_id: client_id.clone(), pane_ids: repair_panes });
                        }
                    }
                    DrainStep::Closed(frame) => {
                        let frame = frame.map(|frame| axum::extract::ws::CloseFrame { code: frame.code, reason: frame.reason.into() });
                        let _ = browser_tx.send(Message::Close(frame)).await;
                        break;
                    }
                }
            }
            upstream_event = upstream_rx.next() => {
                let message = match upstream_event {
                    Some(Ok(UpstreamMessage::Text(text))) => Message::Text(text.to_string().into()),
                    Some(Ok(UpstreamMessage::Binary(bytes))) => Message::Binary(bytes),
                    Some(Ok(UpstreamMessage::Ping(bytes))) => {
                        if upstream_tx.send(UpstreamMessage::Pong(bytes)).await.is_err() { break; }
                        continue;
                    }
                    Some(Ok(UpstreamMessage::Pong(_))) | Some(Ok(UpstreamMessage::Frame(_))) => continue,
                    Some(Ok(UpstreamMessage::Close(frame))) => {
                        let frame = frame.map(|frame| axum::extract::ws::CloseFrame { code: frame.code.into(), reason: frame.reason.to_string().into() });
                        let _ = browser_tx.send(Message::Close(frame)).await;
                        break;
                    }
                    Some(Err(_)) | None => break,
                };
                if browser_tx.send(message).await.is_err() { break; }
            }
            browser_event = browser_rx.next() => {
                match browser_event {
                    Some(Ok(Message::Text(text))) => {
                        let Ok(event) = serde_json::from_str::<FrontendEvent>(&text) else { continue; };
                        let runtime_only = matches!(event, FrontendEvent::TerminalInput { .. } | FrontendEvent::UpdateTerminalGrid { .. });
                        if runtime_only || matches!(event, FrontendEvent::FrontendReady) {
                            if upstream_tx.send(UpstreamMessage::Text(text.to_string().into())).await.is_err() { break; }
                        }
                        if !runtime_only {
                            handle_frontend_message(&state, &client_id, &input_seq, event, Instant::now());
                        }
                    }
                    Some(Ok(Message::Binary(bytes))) => {
                        if upstream_tx.send(UpstreamMessage::Binary(bytes)).await.is_err() { break; }
                    }
                    Some(Ok(Message::Ping(bytes))) => {
                        if browser_tx.send(Message::Pong(bytes)).await.is_err() { break; }
                    }
                    Some(Ok(Message::Pong(_))) => {},
                    Some(Ok(Message::Close(frame))) => {
                        let frame = frame.map(|frame| tokio_tungstenite::tungstenite::protocol::CloseFrame { code: frame.code.into(), reason: frame.reason.to_string().into() });
                        let _ = upstream_tx.send(UpstreamMessage::Close(frame)).await;
                        break;
                    }
                    Some(Err(_)) | None => break,
                }
            }
        }
    }
}

fn handle_frontend_message(
    state: &ServerState,
    client_id: &str,
    _input_seq: &AtomicU64,
    event: FrontendEvent,
    received_at: Instant,
) {
    match event {
        // Runtime input belongs to the authenticated raw project relay. A
        // disconnected project must never fall back to a GUI PTY writer.
        FrontendEvent::TerminalInput { .. } | FrontendEvent::UpdateTerminalGrid { .. } => {},
        FrontendEvent::StartupFirstFrame { navigation_ms } => {
            gwt::perf::startup::first_frame(navigation_ms);
            state.proxy.send(UserEvent::Frontend { client_id: client_id.into(), event: FrontendEvent::StartupFirstFrame { navigation_ms }, received_at });
        },
        FrontendEvent::StartupTerminalReady { id } => gwt::perf::startup::terminal_ready(&id),
        event => state.proxy.send(UserEvent::Frontend { client_id: client_id.into(), event, received_at }),
    }
}

#[cfg(test)]
use gwt::project_runtime::runtime_events::log_terminal_input_completion;

pub fn websocket_origin_authorized(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(ORIGIN) else {
        return true;
    };
    let Some(host) = headers.get(HOST) else {
        return false;
    };
    let Ok(origin) = origin.to_str() else {
        return false;
    };
    let Ok(host) = host.to_str() else {
        return false;
    };

    let origin = origin.trim_end_matches('/');
    origin == format!("http://{host}") || origin == format!("https://{host}")
}

#[cfg(test)]
pub fn broadcast_runtime_hook_event(clients: &ClientHub, event: RuntimeHookEvent) {
    clients.dispatch(vec![OutboundEvent {
        target: DispatchTarget::All,
        event: gwt::BackendEvent::RuntimeHookEvent { event },
        knowledge_wire_metadata: None,
        terminal_stream_seq: None,
        error_origin: None,
    }]);
}

#[cfg(test)]
mod tests {
    use axum::extract::ws::Message as AxumMessage;
    use std::{
        collections::HashMap,
        net::IpAddr,
        sync::{atomic::AtomicU64, Arc, Mutex, RwLock},
        time::{Duration, Instant},
    };

    use axum::http::{
        header::{AUTHORIZATION, HOST, ORIGIN},
        HeaderMap, StatusCode,
    };
    use futures_util::{SinkExt, StreamExt};
    use gwt::{BackendEvent, FrontendEvent};
    use reqwest::StatusCode as HttpStatusCode;
    use tokio::runtime::Runtime;
    use tokio_tungstenite::{
        connect_async,
        tungstenite::{
            client::IntoClientRequest, Error as WebSocketError, Message as WebSocketMessage,
        },
    };

    use crate::{AppEventProxy, AttachmentUploadStore, OutboundEvent, UserEvent};

    use super::{ handle_frontend_message, websocket_origin_authorized, ClientHub, EmbeddedServer,
        ProjectClientRegistry, ServerState };

    use crate::app_runtime::ClientScope;
    use gwt_core::repo_hash::ProjectKey;

    fn project_a() -> ProjectKey {
        ProjectKey::parse("0123456789abcdef").unwrap()
    }

    fn sample_server_state() -> (ServerState, Arc<Mutex<Vec<UserEvent>>>) {
        let (proxy, events) = AppEventProxy::stub();
        (
            ServerState {
                project_clients: ProjectClientRegistry::default(),
                proxy,
                clients: ClientHub::default(),
                host_instance_id: "test-host-instance".to_string(),
                attachment_upload_token: "upload-token".to_string(),
                attachment_uploads: AttachmentUploadStore::in_system_temp(),
                control_token: None,
                project_open_timeout: Duration::from_secs(1),
                access_log: super::AccessLogSink::default(),
            },
            events,
        )
    }

    #[test]
    fn handle_frontend_message_forwards_non_terminal_events_to_proxy() {
        let (state, events) = sample_server_state();
        let received_at = Instant::now() - Duration::from_millis(50);

        handle_frontend_message(
            &state,
            "client-1",
            &AtomicU64::new(0),
            FrontendEvent::FrontendReady,
            received_at,
        );

        let recorded = events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(matches!(
            recorded.as_slice(),
            [UserEvent::Frontend { client_id, event: FrontendEvent::FrontendReady, received_at: forwarded_at }]
                if client_id == "client-1" && *forwarded_at == received_at
        ));
    }

    #[test]
    fn terminal_input_timing_warns_only_for_slow_successful_write() {
        let output = crate::tests::capture_timing_warnings(|| {
            super::log_terminal_input_completion("client-1", 7, "window-1", 1000, 30, 9);
            super::log_terminal_input_completion("client-1", 8, "window-1", 1000, 29, 9);
        });
        let logs: Vec<serde_json::Value> = output
            .lines()
            .map(|line| serde_json::from_str(line).expect("timing JSON"))
            .collect();
        assert_eq!(logs.len(), 1, "29ms must not warn; 30ms must warn");
        let fields = &logs[0]["fields"];
        assert_eq!(fields["stage"], "fast_path_write");
        assert_eq!(fields["elapsed_ms"], 30);
        assert_eq!(fields["write_us"], 1000);
        assert_eq!(fields["pty_writer_count"], 9);
        assert_eq!(fields["seq"], 7);
        assert!(fields.get("data").is_none());
    }

    #[test]
    fn websocket_handshake_binds_scope_until_disconnect_and_reconnect() {
        let runtime = Runtime::new().unwrap();
        let (proxy, events) = AppEventProxy::stub();
        let clients = ClientHub::default();
        let mut server = EmbeddedServer::start(
            &runtime,
            proxy,
            clients.clone(),
            Arc::new(RwLock::new(HashMap::new())),
            AttachmentUploadStore::in_system_temp(),
        )
        .unwrap();
        let url = format!("{}ws", server.url().replacen("http", "ws", 1));
        runtime.block_on(async {
            let invalid = connect_async(format!("{url}?repo_hash=invalid")).await.unwrap_err();
            assert!(matches!(invalid, WebSocketError::Http(response) if response.status() == StatusCode::BAD_REQUEST));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let mut endpoint = gwt_core::daemon::DaemonEndpoint::new(
                gwt_core::daemon::RuntimeScope::new("repo", "tree", std::env::temp_dir(), gwt_core::daemon::RuntimeTarget::Host).unwrap(),
                std::process::id(), "unused".into(), "private-token".into(), env!("CARGO_PKG_VERSION").into(),
            );
            endpoint.project_transport_url = Some(format!("http://{}", listener.local_addr().unwrap()));
            server.project_clients().set_ready(project_a(), gwt::project_runtime::client::ProjectClient::new(&endpoint).unwrap());
            let upstream = tokio::spawn(async move {
                let app = axum::Router::new().route("/internal/project/ws", axum::routing::get(|ws: axum::extract::WebSocketUpgrade| async {
                    ws.on_upgrade(|mut socket| async move { while let Some(Ok(_)) = socket.recv().await {} })
                }));
                axum::serve(listener, app).await.unwrap();
            });
            for expected in [ClientScope::Project(project_a()), ClientScope::Hub] {
                let scoped_url = match &expected { ClientScope::Project(key) => format!("{url}?repo_hash={key}"), ClientScope::Hub => url.clone() };
                let (mut socket, _) = connect_async(scoped_url).await.unwrap();
                socket.send(WebSocketMessage::Text(r#"{"kind":"frontend_ready","repo_hash":"fedcba9876543210"}"#.into())).await.unwrap();
                tokio::time::timeout(Duration::from_secs(5), async {
                    loop {
                        if !events.lock().unwrap().is_empty() { break; }
                        tokio::task::yield_now().await;
                    }
                }).await.unwrap();
                {
                    let registration = clients.scopes_for_test();
                    assert_eq!(registration.len(), 1);
                    assert_eq!(registration[0], expected);
                }
                events.lock().unwrap().clear();
                socket.close(None).await.unwrap();
                tokio::time::timeout(Duration::from_secs(5), async {
                    while clients.has_clients() { tokio::task::yield_now().await; }
                }).await.unwrap();
            }
            upstream.abort();
        });
        server.shutdown();
    }

    // AC-5 inventory: host process/log streams, provider usage (including
    // its session rows), runtime health, and Board sign-in are global host
    // views. Uploads are host staging addressed by opaque upload_id and reply
    // only to their HTTP caller; attaching one to a pane follows scoped input.
    // Project-derived hook/PTY/projection payloads must go through runtime
    // routing, never a new direct transport broadcast.
    #[test]
    fn transport_direct_dispatch_inventory_stays_explicit() {
        let source = include_str!("embedded_server.rs").replace("\r\n", "\n");
        assert_transport_direct_dispatch_inventory(&source);
        assert_transport_direct_dispatch_inventory(&source.replace('\n', "\r\n"));
    }

    fn assert_transport_direct_dispatch_inventory(source: &str) {
        let server = source
            .split_once("pub fn broadcast_runtime_hook_event(")
            .expect("test-only hook helper marks the end of production server code")
            .0;
        assert_eq!(
            server.matches(".dispatch(").count(),
            1,
            "classify every new direct transport dispatch"
        );
        let oauth = server
            .split("async fn oauth_callback_handler(")
            .nth(1)
            .unwrap()
            .split("struct AttachmentUploadTokenResponse")
            .next()
            .unwrap();
        assert!(oauth.contains("OutboundEvent::broadcast("));
        assert!(oauth.contains("board_auth_status_event("));
        let upload = server
            .split("async fn attachment_upload_handler(")
            .nth(1)
            .unwrap()
            .split("async fn access_log_middleware(")
            .next()
            .unwrap();
        assert!(
            !upload.contains(".dispatch("),
            "upload staging replies only to its HTTP caller"
        );
        let hook = include_str!("project_transport.rs")
            .split("async fn hook_live_handler(")
            .nth(1)
            .unwrap()
            .split("async fn workspace_update_handler(")
            .next()
            .unwrap();
        assert!(hook.contains("TransportEvent::RuntimeHook(event)"));
        assert!(
            !hook.contains(".dispatch("),
            "hook events require project routing in the runtime"
        );
        let main = include_str!("main.rs")
            .split("fn main() ->")
            .nth(1)
            .unwrap();
        for (arm, policy) in [
            (
                "ActiveWorkProjectionPrepared(prepared)",
                "DispatchTarget::Project(prepared_dispatch.context.project_key)",
            ),
            (
                "LaunchProgress { window_id, message }",
                "project_key_for_window",
            ),
            (
                "LaunchTerminalOutput { window_id, data }",
                "project_key_for_window",
            ),
            ("ProjectIndexStatus {", "OutboundEvent::project("),
            ("MigrationProgress {", "handle_migration_progress"),
        ] {
            let body = main
                .split(&format!("Event::UserEvent(UserEvent::{arm}"))
                .nth(1)
                .unwrap()
                .split("Event::UserEvent(")
                .next()
                .unwrap();
            assert!(
                body.contains(policy),
                "direct event {arm} must use {policy}"
            );
            assert!(!body.contains("OutboundEvent::broadcast("));
        }
        // Only host monitor/update notifications and pre-project clone navigation
        // retain direct global construction in the event loop.
        let compact: String = main.chars().filter(|c| !c.is_whitespace()).collect();
        let direct_globals: Vec<_> = compact
            .split("OutboundEvent::broadcast(BackendEvent::")
            .skip(1)
            .map(|tail| tail.split('{').next().unwrap())
            .collect();
        assert_eq!(direct_globals, ["UpdateProgress", "UpdateReady",]);
        let health = include_str!("runtime_health_poller.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        assert_eq!(health.matches(".dispatch(").count(), 1);
        assert!(health.contains("BackendEvent::RuntimeHealth { snapshot }"));
        let usage = include_str!("usage_poller.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        assert_eq!(usage.matches(".dispatch(").count(), 1);
        assert!(usage.contains("OutboundEvent::broadcast("));
        assert!(usage.contains("BackendEvent::ProviderUsage {"));
        assert!(usage.contains("sessions: snapshot.sessions"));
        let runtime = include_str!("app_runtime/runtime_events.rs");
        for event in ["ProcessLine", "LogEntryAppended"] {
            assert!(
                runtime.contains(&format!("BackendEvent::{event}"))
                    && runtime.contains("project_events_for_open_surface"),
                "diagnostics must be delivered only to projects with an open consumer: {event}"
            );
        }
    }

    #[test]
    fn websocket_query_validates_project_scope() {
        assert_eq!(
            super::WebsocketQuery::default().scope().unwrap(),
            ClientScope::Hub
        );
        assert_eq!(
            super::WebsocketQuery {
                repo_hash: Some(project_a().to_string())
            }
            .scope()
            .unwrap(),
            ClientScope::Project(project_a())
        );
        for hash in ["", "../project", "0123456789ABCDEF", "0123456789abcde"] {
            assert_eq!(
                super::WebsocketQuery {
                    repo_hash: Some(hash.into())
                }
                .scope()
                .unwrap_err(),
                axum::http::StatusCode::BAD_REQUEST
            );
        }
    }

    #[test]
    fn terminal_input_rejects_other_project_without_writing_or_fallback() {
        let (state, events) = sample_server_state();
        state.clients.register_scoped("b".into(), ClientScope::Project(ProjectKey::parse("fedcba9876543210").unwrap()));
        handle_frontend_message(&state, "b", &AtomicU64::new(0), FrontendEvent::TerminalInput { id:"pane-a".into(), data:"x".into() }, Instant::now());
        assert!(events.lock().unwrap().is_empty());
    }

    #[test]
    fn terminal_input_rejects_hub_and_unregistered_clients_before_fallback() {
        let (state, events) = sample_server_state();
        state.clients.register("hub".to_string());
        for client_id in ["hub", "unknown"] {
            handle_frontend_message(
                &state,
                client_id,
                &AtomicU64::new(0),
                FrontendEvent::TerminalInput {
                    id: "project-a-pane".into(),
                    data: "x".into(),
                },
                Instant::now(),
            );
        }
        assert!(events.lock().unwrap().is_empty());
    }

    #[test]
    fn handle_frontend_message_never_falls_back_for_terminal_input() {
        let (state, events) = sample_server_state();
        state
            .clients
            .register_scoped("client-1".into(), ClientScope::Project(project_a()));
        let received_at = Instant::now();

        handle_frontend_message(
            &state,
            "client-1",
            &AtomicU64::new(0),
            FrontendEvent::TerminalInput {
                id: "tab-1::shell-1".to_string(),
                data: "ls\n".to_string(),
            },
            received_at,
        );

        let recorded = events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(recorded.is_empty(), "runtime input belongs exclusively to the raw daemon relay");
    }




    #[test]
    fn websocket_origin_authorized_requires_same_host_when_origin_is_present() {
        let mut headers = HeaderMap::new();
        headers.insert(HOST, "127.0.0.1:3000".parse().expect("host header"));
        assert!(websocket_origin_authorized(&headers));

        headers.insert(ORIGIN, "http://127.0.0.1:3000".parse().expect("origin"));
        assert!(websocket_origin_authorized(&headers));

        headers.insert(ORIGIN, "https://127.0.0.1:3000".parse().expect("origin"));
        assert!(websocket_origin_authorized(&headers));

        headers.insert(ORIGIN, "http://evil.example:3000".parse().expect("origin"));
        assert!(!websocket_origin_authorized(&headers));
    }

    #[test]
    fn embedded_server_exposes_health_and_embedded_assets() {
        let runtime = Runtime::new().expect("tokio runtime");
        let (proxy, _events) = AppEventProxy::stub();
        let clients = ClientHub::default();
        let pty_writers = Arc::new(RwLock::new(HashMap::new()));
        let mut server = EmbeddedServer::start(
            &runtime,
            proxy,
            clients,
            pty_writers,
            AttachmentUploadStore::in_system_temp(),
        )
        .expect("embedded server");
        let client = reqwest::blocking::Client::new();


        let health = client
            .get(format!("{}healthz", server.url()))
            .send()
            .expect("health request");
        assert_eq!(health.status(), HttpStatusCode::OK);
        assert_eq!(health.text().expect("health body"), "ok");

        let app_js = client
            .get(format!("{}app.js", server.url()))
            .send()
            .expect("app.js request");
        assert_eq!(app_js.status(), HttpStatusCode::OK);
        let content_type = app_js
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .expect("app.js content type");
        assert_eq!(content_type, "text/javascript; charset=utf-8");
        assert!(
            app_js
                .text()
                .expect("app.js body")
                .contains("function websocketUrl(projectKey = activeProjectKey())"),
            "expected embedded server to serve the shared frontend bundle script",
        );

        let xterm_js = client
            .get(format!("{}assets/xterm/xterm.mjs", server.url()))
            .send()
            .expect("xterm module request");
        assert_eq!(xterm_js.status(), HttpStatusCode::OK);
        assert_eq!(
            xterm_js
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok()),
            Some("text/javascript; charset=utf-8")
        );
        assert!(
            xterm_js
                .text()
                .expect("xterm module body")
                .contains("Terminal"),
            "expected embedded server to serve pinned xterm module asset",
        );

        let xterm_fit_js = client
            .get(format!("{}assets/xterm/addon-fit.mjs", server.url()))
            .send()
            .expect("xterm fit module request");
        assert_eq!(xterm_fit_js.status(), HttpStatusCode::OK);
        assert_eq!(
            xterm_fit_js
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok()),
            Some("text/javascript; charset=utf-8")
        );
        assert!(
            xterm_fit_js
                .text()
                .expect("xterm fit module body")
                .contains("FitAddon"),
            "expected embedded server to serve pinned xterm fit addon asset",
        );

        let xterm_css = client
            .get(format!("{}assets/xterm/xterm.css", server.url()))
            .send()
            .expect("xterm css request");
        assert_eq!(xterm_css.status(), HttpStatusCode::OK);
        assert_eq!(
            xterm_css
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok()),
            Some("text/css; charset=utf-8")
        );
        assert!(
            xterm_css.text().expect("xterm css body").contains(".xterm"),
            "expected embedded server to serve pinned xterm stylesheet asset",
        );

        let theme_toggle_js = client
            .get(format!("{}theme-toggle.js", server.url()))
            .send()
            .expect("theme toggle module request");
        assert_eq!(theme_toggle_js.status(), HttpStatusCode::OK);
        assert_eq!(
            theme_toggle_js
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok()),
            Some("text/javascript; charset=utf-8")
        );
        assert!(
            theme_toggle_js
                .text()
                .expect("theme toggle module body")
                .contains("wireThemeToggle"),
            "expected embedded server to serve the segmented theme toggle module",
        );

        server.shutdown();
    }

    #[test]
    fn embedded_server_streams_attachment_uploads_into_upload_store() {
        let runtime = Runtime::new().expect("tokio runtime");
        let (proxy, _events) = AppEventProxy::stub();
        let clients = ClientHub::default();
        let pty_writers = Arc::new(RwLock::new(HashMap::new()));
        let upload_store = AttachmentUploadStore::in_system_temp();
        let mut server =
            EmbeddedServer::start(&runtime, proxy, clients, pty_writers, upload_store.clone())
                .expect("embedded server");
        let client = reqwest::blocking::Client::new();
        let token_response: serde_json::Value = client
            .get(format!("{}internal/attachment-upload-token", server.url()))
            .send()
            .expect("token request")
            .json()
            .expect("token json");
        let token = token_response
            .get("token")
            .and_then(|value| value.as_str())
            .expect("token field")
            .to_string();

        let upload_response: serde_json::Value = client
            .post(format!(
                "{}internal/attachments/upload?filename=Large%20File.bin&mime_type=application%2Foctet-stream&size=12",
                server.url()
            ))
            .header("x-gwt-upload-token", token)
            .body("upload-bytes")
            .send()
            .expect("upload request")
            .json()
            .expect("upload json");
        let upload_id = upload_response
            .get("upload_id")
            .and_then(|value| value.as_str())
            .expect("upload id");

        let uploaded = upload_store
            .take(upload_id)
            .expect("take upload")
            .expect("uploaded file registered");
        assert_eq!(uploaded.filename, "Large File.bin");
        assert_eq!(
            uploaded.mime_type.as_deref(),
            Some("application/octet-stream")
        );
        assert_eq!(uploaded.size, 12);
        assert_eq!(
            std::fs::read(uploaded.path).expect("read uploaded temp"),
            b"upload-bytes"
        );

        server.shutdown();
    }

    #[test]
    fn embedded_server_preserves_unicode_attachment_upload_filename() {
        let runtime = Runtime::new().expect("tokio runtime");
        let (proxy, _events) = AppEventProxy::stub();
        let clients = ClientHub::default();
        let pty_writers = Arc::new(RwLock::new(HashMap::new()));
        let upload_store = AttachmentUploadStore::in_system_temp();
        let mut server =
            EmbeddedServer::start(&runtime, proxy, clients, pty_writers, upload_store.clone())
                .expect("embedded server");
        let client = reqwest::blocking::Client::new();
        let token_response: serde_json::Value = client
            .get(format!("{}internal/attachment-upload-token", server.url()))
            .send()
            .expect("token request")
            .json()
            .expect("token json");
        let token = token_response
            .get("token")
            .and_then(|value| value.as_str())
            .expect("token field")
            .to_string();

        let upload_response: serde_json::Value = client
            .post(format!(
                "{}internal/attachments/upload?filename=%E8%B3%87%E6%96%99%20%E6%97%A5%E6%9C%AC%E8%AA%9E.txt&mime_type=text%2Fplain&size=7",
                server.url()
            ))
            .header("x-gwt-upload-token", token)
            .body("nihongo")
            .send()
            .expect("unicode filename upload request")
            .json()
            .expect("unicode filename upload json");
        assert_eq!(
            upload_response
                .get("filename")
                .and_then(|value| value.as_str()),
            Some("資料 日本語.txt")
        );
        let upload_id = upload_response
            .get("upload_id")
            .and_then(|value| value.as_str())
            .expect("upload id");

        let uploaded = upload_store
            .take(upload_id)
            .expect("take upload")
            .expect("uploaded file registered");
        assert_eq!(uploaded.filename, "資料 日本語.txt");
        assert_eq!(uploaded.size, 7);
        assert_eq!(
            std::fs::read(uploaded.path).expect("read uploaded temp"),
            b"nihongo"
        );

        server.shutdown();
    }

    // ---------------------------------------------------------------
    // SPEC-1942 US-14: bind / port surface + access log middleware
    // ---------------------------------------------------------------

    #[test]
    fn embedded_server_start_with_bind_accepts_loopback_and_emits_loopback_url() {
        let runtime = Runtime::new().expect("tokio runtime");
        let (proxy, _events) = AppEventProxy::stub();
        let clients = ClientHub::default();
        let pty_writers = Arc::new(RwLock::new(HashMap::new()));
        let mut server = EmbeddedServer::start_with_bind(
            &runtime,
            std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            0,
            0, // no dedicated OAuth listener in tests
            proxy,
            clients,
            pty_writers,
            AttachmentUploadStore::in_system_temp(),
        )
        .expect("loopback bind succeeds");

        assert!(
            server.url().starts_with("http://127.0.0.1:"),
            "loopback bind must surface 127.0.0.1 url, got {}",
            server.url(),
        );
        assert_ne!(server.bound_port().get(), 0);
        assert!(server.url().contains(&format!(":{}/", server.bound_port())));
        server.shutdown();
    }

    #[test]
    fn embedded_server_start_with_bind_accepts_unspecified_v4_and_surfaces_actual_ip() {
        let runtime = Runtime::new().expect("tokio runtime");
        let (proxy, _events) = AppEventProxy::stub();
        let clients = ClientHub::default();
        let pty_writers = Arc::new(RwLock::new(HashMap::new()));
        let mut server = EmbeddedServer::start_with_bind(
            &runtime,
            std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED),
            0,
            0, // no dedicated OAuth listener in tests
            proxy,
            clients,
            pty_writers,
            AttachmentUploadStore::in_system_temp(),
        )
        .expect("0.0.0.0 bind succeeds");

        assert!(
            server.url().starts_with("http://0.0.0.0:"),
            "0.0.0.0 bind must surface 0.0.0.0 url, got {}",
            server.url(),
        );
        server.shutdown();
    }

    /// SPEC #2920 Phase 4 partial — end-to-end coverage that mirrors how
    /// `main.rs` wires the GUI route after the `--bind`/`--port` restore:
    /// argv tokens → `parse_tray_argv` → `TrayArgs` → `start_with_bind` →
    /// served URL. The full main bootstrap blocks on the per-worktree
    /// project-index runtime, so we cannot exercise it inline, but this
    /// composes the pieces that actually deliver VPN-reachable bind.
    #[test]
    fn parsed_tray_argv_drives_embedded_server_bind_end_to_end() {
        let argv: Vec<String> = [
            "gwt",
            "--bind",
            "0.0.0.0",
            "--port",
            "0",
            "--no-tray",
            "--no-open",
        ]
        .iter()
        .map(|s| (*s).to_string())
        .collect();
        let tray_args =
            gwt::cli::tray::parse_tray_argv(&argv).expect("argv with --bind / --port parses");
        assert_eq!(
            tray_args.bind,
            std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED)
        );
        assert_eq!(tray_args.port, Some(0));

        let runtime = Runtime::new().expect("tokio runtime");
        let (proxy, _events) = AppEventProxy::stub();
        let clients = ClientHub::default();
        let pty_writers = Arc::new(RwLock::new(HashMap::new()));
        let mut server = EmbeddedServer::start_with_bind(
            &runtime,
            tray_args.bind,
            tray_args.port.unwrap_or(0),
            0, // no dedicated OAuth listener in tests
            proxy,
            clients,
            pty_writers,
            AttachmentUploadStore::in_system_temp(),
        )
        .expect("start_with_bind succeeds for parsed TrayArgs");

        let url = server.url().to_string();
        assert!(
            url.starts_with("http://0.0.0.0:"),
            "parsed `--bind 0.0.0.0` must surface a 0.0.0.0 URL, got {url}",
        );
        server.shutdown();
    }

    #[test]
    fn access_log_layer_records_http_request_with_method_path_status_and_peer() {
        let runtime = Runtime::new().expect("tokio runtime");
        let (proxy, _events) = AppEventProxy::stub();
        let clients = ClientHub::default();
        let pty_writers = Arc::new(RwLock::new(HashMap::new()));
        let mut server = EmbeddedServer::start(
            &runtime,
            proxy,
            clients,
            pty_writers,
            AttachmentUploadStore::in_system_temp(),
        )
        .expect("server");

        let url = server.url().to_string();
        let client = reqwest::blocking::Client::new();
        let response = client
            .get(format!("{url}app.js"))
            .header(reqwest::header::USER_AGENT, "build-spec-test/1.0")
            .send()
            .expect("app.js request");
        assert_eq!(response.status(), HttpStatusCode::OK);

        let records = server.access_log().snapshot();
        let app_js = records
            .iter()
            .find(|r| r.path == "/app.js")
            .expect("/app.js entry must be recorded by access log middleware");
        assert_eq!(app_js.method, "GET");
        assert_eq!(app_js.status, 200);
        assert_eq!(
            app_js.user_agent.as_deref(),
            Some("build-spec-test/1.0"),
            "user agent must be carried into the record"
        );
        let peer = app_js.peer.as_deref().expect("peer addr captured");
        assert!(
            peer.starts_with("127.0.0.1:"),
            "peer must be the loopback client, got {peer}"
        );

        server.shutdown();
    }

    #[test]
    fn access_log_layer_still_records_healthz_and_distinguishes_path() {
        let runtime = Runtime::new().expect("tokio runtime");
        let (proxy, _events) = AppEventProxy::stub();
        let clients = ClientHub::default();
        let pty_writers = Arc::new(RwLock::new(HashMap::new()));
        let mut server = EmbeddedServer::start(
            &runtime,
            proxy,
            clients,
            pty_writers,
            AttachmentUploadStore::in_system_temp(),
        )
        .expect("server");

        let url = server.url().to_string();
        let client = reqwest::blocking::Client::new();
        let response = client
            .get(format!("{url}healthz"))
            .send()
            .expect("healthz request");
        assert_eq!(response.status(), HttpStatusCode::OK);

        // The sink still captures /healthz so an in-process operator panel
        // can render it, but the tracing layer demotes it to debug — this
        // distinction is asserted at the path level: /healthz is recorded
        // but lives separately from real LAN access records.
        let records = server.access_log().snapshot();
        let healthz = records
            .iter()
            .find(|r| r.path == "/healthz")
            .expect("healthz still appears in the in-memory sink");
        assert_eq!(healthz.method, "GET");
        assert_eq!(healthz.status, 200);

        server.shutdown();
    }

    // Issue #4538 AC-1: per-project URLs serve the shared entrypoint for a
    // canonical ProjectKey and a deterministic, path-free 404 otherwise.
    #[test]
    fn per_project_routes_serve_the_entrypoint_or_a_path_free_not_found() {
        let runtime = Runtime::new().expect("tokio runtime");
        let (proxy, events) = AppEventProxy::stub();
        let mut server = EmbeddedServer::start(
            &runtime,
            proxy,
            ClientHub::default(),
            Arc::new(RwLock::new(HashMap::new())),
            AttachmentUploadStore::in_system_temp(),
        )
        .expect("embedded server");
        let client = reqwest::blocking::Client::new();
        let get = |path: &str| {
            let response = client
                .get(format!("{}{path}", server.url()))
                .send()
                .expect("request");
            let status = response.status();
            (status, response.text().expect("body"))
        };

        let (hub_status, hub) = get("");
        let (project_status, project) = get("p/0123456789abcdef");
        assert_eq!(hub_status, HttpStatusCode::OK);
        assert_eq!(project_status, HttpStatusCode::OK);
        assert_eq!(project, hub, "Hub and Project share one route bootstrap");

        let home = std::env::var("HOME").unwrap_or_default();
        for path in [
            "p/ZZZ",
            "p/0123456789ABCDEF",
            "p/0123456789abcdef0",
            "p/..%2F..%2Fetc",
            "p/0123456789abcdef/extra",
        ] {
            let (status, body) = get(path);
            assert_eq!(status, HttpStatusCode::NOT_FOUND, "{path}");
            assert!(body.contains("Project not found"), "{path}: {body}");
            assert!(body.contains(r#"href="/""#), "not-found links to the Hub");
            if !home.is_empty() {
                assert!(!body.contains(&home), "no filesystem path in {path}");
            }
        }
        assert!(
            events.lock().expect("events").is_empty(),
            "routing never reaches the runtime"
        );
        server.shutdown();
    }

    fn post_project_open(
        server: &EmbeddedServer,
        authorization: Option<&str>,
        content_type: &str,
        body: Vec<u8>,
    ) -> (HttpStatusCode, serde_json::Value) {
        let mut request = reqwest::blocking::Client::new()
            .post(format!("{}internal/projects/open", server.url()))
            .header(reqwest::header::CONTENT_TYPE, content_type)
            .body(body);
        if let Some(authorization) = authorization {
            request = request.header(reqwest::header::AUTHORIZATION, authorization);
        }
        let response = request.send().expect("control request");
        let status = response.status();
        (status, response.json().unwrap_or(serde_json::Value::Null))
    }

    fn project_open_body(path: &std::path::Path) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({ "path": path.display().to_string() })).unwrap()
    }

    fn answer_control_open(
        events: Arc<Mutex<Vec<UserEvent>>>,
        answer: impl FnOnce(std::path::PathBuf, crate::app_runtime::ProjectOpenReply) + Send + 'static,
    ) -> std::thread::JoinHandle<()> {
        std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            while Instant::now() < deadline {
                let request = {
                    let mut events = events.lock().expect("events");
                    events
                        .iter()
                        .position(|event| matches!(event, UserEvent::ControlProjectOpen { .. }))
                        .map(|index| events.remove(index))
                };
                if let Some(UserEvent::ControlProjectOpen { path, reply }) = request {
                    answer(path, reply);
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            panic!("control open request never reached the runtime");
        })
    }

    // Issue #4538 AC-4 / AC-5: the control request is authorized and fully
    // validated before the runtime sees it; runtime outcomes map to fixed
    // statuses and nothing speculative happens on failure.
    #[test]
    fn project_open_control_rejects_before_dispatching_to_the_runtime() {
        let runtime = Runtime::new().expect("tokio runtime");
        let (proxy, events) = AppEventProxy::stub();
        let mut server = EmbeddedServer::start_with_control_token(
            &runtime,
            proxy,
            "secret-token",
            Duration::from_secs(10),
        )
        .expect("embedded server");
        let absolute = std::env::temp_dir().join("gwt-4538-project");
        let valid = project_open_body(&absolute);
        let cases: Vec<(Option<&str>, &str, Vec<u8>, HttpStatusCode)> = vec![
            (
                None,
                "application/json",
                valid.clone(),
                HttpStatusCode::UNAUTHORIZED,
            ),
            (
                Some("Bearer wrong"),
                "application/json",
                valid.clone(),
                HttpStatusCode::UNAUTHORIZED,
            ),
            (
                Some("Bearer secret-token"),
                "text/plain",
                valid.clone(),
                HttpStatusCode::BAD_REQUEST,
            ),
            (
                Some("Bearer secret-token"),
                "application/json",
                vec![b'{', 0xfe, b'}'],
                HttpStatusCode::BAD_REQUEST,
            ),
            (
                Some("Bearer secret-token"),
                "application/json",
                br#"{"path":"/x","unexpected":1}"#.to_vec(),
                HttpStatusCode::BAD_REQUEST,
            ),
            (
                Some("Bearer secret-token"),
                "application/json",
                vec![b' '; gwt::project_open_control::PROJECT_OPEN_CONTROL_MAX_BODY_BYTES + 1],
                HttpStatusCode::PAYLOAD_TOO_LARGE,
            ),
            (
                Some("Bearer secret-token"),
                "application/json",
                br#"{"path":"relative/path"}"#.to_vec(),
                HttpStatusCode::UNPROCESSABLE_ENTITY,
            ),
        ];
        for (authorization, content_type, body, expected) in cases {
            let (status, error) = post_project_open(&server, authorization, content_type, body);
            assert_eq!(status, expected, "{authorization:?} {content_type}");
            assert!(error["error"].is_string(), "{error}");
        }
        assert!(
            events.lock().expect("events").is_empty(),
            "no rejected request reaches the runtime"
        );
        server.shutdown();
    }

    #[test]
    fn project_open_control_answers_with_the_committed_project_key() {
        let runtime = Runtime::new().expect("tokio runtime");
        let (proxy, events) = AppEventProxy::stub();
        let mut server = EmbeddedServer::start_with_control_token(
            &runtime,
            proxy,
            "secret-token",
            Duration::from_secs(10),
        )
        .expect("embedded server");
        let target = std::env::temp_dir().join("gwt-4538-project");
        let expected_path = target.clone();
        let responder = answer_control_open(events.clone(), move |path, reply| {
            assert_eq!(path, expected_path, "the exact path is forwarded");
            reply.send(Ok(ProjectKey::parse("0123456789abcdef").unwrap()));
        });
        let (status, body) = post_project_open(
            &server,
            Some("Bearer secret-token"),
            "application/json",
            project_open_body(&target),
        );
        responder.join().expect("responder");
        assert_eq!(status, HttpStatusCode::OK);
        assert_eq!(body["project_key"], "0123456789abcdef");
        assert_eq!(body["url_path"], "/p/0123456789abcdef");

        let responder = answer_control_open(events.clone(), |_, reply| {
            reply.send(Err(
                crate::app_runtime::ProjectOpenControlFailure::Rejected(
                    "not a project".to_string(),
                ),
            ));
        });
        let (status, body) = post_project_open(
            &server,
            Some("Bearer secret-token"),
            "application/json",
            project_open_body(&target),
        );
        responder.join().expect("responder");
        assert_eq!(status, HttpStatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body["error"], "not a project");

        // The runtime dropped the request without answering (event loop gone).
        let responder = answer_control_open(events, |_, reply| drop(reply));
        let (status, _) = post_project_open(
            &server,
            Some("Bearer secret-token"),
            "application/json",
            project_open_body(&target),
        );
        responder.join().expect("responder");
        assert_eq!(status, HttpStatusCode::SERVICE_UNAVAILABLE);
        server.shutdown();
    }

    #[test]
    fn project_open_control_times_out_when_the_runtime_never_answers() {
        let runtime = Runtime::new().expect("tokio runtime");
        let (proxy, events) = AppEventProxy::stub();
        let mut server = EmbeddedServer::start_with_control_token(
            &runtime,
            proxy,
            "secret-token",
            Duration::from_millis(300),
        )
        .expect("embedded server");
        let (status, body) = post_project_open(
            &server,
            Some("Bearer secret-token"),
            "application/json",
            project_open_body(&std::env::temp_dir().join("gwt-4538-project")),
        );
        assert_eq!(status, HttpStatusCode::GATEWAY_TIMEOUT);
        assert!(body["error"].as_str().unwrap().contains("timed out"));
        assert_eq!(events.lock().expect("events").len(), 1);
        server.shutdown();
    }

    #[test]
    fn project_open_control_refuses_everything_without_a_published_token() {
        let runtime = Runtime::new().expect("tokio runtime");
        let (proxy, events) = AppEventProxy::stub();
        let mut server = EmbeddedServer::start(
            &runtime,
            proxy,
            ClientHub::default(),
            Arc::new(RwLock::new(HashMap::new())),
            AttachmentUploadStore::in_system_temp(),
        )
        .expect("embedded server");
        let (status, _) = post_project_open(
            &server,
            Some("Bearer "),
            "application/json",
            project_open_body(&std::env::temp_dir()),
        );
        assert_eq!(status, HttpStatusCode::UNAUTHORIZED);
        assert!(events.lock().expect("events").is_empty());
        server.shutdown();
    }

    #[tokio::test]
    async fn project_browser_relay_preserves_raw_frames_and_has_no_local_writer_fallback() {
        use axum::{
            extract::{Query, WebSocketUpgrade},
            response::IntoResponse,
            routing::get,
            Router,
        };
        use gwt::project_runtime::client::ProjectClient;
        const INPUT: &str =
            r#"{ "kind":"terminal_input", "id":"pane", "data":"hello", "future_field":42 }"#;
        const OUTPUT: &str = r#"{ "kind":"terminal_output", "id":"pane", "data_base64":"eA==", "stream_seq":9007199254740993, "future_field":true }"#;
        const READY: &str = r#"{ "kind":"frontend_ready", "future_field":42 }"#;
        const SNAPSHOT: &str = r#"{ "kind":"terminal_snapshot", "id":"pane", "data_base64":"eA==", "stream_seq":9007199254740993 }"#;
        async fn upstream(
            Query(query): Query<HashMap<String, String>>,
            ws: WebSocketUpgrade,
        ) -> impl IntoResponse {
            ws.on_upgrade(move |mut socket| async move {
                assert!(!query["client_id"].is_empty());
                let frame = socket.recv().await.unwrap().unwrap();
                assert_eq!(frame.into_text().unwrap(), INPUT);
                socket.send(AxumMessage::Text(OUTPUT.into())).await.unwrap();
                let ready = socket.recv().await.unwrap().unwrap();
                assert_eq!(ready.into_text().unwrap(), READY);
                socket.send(AxumMessage::Text(SNAPSHOT.into())).await.unwrap();
                // Keep the connection alive until the browser closes it.
                while let Some(Ok(message)) = socket.recv().await {
                    if matches!(message, AxumMessage::Close(_)) {
                        break;
                    }
                }
            })
        }
        let upstream_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upstream_address = upstream_listener.local_addr().unwrap();
        let upstream_task = tokio::spawn(async move {
            axum::serve(
                upstream_listener,
                Router::new().route("/internal/project/ws", get(upstream)),
            )
            .await
            .unwrap();
        });
        let (state, events) = sample_server_state();
        let registry = state.project_clients.clone();
        let local_clients = state.clients.clone();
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
        endpoint.project_transport_url = Some(format!("http://{upstream_address}"));
        registry.set_ready(project_a(), ProjectClient::new(&endpoint).unwrap());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                Router::new()
                    .route("/ws", get(super::websocket_handler))
                    .with_state(state),
            )
            .await
            .unwrap();
        });
        let url = format!("ws://{address}/ws?repo_hash={}", project_a());
        let (mut browser, _) = connect_async(&url).await.unwrap();
        browser
            .send(WebSocketMessage::Text(INPUT.into()))
            .await
            .unwrap();
        let message = tokio::time::timeout(Duration::from_secs(5), browser.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(message.into_text().unwrap(), OUTPUT);
        assert!(
            events.lock().unwrap().is_empty(),
            "runtime input must never fall through to GUI writers"
        );
        local_clients.dispatch(vec![OutboundEvent::project(
            project_a(),
            BackendEvent::TerminalOutput {
                id: "local".into(),
                data_base64: "eQ==".into(),
            },
        )]);
        let local = tokio::time::timeout(Duration::from_secs(5), browser.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap()
            .into_text()
            .unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&local).unwrap()["id"],
            "local"
        );
        browser.send(WebSocketMessage::Text(READY.into())).await.unwrap();
        let snapshot = tokio::time::timeout(Duration::from_secs(5), browser.next()).await.unwrap().unwrap().unwrap();
        assert_eq!(snapshot.into_text().unwrap(), SNAPSHOT);
        browser.close(None).await.unwrap();
        registry.set_degraded(project_a(), "daemon disconnected");
        let error = connect_async(&url).await.unwrap_err();
        assert!(
            matches!(error, WebSocketError::Http(response) if response.status() == StatusCode::SERVICE_UNAVAILABLE)
        );
        assert_eq!(events.lock().unwrap().len(), 1, "Ready also initializes the GUI canvas");
        server.abort();
        upstream_task.abort();
    }
}
