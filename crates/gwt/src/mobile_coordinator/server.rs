//! Explicit, default-deny coordinator startup (Issue #6476).
//!
//! The only routes are the Host-only registration WebSocket and the browser
//! invite-claim and approved-device reconnect WebSockets; there is no browser signaling relay or UI route. The caller must keep the selected home, fixed private directories
//! and TLS ancestors trusted and non-replaceable, and prevent in-place edits
//! during loading and serving, as required by the existing storage adapters.

use super::{
    browser_route::{self, BROWSER_CLAIM_PATH, BROWSER_RECONNECT_PATH},
    host_route::{self, HostState, SharedSessions, SignalRate, HOST_REGISTER_PATH},
    listener::{TlsListener, HANDSHAKE_TIMEOUT},
    registration::CoordinatorSessions,
    storage::{CoordinatorStore, StoreError},
    ConfigError, CoordinatorConfig, CredentialError, TlsError,
};
use axum::{
    extract::{DefaultBodyLimit, Request, State},
    http::{header, HeaderValue, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    serve::Listener,
};
use std::{
    future::Future,
    net::SocketAddr,
    path::Path,
    sync::{Arc, Mutex},
    time::Instant,
};
use tokio::net::TcpListener;

/// Largest accepted request body: the mobile policy's maximum SDP size.
const MAX_REQUEST_BODY: usize = 64 * 1024;

/// Fixed diagnostics only. Raw storage and socket errors are discarded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum StartupError {
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    Tls(#[from] TlsError),
    #[error("coordinator registry is locked; stop the coordinator or administrator and explicitly retry startup")]
    RegistryBusy,
    #[error("unsafe coordinator registry storage; explicitly repair owned 0700 directories and owned single-link regular 0600 files, without symlinks or macOS extended ACLs, and retry startup")]
    UnsafeRegistryStorage,
    #[error("coordinator registry is unavailable; inspect and explicitly repair the existing private registry, then retry startup; startup never initializes a registry")]
    RegistryUnavailable,
    #[error(transparent)]
    Credential(#[from] CredentialError),
    #[error("coordinator bind is unavailable; inspect the configured address, port availability and permissions, then explicitly retry startup")]
    BindUnavailable,
    #[error("coordinator serving failed; stop the instance, inspect its deployment and explicitly retry startup")]
    ServeUnavailable,
}

impl From<StoreError> for StartupError {
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::Busy => Self::RegistryBusy,
            StoreError::UnsafeStorage => Self::UnsafeRegistryStorage,
            StoreError::UnsupportedPrivateStorage => {
                Self::Config(ConfigError::UnsupportedPrivateStorage)
            }
            StoreError::Credential(error) => Self::Credential(error),
            _ => Self::RegistryUnavailable,
        }
    }
}

pub struct CoordinatorServer {
    listener: TlsListener,
    sessions: SharedSessions,
    origin: Arc<str>,
    signal_rate: SignalRate,
    host_rate: SignalRate,
}

/// Origin checks are additional constraints, never registration or device
/// authorization. Missing Origin is allowed for non-browser clients and direct
/// navigation; routes apply their own checks and unknown paths are 404. Parser-level HTTP
/// errors are handled before this application middleware.
async fn http_boundary(State(origin): State<Arc<str>>, request: Request, next: Next) -> Response {
    let mut origins = request.headers().get_all(header::ORIGIN).iter();
    let allowed = match origins.next() {
        None => true,
        Some(value) => value.as_bytes() == origin.as_bytes() && origins.next().is_none(),
    };
    let oversized = request
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok()?.parse::<u64>().ok())
        .is_some_and(|length| length > MAX_REQUEST_BODY as u64);
    let mut response = if !allowed {
        (
            StatusCode::FORBIDDEN,
            "coordinator origin rejected; retry from the configured HTTPS origin",
        )
            .into_response()
    } else if oversized {
        (
            StatusCode::PAYLOAD_TOO_LARGE,
            "coordinator request body too large; retry with a smaller request",
        )
            .into_response()
    } else {
        next.run(request).await
    };
    for (name, value) in [
        (header::CONTENT_SECURITY_POLICY, "default-src 'none'; script-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::CACHE_CONTROL, "no-store"),
    ] {
        response.headers_mut().insert(name, HeaderValue::from_static(value));
    }
    response
}

/// Wrap the coordinator routes in the HTTP boundary shared by every route.
/// A body declared larger than `MAX_REQUEST_BODY` is refused before routing;
/// route extractors read at most `MAX_REQUEST_BODY` of an undeclared body.
/// `Router::layer` wraps only routes that already exist, so every route must be
/// added before the router is passed here.
fn with_http_boundary(router: axum::Router, origin: Arc<str>) -> axum::Router {
    router
        .layer(DefaultBodyLimit::max(MAX_REQUEST_BODY))
        .layer(middleware::from_fn_with_state(origin, http_boundary))
}

impl CoordinatorServer {
    /// Validate fixed HOME config, TLS and the existing registry before binding.
    /// `wall` is trusted Unix time supplied by the caller, never a remote value.
    /// No fallback initialization or permission repair is performed. The store
    /// may create its existing fixed lock file. Successful binding starts the
    /// bounded TLS accept task; HTTP is handled only after `serve_until` starts.
    pub async fn bind_from_home(home: &Path, wall: u64) -> Result<Self, StartupError> {
        let config = CoordinatorConfig::load_from_home(home)?;
        let tls = config.tls_server_config()?;
        let directory = home
            .join(".gwt/mobile/coordinator")
            .canonicalize()
            .map_err(|_| StartupError::RegistryUnavailable)?;
        let store = CoordinatorStore::open(&directory, wall)?;
        let tcp = TcpListener::bind(config.bind())
            .await
            .map_err(|_| StartupError::BindUnavailable)?;
        let listener = TlsListener::new(tcp, tls, HANDSHAKE_TIMEOUT)
            .map_err(|_| StartupError::BindUnavailable)?;
        Ok(Self {
            listener,
            sessions: Arc::new(Mutex::new(CoordinatorSessions::new(
                store,
                Instant::now(),
                wall,
            ))),
            origin: Arc::from(config.origin()),
            signal_rate: SignalRate {
                per_second: config.limits().device_messages_per_second,
                burst: config.limits().device_burst,
            },
            host_rate: SignalRate {
                per_second: config.limits().host_messages_per_second,
                burst: config.limits().host_burst,
            },
        })
    }

    pub fn local_addr(&self) -> Result<SocketAddr, StartupError> {
        self.listener
            .local_addr()
            .map_err(|_| StartupError::BindUnavailable)
    }

    /// Serve only the Host registration and browser claim routes behind Origin
    /// checks and security headers; every other path is 404. No local/agent router can be supplied.
    /// Each connection service also retains the registry guard: axum's HTTP
    /// tasks can outlive a cancelled serving future and must still exclude a
    /// second writer until those connections close.
    /// Graceful shutdown waits for accepted HTTP connections, then signals every
    /// Host registration and browser claim socket and waits until each is
    /// logically closed before returning. A connection whose
    /// reads and writes stall ends at the listener's idle deadline, and the
    /// listener caps how many connections exist at once. Pending TLS handshakes
    /// retain their existing deadline.
    pub async fn serve_until(
        self,
        shutdown: impl Future<Output = ()> + Send + 'static,
    ) -> Result<(), StartupError> {
        let Self {
            listener,
            sessions,
            origin,
            signal_rate,
            host_rate,
        } = self;
        let (stop, stopping) = tokio::sync::watch::channel(false);
        let (alive, mut sockets) = tokio::sync::mpsc::channel::<()>(1);
        let state = HostState {
            sessions: Arc::clone(&sessions),
            stopping,
            alive,
            retired: Arc::new(tokio::sync::watch::Sender::new(())),
            events: Default::default(),
            connections: Default::default(),
            signal_rate,
            host_rate,
            opens: Arc::new(browser_route::OpenBudgets::new(signal_rate)),
        };
        let router = with_http_boundary(
            axum::Router::new()
                .route(HOST_REGISTER_PATH, axum::routing::get(host_route::register))
                .route(BROWSER_CLAIM_PATH, axum::routing::get(browser_route::claim))
                .route(
                    BROWSER_RECONNECT_PATH,
                    axum::routing::get(browser_route::reconnect),
                )
                .with_state(state),
            origin,
        );
        let shutdown = async move {
            shutdown.await;
            let _ = stop.send(true);
        };
        let result = axum::serve(
            listener,
            router.into_make_service_with_connect_info::<super::listener::PeerAddr>(),
        )
        .with_graceful_shutdown(shutdown)
        .await
        .map_err(|_| StartupError::ServeUnavailable);
        if result.is_ok() {
            // Every sender is gone once the router and all Host sockets end.
            while sockets.recv().await.is_some() {}
        }
        drop(sessions);
        result
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::browser_route::{BROWSER_CLAIM_PATH, BROWSER_RECONNECT_PATH};
    use super::super::host_route::{SharedSessions, HOST_REGISTER_PATH};
    use super::super::{
        storage::{CoordinatorStore, StoreError},
        ConfigError, CredentialError, TlsError,
    };
    use super::*;
    use crate::{
        mobile_connection::{HostBinding, MobileAuthorization},
        mobile_host::{
            credential::{load_host_credential, LoadedHostCredential},
            registration_client::{run_registration, RegistrationClientError},
        },
    };
    use gwt_core::repo_hash::ProjectKey;
    use rustls::pki_types::ServerName;
    use serde_json::json;
    use std::{fs, net::TcpListener as StdListener, os::unix::fs::PermissionsExt, path::PathBuf};
    use std::{net::SocketAddr, sync::Arc};
    use tokio::{
        io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
        net::TcpStream,
        sync::oneshot,
    };
    use uuid::Uuid;

    const WALL: u64 = 1_000;

    async fn bounded<T>(future: impl std::future::Future<Output = T>) -> T {
        // test-hygiene: allow-wall-clock-deadline hang guard only; assertions observe actual I/O and lock state
        tokio::time::timeout(std::time::Duration::from_secs(10), future)
            .await
            .unwrap()
    }

    struct Fixture {
        _home: tempfile::TempDir,
        home: PathBuf,
        directory: PathBuf,
        config: Vec<u8>,
        roots: rustls::RootCertStore,
        reservation: Option<StdListener>,
    }

    impl Fixture {
        fn new() -> Self {
            Self::with_device_rate(32, 64)
        }

        fn with_device_rate(rate: u16, burst: u16) -> Self {
            Self::with_rates(rate, burst, 256, 512)
        }

        fn with_host_rate(rate: u16, burst: u16) -> Self {
            Self::with_rates(32, 64, rate, burst)
        }

        fn with_rates(rate: u16, burst: u16, host_rate: u16, host_burst: u16) -> Self {
            let home = tempfile::tempdir().unwrap();
            let path = home.path().canonicalize().unwrap();
            let directory = path.join(".gwt/mobile/coordinator");
            fs::create_dir_all(&directory).unwrap();
            for name in [".gwt", ".gwt/mobile", ".gwt/mobile/coordinator"] {
                fs::set_permissions(path.join(name), fs::Permissions::from_mode(0o700)).unwrap();
            }
            let issued =
                rcgen::generate_simple_self_signed(vec!["coordinator.example".into()]).unwrap();
            for (name, bytes) in [
                ("cert.pem", issued.cert.pem()),
                ("key.pem", issued.signing_key.serialize_pem()),
            ] {
                fs::write(directory.join(name), bytes).unwrap();
                fs::set_permissions(directory.join(name), fs::Permissions::from_mode(0o600))
                    .unwrap();
            }
            let reservation = StdListener::bind("127.0.0.1:0").unwrap();
            let config = serde_json::to_vec(&json!({
                "schema_version": 1, "origin": "https://coordinator.example",
                "bind": reservation.local_addr().unwrap().to_string(),
                "tls_certificate": directory.join("cert.pem"), "tls_private_key": directory.join("key.pem"),
                "limits": {"registrations":64,"peers_per_host":8,"device_messages_per_second":rate,
                           "device_burst":burst,"host_messages_per_second":host_rate,"host_burst":host_burst}
            })).unwrap();
            fs::write(directory.join("config.json"), &config).unwrap();
            fs::set_permissions(
                directory.join("config.json"),
                fs::Permissions::from_mode(0o600),
            )
            .unwrap();
            drop(CoordinatorStore::initialize(&directory, WALL).unwrap());
            let mut roots = rustls::RootCertStore::empty();
            roots.add(issued.cert.der().clone()).unwrap();
            Self {
                _home: home,
                home: path,
                directory,
                config,
                roots,
                reservation: Some(reservation),
            }
        }

        async fn start(&mut self) -> CoordinatorServer {
            let expected = self.reservation.take().unwrap().local_addr().unwrap();
            let server = CoordinatorServer::bind_from_home(&self.home, WALL)
                .await
                .unwrap();
            assert_eq!(server.local_addr().unwrap(), expected);
            server
        }

        /// Issue a Host credential at trusted `wall` and return a bearer token.
        fn issue_token(&self, wall: u64) -> String {
            let mut store = CoordinatorStore::open(&self.directory, wall).unwrap();
            let issued = store
                .issue(
                    "https://coordinator.example",
                    Uuid::new_v4(),
                    &[ProjectKey::parse(PROJECT).unwrap()],
                    wall + 3_600,
                    wall,
                )
                .unwrap();
            drop(store);
            let file: serde_json::Value =
                serde_json::from_slice(&fs::read(&issued.path).unwrap()).unwrap();
            let identity = issued.identity;
            token(json!({
                "schema_version": 1, "host_id": identity.host_id,
                "credential_id": identity.credential_id, "generation": identity.generation,
                "project": PROJECT, "host_epoch": Uuid::new_v4(), "secret": file["secret"],
            }))
        }

        async fn start_at(&mut self, wall: u64) -> CoordinatorServer {
            self.reservation.take();
            CoordinatorServer::bind_from_home(&self.home, wall)
                .await
                .unwrap()
        }

        fn client_config(&self) -> Arc<rustls::ClientConfig> {
            Arc::new(
                rustls::ClientConfig::builder_with_provider(Arc::new(
                    rustls::crypto::ring::default_provider(),
                ))
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_root_certificates(self.roots.clone())
                .with_no_client_auth(),
            )
        }

        /// Issue a Host credential at trusted `wall` and load it as the PC does.
        fn issue_credential(&self, wall: u64) -> (LoadedHostCredential, HostBinding) {
            let mut store = CoordinatorStore::open(&self.directory, wall).unwrap();
            let project = ProjectKey::parse(PROJECT).unwrap();
            let issued = store
                .issue(
                    "https://coordinator.example",
                    Uuid::new_v4(),
                    std::slice::from_ref(&project),
                    wall + 3_600,
                    wall,
                )
                .unwrap();
            drop(store);
            let binding = HostBinding::new(
                &issued.identity.host_id.to_string(),
                "https://coordinator.example",
            )
            .unwrap();
            let credential = load_host_credential(&issued.path, &binding, &project, wall).unwrap();
            (credential, binding)
        }

        async fn connect(
            &self,
            addr: SocketAddr,
        ) -> BufReader<tokio_rustls::client::TlsStream<TcpStream>> {
            let tcp = TcpStream::connect(addr).await.unwrap();
            let tls = bounded(
                tokio_rustls::TlsConnector::from(self.client_config())
                    .connect(ServerName::try_from("coordinator.example").unwrap(), tcp),
            )
            .await
            .unwrap();
            BufReader::new(tls)
        }
    }

    #[tokio::test]
    async fn http_origin_boundary_and_security_headers_apply_to_denied_routes() {
        let mut fixture = Fixture::new();
        let server = fixture.start().await;
        let addr = server.local_addr().unwrap();
        let (shutdown, signal) = oneshot::channel();
        let task = tokio::spawn(server.serve_until(async move {
            let _ = signal.await;
        }));
        for (origin, status) in [
            ("Origin: https://private-secret.example\r\n", 403),
            ("Origin: null\r\n", 403),
            ("Origin: http://coordinator.example\r\n", 403),
            ("Origin: https://coordinator.example/path\r\n", 403),
            (
                "Origin: https://coordinator.example\r\nOrigin: https://coordinator.example\r\n",
                403,
            ),
            ("Origin: https://coordinator.example\r\n", 404),
            ("", 404),
        ] {
            let mut client = fixture.connect(addr).await;
            bounded(client.write_all(
                format!("GET /ws HTTP/1.1\r\nHost: coordinator.example\r\n{origin}Connection: close\r\n\r\n")
                    .as_bytes(),
            ))
            .await
            .unwrap();
            let mut response = String::new();
            bounded(client.read_to_string(&mut response)).await.unwrap();
            assert!(
                response.starts_with(&format!("HTTP/1.1 {status}")),
                "{response}"
            );
            let headers = response
                .split("\r\n\r\n")
                .next()
                .unwrap()
                .to_ascii_lowercase();
            for header in [
                "content-security-policy: default-src 'none'; script-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'",
                "x-content-type-options: nosniff",
                "referrer-policy: no-referrer",
                "cache-control: no-store",
            ] {
                assert!(headers.lines().any(|line| line == header), "{response}");
            }
            assert!(!headers.contains("access-control-allow-"));
            assert!(!response.contains("private-secret"));
            if status == 403 {
                assert!(response.ends_with(
                    "coordinator origin rejected; retry from the configured HTTPS origin"
                ));
            }
        }
        shutdown.send(()).unwrap();
        bounded(task).await.unwrap().unwrap();
    }

    fn assert_security_headers(response: &str) {
        let headers = response
            .split("\r\n\r\n")
            .next()
            .unwrap()
            .to_ascii_lowercase();
        for header in [
            "content-security-policy: default-src 'none'; script-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'",
            "x-content-type-options: nosniff",
            "referrer-policy: no-referrer",
            "cache-control: no-store",
        ] {
            assert!(headers.lines().any(|line| line == header), "{response}");
        }
    }

    #[tokio::test]
    async fn declared_oversized_request_bodies_are_rejected_before_routing() {
        let mut fixture = Fixture::new();
        let server = fixture.start().await;
        let addr = server.local_addr().unwrap();
        let (shutdown, signal) = oneshot::channel();
        let task = tokio::spawn(server.serve_until(async move {
            let _ = signal.await;
        }));
        for (length, status) in [(MAX_REQUEST_BODY + 1, 413), (MAX_REQUEST_BODY, 404)] {
            let mut client = fixture.connect(addr).await;
            // The body is withheld: the boundary must answer from the header.
            bounded(client.write_all(
                format!(
                    "POST /ws HTTP/1.1\r\nHost: coordinator.example\r\nOrigin: https://coordinator.example\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n"
                )
                .as_bytes(),
            ))
            .await
            .unwrap();
            let mut response = String::new();
            bounded(client.read_to_string(&mut response)).await.unwrap();
            assert!(
                response.starts_with(&format!("HTTP/1.1 {status}")),
                "{response}"
            );
            assert_security_headers(&response);
            if status == 413 {
                assert!(response
                    .ends_with("coordinator request body too large; retry with a smaller request"));
            }
        }
        shutdown.send(()).unwrap();
        bounded(task).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn undeclared_request_bodies_are_limited_for_route_extractors() {
        let router = with_http_boundary(
            axum::Router::new().route(
                "/echo",
                axum::routing::post(
                    |body: axum::body::Bytes| async move { body.len().to_string() },
                ),
            ),
            Arc::from("https://coordinator.example"),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move { axum::serve(listener, router).await });
        for (length, status) in [(MAX_REQUEST_BODY, 200), (MAX_REQUEST_BODY + 1, 413)] {
            let mut client = TcpStream::connect(addr).await.unwrap();
            let mut request = format!(
                "POST /echo HTTP/1.1\r\nHost: coordinator.example\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{length:x}\r\n"
            )
            .into_bytes();
            request.resize(request.len() + length, b'a');
            request.extend_from_slice(b"\r\n0\r\n\r\n");
            bounded(client.write_all(&request)).await.unwrap();
            let mut response = String::new();
            bounded(client.read_to_string(&mut response)).await.unwrap();
            assert!(
                response.starts_with(&format!("HTTP/1.1 {status}")),
                "{response}"
            );
            assert_security_headers(&response);
            if status == 200 {
                assert!(response.ends_with(&length.to_string()), "{response}");
            }
        }
        task.abort();
    }

    #[tokio::test]
    async fn fixed_home_startup_denies_routes_and_retains_lock_through_shutdown_or_cancel() {
        for cancel in [false, true] {
            let mut fixture = Fixture::new();
            let registry = fs::read(fixture.directory.join("registry.json")).unwrap();
            let server = fixture.start().await;
            let addr = server.local_addr().unwrap();
            let (shutdown, signal) = oneshot::channel();
            let task = tokio::spawn(server.serve_until(async move {
                let _ = signal.await;
            }));
            let mut client = fixture.connect(addr).await;
            for path in ["/", "/ws", "/mobile/"] {
                bounded(client.write_all(
                    format!("GET {path} HTTP/1.1\r\nHost: coordinator.example\r\n\r\n").as_bytes(),
                ))
                .await
                .unwrap();
                let mut line = String::new();
                bounded(client.read_line(&mut line)).await.unwrap();
                assert!(line.starts_with("HTTP/1.1 404"), "{line}");
                loop {
                    line.clear();
                    assert_ne!(bounded(client.read_line(&mut line)).await.unwrap(), 0);
                    if line == "\r\n" {
                        break;
                    }
                }
            }
            assert!(matches!(
                CoordinatorStore::open(&fixture.directory, WALL),
                Err(StoreError::Busy)
            ));
            if cancel {
                // A completed response proves the accepted HTTP task owns this connection.
                client
                    .write_all(b"GET /ws HTTP/1.1\r\nHost:")
                    .await
                    .unwrap();
                task.abort();
                assert!(task.await.unwrap_err().is_cancelled());
                assert!(matches!(
                    CoordinatorStore::open(&fixture.directory, WALL),
                    Err(StoreError::Busy)
                ));
                drop(client);
                bounded(async {
                    loop {
                        match CoordinatorStore::open(&fixture.directory, WALL) {
                            Ok(store) => break drop(store),
                            Err(StoreError::Busy) => tokio::task::yield_now().await,
                            Err(error) => panic!("{error}"),
                        }
                    }
                })
                .await;
                let _ = shutdown.send(());
            } else {
                shutdown.send(()).unwrap();
                bounded(task).await.unwrap().unwrap();
                drop(client);
                drop(CoordinatorStore::open(&fixture.directory, WALL).unwrap());
            }
            assert_eq!(
                fs::read(fixture.directory.join("registry.json")).unwrap(),
                registry
            );
            assert_eq!(
                fs::read(fixture.directory.join("config.json")).unwrap(),
                fixture.config
            );
        }
    }

    #[tokio::test]
    async fn startup_failures_do_not_initialize_registry_or_keep_its_lock() {
        let mut fixture = Fixture::new();
        let config = fixture.directory.join("config.json");
        let registry = fixture.directory.join("registry.json");
        let registry_bytes = fs::read(&registry).unwrap();
        fs::write(&config, b"invalid-secret-sentinel").unwrap();
        assert!(matches!(
            CoordinatorServer::bind_from_home(&fixture.home, WALL).await,
            Err(StartupError::Config(ConfigError::InvalidJson))
        ));
        fs::write(&config, &fixture.config).unwrap();
        let key = fixture.directory.join("key.pem");
        let key_bytes = fs::read(&key).unwrap();
        fs::write(&key, b"invalid-secret-sentinel").unwrap();
        assert!(matches!(
            CoordinatorServer::bind_from_home(&fixture.home, WALL).await,
            Err(StartupError::Tls(TlsError::InvalidPrivateKey))
        ));
        fs::write(&key, &key_bytes).unwrap();
        fs::remove_file(&registry).unwrap();
        assert!(matches!(
            CoordinatorServer::bind_from_home(&fixture.home, WALL).await,
            Err(StartupError::RegistryUnavailable)
        ));
        assert!(!registry.exists());
        fs::write(&registry, b"{}").unwrap();
        fs::set_permissions(&registry, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(matches!(
            CoordinatorServer::bind_from_home(&fixture.home, WALL).await,
            Err(StartupError::Credential(CredentialError::InvalidRegistry))
        ));
        fs::write(&registry, &registry_bytes).unwrap();
        assert!(matches!(
            CoordinatorServer::bind_from_home(&fixture.home, WALL - 1).await,
            Err(StartupError::Credential(CredentialError::ClockRollback))
        ));
        let guard = CoordinatorStore::open(&fixture.directory, WALL).unwrap();
        assert!(matches!(
            CoordinatorServer::bind_from_home(&fixture.home, WALL).await,
            Err(StartupError::RegistryBusy)
        ));
        drop(guard);
        assert!(matches!(
            CoordinatorServer::bind_from_home(&fixture.home, WALL).await,
            Err(StartupError::BindUnavailable)
        ));
        drop(CoordinatorStore::open(&fixture.directory, WALL).unwrap());
        let server = fixture.start().await;
        drop(server);
        drop(CoordinatorStore::open(&fixture.directory, WALL).unwrap());
        for (name, bytes) in [
            ("config.json", &fixture.config),
            ("key.pem", &key_bytes),
            ("registry.json", &registry_bytes),
        ] {
            assert_eq!(&fs::read(fixture.directory.join(name)).unwrap(), bytes);
            assert_eq!(
                fs::metadata(fixture.directory.join(name))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
    }

    const PROJECT: &str = "0123456789abcdef";

    fn token(value: serde_json::Value) -> String {
        use base64::Engine as _;
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(serde_json::to_vec(&value).unwrap())
    }

    fn real_wall() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }

    type HostSocket =
        tokio_tungstenite::WebSocketStream<BufReader<tokio_rustls::client::TlsStream<TcpStream>>>;

    async fn open_host(
        fixture: &Fixture,
        addr: SocketAddr,
        headers: &[(&'static str, String)],
    ) -> Result<HostSocket, u16> {
        open_path(fixture, addr, HOST_REGISTER_PATH, headers).await
    }

    async fn open_path(
        fixture: &Fixture,
        addr: SocketAddr,
        path: &str,
        headers: &[(&'static str, String)],
    ) -> Result<HostSocket, u16> {
        use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Error};
        let mut request = format!("wss://coordinator.example{path}")
            .into_client_request()
            .unwrap();
        for (name, value) in headers {
            request.headers_mut().append(*name, value.parse().unwrap());
        }
        let tls = fixture.connect(addr).await;
        match bounded(tokio_tungstenite::client_async(request, tls)).await {
            Ok((socket, _)) => Ok(socket),
            Err(Error::Http(response)) => Err(response.status().as_u16()),
            Err(error) => panic!("{error}"),
        }
    }

    fn live(sessions: &SharedSessions) -> usize {
        sessions.lock().unwrap().live_registrations()
    }

    async fn wait_until_closed(sessions: &SharedSessions) {
        bounded(async {
            while live(sessions) != 0 {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        })
        .await;
    }

    /// Issue an invite on the enabled Host and register it with its coordinator;
    /// returns the claim secret as the browser sends it.
    async fn issued_invite(
        host: &std::sync::RwLock<MobileAuthorization>,
        invites: &tokio::sync::mpsc::Sender<crate::mobile_host::registration_client::InviteRequest>,
    ) -> crate::mobile_connection::IssuedInvite {
        bounded(async {
            while !host.read().unwrap().is_enabled() {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        })
        .await;
        bounded(crate::mobile_host::registration_client::register_invite(
            host, invites,
        ))
        .await
        .unwrap()
    }

    async fn next_json(socket: &mut HostSocket) -> serde_json::Value {
        use futures_util::StreamExt as _;
        match bounded(socket.next()).await.unwrap().unwrap() {
            tokio_tungstenite::tungstenite::Message::Text(text) => {
                serde_json::from_str(&text).unwrap()
            }
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn host_registration_rejects_browsers_and_bad_bearers_before_registering() {
        let mut fixture = Fixture::new();
        let wall = real_wall();
        let valid = fixture.issue_token(wall);
        let server = fixture.start_at(wall).await;
        let addr = server.local_addr().unwrap();
        let sessions = Arc::clone(&server.sessions);
        let (shutdown, signal) = oneshot::channel();
        let task = tokio::spawn(server.serve_until(async move {
            let _ = signal.await;
        }));
        let decode = |token: &str| -> serde_json::Value {
            use base64::Engine as _;
            serde_json::from_slice(
                &base64::engine::general_purpose::URL_SAFE_NO_PAD
                    .decode(token)
                    .unwrap(),
            )
            .unwrap()
        };
        let mut wrong_secret = decode(&valid);
        wrong_secret["secret"] = json!("00".repeat(32));
        let wrong_secret = token(wrong_secret);
        let mut unknown = decode(&valid);
        unknown["extra"] = json!(true);
        let cases: Vec<(Vec<(&'static str, String)>, u16)> = vec![
            (
                vec![
                    ("origin", "https://coordinator.example".into()),
                    ("authorization", format!("Bearer {valid}")),
                ],
                403,
            ),
            (vec![], 401),
            (vec![("authorization", format!("Basic {valid}"))], 401),
            (vec![("authorization", "Bearer not-a-token".into())], 401),
            (
                vec![("authorization", format!("Bearer {wrong_secret}"))],
                401,
            ),
            (
                vec![("authorization", format!("Bearer {}", token(unknown)))],
                401,
            ),
            (
                vec![("authorization", format!("Bearer {}", "A".repeat(1_100)))],
                401,
            ),
            (
                vec![
                    ("authorization", format!("Bearer {valid}")),
                    ("authorization", format!("Bearer {valid}")),
                ],
                401,
            ),
        ];
        for (headers, status) in cases {
            assert_eq!(
                open_host(&fixture, addr, &headers).await.err(),
                Some(status)
            );
            assert_eq!(live(&sessions), 0);
        }
        shutdown.send(()).unwrap();
        bounded(task).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn host_registration_reports_its_generation_echoes_renewals_and_closes() {
        use futures_util::{SinkExt as _, StreamExt as _};
        use tokio_tungstenite::tungstenite::Message;
        let mut fixture = Fixture::new();
        let wall = real_wall();
        let valid = fixture.issue_token(wall);
        let server = fixture.start_at(wall).await;
        let addr = server.local_addr().unwrap();
        let sessions = Arc::clone(&server.sessions);
        let (shutdown, signal) = oneshot::channel();
        let task = tokio::spawn(server.serve_until(async move {
            let _ = signal.await;
        }));
        let auth = [("authorization", format!("Bearer {valid}"))];

        let mut socket = open_host(&fixture, addr, &auth).await.unwrap();
        let registered = next_json(&mut socket).await;
        assert_eq!(registered["type"], "registered");
        let generation: Uuid = serde_json::from_value(registered["generation"].clone()).unwrap();
        let ttl = registered["ttl_secs"].as_u64().unwrap();
        assert!((1..=30).contains(&ttl), "{registered}");
        // The Host learns the message rate its registration is held to.
        assert_eq!(
            (&registered["messages_per_second"], &registered["burst"]),
            (&json!(256), &json!(512)),
            "{registered}"
        );
        assert_eq!(live(&sessions), 1);
        let nonce = Uuid::new_v4();
        bounded(socket.send(Message::text(
            json!({"type":"renew","generation":generation,"nonce":nonce}).to_string(),
        )))
        .await
        .unwrap();
        let renewed = next_json(&mut socket).await;
        assert_eq!(
            (&renewed["type"], &renewed["generation"], &renewed["nonce"]),
            (&json!("renewed"), &json!(generation), &json!(nonce))
        );
        assert!((1..=30).contains(&renewed["ttl_secs"].as_u64().unwrap()));
        bounded(socket.send(Message::text(
            json!({"type":"renew","generation":Uuid::new_v4(),"nonce":nonce}).to_string(),
        )))
        .await
        .unwrap();
        assert!(matches!(
            bounded(socket.next()).await,
            None | Some(Err(_)) | Some(Ok(Message::Close(_)))
        ));
        wait_until_closed(&sessions).await;

        let mut socket = open_host(&fixture, addr, &auth).await.unwrap();
        assert_eq!(next_json(&mut socket).await["type"], "registered");
        assert_eq!(live(&sessions), 1);
        bounded(socket.close(None)).await.unwrap();
        wait_until_closed(&sessions).await;

        let mut socket = open_host(&fixture, addr, &auth).await.unwrap();
        assert_eq!(next_json(&mut socket).await["type"], "registered");
        bounded(socket.send(Message::binary(vec![0u8; 4])))
            .await
            .unwrap();
        wait_until_closed(&sessions).await;

        shutdown.send(()).unwrap();
        bounded(task).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn host_registration_closes_oversized_messages_and_reports_capacity_as_503() {
        use futures_util::{SinkExt as _, StreamExt as _};
        use tokio_tungstenite::tungstenite::Message;
        let mut fixture = Fixture::new();
        let wall = real_wall();
        let valid = fixture.issue_token(wall);
        let server = fixture.start_at(wall).await;
        let addr = server.local_addr().unwrap();
        let sessions = Arc::clone(&server.sessions);
        let (shutdown, signal) = oneshot::channel();
        let task = tokio::spawn(server.serve_until(async move {
            let _ = signal.await;
        }));
        let auth = [("authorization", format!("Bearer {valid}"))];
        // A valid renew padded with JSON whitespace to exactly `len` bytes.
        let padded_renew = |generation: Uuid, nonce: Uuid, len: usize| {
            let mut text =
                json!({"type":"renew","generation":generation,"nonce":nonce}).to_string();
            text.push_str(&" ".repeat(len - text.len()));
            text
        };

        let mut socket = open_host(&fixture, addr, &auth).await.unwrap();
        let registered = next_json(&mut socket).await;
        let generation: Uuid = serde_json::from_value(registered["generation"].clone()).unwrap();
        let nonce = Uuid::new_v4();
        bounded(socket.send(Message::text(padded_renew(generation, nonce, 64 * 1024))))
            .await
            .unwrap();
        let renewed = next_json(&mut socket).await;
        assert_eq!(
            (&renewed["type"], &renewed["nonce"]),
            (&json!("renewed"), &json!(nonce))
        );
        assert_eq!(live(&sessions), 1);
        let _ = bounded(socket.send(Message::text(padded_renew(
            generation,
            Uuid::new_v4(),
            64 * 1024 + 1,
        ))))
        .await;
        assert!(matches!(
            bounded(socket.next()).await,
            None | Some(Err(_)) | Some(Ok(Message::Close(_)))
        ));
        wait_until_closed(&sessions).await;

        let mut open = Vec::new();
        for _ in 0..8 {
            let mut socket = open_host(&fixture, addr, &auth).await.unwrap();
            assert_eq!(next_json(&mut socket).await["type"], "registered");
            open.push(socket);
        }
        assert_eq!(open_host(&fixture, addr, &auth).await.err(), Some(503));
        assert_eq!(live(&sessions), 8);
        bounded(open.pop().unwrap().close(None)).await.unwrap();
        bounded(async {
            while live(&sessions) != 7 {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        })
        .await;
        let mut socket = open_host(&fixture, addr, &auth).await.unwrap();
        assert_eq!(next_json(&mut socket).await["type"], "registered");
        assert_eq!(live(&sessions), 8);

        shutdown.send(()).unwrap();
        bounded(task).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn host_registration_registers_invites_and_reports_recoverable_rejections() {
        use futures_util::{SinkExt as _, StreamExt as _};
        use tokio_tungstenite::tungstenite::Message;
        let mut fixture = Fixture::new();
        let wall = real_wall();
        let valid = fixture.issue_token(wall);
        let server = fixture.start_at(wall).await;
        let addr = server.local_addr().unwrap();
        let sessions = Arc::clone(&server.sessions);
        let (shutdown, signal) = oneshot::channel();
        let task = tokio::spawn(server.serve_until(async move {
            let _ = signal.await;
        }));
        let auth = [("authorization", format!("Bearer {valid}"))];
        let invite = |generation: Uuid, nonce: Uuid, byte: u8, ttl: u64| {
            json!({"type":"register_invite","generation":generation,"nonce":nonce,
                "secret":format!("{byte:02x}").repeat(32),"ttl_secs":ttl})
            .to_string()
        };

        let mut socket = open_host(&fixture, addr, &auth).await.unwrap();
        let registered = next_json(&mut socket).await;
        let generation: Uuid = serde_json::from_value(registered["generation"].clone()).unwrap();
        let mut exchange = async |text: String| {
            bounded(socket.send(Message::text(text))).await.unwrap();
            next_json(&mut socket).await
        };
        let nonce = Uuid::new_v4();
        assert_eq!(
            exchange(invite(generation, nonce, 1, 300)).await,
            json!({"type":"invite_registered","generation":generation,"nonce":nonce})
        );
        // Recoverable rejections answer the same nonce and keep the registration.
        for (byte, ttl, reason) in [
            (1, 300, "already_registered"),
            (2, 0, "invalid_ttl"),
            (2, 301, "invalid_ttl"),
        ] {
            let nonce = Uuid::new_v4();
            assert_eq!(
                exchange(invite(generation, nonce, byte, ttl)).await,
                json!({"type":"invite_rejected","generation":generation,"nonce":nonce,
                    "reason":reason})
            );
        }
        for byte in 2..=8 {
            assert_eq!(
                exchange(invite(generation, Uuid::new_v4(), byte, 60)).await["type"],
                "invite_registered"
            );
        }
        assert_eq!(
            exchange(invite(generation, Uuid::new_v4(), 9, 60)).await["reason"],
            "host_capacity"
        );
        let nonce = Uuid::new_v4();
        let renewed =
            exchange(json!({"type":"renew","generation":generation,"nonce":nonce}).to_string())
                .await;
        assert_eq!(
            (&renewed["type"], &renewed["nonce"]),
            (&json!("renewed"), &json!(nonce))
        );
        assert_eq!(live(&sessions), 1);
        bounded(socket.close(None)).await.unwrap();
        wait_until_closed(&sessions).await;

        // A foreign generation or an unborrowable (escaped) secret closes it.
        let foreign = |_: Uuid| invite(Uuid::new_v4(), Uuid::new_v4(), 0x10, 60);
        let escaped = |generation: Uuid| {
            invite(generation, Uuid::new_v4(), 0xab, 60).replacen(
                "\"secret\":\"ab",
                "\"secret\":\"\\u0061b",
                1,
            )
        };
        let cases: [&dyn Fn(Uuid) -> String; 2] = [&foreign, &escaped];
        for case in cases {
            let mut socket = open_host(&fixture, addr, &auth).await.unwrap();
            let registered = next_json(&mut socket).await;
            let generation: Uuid =
                serde_json::from_value(registered["generation"].clone()).unwrap();
            assert_eq!(live(&sessions), 1);
            bounded(socket.send(Message::text(case(generation))))
                .await
                .unwrap();
            assert!(matches!(
                bounded(socket.next()).await,
                None | Some(Err(_)) | Some(Ok(Message::Close(_)))
            ));
            wait_until_closed(&sessions).await;
        }

        shutdown.send(()).unwrap();
        bounded(task).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn shutdown_closes_open_host_registrations_and_releases_the_registry() {
        use futures_util::StreamExt as _;
        let mut fixture = Fixture::new();
        let wall = real_wall();
        let valid = fixture.issue_token(wall);
        let server = fixture.start_at(wall).await;
        let addr = server.local_addr().unwrap();
        let sessions = Arc::clone(&server.sessions);
        let (shutdown, signal) = oneshot::channel();
        let task = tokio::spawn(server.serve_until(async move {
            let _ = signal.await;
        }));
        let mut socket = open_host(
            &fixture,
            addr,
            &[("authorization", format!("Bearer {valid}"))],
        )
        .await
        .unwrap();
        assert_eq!(next_json(&mut socket).await["type"], "registered");
        shutdown.send(()).unwrap();
        bounded(task).await.unwrap().unwrap();
        assert_eq!(live(&sessions), 0);
        assert!(matches!(
            bounded(socket.next()).await,
            None | Some(Err(_)) | Some(Ok(tokio_tungstenite::tungstenite::Message::Close(_)))
        ));
        drop(sessions);
        drop(CoordinatorStore::open(&fixture.directory, real_wall()).unwrap());
    }

    #[tokio::test]
    async fn host_client_registers_through_its_authority_and_disables_on_every_exit() {
        use std::sync::RwLock;
        use tokio::sync::watch;
        let mut fixture = Fixture::new();
        let wall = real_wall();
        let (credential, binding) = fixture.issue_credential(wall);
        let (unknown, unknown_binding) = Fixture::new().issue_credential(wall);
        let server = fixture.start_at(wall).await;
        let addr = server.local_addr().unwrap();
        let sessions = Arc::clone(&server.sessions);
        let (shutdown, signal) = oneshot::channel();
        let task = tokio::spawn(server.serve_until(async move {
            let _ = signal.await;
        }));
        let devices = fixture.home.join("devices.json");
        let authority = |binding: &HostBinding| {
            Arc::new(RwLock::new(
                MobileAuthorization::load_bound(&devices, binding).unwrap(),
            ))
        };
        let credential = Arc::new(credential);
        let spawn = |authority: Arc<RwLock<MobileAuthorization>>,
                     credential: Arc<LoadedHostCredential>,
                     stopping: watch::Receiver<bool>| {
            let tls = fixture.client_config();
            tokio::spawn(async move {
                let tcp = TcpStream::connect(addr).await.unwrap();
                run_registration(
                    authority,
                    &credential,
                    tls,
                    tcp,
                    stopping,
                    tokio::sync::mpsc::channel(1).1,
                    tokio::sync::mpsc::channel(1).1,
                    tokio::sync::mpsc::channel(1).0,
                )
                .await
            })
        };
        let enabled = |authority: &Arc<RwLock<MobileAuthorization>>| {
            let authority = Arc::clone(authority);
            bounded(async move {
                while !authority.read().unwrap().is_enabled() {
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
            })
        };

        // A credential this coordinator never issued gets no lease.
        let (_stop, stopping) = watch::channel(false);
        let foreign = authority(&unknown_binding);
        let result = bounded(spawn(Arc::clone(&foreign), Arc::new(unknown), stopping))
            .await
            .unwrap();
        assert!(
            matches!(result, Err(RegistrationClientError::Rejected(401))),
            "{result:?}"
        );
        assert!(!foreign.read().unwrap().is_enabled());
        assert_eq!(live(&sessions), 0);

        // A coordinator outside the caller's trust roots never sees the bearer.
        let (_stop, stopping) = watch::channel(false);
        let untrusted = authority(&binding);
        let result = bounded({
            let authority = Arc::clone(&untrusted);
            let credential = Arc::clone(&credential);
            let tls = Arc::new(
                rustls::ClientConfig::builder_with_provider(Arc::new(
                    rustls::crypto::ring::default_provider(),
                ))
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_root_certificates(rustls::RootCertStore::empty())
                .with_no_client_auth(),
            );
            tokio::spawn(async move {
                let tcp = TcpStream::connect(addr).await.unwrap();
                run_registration(
                    authority,
                    &credential,
                    tls,
                    tcp,
                    stopping,
                    tokio::sync::mpsc::channel(1).1,
                    tokio::sync::mpsc::channel(1).1,
                    tokio::sync::mpsc::channel(1).0,
                )
                .await
            })
        })
        .await
        .unwrap();
        assert!(
            matches!(result, Err(RegistrationClientError::Connect)),
            "{result:?}"
        );
        assert!(!untrusted.read().unwrap().is_enabled());
        assert_eq!(live(&sessions), 0);

        // Registration plus the first renewal round trip enables the Host;
        // an explicit PC stop disables it and logically closes the registration.
        let (stop, stopping) = watch::channel(false);
        let host = authority(&binding);
        let client = spawn(Arc::clone(&host), Arc::clone(&credential), stopping);
        enabled(&host).await;
        assert_eq!(live(&sessions), 1);
        stop.send(true).unwrap();
        assert!(matches!(bounded(client).await.unwrap(), Ok(())));
        assert!(!host.read().unwrap().is_enabled());
        wait_until_closed(&sessions).await;

        // Losing the coordinator also disables the Host with an error.
        let (_stop, stopping) = watch::channel(false);
        let host = authority(&binding);
        let client = spawn(Arc::clone(&host), credential, stopping);
        enabled(&host).await;
        shutdown.send(()).unwrap();
        bounded(task).await.unwrap().unwrap();
        let result = bounded(client).await.unwrap();
        assert!(
            matches!(result, Err(RegistrationClientError::Closed)),
            "{result:?}"
        );
        assert!(!host.read().unwrap().is_enabled());
    }

    #[tokio::test]
    async fn host_client_registers_invites_over_its_live_registration() {
        use crate::mobile_host::registration_client::{
            ConnectionEvent, InviteOutcome, InviteRejection, InviteRequest, OutboundSignal,
        };
        use crate::mobile_host::signal::{BrowserSignal, HostSignal};
        use std::sync::RwLock;
        use tokio::sync::{mpsc, watch};
        let mut fixture = Fixture::new();
        let wall = real_wall();
        let (credential, binding) = fixture.issue_credential(wall);
        let server = fixture.start_at(wall).await;
        let addr = server.local_addr().unwrap();
        let sessions = Arc::clone(&server.sessions);
        let (shutdown, signal) = oneshot::channel();
        let task = tokio::spawn(server.serve_until(async move {
            let _ = signal.await;
        }));
        let host = Arc::new(RwLock::new(
            MobileAuthorization::load_bound(&fixture.home.join("devices.json"), &binding).unwrap(),
        ));
        let (stop, stopping) = watch::channel(false);
        let (invites, requests) = mpsc::channel(1);
        let (signals, outbound) = mpsc::channel(1);
        let (events, mut connections) = mpsc::channel(32);
        let client = {
            let host = Arc::clone(&host);
            let tls = fixture.client_config();
            tokio::spawn(async move {
                let tcp = TcpStream::connect(addr).await.unwrap();
                run_registration(
                    host,
                    &credential,
                    tls,
                    tcp,
                    stopping,
                    requests,
                    outbound,
                    events,
                )
                .await
            })
        };
        let invite = |byte: u8, ttl_secs: u64| {
            let (reply, outcome) = oneshot::channel();
            let request = InviteRequest {
                secret: zeroize::Zeroizing::new([byte; 32]),
                ttl_secs,
                reply,
            };
            (request, outcome)
        };
        let register = |byte: u8, ttl_secs: u64| {
            let (request, outcome) = invite(byte, ttl_secs);
            let invites = invites.clone();
            bounded(async move {
                invites.send(request).await.ok().unwrap();
                outcome.await
            })
        };

        assert_eq!(register(4, 300).await, Ok(InviteOutcome::Registered));
        assert_eq!(register(1, 300).await, Ok(InviteOutcome::Registered));
        assert_eq!(
            register(1, 300).await,
            Ok(InviteOutcome::Rejected(InviteRejection::AlreadyRegistered))
        );
        assert_eq!(
            register(2, 0).await,
            Ok(InviteOutcome::Rejected(InviteRejection::InvalidTtl))
        );
        assert!(host.read().unwrap().is_enabled());
        assert_eq!(live(&sessions), 1);

        // A browser claim and its close reach the Host as connection events,
        // and the registration stays live.
        {
            use futures_util::SinkExt as _;
            use tokio_tungstenite::tungstenite::Message;
            let origin = [("origin", "https://coordinator.example".to_string())];
            let mut browser = open_path(&fixture, addr, BROWSER_CLAIM_PATH, &origin)
                .await
                .unwrap();
            let issued = issued_invite(&host, &invites).await;
            let claim =
                json!({"type":"claim_invite","secret":hex::encode(issued.secret.as_slice())})
                    .to_string();
            bounded(browser.send(Message::text(claim))).await.unwrap();
            assert_eq!(next_json(&mut browser).await, json!({"type":"claimed"}));
            let ConnectionEvent::Claimed {
                connection_id,
                invite: claimed,
            } = bounded(connections.recv()).await.unwrap()
            else {
                panic!("the first connection event must be the claim");
            };
            // The Host learns which of its pending invites was claimed.
            assert_eq!(claimed, issued.invite_id);
            assert_ne!(claimed, invite(4, 300).0.invite_id());
            let offer = json!({"type":"offer","sdp":"v=0"}).to_string();
            let offer = json!({"type":"signal","payload":offer}).to_string();
            bounded(browser.send(Message::text(offer))).await.unwrap();
            assert_eq!(
                bounded(connections.recv()).await,
                Some(ConnectionEvent::Signal {
                    connection_id,
                    signal: BrowserSignal::Offer {
                        sdp: "v=0".to_string()
                    }
                })
            );
            // The Host's answer reaches this browser on the fixed wire.
            let answer = OutboundSignal {
                connection_id,
                signal: HostSignal::Answer {
                    sdp: "v=0".to_string(),
                },
            };
            bounded(signals.send(answer)).await.ok().unwrap();
            let relayed = next_json(&mut browser).await;
            assert_eq!(relayed["type"], json!("signal"));
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(relayed["payload"].as_str().unwrap())
                    .unwrap(),
                json!({"type":"answer","sdp":"v=0"})
            );
            // The claimed browser pairs on the same wire: its request and proof
            // reach the Host decoded, and the Host's challenge reaches it.
            let b64 = |bytes: &[u8]| {
                use base64::Engine as _;
                base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
            };
            let request = json!({"type":"pair_request","name":"Phone",
                                 "public_key":b64(&[4; 65]),"project":PROJECT})
            .to_string();
            let request = json!({"type":"signal","payload":request}).to_string();
            bounded(browser.send(Message::text(request))).await.unwrap();
            assert_eq!(
                bounded(connections.recv()).await,
                Some(ConnectionEvent::Signal {
                    connection_id,
                    signal: BrowserSignal::PairRequest {
                        name: "Phone".to_string(),
                        public_key: vec![4; 65],
                        project: PROJECT.to_string(),
                    }
                })
            );
            let challenge = OutboundSignal {
                connection_id,
                signal: HostSignal::PairChallenge {
                    request_id: "r1".to_string(),
                    signing_payload: "[]".to_string(),
                },
            };
            bounded(signals.send(challenge)).await.ok().unwrap();
            let relayed = next_json(&mut browser).await;
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(relayed["payload"].as_str().unwrap())
                    .unwrap(),
                json!({"type":"pair_challenge","request_id":"r1","signing_payload":"[]"})
            );
            let proof = json!({"type":"pair_proof","request_id":"r1","signature":b64(&[7; 64])})
                .to_string();
            let proof = json!({"type":"signal","payload":proof}).to_string();
            bounded(browser.send(Message::text(proof))).await.unwrap();
            assert_eq!(
                bounded(connections.recv()).await,
                Some(ConnectionEvent::Signal {
                    connection_id,
                    signal: BrowserSignal::PairProof {
                        request_id: "r1".to_string(),
                        signature: vec![7; 64],
                    }
                })
            );
            bounded(browser.close(None)).await.unwrap();
            assert_eq!(
                bounded(connections.recv()).await,
                Some(ConnectionEvent::Closed { connection_id })
            );
        }
        assert!(host.read().unwrap().is_enabled());
        assert_eq!(live(&sessions), 1);

        // A browser signal outside the Host wire is never reported: its
        // connection is closed and the registration stays live.
        {
            use futures_util::{SinkExt as _, StreamExt as _};
            use tokio_tungstenite::tungstenite::Message;
            let issued = issued_invite(&host, &invites).await;
            let origin = [("origin", "https://coordinator.example".to_string())];
            let mut browser = open_path(&fixture, addr, BROWSER_CLAIM_PATH, &origin)
                .await
                .unwrap();
            let claim =
                json!({"type":"claim_invite","secret":hex::encode(issued.secret.as_slice())})
                    .to_string();
            bounded(browser.send(Message::text(claim))).await.unwrap();
            assert_eq!(next_json(&mut browser).await, json!({"type":"claimed"}));
            let ConnectionEvent::Claimed { connection_id, .. } =
                bounded(connections.recv()).await.unwrap()
            else {
                panic!("the first connection event must be the claim");
            };
            let snapshot = json!({"type":"signal","payload":r#"{"type":"snapshot"}"#}).to_string();
            bounded(browser.send(Message::text(snapshot)))
                .await
                .unwrap();
            assert!(matches!(
                bounded(browser.next()).await,
                None | Some(Err(_)) | Some(Ok(Message::Close(_)))
            ));
            assert_eq!(
                bounded(connections.recv()).await,
                Some(ConnectionEvent::Closed { connection_id })
            );
        }
        assert!(host.read().unwrap().is_enabled());
        assert_eq!(live(&sessions), 1);

        // A Host signal too large for the coordinator's message bound closes
        // only its connection; the registration stays live.
        {
            use futures_util::{SinkExt as _, StreamExt as _};
            use tokio_tungstenite::tungstenite::Message;
            let issued = issued_invite(&host, &invites).await;
            let origin = [("origin", "https://coordinator.example".to_string())];
            let mut browser = open_path(&fixture, addr, BROWSER_CLAIM_PATH, &origin)
                .await
                .unwrap();
            let claim =
                json!({"type":"claim_invite","secret":hex::encode(issued.secret.as_slice())})
                    .to_string();
            bounded(browser.send(Message::text(claim))).await.unwrap();
            assert_eq!(next_json(&mut browser).await, json!({"type":"claimed"}));
            let ConnectionEvent::Claimed { connection_id, .. } =
                bounded(connections.recv()).await.unwrap()
            else {
                panic!("the first connection event must be the claim");
            };
            let oversized = OutboundSignal {
                connection_id,
                signal: HostSignal::Answer {
                    sdp: "x".repeat(64 * 1024),
                },
            };
            bounded(signals.send(oversized)).await.ok().unwrap();
            assert!(matches!(
                bounded(browser.next()).await,
                None | Some(Err(_)) | Some(Ok(Message::Close(_)))
            ));
            assert_eq!(
                bounded(connections.recv()).await,
                Some(ConnectionEvent::Closed { connection_id })
            );
        }
        assert!(host.read().unwrap().is_enabled());
        assert_eq!(live(&sessions), 1);

        // A Host signal outside the Host wire (an answer before the browser's
        // offer) is never sent: its connection is closed and the registration
        // stays live.
        {
            use futures_util::{SinkExt as _, StreamExt as _};
            use tokio_tungstenite::tungstenite::Message;
            let issued = issued_invite(&host, &invites).await;
            let origin = [("origin", "https://coordinator.example".to_string())];
            let mut browser = open_path(&fixture, addr, BROWSER_CLAIM_PATH, &origin)
                .await
                .unwrap();
            let claim =
                json!({"type":"claim_invite","secret":hex::encode(issued.secret.as_slice())})
                    .to_string();
            bounded(browser.send(Message::text(claim))).await.unwrap();
            assert_eq!(next_json(&mut browser).await, json!({"type":"claimed"}));
            let ConnectionEvent::Claimed { connection_id, .. } =
                bounded(connections.recv()).await.unwrap()
            else {
                panic!("the first connection event must be the claim");
            };
            let early = OutboundSignal {
                connection_id,
                signal: HostSignal::Answer {
                    sdp: "v=0".to_string(),
                },
            };
            bounded(signals.send(early)).await.ok().unwrap();
            assert!(matches!(
                bounded(browser.next()).await,
                None | Some(Err(_)) | Some(Ok(Message::Close(_)))
            ));
            assert_eq!(
                bounded(connections.recv()).await,
                Some(ConnectionEvent::Closed { connection_id })
            );
        }
        assert!(host.read().unwrap().is_enabled());
        assert_eq!(live(&sessions), 1);

        // Ending the invite and signal inputs does not end the registration: the client
        // keeps renewing past the next lease poll.
        drop(invites);
        drop(signals);
        tokio::time::sleep(std::time::Duration::from_millis(1_500)).await;
        assert!(host.read().unwrap().is_enabled());
        assert_eq!(live(&sessions), 1);
        stop.send(true).unwrap();
        assert!(matches!(bounded(client).await.unwrap(), Ok(())));
        assert!(!host.read().unwrap().is_enabled());
        wait_until_closed(&sessions).await;

        shutdown.send(()).unwrap();
        bounded(task).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn host_client_admits_only_claims_of_invites_its_host_issued() {
        use crate::mobile_connection::AuthorizationError;
        use crate::mobile_host::registration_client::{
            ConnectionEvent, InviteOutcome, InviteRequest,
        };
        use futures_util::{SinkExt as _, StreamExt as _};
        use std::sync::RwLock;
        use tokio::sync::{mpsc, watch};
        use tokio_tungstenite::tungstenite::Message;
        let mut fixture = Fixture::new();
        let wall = real_wall();
        let (credential, binding) = fixture.issue_credential(wall);
        let server = fixture.start_at(wall).await;
        let addr = server.local_addr().unwrap();
        let sessions = Arc::clone(&server.sessions);
        let (shutdown, signal) = oneshot::channel();
        let task = tokio::spawn(server.serve_until(async move {
            let _ = signal.await;
        }));
        let host = Arc::new(RwLock::new(
            MobileAuthorization::load_bound(&fixture.home.join("devices.json"), &binding).unwrap(),
        ));
        let (stop, stopping) = watch::channel(false);
        let (invites, requests) = mpsc::channel(1);
        let (events, mut connections) = mpsc::channel(32);
        let client = {
            let host = Arc::clone(&host);
            let tls = fixture.client_config();
            tokio::spawn(async move {
                let tcp = TcpStream::connect(addr).await.unwrap();
                run_registration(
                    host,
                    &credential,
                    tls,
                    tcp,
                    stopping,
                    requests,
                    mpsc::channel(1).1,
                    events,
                )
                .await
            })
        };
        let origin = [("origin", "https://coordinator.example".to_string())];

        // An invite the coordinator admitted but this Host never issued: its
        // claim is closed and never reaches the caller as a claim.
        let issued = issued_invite(&host, &invites).await;
        let (reply, outcome) = oneshot::channel();
        let foreign = InviteRequest {
            secret: zeroize::Zeroizing::new([9; 32]),
            ttl_secs: 300,
            reply,
        };
        bounded(invites.send(foreign)).await.ok().unwrap();
        assert_eq!(bounded(outcome).await, Ok(InviteOutcome::Registered));
        let mut stranger = open_path(&fixture, addr, BROWSER_CLAIM_PATH, &origin)
            .await
            .unwrap();
        let claim = json!({"type":"claim_invite","secret":"09".repeat(32)}).to_string();
        bounded(stranger.send(Message::text(claim))).await.unwrap();
        assert_eq!(next_json(&mut stranger).await, json!({"type":"claimed"}));
        assert!(matches!(
            bounded(stranger.next()).await,
            None | Some(Err(_)) | Some(Ok(Message::Close(_)))
        ));
        let event = bounded(connections.recv()).await.unwrap();
        assert!(matches!(event, ConnectionEvent::Closed { .. }), "{event:?}");

        // The Host's own invite is claimed once, bound to that connection.
        let mut browser = open_path(&fixture, addr, BROWSER_CLAIM_PATH, &origin)
            .await
            .unwrap();
        let claim = json!({"type":"claim_invite","secret":hex::encode(issued.secret.as_slice())})
            .to_string();
        bounded(browser.send(Message::text(claim))).await.unwrap();
        assert_eq!(next_json(&mut browser).await, json!({"type":"claimed"}));
        let ConnectionEvent::Claimed { invite, .. } = bounded(connections.recv()).await.unwrap()
        else {
            panic!("the Host's own invite must be reported claimed");
        };
        assert_eq!(invite, issued.invite_id);
        assert_eq!(
            host.write()
                .unwrap()
                .claim_invite(issued.invite_id, Uuid::new_v4(), real_wall()),
            Err(AuthorizationError::WrongPeer)
        );
        assert!(host.read().unwrap().is_enabled());
        assert_eq!(live(&sessions), 1);

        stop.send(true).unwrap();
        assert!(matches!(bounded(client).await.unwrap(), Ok(())));
        wait_until_closed(&sessions).await;
        shutdown.send(()).unwrap();
        bounded(task).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn browser_claims_a_registered_invite_once_and_closes_with_its_host() {
        use futures_util::SinkExt as _;
        use tokio_tungstenite::tungstenite::Message;
        let mut fixture = Fixture::new();
        let wall = real_wall();
        let valid = fixture.issue_token(wall);
        let server = fixture.start_at(wall).await;
        let addr = server.local_addr().unwrap();
        let sessions = Arc::clone(&server.sessions);
        let (shutdown, signal) = oneshot::channel();
        let task = tokio::spawn(server.serve_until(async move {
            let _ = signal.await;
        }));
        let auth = [("authorization", format!("Bearer {valid}"))];
        let origin = [("origin", "https://coordinator.example".to_string())];
        let secret = |byte: u8| format!("{byte:02x}").repeat(32);
        let claim = |byte: u8| json!({"type":"claim_invite","secret":secret(byte)}).to_string();
        async fn closed(socket: &mut HostSocket) -> bool {
            use futures_util::StreamExt as _;
            use tokio_tungstenite::tungstenite::Message;
            matches!(
                bounded(socket.next()).await,
                None | Some(Err(_)) | Some(Ok(Message::Close(_)))
            )
        }

        let mut host = open_host(&fixture, addr, &auth).await.unwrap();
        let registered = next_json(&mut host).await;
        let generation: Uuid = serde_json::from_value(registered["generation"].clone()).unwrap();
        for byte in [0x21, 0x22] {
            bounded(
                host.send(Message::text(
                    json!({"type":"register_invite","generation":generation,
                    "nonce":Uuid::new_v4(),"secret":secret(byte),"ttl_secs":300})
                    .to_string(),
                )),
            )
            .await
            .unwrap();
            assert_eq!(next_json(&mut host).await["type"], "invite_registered");
        }

        // A browser must present exactly the configured Origin.
        assert_eq!(
            open_path(&fixture, addr, BROWSER_CLAIM_PATH, &[])
                .await
                .err(),
            Some(403)
        );
        let foreign = [("origin", "https://evil.example".to_string())];
        assert_eq!(
            open_path(&fixture, addr, BROWSER_CLAIM_PATH, &foreign)
                .await
                .err(),
            Some(403)
        );

        let mut first = open_path(&fixture, addr, BROWSER_CLAIM_PATH, &origin)
            .await
            .unwrap();
        bounded(first.send(Message::text(claim(0x21))))
            .await
            .unwrap();
        assert_eq!(next_json(&mut first).await, json!({"type":"claimed"}));
        // The claim is announced only to its own Host registration.
        let claimed = next_json(&mut host).await;
        assert_eq!(claimed["type"], "connection_claimed");
        assert_eq!(claimed["generation"], json!(generation));
        // It names the claimed invite by the registry's digest of its secret.
        let digest: [u8; 32] = <sha2::Sha256 as sha2::Digest>::digest([0x21u8; 32]).into();
        assert_eq!(claimed["invite"], json!(hex::encode(digest)));
        let connection: Uuid = serde_json::from_value(claimed["connection_id"].clone()).unwrap();

        // A consumed or unknown secret is refused without saying why.
        for byte in [0x21, 0x99] {
            let mut socket = open_path(&fixture, addr, BROWSER_CLAIM_PATH, &origin)
                .await
                .unwrap();
            bounded(socket.send(Message::text(claim(byte))))
                .await
                .unwrap();
            assert_eq!(
                next_json(&mut socket).await,
                json!({"type":"claim_rejected"})
            );
            assert!(closed(&mut socket).await);
        }
        // A malformed or escaped claim closes without a reply.
        let escaped = claim(0x22).replacen("\"secret\":\"22", "\"secret\":\"\\u00322", 1);
        for text in [escaped, json!({"type":"renew"}).to_string()] {
            let mut socket = open_path(&fixture, addr, BROWSER_CLAIM_PATH, &origin)
                .await
                .unwrap();
            bounded(socket.send(Message::text(text))).await.unwrap();
            assert!(closed(&mut socket).await);
        }

        // Closing the claimed browser leaves a replay fence for its secret.
        bounded(first.close(None)).await.unwrap();
        // Rejected claims announced nothing; the next Host message is the close.
        assert_eq!(
            next_json(&mut host).await,
            json!({"type":"connection_closed","generation":generation,"connection_id":connection})
        );
        let mut socket = open_path(&fixture, addr, BROWSER_CLAIM_PATH, &origin)
            .await
            .unwrap();
        bounded(socket.send(Message::text(claim(0x21))))
            .await
            .unwrap();
        assert_eq!(
            next_json(&mut socket).await,
            json!({"type":"claim_rejected"})
        );
        bounded(
            host.send(Message::text(
                json!({"type":"register_invite","generation":generation,
                "nonce":Uuid::new_v4(),"secret":secret(0x21),"ttl_secs":300})
                .to_string(),
            )),
        )
        .await
        .unwrap();
        assert_eq!(next_json(&mut host).await["reason"], "already_registered");

        // A claimed browser ends with its Host registration.
        let mut second = open_path(&fixture, addr, BROWSER_CLAIM_PATH, &origin)
            .await
            .unwrap();
        bounded(second.send(Message::text(claim(0x22))))
            .await
            .unwrap();
        assert_eq!(next_json(&mut second).await, json!({"type":"claimed"}));
        let claimed = next_json(&mut host).await;
        assert_eq!(claimed["type"], "connection_claimed");
        assert_ne!(claimed["connection_id"], json!(connection));
        bounded(host.close(None)).await.unwrap();
        wait_until_closed(&sessions).await;
        assert!(closed(&mut second).await);

        shutdown.send(()).unwrap();
        bounded(task).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn claimed_browsers_and_their_host_relay_signals_only_to_each_other() {
        use futures_util::SinkExt as _;
        use tokio_tungstenite::tungstenite::Message;
        let mut fixture = Fixture::new();
        let wall = real_wall();
        let valid = fixture.issue_token(wall);
        let server = fixture.start_at(wall).await;
        let addr = server.local_addr().unwrap();
        let sessions = Arc::clone(&server.sessions);
        let (shutdown, signal) = oneshot::channel();
        let task = tokio::spawn(server.serve_until(async move {
            let _ = signal.await;
        }));
        let auth = [("authorization", format!("Bearer {valid}"))];
        let origin = [("origin", "https://coordinator.example".to_string())];
        let secret = |byte: u8| format!("{byte:02x}").repeat(32);
        async fn closed(socket: &mut HostSocket) -> bool {
            use futures_util::StreamExt as _;
            matches!(
                bounded(socket.next()).await,
                None | Some(Err(_)) | Some(Ok(Message::Close(_)))
            )
        }

        let mut host = open_host(&fixture, addr, &auth).await.unwrap();
        let generation: Uuid =
            serde_json::from_value(next_json(&mut host).await["generation"].clone()).unwrap();
        // Claims a fresh invite and returns the browser with its connection ID.
        let mut next_byte = 0x40;
        let mut claim = async |host: &mut HostSocket| {
            next_byte += 1;
            bounded(
                host.send(Message::text(
                    json!({"type":"register_invite","generation":generation,
                    "nonce":Uuid::new_v4(),"secret":secret(next_byte),"ttl_secs":300})
                    .to_string(),
                )),
            )
            .await
            .unwrap();
            assert_eq!(next_json(host).await["type"], "invite_registered");
            let mut browser = open_path(&fixture, addr, BROWSER_CLAIM_PATH, &origin)
                .await
                .unwrap();
            let text = json!({"type":"claim_invite","secret":secret(next_byte)}).to_string();
            bounded(browser.send(Message::text(text))).await.unwrap();
            assert_eq!(next_json(&mut browser).await, json!({"type":"claimed"}));
            let claimed = next_json(host).await;
            assert_eq!(claimed["type"], "connection_claimed");
            let id: Uuid = serde_json::from_value(claimed["connection_id"].clone()).unwrap();
            (browser, id)
        };
        let (mut first, first_id) = claim(&mut host).await;
        let (mut second, second_id) = claim(&mut host).await;

        // A browser signal reaches its Host under the claimed connection ID.
        let offer = json!({"type":"signal","payload":"offer \"sdp\""}).to_string();
        bounded(first.send(Message::text(offer))).await.unwrap();
        assert_eq!(
            next_json(&mut host).await,
            json!({"type":"connection_signal","generation":generation,
                   "connection_id":first_id,"payload":"offer \"sdp\""})
        );
        // A Host signal reaches only the addressed browser; one for an unknown
        // connection is ignored and the registration stays live.
        for (connection_id, payload) in [(Uuid::new_v4(), "lost"), (second_id, "answer")] {
            bounded(
                host.send(Message::text(
                    json!({"type":"signal","generation":generation,
                    "connection_id":connection_id,"payload":payload})
                    .to_string(),
                )),
            )
            .await
            .unwrap();
        }
        assert_eq!(
            next_json(&mut second).await,
            json!({"type":"signal","payload":"answer"})
        );
        bounded(
            host.send(Message::text(
                json!({"type":"signal","generation":generation,
                "connection_id":first_id,"payload":"candidate"})
                .to_string(),
            )),
        )
        .await
        .unwrap();
        assert_eq!(
            next_json(&mut first).await,
            json!({"type":"signal","payload":"candidate"})
        );
        assert_eq!(live(&sessions), 1);

        // The Host closes one of its own claimed connections; one it does not
        // own is ignored.
        let (mut third, third_id) = claim(&mut host).await;
        for connection_id in [Uuid::new_v4(), third_id] {
            bounded(
                host.send(Message::text(
                    json!({"type":"close_connection","generation":generation,
                    "connection_id":connection_id})
                    .to_string(),
                )),
            )
            .await
            .unwrap();
        }
        assert!(closed(&mut third).await);
        assert_eq!(
            next_json(&mut host).await,
            json!({"type":"connection_closed","generation":generation,"connection_id":third_id})
        );

        // A signal whose relayed frame would exceed the message bound, or any
        // other message, closes that browser and its Host is told.
        let oversized = json!({"type":"signal","payload":"x".repeat(64 * 1024 - 40)}).to_string();
        assert!(oversized.len() <= 64 * 1024);
        for (mut browser, id, text) in [
            (first, first_id, oversized),
            (
                second,
                second_id,
                json!({"type":"claim_invite"}).to_string(),
            ),
        ] {
            bounded(browser.send(Message::text(text))).await.unwrap();
            assert!(closed(&mut browser).await);
            assert_eq!(
                next_json(&mut host).await,
                json!({"type":"connection_closed","generation":generation,"connection_id":id})
            );
        }
        assert_eq!(live(&sessions), 1);

        // A Host signal for another registration generation ends the Host.
        bounded(
            host.send(Message::text(
                json!({"type":"signal","generation":Uuid::new_v4(),
                "connection_id":first_id,"payload":"x"})
                .to_string(),
            )),
        )
        .await
        .unwrap();
        assert!(closed(&mut host).await);
        wait_until_closed(&sessions).await;

        shutdown.send(()).unwrap();
        bounded(task).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn a_browser_that_exceeds_its_signal_rate_is_closed_alone() {
        use futures_util::{SinkExt as _, StreamExt as _};
        use tokio_tungstenite::tungstenite::Message;
        let mut fixture = Fixture::with_device_rate(1, 2);
        let wall = real_wall();
        let valid = fixture.issue_token(wall);
        let server = fixture.start_at(wall).await;
        let addr = server.local_addr().unwrap();
        let sessions = Arc::clone(&server.sessions);
        let (shutdown, signal) = oneshot::channel();
        let task = tokio::spawn(server.serve_until(async move {
            let _ = signal.await;
        }));
        let auth = [("authorization", format!("Bearer {valid}"))];
        let origin = [("origin", "https://coordinator.example".to_string())];
        let mut host = open_host(&fixture, addr, &auth).await.unwrap();
        let generation: Uuid =
            serde_json::from_value(next_json(&mut host).await["generation"].clone()).unwrap();
        let claim = async |host: &mut HostSocket, byte: u8| {
            let secret = format!("{byte:02x}").repeat(32);
            bounded(
                host.send(Message::text(
                    json!({"type":"register_invite","generation":generation,
                    "nonce":Uuid::new_v4(),"secret":secret,"ttl_secs":300})
                    .to_string(),
                )),
            )
            .await
            .unwrap();
            assert_eq!(next_json(host).await["type"], "invite_registered");
            let mut browser = open_path(&fixture, addr, BROWSER_CLAIM_PATH, &origin)
                .await
                .unwrap();
            let text = json!({"type":"claim_invite","secret":secret}).to_string();
            bounded(browser.send(Message::text(text))).await.unwrap();
            assert_eq!(next_json(&mut browser).await, json!({"type":"claimed"}));
            let claimed = next_json(host).await;
            let id: Uuid = serde_json::from_value(claimed["connection_id"].clone()).unwrap();
            (browser, id)
        };
        let (mut flooding, flooding_id) = claim(&mut host, 0x51).await;
        let (mut quiet, quiet_id) = claim(&mut host, 0x52).await;

        // Within the burst, signals are relayed in order.
        for payload in ["0", "1"] {
            let text = json!({"type":"signal","payload":payload}).to_string();
            bounded(flooding.send(Message::text(text))).await.unwrap();
            assert_eq!(
                next_json(&mut host).await,
                json!({"type":"connection_signal","generation":generation,
                       "connection_id":flooding_id,"payload":payload})
            );
        }
        // Beyond it (ten more at one per second refill), the browser is told
        // and closed; the Host learns only of the close.
        for payload in 2..12 {
            let text = json!({"type":"signal","payload":payload.to_string()}).to_string();
            if bounded(flooding.send(Message::text(text))).await.is_err() {
                break;
            }
        }
        assert_eq!(
            next_json(&mut flooding).await,
            json!({"type":"rate_limited"})
        );
        assert!(matches!(
            bounded(flooding.next()).await,
            None | Some(Err(_)) | Some(Ok(Message::Close(_)))
        ));
        loop {
            let event = next_json(&mut host).await;
            if event["type"] == "connection_closed" {
                assert_eq!(event["connection_id"], json!(flooding_id));
                break;
            }
            assert_eq!(event["type"], "connection_signal");
        }
        // The registration and other connections are unaffected.
        assert_eq!(live(&sessions), 1);
        let text = json!({"type":"signal","payload":"still"}).to_string();
        bounded(quiet.send(Message::text(text))).await.unwrap();
        assert_eq!(
            next_json(&mut host).await,
            json!({"type":"connection_signal","generation":generation,
                   "connection_id":quiet_id,"payload":"still"})
        );

        drop(quiet);
        drop(host);
        wait_until_closed(&sessions).await;
        shutdown.send(()).unwrap();
        bounded(task).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn browser_opens_are_rate_limited_per_source_before_upgrading() {
        let mut fixture = Fixture::with_device_rate(1, 2);
        let wall = real_wall();
        let valid = fixture.issue_token(wall);
        let server = fixture.start_at(wall).await;
        let addr = server.local_addr().unwrap();
        let sessions = Arc::clone(&server.sessions);
        let (shutdown, signal) = oneshot::channel();
        let task = tokio::spawn(server.serve_until(async move {
            let _ = signal.await;
        }));
        let origin = [("origin", "https://coordinator.example".to_string())];

        // Claims and reconnects from one source share its burst.
        let claim = open_path(&fixture, addr, BROWSER_CLAIM_PATH, &origin).await;
        let reconnect = open_path(&fixture, addr, BROWSER_RECONNECT_PATH, &origin).await;
        assert!(claim.is_ok() && reconnect.is_ok());
        for path in [BROWSER_CLAIM_PATH, BROWSER_RECONNECT_PATH] {
            assert_eq!(
                open_path(&fixture, addr, path, &origin).await.err(),
                Some(429)
            );
        }
        // A Host registration is not a browser open.
        let auth = [("authorization", format!("Bearer {valid}"))];
        let mut host = open_host(&fixture, addr, &auth).await.unwrap();
        assert_eq!(next_json(&mut host).await["type"], "registered");

        // The budget refills at the configured rate.
        tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
        assert!(open_path(&fixture, addr, BROWSER_CLAIM_PATH, &origin)
            .await
            .is_ok());

        drop((claim, reconnect, host));
        wait_until_closed(&sessions).await;
        shutdown.send(()).unwrap();
        bounded(task).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn a_host_that_exceeds_its_message_rate_loses_its_registration() {
        use futures_util::{SinkExt as _, StreamExt as _};
        use tokio_tungstenite::tungstenite::Message;
        let mut fixture = Fixture::with_host_rate(1, 2);
        let wall = real_wall();
        let valid = fixture.issue_token(wall);
        let server = fixture.start_at(wall).await;
        let addr = server.local_addr().unwrap();
        let sessions = Arc::clone(&server.sessions);
        let (shutdown, signal) = oneshot::channel();
        let task = tokio::spawn(server.serve_until(async move {
            let _ = signal.await;
        }));
        let auth = [("authorization", format!("Bearer {valid}"))];
        let origin = [("origin", "https://coordinator.example".to_string())];
        let mut host = open_host(&fixture, addr, &auth).await.unwrap();
        let generation: Uuid =
            serde_json::from_value(next_json(&mut host).await["generation"].clone()).unwrap();

        // Within the burst, messages are served: an invite, then a renewal.
        let secret = "61".repeat(32);
        let text = json!({"type":"register_invite","generation":generation,
                          "nonce":Uuid::new_v4(),"secret":secret,"ttl_secs":300})
        .to_string();
        bounded(host.send(Message::text(text))).await.unwrap();
        assert_eq!(next_json(&mut host).await["type"], "invite_registered");
        let mut browser = open_path(&fixture, addr, BROWSER_CLAIM_PATH, &origin)
            .await
            .unwrap();
        let text = json!({"type":"claim_invite","secret":secret}).to_string();
        bounded(browser.send(Message::text(text))).await.unwrap();
        assert_eq!(next_json(&mut browser).await, json!({"type":"claimed"}));
        assert_eq!(next_json(&mut host).await["type"], "connection_claimed");
        let renew = || {
            Message::text(
                json!({"type":"renew","generation":generation,"nonce":Uuid::new_v4()}).to_string(),
            )
        };
        bounded(host.send(renew())).await.unwrap();
        assert_eq!(next_json(&mut host).await["type"], "renewed");

        // Beyond it (at one refill per second), the Host is told and its
        // registration is logically closed with its claimed browser.
        let limited = bounded(async {
            loop {
                host.send(renew()).await.unwrap();
                let reply = next_json(&mut host).await;
                if reply["type"] != "renewed" {
                    break reply;
                }
            }
        })
        .await;
        assert_eq!(
            limited,
            json!({"type":"rate_limited","generation":generation})
        );
        assert!(matches!(
            bounded(host.next()).await,
            None | Some(Err(_)) | Some(Ok(Message::Close(_)))
        ));
        wait_until_closed(&sessions).await;
        assert!(matches!(
            bounded(browser.next()).await,
            None | Some(Err(_)) | Some(Ok(Message::Close(_)))
        ));

        shutdown.send(()).unwrap();
        bounded(task).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn host_client_reports_a_rate_limited_registration_and_disables() {
        use crate::mobile_host::registration_client::{InviteOutcome, InviteRequest};
        use std::sync::RwLock;
        use tokio::sync::{mpsc, watch};
        let mut fixture = Fixture::with_host_rate(1, 2);
        let wall = real_wall();
        let (credential, binding) = fixture.issue_credential(wall);
        let server = fixture.start_at(wall).await;
        let addr = server.local_addr().unwrap();
        let sessions = Arc::clone(&server.sessions);
        let (shutdown, signal) = oneshot::channel();
        let task = tokio::spawn(server.serve_until(async move {
            let _ = signal.await;
        }));
        let host = Arc::new(RwLock::new(
            MobileAuthorization::load_bound(&fixture.home.join("devices.json"), &binding).unwrap(),
        ));
        let (_stop, stopping) = watch::channel(false);
        let (invites, requests) = mpsc::channel(1);
        let client = {
            let host = Arc::clone(&host);
            let tls = fixture.client_config();
            tokio::spawn(async move {
                let tcp = TcpStream::connect(addr).await.unwrap();
                run_registration(
                    host,
                    &credential,
                    tls,
                    tcp,
                    stopping,
                    requests,
                    mpsc::channel(1).1,
                    mpsc::channel(1).0,
                )
                .await
            })
        };
        // Invites go one at a time, each awaiting its answer, until the
        // coordinator answers one with `rate_limited` instead.
        let mut registered = 0;
        for byte in 1..=10u8 {
            let (reply, outcome) = oneshot::channel();
            let request = InviteRequest {
                secret: zeroize::Zeroizing::new([byte; 32]),
                ttl_secs: 300,
                reply,
            };
            if bounded(invites.send(request)).await.is_err() {
                break;
            }
            match bounded(outcome).await {
                Ok(InviteOutcome::Registered) => registered += 1,
                Ok(other) => panic!("{other:?}"),
                Err(_) => break,
            }
        }
        assert!((1..10).contains(&registered), "{registered}");
        let result = bounded(client).await.unwrap();
        assert!(
            matches!(result, Err(RegistrationClientError::RateLimited)),
            "{result:?}"
        );
        assert!(!host.read().unwrap().is_enabled());
        wait_until_closed(&sessions).await;

        shutdown.send(()).unwrap();
        bounded(task).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn host_client_paces_its_signals_to_the_announced_host_rate() {
        use crate::mobile_host::registration_client::{ConnectionEvent, OutboundSignal};
        use crate::mobile_host::signal::HostSignal;
        use futures_util::SinkExt as _;
        use std::sync::RwLock;
        use tokio::sync::{mpsc, watch};
        use tokio_tungstenite::tungstenite::Message;
        let mut fixture = Fixture::with_host_rate(2, 4);
        let wall = real_wall();
        let (credential, binding) = fixture.issue_credential(wall);
        let server = fixture.start_at(wall).await;
        let addr = server.local_addr().unwrap();
        let sessions = Arc::clone(&server.sessions);
        let (shutdown, signal) = oneshot::channel();
        let task = tokio::spawn(server.serve_until(async move {
            let _ = signal.await;
        }));
        let host = Arc::new(RwLock::new(
            MobileAuthorization::load_bound(&fixture.home.join("devices.json"), &binding).unwrap(),
        ));
        let (stop, stopping) = watch::channel(false);
        let (invites, requests) = mpsc::channel(1);
        let (signals, outbound) = mpsc::channel(8);
        let (events, mut connections) = mpsc::channel(32);
        let client = {
            let host = Arc::clone(&host);
            let tls = fixture.client_config();
            tokio::spawn(async move {
                let tcp = TcpStream::connect(addr).await.unwrap();
                run_registration(
                    host,
                    &credential,
                    tls,
                    tcp,
                    stopping,
                    requests,
                    outbound,
                    events,
                )
                .await
            })
        };
        let issued = issued_invite(&host, &invites).await;
        let origin = [("origin", "https://coordinator.example".to_string())];
        let mut browser = open_path(&fixture, addr, BROWSER_CLAIM_PATH, &origin)
            .await
            .unwrap();
        let claim = json!({"type":"claim_invite","secret":hex::encode(issued.secret.as_slice())})
            .to_string();
        bounded(browser.send(Message::text(claim))).await.unwrap();
        assert_eq!(next_json(&mut browser).await, json!({"type":"claimed"}));
        let Some(ConnectionEvent::Claimed { connection_id, .. }) =
            bounded(connections.recv()).await
        else {
            panic!("the first connection event must be the claim");
        };

        let offer = json!({"type":"offer","sdp":"v=0"}).to_string();
        let offer = json!({"type":"signal","payload":offer}).to_string();
        bounded(browser.send(Message::text(offer))).await.unwrap();
        assert!(matches!(
            bounded(connections.recv()).await,
            Some(ConnectionEvent::Signal { .. })
        ));

        // More signals at once than the coordinator's burst allows: the client
        // holds them to the announced rate instead of losing the registration.
        let wire = |index: usize| {
            if index == 0 {
                HostSignal::Answer {
                    sdp: "v=0".to_string(),
                }
            } else {
                HostSignal::Candidate {
                    candidate: format!("candidate-{index}"),
                    sdp_mid: None,
                    sdp_m_line_index: None,
                }
            }
        };
        for index in 0..6 {
            let signal = OutboundSignal {
                connection_id,
                signal: wire(index),
            };
            bounded(signals.send(signal)).await.ok().unwrap();
        }
        for index in 0..6 {
            let relayed = next_json(&mut browser).await;
            let expected = if index == 0 {
                json!({"type":"answer","sdp":"v=0"})
            } else {
                json!({"type":"candidate","candidate":format!("candidate-{index}")})
            };
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(relayed["payload"].as_str().unwrap())
                    .unwrap(),
                expected
            );
        }
        assert!(host.read().unwrap().is_enabled());
        assert_eq!(live(&sessions), 1);
        assert!(!client.is_finished());

        stop.send(true).unwrap();
        assert!(matches!(bounded(client).await.unwrap(), Ok(())));
        wait_until_closed(&sessions).await;
        shutdown.send(()).unwrap();
        bounded(task).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn host_client_closes_only_a_browser_that_outpaces_its_signal_share() {
        use crate::mobile_host::registration_client::ConnectionEvent;
        use crate::mobile_host::signal::BrowserSignal;
        use futures_util::SinkExt as _;
        use std::sync::RwLock;
        use tokio::sync::{mpsc, watch};
        use tokio_tungstenite::tungstenite::Message;
        let mut fixture = Fixture::new();
        let wall = real_wall();
        let (credential, binding) = fixture.issue_credential(wall);
        let server = fixture.start_at(wall).await;
        let addr = server.local_addr().unwrap();
        let sessions = Arc::clone(&server.sessions);
        let (shutdown, signal) = oneshot::channel();
        let task = tokio::spawn(server.serve_until(async move {
            let _ = signal.await;
        }));
        let host = Arc::new(RwLock::new(
            MobileAuthorization::load_bound(&fixture.home.join("devices.json"), &binding).unwrap(),
        ));
        let (stop, stopping) = watch::channel(false);
        let (invites, requests) = mpsc::channel(1);
        // Room for the claim plus one signal: the signal share is half.
        let (events, mut connections) = mpsc::channel(4);
        let client = {
            let host = Arc::clone(&host);
            let tls = fixture.client_config();
            tokio::spawn(async move {
                let tcp = TcpStream::connect(addr).await.unwrap();
                run_registration(
                    host,
                    &credential,
                    tls,
                    tcp,
                    stopping,
                    requests,
                    mpsc::channel(1).1,
                    events,
                )
                .await
            })
        };
        let issued = issued_invite(&host, &invites).await;

        let origin = [("origin", "https://coordinator.example".to_string())];
        let mut browser = open_path(&fixture, addr, BROWSER_CLAIM_PATH, &origin)
            .await
            .unwrap();
        let claim = json!({"type":"claim_invite","secret":hex::encode(issued.secret.as_slice())})
            .to_string();
        bounded(browser.send(Message::text(claim))).await.unwrap();
        assert_eq!(next_json(&mut browser).await, json!({"type":"claimed"}));
        // The caller does not drain: the claim and the first signal fill the
        // signal share, so the second signal closes this browser only.
        let offer = json!({"type":"offer","sdp":"v=0"}).to_string();
        let candidate = json!({"type":"candidate","candidate":"c"}).to_string();
        for payload in [&offer, &candidate] {
            let text = json!({"type":"signal","payload":payload}).to_string();
            bounded(browser.send(Message::text(text))).await.unwrap();
        }
        {
            use futures_util::StreamExt as _;
            assert!(matches!(
                bounded(browser.next()).await,
                None | Some(Err(_)) | Some(Ok(Message::Close(_)))
            ));
        }
        let connection_id = match bounded(connections.recv()).await.unwrap() {
            ConnectionEvent::Claimed { connection_id, .. } => connection_id,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            bounded(connections.recv()).await,
            Some(ConnectionEvent::Signal {
                connection_id,
                signal: BrowserSignal::Offer {
                    sdp: "v=0".to_string()
                }
            })
        );
        assert_eq!(
            bounded(connections.recv()).await,
            Some(ConnectionEvent::Closed { connection_id })
        );
        assert!(host.read().unwrap().is_enabled());
        assert_eq!(live(&sessions), 1);

        stop.send(true).unwrap();
        assert!(matches!(bounded(client).await.unwrap(), Ok(())));
        wait_until_closed(&sessions).await;
        shutdown.send(()).unwrap();
        bounded(task).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn approved_devices_reconnect_to_their_live_host_without_an_invite() {
        use crate::mobile_host::registration_client::ConnectionEvent;
        use base64::Engine as _;
        use futures_util::SinkExt as _;
        use std::sync::RwLock;
        use tokio::sync::{mpsc, watch};
        use tokio_tungstenite::tungstenite::Message;
        let mut fixture = Fixture::new();
        let wall = real_wall();
        let valid = fixture.issue_token(wall);
        let (credential, binding) = fixture.issue_credential(wall);
        let server = fixture.start_at(wall).await;
        let addr = server.local_addr().unwrap();
        let sessions = Arc::clone(&server.sessions);
        let (shutdown, signal) = oneshot::channel();
        let task = tokio::spawn(server.serve_until(async move {
            let _ = signal.await;
        }));
        let decoded: serde_json::Value = serde_json::from_slice(
            &base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(&valid)
                .unwrap(),
        )
        .unwrap();
        let host_id: Uuid = serde_json::from_value(decoded["host_id"].clone()).unwrap();
        let origin = [("origin", "https://coordinator.example".to_string())];
        let request = |host_id: Uuid, project: &str, device_id: Uuid| {
            json!({"type":"request_reconnect","host_id":host_id,"project":project,
                   "device_id":device_id})
            .to_string()
        };
        async fn closed(socket: &mut HostSocket) -> bool {
            use futures_util::StreamExt as _;
            matches!(
                bounded(socket.next()).await,
                None | Some(Err(_)) | Some(Ok(Message::Close(_)))
            )
        }
        let device = Uuid::new_v4();

        // No live registration: refused without a reason.
        let mut early = open_path(&fixture, addr, BROWSER_RECONNECT_PATH, &origin)
            .await
            .unwrap();
        bounded(early.send(Message::text(request(host_id, PROJECT, device))))
            .await
            .unwrap();
        assert_eq!(
            next_json(&mut early).await,
            json!({"type":"reconnect_rejected"})
        );
        assert!(closed(&mut early).await);
        assert_eq!(
            open_path(&fixture, addr, BROWSER_RECONNECT_PATH, &[])
                .await
                .err(),
            Some(403)
        );

        let auth = [("authorization", format!("Bearer {valid}"))];
        let mut host = open_host(&fixture, addr, &auth).await.unwrap();
        let generation: Uuid =
            serde_json::from_value(next_json(&mut host).await["generation"].clone()).unwrap();
        // A foreign Host or Project is refused and leaves the Host untouched.
        for text in [
            request(Uuid::new_v4(), PROJECT, device),
            request(host_id, "fedcba9876543210", device),
        ] {
            let mut browser = open_path(&fixture, addr, BROWSER_RECONNECT_PATH, &origin)
                .await
                .unwrap();
            bounded(browser.send(Message::text(text))).await.unwrap();
            assert_eq!(
                next_json(&mut browser).await,
                json!({"type":"reconnect_rejected"})
            );
        }
        assert_eq!(live(&sessions), 1);

        // The named live Host is told of the device's connection, and signals
        // and the close are relayed as for a claim.
        let mut browser = open_path(&fixture, addr, BROWSER_RECONNECT_PATH, &origin)
            .await
            .unwrap();
        bounded(browser.send(Message::text(request(host_id, PROJECT, device))))
            .await
            .unwrap();
        assert_eq!(
            next_json(&mut browser).await,
            json!({"type":"reconnect_routed"})
        );
        let routed = next_json(&mut host).await;
        assert_eq!(routed["type"], "connection_reconnect");
        assert_eq!(routed["generation"], json!(generation));
        assert_eq!(routed["device_id"], json!(device));
        let id: Uuid = serde_json::from_value(routed["connection_id"].clone()).unwrap();
        let offer = json!({"type":"signal","payload":"proof"}).to_string();
        bounded(browser.send(Message::text(offer))).await.unwrap();
        assert_eq!(
            next_json(&mut host).await,
            json!({"type":"connection_signal","generation":generation,
                   "connection_id":id,"payload":"proof"})
        );
        bounded(
            host.send(Message::text(
                json!({"type":"signal","generation":generation,
                "connection_id":id,"payload":"nonce"})
                .to_string(),
            )),
        )
        .await
        .unwrap();
        assert_eq!(
            next_json(&mut browser).await,
            json!({"type":"signal","payload":"nonce"})
        );
        bounded(browser.close(None)).await.unwrap();
        assert_eq!(
            next_json(&mut host).await,
            json!({"type":"connection_closed","generation":generation,"connection_id":id})
        );
        bounded(host.close(None)).await.unwrap();
        wait_until_closed(&sessions).await;

        // The Host client reports only an approved device's reconnect, bound
        // to that device, and stays registered.
        let (approved, approved_device) = approved_phone(&fixture, &binding, wall);
        let authority = Arc::new(RwLock::new(approved));
        let client_host = credential.identity().host_id;
        let (stop, stopping) = watch::channel(false);
        let (events, mut connections) = mpsc::channel(8);
        let (signals, outbound) = mpsc::channel(1);
        let client = {
            let authority = Arc::clone(&authority);
            let tls = fixture.client_config();
            tokio::spawn(async move {
                let tcp = TcpStream::connect(addr).await.unwrap();
                run_registration(
                    authority,
                    &credential,
                    tls,
                    tcp,
                    stopping,
                    mpsc::channel(1).1,
                    outbound,
                    events,
                )
                .await
            })
        };
        // The first renewal enables the Host; until then a reconnect is closed.
        bounded(async {
            while !authority.read().unwrap().is_enabled() {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        })
        .await;
        let mut browser = bounded(async {
            loop {
                let mut browser = open_path(&fixture, addr, BROWSER_RECONNECT_PATH, &origin)
                    .await
                    .unwrap();
                let text = request(client_host, PROJECT, device);
                bounded(browser.send(Message::text(text))).await.unwrap();
                if next_json(&mut browser).await["type"] == "reconnect_routed" {
                    break browser;
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        })
        .await;
        // A device this Host never approved: the connection is closed and
        // only its close is reported.
        assert!(closed(&mut browser).await);
        assert!(matches!(
            bounded(connections.recv()).await,
            Some(ConnectionEvent::Closed { .. })
        ));
        let mut browser = open_path(&fixture, addr, BROWSER_RECONNECT_PATH, &origin)
            .await
            .unwrap();
        let text = request(client_host, PROJECT, approved_device);
        bounded(browser.send(Message::text(text))).await.unwrap();
        assert_eq!(
            next_json(&mut browser).await,
            json!({"type":"reconnect_routed"})
        );
        let connection_id = match bounded(connections.recv()).await.unwrap() {
            ConnectionEvent::Reconnect {
                connection_id,
                device_id,
            } => {
                assert_eq!(device_id, approved_device);
                connection_id
            }
            other => panic!("{other:?}"),
        };
        let peer = crate::mobile_connection::PeerBinding::new(
            binding.clone(),
            connection_id,
            [1; 32],
            [2; 32],
        )
        .unwrap();
        assert!(authority
            .write()
            .unwrap()
            .challenge_peer_bound(
                &approved_device.to_string(),
                &ProjectKey::parse(PROJECT).unwrap(),
                &peer,
                real_wall(),
            )
            .is_ok());
        // A reconnected device proves its key on the same wire: the Host's
        // challenge reaches it and its proof reaches the Host decoded. It never
        // pairs: a pairing request then closes the connection unreported.
        {
            use crate::mobile_host::registration_client::OutboundSignal;
            use crate::mobile_host::signal::{BrowserSignal, HostSignal};
            let offer = json!({"type":"offer","sdp":"v=0"}).to_string();
            let offer = json!({"type":"signal","payload":offer}).to_string();
            bounded(browser.send(Message::text(offer))).await.unwrap();
            assert_eq!(
                bounded(connections.recv()).await,
                Some(ConnectionEvent::Signal {
                    connection_id,
                    signal: BrowserSignal::Offer {
                        sdp: "v=0".to_string()
                    }
                })
            );
            let answer = OutboundSignal {
                connection_id,
                signal: HostSignal::Answer {
                    sdp: "v=0".to_string(),
                },
            };
            bounded(signals.send(answer)).await.ok().unwrap();
            assert_eq!(next_json(&mut browser).await["type"], "signal");
            let challenge = OutboundSignal {
                connection_id,
                signal: HostSignal::AuthChallenge {
                    challenge_id: "c1".to_string(),
                    signing_payload: "[]".to_string(),
                },
            };
            bounded(signals.send(challenge)).await.ok().unwrap();
            let relayed = next_json(&mut browser).await;
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(relayed["payload"].as_str().unwrap())
                    .unwrap(),
                json!({"type":"auth_challenge","challenge_id":"c1","signing_payload":"[]"})
            );
            let b64 = |bytes: &[u8]| {
                use base64::Engine as _;
                base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
            };
            let proof = json!({"type":"auth_proof","challenge_id":"c1","signature":b64(&[7; 64])})
                .to_string();
            let proof = json!({"type":"signal","payload":proof}).to_string();
            bounded(browser.send(Message::text(proof))).await.unwrap();
            assert_eq!(
                bounded(connections.recv()).await,
                Some(ConnectionEvent::Signal {
                    connection_id,
                    signal: BrowserSignal::AuthProof {
                        challenge_id: "c1".to_string(),
                        signature: vec![7; 64],
                    }
                })
            );
            let public_key = b64(&[4; 65]);
            let request = json!({"type":"pair_request","name":"Phone",
                                 "public_key":public_key,"project":PROJECT})
            .to_string();
            let request = json!({"type":"signal","payload":request}).to_string();
            bounded(browser.send(Message::text(request))).await.unwrap();
        }
        assert!(closed(&mut browser).await);
        assert_eq!(
            bounded(connections.recv()).await,
            Some(ConnectionEvent::Closed { connection_id })
        );
        assert!(authority.read().unwrap().is_enabled());
        assert_eq!(live(&sessions), 1);

        stop.send(true).unwrap();
        assert!(matches!(bounded(client).await.unwrap(), Ok(())));
        wait_until_closed(&sessions).await;
        shutdown.send(()).unwrap();
        bounded(task).await.unwrap().unwrap();
    }

    fn approved_phone(
        fixture: &Fixture,
        binding: &HostBinding,
        wall: u64,
    ) -> (MobileAuthorization, Uuid) {
        let mut approved =
            MobileAuthorization::load_bound(&fixture.home.join("devices.json"), binding).unwrap();
        approved.enable();
        let key = {
            use ring::signature::{EcdsaKeyPair, ECDSA_P256_SHA256_FIXED_SIGNING};
            let rng = ring::rand::SystemRandom::new();
            let pkcs8 =
                EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng)
                .unwrap()
        };
        let pending = approved
            .request_pairing(
                "Phone",
                ring::signature::KeyPair::public_key(&key).as_ref(),
                ProjectKey::parse(PROJECT).unwrap(),
                wall,
            )
            .unwrap();
        let approved_device: Uuid = approved
            .approve(&pending.id, wall)
            .unwrap()
            .id()
            .parse()
            .unwrap();
        approved.disable();
        (approved, approved_device)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn registered_launcher_answers_an_approved_reconnect_and_disables_on_stop() {
        exercise_registered_revocation(false).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn registered_host_disables_on_unsafe_device_store_without_undoing_revocation() {
        exercise_registered_revocation(true).await;
    }

    async fn exercise_registered_revocation(break_lock: bool) {
        use crate::{
            agent_capability::AgentCapabilityRegistry,
            mobile_host::{credential::import_host_credential, MobileHost, MobileHostConfig},
            mobile_transport::{ConfiguredReconnect, MobileSessionLauncher},
            project_transport::{ClientHub, TransportState},
        };
        use futures_util::SinkExt as _;
        use tokio::sync::watch;
        use tokio_tungstenite::tungstenite::Message;

        let mut fixture = Fixture::new();
        let wall = real_wall();
        let (credential, binding) = fixture.issue_credential(wall);
        let host_id = credential.identity().host_id;
        let (approved, device_id) = approved_phone(&fixture, &binding, wall);
        let directory = fixture.home.join(".gwt/mobile/host");
        fs::create_dir(&directory).unwrap();
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o700)).unwrap();
        let project = ProjectKey::parse(PROJECT).unwrap();
        let source = fixture
            .directory
            .join(format!("host-{}.json", credential.identity().credential_id));
        let imported =
            import_host_credential(&fixture.home, &source, &binding, &project, || Ok(wall))
                .unwrap();
        let config = directory.join("config.json");
        fs::write(&config, json!({
            "schema_version":1, "binding":binding, "project":PROJECT, "identity":imported.identity
        }).to_string()).unwrap();
        fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).unwrap();
        let home = fixture.home.clone();
        let load = || MobileHostConfig::load(&home, &binding, &project, || Ok(wall)).unwrap();
        let restore = || load().into_reconnect_host();
        let devices = directory.join("devices.json");
        assert!(restore().is_err());
        let mut startup = MobileHost::default();
        let previous = Arc::clone(startup.authorization());
        assert!(startup.restore_disabled(load()).is_err());
        assert!(Arc::ptr_eq(&previous, startup.authorization()));
        assert!(!devices.exists());
        fs::write(&devices, b"{").unwrap();
        fs::set_permissions(&devices, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(restore().is_err());
        let other =
            HostBinding::new(&Uuid::new_v4().to_string(), "https://coordinator.example").unwrap();
        MobileAuthorization::load_bound(&fixture.home.join("other.json"), &other)
            .unwrap()
            .save(&devices)
            .unwrap();
        assert!(restore().is_err());
        approved.save(&devices).unwrap();
        let mut expected = json!([{
            "device_id": device_id,
            "name": "Phone",
            "project": PROJECT,
            "expires_at": approved.devices()[0].expires_at(),
            "revoked": false,
        }]);
        assert!(MobileHost::default().device_summaries().is_err());
        previous.write().unwrap().enable();
        let registration = startup.begin_registration().unwrap();
        assert!(matches!(
            startup.restore_disabled(load()),
            Err(StoreError::Busy)
        ));
        assert!(Arc::ptr_eq(&previous, startup.authorization()));
        drop(registration);
        startup.restore_disabled(load()).unwrap();
        assert!(!previous.read().unwrap().is_enabled());
        assert!(!startup.has_registration());
        let mut other_host = startup;
        let restored_authority = Arc::clone(other_host.authorization());
        assert!(matches!(
            other_host.restore_disabled(load()),
            Err(StoreError::Busy)
        ));
        assert!(Arc::ptr_eq(&restored_authority, other_host.authorization()));
        assert!(!other_host.authorization().read().unwrap().is_enabled());
        // Listing on the PC must neither expose keys nor enable the restored Host.
        assert_eq!(json!(other_host.device_summaries().unwrap()), expected);
        assert!(!other_host.authorization().read().unwrap().is_enabled());
        other_host.authorization().write().unwrap().enable();
        assert!(!other_host.authorization().read().unwrap().is_enabled());
        assert!(matches!(restore(), Err(StoreError::Busy)));
        let server = fixture.start_at(wall).await;
        let addr = server.local_addr().unwrap();
        let sessions = Arc::clone(&server.sessions);
        let (shutdown, signal) = oneshot::channel();
        let task = tokio::spawn(server.serve_until(async move {
            let _ = signal.await;
        }));
        let hub = ClientHub::default();
        let transport = TransportState::new(
            hub.clone(),
            AgentCapabilityRegistry::default(),
            "host".into(),
            Arc::new(|_| {}),
        );
        let (stop, stopping) = watch::channel(false);
        let launcher = MobileSessionLauncher::new(
            tokio::runtime::Handle::current(),
            transport,
            hub,
            stopping,
            real_wall,
        );
        let registration = |tcp| ConfiguredReconnect {
            config: load(),
            tls: fixture.client_config(),
            tcp,
            bind_ip: [127, 0, 0, 1].into(),
            allows_pane: Arc::new(|_| false),
        };
        let mut host = MobileHost::default();
        let original = Arc::clone(host.authorization());
        let connect = || async { registration(TcpStream::connect(addr).await.unwrap()) };
        // Another PC runtime owns the device store. A failed start cannot
        // replace the application's authority.
        assert!(matches!(
            launcher.start_configured_reconnects(&mut host, connect().await),
            Err(RegistrationClientError::DeviceStore(StoreError::Busy))
        ));
        assert!(Arc::ptr_eq(&original, host.authorization()));
        // Moving the lock must not let a configured start replace the live store.
        let lock = directory.join("registry.lock");
        let moved = directory.join("moved.lock");
        fs::rename(&lock, &moved).unwrap();
        assert!(matches!(
            launcher.start_configured_reconnects(&mut other_host, connect().await),
            Err(RegistrationClientError::DeviceStore(StoreError::Busy))
        ));
        assert!(Arc::ptr_eq(&restored_authority, other_host.authorization()));
        fs::rename(&moved, &lock).unwrap();
        drop(other_host);
        let mut client = launcher
            .start_configured_reconnects(&mut host, connect().await)
            .unwrap();
        assert!(!Arc::ptr_eq(&original, host.authorization()));
        let active = Arc::clone(host.authorization());
        assert!(matches!(
            launcher.start_configured_reconnects(&mut host, connect().await),
            Err(RegistrationClientError::AlreadyRunning)
        ));
        assert!(Arc::ptr_eq(&active, host.authorization()));
        assert!(matches!(
            host.begin_registration(),
            Err(RegistrationClientError::AlreadyRunning)
        ));
        bounded(async {
            while !host.authorization().read().unwrap().is_enabled() {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        })
        .await;
        let origin = [("origin", "https://coordinator.example".to_string())];
        let mut browser = open_path(&fixture, addr, BROWSER_RECONNECT_PATH, &origin)
            .await
            .unwrap();
        let request = json!({"type":"request_reconnect","host_id":host_id,"project":PROJECT,"device_id":device_id});
        bounded(browser.send(Message::text(request.to_string())))
            .await
            .unwrap();
        assert_eq!(next_json(&mut browser).await["type"], "reconnect_routed");
        let mut rtc = str0m::Rtc::new(std::time::Instant::now());
        let mut changes = rtc.sdp_api();
        changes.add_channel("mobile".to_owned());
        let (offer, pending) = changes.apply().unwrap();
        let payload = json!({"type":"offer","sdp":offer.to_sdp_string()}).to_string();
        let signal = json!({"type":"signal","payload":payload});
        bounded(browser.send(Message::text(signal.to_string())))
            .await
            .unwrap();
        let reply = next_json(&mut browser).await;
        let answer: serde_json::Value =
            serde_json::from_str(reply["payload"].as_str().unwrap()).unwrap();
        assert_eq!(answer["type"], "answer");
        rtc.sdp_api()
            .accept_answer(
                pending,
                str0m::change::SdpAnswer::from_sdp_string(answer["sdp"].as_str().unwrap()).unwrap(),
            )
            .unwrap();
        assert!(host.revoke_device(Uuid::new_v4()).is_err());
        assert!(active.read().unwrap().is_enabled());
        if break_lock {
            let lock = directory.join("registry.lock");
            fs::set_permissions(&lock, fs::Permissions::from_mode(0o644)).unwrap();
            assert!(host.device_summaries().is_err());
            assert!(matches!(
                host.revoke_device(device_id),
                Err(crate::mobile_connection::DeviceUpdateError::Storage(_))
            ));
            assert!(!active.read().unwrap().is_enabled());
            assert!(active.read().unwrap().devices()[0].is_revoked());
            let saved = MobileAuthorization::load_bound(&devices, &binding).unwrap();
            assert!(!saved.devices()[0].is_revoked());
            // PC disable must stop registration without losing the unsaved revocation.
            host.disable();
            host.disable();
            bounded(&mut client).await.unwrap().unwrap();
            assert!(matches!(
                host.begin_registration(),
                Err(RegistrationClientError::Authority(
                    crate::mobile_connection::AuthorizationError::Disabled
                ))
            ));
            assert!(Arc::ptr_eq(&active, host.authorization()));
            fs::set_permissions(&lock, fs::Permissions::from_mode(0o600)).unwrap();
        }
        // A second restore must not replace an unsaved in-memory revocation.
        assert!(host.restore_disabled(load()).is_err());
        assert!(Arc::ptr_eq(&active, host.authorization()));
        // The live authority retains a revocation even if saving it failed.
        expected[0]["revoked"] = json!(break_lock);
        assert_eq!(json!(host.device_summaries().unwrap()), expected);
        host.revoke_device(device_id).unwrap();
        assert!(active.read().unwrap().devices()[0].is_revoked());
        expected[0]["revoked"] = json!(true);
        assert_eq!(json!(host.device_summaries().unwrap()), expected);
        assert_eq!(active.read().unwrap().is_enabled(), !break_lock);
        let saved = MobileAuthorization::load_bound(&devices, &binding).unwrap();
        assert!(saved.devices()[0].is_revoked());

        if !break_lock {
            stop.send(true).unwrap();
            bounded(client).await.unwrap().unwrap();
        }
        assert!(!host.authorization().read().unwrap().is_enabled());
        assert!(host.begin_registration().is_ok());
        assert!(matches!(restore(), Err(StoreError::Busy)));
        // Once persisted, PC disable releases the store for a fresh restore.
        host.disable();
        let mut restored = MobileHost::default();
        restored.restore_disabled(load()).unwrap();
        assert!(!restored.authorization().read().unwrap().is_enabled());
        assert_eq!(json!(restored.device_summaries().unwrap()), expected);
        assert!(restored.authorization().read().unwrap().devices()[0].is_revoked());
        wait_until_closed(&sessions).await;
        shutdown.send(()).unwrap();
        bounded(task).await.unwrap().unwrap();
    }
}
