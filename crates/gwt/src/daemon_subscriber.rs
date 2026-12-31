//! Reusable daemon broadcast subscriber thread for SPEC-2077 Phase H1+.
//!
//! `DaemonSubscriber` owns a background OS thread that:
//!
//! 1. Connects to the project's `gwtd` daemon via [`DaemonClient`].
//! 2. Sends a [`ClientFrame::Subscribe`] for the requested channels.
//! 3. Reads [`DaemonFrame::Event`] frames in a loop and forwards each
//!    `(channel, payload)` pair to the supplied callback.
//! 4. On disconnect or error, sleeps with exponential backoff (capped
//!    at 5 s) and reconnects until [`DaemonSubscriber::stop`] is called
//!    or the subscriber is dropped.
//!
//! Phase H1 GREEN handler migration uses this primitive to bridge
//! `DaemonFrame::Event { channel: "board" }` into a
//! `UserEvent::BoardProjectionChanged` send on gwt's tao event loop.
//! Future phases (H2-H4) will reuse the same primitive for runtime
//! status, hook events, and launch lifecycle channels.

use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::Duration,
};

use gwt_core::daemon::{ClientFrame, DaemonEndpoint, DaemonFrame};
use tokio::sync::Notify;

use crate::cli::daemon::client::DaemonClient;

const RETRY_BACKOFF_MIN: Duration = Duration::from_millis(100);
const RETRY_BACKOFF_MAX: Duration = Duration::from_secs(5);

/// Closure that produces the *current* daemon endpoint for each
/// connect attempt. Returning `Err` puts the subscriber into
/// retry-with-backoff mode (e.g. when no daemon is registered yet),
/// while a successful resolve provides a fresh `DaemonEndpoint` —
/// crucially, picking up any new `auth_token` / `bind` after a daemon
/// restart.
pub type EndpointResolver = dyn Fn() -> Result<DaemonEndpoint, String> + Send + Sync + 'static;

#[derive(Clone, Copy)]
enum SubscriptionKind {
    Observer,
    Materializer,
}

/// Owns the subscriber thread. Drop or call [`Self::stop`] to wind it
/// down cleanly.
pub struct DaemonSubscriber {
    stop_flag: Arc<AtomicBool>,
    quit_requested: Arc<AtomicBool>,
    /// The Quit also ends an owner that cannot hear it yet.
    leaves_quit_note: Arc<AtomicBool>,
    shutdown: Arc<Notify>,
    join_handle: Option<thread::JoinHandle<()>>,
}

impl DaemonSubscriber {
    /// Spawn a subscriber thread for a fixed `endpoint`. Convenience
    /// shorthand for [`Self::spawn_with_resolver`] when the caller
    /// guarantees the endpoint never changes (mostly tests with an
    /// in-process daemon).
    pub fn spawn<F>(endpoint: DaemonEndpoint, channels: Vec<String>, on_event: F) -> Self
    where
        F: Fn(String, serde_json::Value) + Send + Sync + 'static,
    {
        Self::spawn_with_resolver(move || Ok(endpoint.clone()), channels, on_event)
    }

    /// Spawn a subscriber thread that re-resolves its `DaemonEndpoint`
    /// on every connect attempt. Each received
    /// `DaemonFrame::Event { channel, payload }` invokes
    /// `on_event(channel, payload)`. The callback runs on the
    /// subscriber thread; keep it short and forward to your own queue
    /// (e.g. via a `Sender` clone) if more work is needed.
    ///
    /// Re-resolving is what keeps subscribers healthy across daemon
    /// restarts. When `gwtd daemon start` is killed and respawned, the
    /// new daemon picks a fresh `auth_token`, so a subscriber that
    /// caches the old endpoint would loop forever on handshake
    /// rejection. Calling `resolver()` per session gives the caller a
    /// chance to re-read the persisted endpoint file before each
    /// reconnect.
    pub fn spawn_with_resolver<R, F>(resolver: R, channels: Vec<String>, on_event: F) -> Self
    where
        R: Fn() -> Result<DaemonEndpoint, String> + Send + Sync + 'static,
        F: Fn(String, serde_json::Value) + Send + Sync + 'static,
    {
        Self::spawn_with_resolver_and_kind(resolver, channels, on_event, SubscriptionKind::Observer)
    }

    /// Spawn the GUI's daemon subscriber. This is deliberately separate from
    /// the general observer API: only this path acquires the daemon's
    /// connection-bound Issues materializer lease.
    pub fn spawn_materializer_with_resolver<R, F>(
        resolver: R,
        channels: Vec<String>,
        on_event: F,
    ) -> Self
    where
        R: Fn() -> Result<DaemonEndpoint, String> + Send + Sync + 'static,
        F: Fn(String, serde_json::Value) + Send + Sync + 'static,
    {
        Self::spawn_with_resolver_and_kind(
            resolver,
            channels,
            on_event,
            SubscriptionKind::Materializer,
        )
    }

    fn spawn_with_resolver_and_kind<R, F>(
        resolver: R,
        channels: Vec<String>,
        on_event: F,
        kind: SubscriptionKind,
    ) -> Self
    where
        R: Fn() -> Result<DaemonEndpoint, String> + Send + Sync + 'static,
        F: Fn(String, serde_json::Value) + Send + Sync + 'static,
    {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let shutdown = Arc::new(Notify::new());
        let stop_flag_inner = Arc::clone(&stop_flag);
        let shutdown_inner = Arc::clone(&shutdown);
        let callback = Arc::new(on_event);
        let resolver: Arc<EndpointResolver> = Arc::new(resolver);
        // A caller that pins environment values for its own thread (SPEC
        // #4072) keeps them for the endpoint resolver it hands over.
        let env_overrides = gwt_core::env::overrides();
        let join_handle = thread::Builder::new()
            .name("gwt-daemon-subscriber".to_string())
            .spawn(move || {
                let _env_overrides = env_overrides.install();
                run_loop(
                    resolver,
                    channels,
                    callback,
                    stop_flag_inner,
                    shutdown_inner,
                    kind,
                );
            })
            .expect("daemon subscriber thread spawn");
        Self {
            stop_flag,
            quit_requested: Arc::new(AtomicBool::new(false)),
            leaves_quit_note: Arc::default(),
            shutdown,
            join_handle: Some(join_handle),
        }
    }

    /// Signal the subscriber thread to stop and wait for it to exit.
    pub fn stop(mut self) {
        self.signal_stop();
        if let Some(handle) = self.join_handle.take() {
            let _ = handle.join();
        }
    }

    /// Signal explicit application Quit without waiting for other project owners.
    /// Only project-owner subscribers send this reason on their authenticated lease.
    pub fn request_quit(&self) {
        self.quit_requested.store(true, Ordering::SeqCst);
        self.signal_stop();
    }

    /// Tell the coming Quit to an owner that is still starting, too. Not for an
    /// update: its next GWT goes on with that owner's agents.
    pub fn leave_quit_note(&self) {
        self.leaves_quit_note.store(true, Ordering::SeqCst);
    }

    fn signal_stop(&self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        self.shutdown.notify_waiters();
    }
}

impl Drop for DaemonSubscriber {
    fn drop(&mut self) {
        self.signal_stop();
        if let Some(handle) = self.join_handle.take() {
            let _ = handle.join();
        }
    }
}

fn run_loop(
    resolver: Arc<EndpointResolver>,
    channels: Vec<String>,
    on_event: Arc<dyn Fn(String, serde_json::Value) + Send + Sync>,
    stop_flag: Arc<AtomicBool>,
    shutdown: Arc<Notify>,
    kind: SubscriptionKind,
) {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            tracing::warn!(error = %err, "daemon subscriber: tokio runtime build failed");
            return;
        }
    };

    let mut backoff = RETRY_BACKOFF_MIN;
    while !stop_flag.load(Ordering::SeqCst) {
        let endpoint = match resolver() {
            Ok(ep) => ep,
            Err(err) => {
                tracing::debug!(error = %err, "daemon subscriber: endpoint resolve failed, retrying");
                sleep_with_stop(&stop_flag, &shutdown, backoff);
                backoff = (backoff * 2).min(RETRY_BACKOFF_MAX);
                continue;
            }
        };
        let channels_for_session = channels.clone();
        let callback_for_session = Arc::clone(&on_event);
        let shutdown_for_session = Arc::clone(&shutdown);
        let stop_flag_for_session = Arc::clone(&stop_flag);
        let session = runtime.block_on(async move {
            run_session(
                endpoint,
                channels_for_session,
                callback_for_session,
                shutdown_for_session,
                stop_flag_for_session,
                kind,
            )
            .await
        });

        if stop_flag.load(Ordering::SeqCst) {
            break;
        }

        if let Err(err) = session {
            tracing::debug!(error = %err, "daemon subscriber: session ended, retrying");
        }

        sleep_with_stop(&stop_flag, &shutdown, backoff);
        backoff = (backoff * 2).min(RETRY_BACKOFF_MAX);
    }
}

async fn run_session(
    endpoint: DaemonEndpoint,
    channels: Vec<String>,
    on_event: Arc<dyn Fn(String, serde_json::Value) + Send + Sync>,
    shutdown: Arc<Notify>,
    stop_flag: Arc<AtomicBool>,
    kind: SubscriptionKind,
) -> Result<(), String> {
    let mut client = DaemonClient::connect(&endpoint)
        .await
        .map_err(|err| format!("connect failed: {err}"))?;
    let subscribe = match kind {
        SubscriptionKind::Observer => ClientFrame::Subscribe {
            channels,
            gui_window: true,
        },
        SubscriptionKind::Materializer => ClientFrame::SubscribeMaterializer { channels },
    };
    client
        .send_frame(&subscribe)
        .await
        .map_err(|err| format!("subscribe send failed: {err}"))?;
    // Drain the daemon's Subscribe ack. There is a race where another
    // client publishes to the same channel between our Subscribe
    // frame and the daemon's Ack: the per-channel forwarder is
    // already running (spawned before the Ack send), so the first
    // post-subscribe frame can be an `Event` rather than the `Ack`.
    // To avoid silently dropping the earliest event, route any
    // `Event` we observe pre-Ack through the callback and keep
    // reading until we see the actual `Ack` frame.
    loop {
        let frame: DaemonFrame = client
            .read_frame()
            .await
            .map_err(|err| format!("subscribe ack failed: {err}"))?;
        match frame {
            DaemonFrame::Ack => break,
            DaemonFrame::Event { channel, payload } => {
                on_event(channel, payload);
            }
            DaemonFrame::Error { message } => {
                return Err(format!("subscribe rejected: {message}"));
            }
            DaemonFrame::Status(_)
            | DaemonFrame::VerificationAccepted(_)
            | DaemonFrame::VerificationFinished(_) => {
                // The daemon does not currently emit these before an Ack, and
                // verification frames belong to a different connection
                // entirely, but if one ever arrives we want to ignore it and
                // keep waiting for the canonical Ack.
                continue;
            }
        }
    }

    loop {
        // Re-check the flag at the top of each iteration so a
        // `notify_waiters()` that fires while we're processing the
        // previous frame is not lost (Notify has no permit semantics
        // for `notify_waiters`).
        if stop_flag.load(Ordering::SeqCst) {
            return Ok(());
        }
        tokio::select! {
            biased;
            _ = shutdown.notified() => {
                return Ok(());
            }
            frame_result = client.read_frame::<DaemonFrame>() => {
                let frame = frame_result
                    .map_err(|err| format!("event read failed: {err}"))?;
                match frame {
                    DaemonFrame::Event { channel, payload } => {
                        on_event(channel, payload);
                    }
                    DaemonFrame::Ack
                    | DaemonFrame::Status(_)
                    | DaemonFrame::VerificationAccepted(_)
                    | DaemonFrame::VerificationFinished(_) => {
                        // ignore stray non-event frames; daemon may emit
                        // them for unrelated control flow.
                    }
                    DaemonFrame::Error { message } => {
                        tracing::warn!(
                            error = %message,
                            "daemon subscriber: error frame"
                        );
                    }
                }
            }
        }
    }
}

fn sleep_with_stop(stop_flag: &AtomicBool, _shutdown: &Notify, total: Duration) {
    let tick = Duration::from_millis(20);
    let mut elapsed = Duration::ZERO;
    while elapsed < total {
        if stop_flag.load(Ordering::SeqCst) {
            return;
        }
        let step = tick.min(total - elapsed);
        thread::sleep(step);
        elapsed += step;
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{
            atomic::{AtomicUsize, Ordering},
            mpsc, Arc, Mutex,
        },
        time::Duration,
    };

    #[cfg(unix)]
    use gwt_core::daemon::{
        ClientFrame, IpcHandshakeRequest, IpcHandshakeResponse, DAEMON_PROTOCOL_VERSION,
    };
    use gwt_core::daemon::{DaemonEndpoint, DaemonFrame, RuntimeScope, RuntimeTarget};
    use serde_json::json;
    use tempfile::TempDir;
    #[cfg(unix)]
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        net::UnixListener,
    };

    use super::DaemonSubscriber;
    use crate::cli::daemon::{broadcast::BroadcastHub, server};

    fn run_isolated_daemon_fixture(fixture: impl std::future::Future<Output = ()>) {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let home = TempDir::new().expect("fixture home");
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        // Stop detached tasks and finish blocking scans before restoring HOME,
        // including when the fixture unwinds. A tokio::test body ends too early.
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("fixture runtime");
        runtime.block_on(fixture);
    }

    fn sample_scope(temp: &TempDir) -> RuntimeScope {
        RuntimeScope::new(
            "abcdef0123456789",
            "feedfacecafebeef",
            temp.path().to_path_buf(),
            RuntimeTarget::Host,
        )
        .expect("scope")
    }

    fn sample_endpoint(
        scope: RuntimeScope,
        socket_path: &std::path::Path,
        token: &str,
    ) -> DaemonEndpoint {
        DaemonEndpoint::new(
            scope,
            std::process::id(),
            socket_path.to_string_lossy().to_string(),
            token.to_string(),
            "test-daemon".to_string(),
        )
    }

    #[test]
    fn subscriber_forwards_events_through_callback() {
        run_isolated_daemon_fixture(async {
            let temp = gwt_core::test_support::socket_tempdir().expect("tempdir");
            let scope = sample_scope(&temp);
            let socket_path = temp.path().join("daemon.sock");
            let endpoint_path = temp.path().join("endpoint.json");
            let endpoint = sample_endpoint(scope.clone(), &socket_path, "subscriber-secret");

            let server_endpoint = endpoint.clone();
            let server_socket = socket_path.clone();
            let server_endpoint_path = endpoint_path.clone();
            let hub = BroadcastHub::new();
            let publisher = hub.clone();
            let server_handle =
                server::spawn_server(server_endpoint, server_socket, server_endpoint_path, hub)
                    .expect("bind test server");

            let (received_for_cb, received) = mpsc::channel();
            let subscriber = DaemonSubscriber::spawn(
                endpoint,
                vec!["board".to_string()],
                move |channel, payload| {
                    received_for_cb
                        .send((channel, payload))
                        .expect("callback receiver");
                },
            );

            // This fresh hub has only our board subscriber. Its channel becomes
            // visible after the receiver is registered, so wait for that event
            // instead of exhausting a publish window before the thread connects.
            let (ready_tx, ready_rx) = mpsc::channel();
            let ready_hub = publisher.clone();
            let ready = tokio::spawn(async move {
                while ready_hub.channel_count() == 0 {
                    tokio::task::yield_now().await;
                }
                ready_tx.send(()).expect("subscription observer receiver");
            });
            gwt_core::test_support::recv_event(&ready_rx, "subscriber registration");
            ready.await.expect("subscription observer");

            let event = DaemonFrame::Event {
                channel: "board".to_string(),
                payload: json!({"entries": 5}),
            };
            assert_eq!(publisher.publish("board", event), 1);

            let (channel, payload) =
                gwt_core::test_support::recv_event(&received, "subscriber callback");
            assert_eq!(channel, "board");
            assert_eq!(payload, json!({"entries": 5}));

            subscriber.stop();
            // The joined callback thread has dropped its sender; any remaining
            // message would be an unexpected duplicate delivery.
            assert_eq!(received.try_recv(), Err(mpsc::TryRecvError::Disconnected));
            server_handle.shutdown().await;
        });
    }

    #[test]
    fn subscriber_stop_unblocks_thread_even_without_events() {
        run_isolated_daemon_fixture(async {
            let temp = gwt_core::test_support::socket_tempdir().expect("tempdir");
            let scope = sample_scope(&temp);
            let socket_path = temp.path().join("daemon.sock");
            let endpoint_path = temp.path().join("endpoint.json");
            let endpoint = sample_endpoint(scope.clone(), &socket_path, "stop-secret");

            let server_endpoint = endpoint.clone();
            let server_socket = socket_path.clone();
            let server_endpoint_path = endpoint_path.clone();
            let hub = BroadcastHub::new();
            let server_handle =
                server::spawn_server(server_endpoint, server_socket, server_endpoint_path, hub)
                    .expect("bind test server");

            let subscriber = DaemonSubscriber::spawn(
                endpoint,
                vec!["board".to_string()],
                |_channel, _payload| {},
            );

            // Drop without sending any events; stop() must complete promptly.
            subscriber.stop();

            server_handle.shutdown().await;
        });
    }

    #[test]
    fn materializer_subscriber_holds_presence_only_for_its_live_connection() {
        run_isolated_daemon_fixture(async {
            let temp = gwt_core::test_support::socket_tempdir().expect("tempdir");
            let scope = sample_scope(&temp);
            let socket_path = temp.path().join("daemon.sock");
            let endpoint_path = temp.path().join("endpoint.json");
            let endpoint = sample_endpoint(scope, &socket_path, "materializer-secret");
            let server_endpoint = endpoint.clone();
            let server_socket = socket_path.clone();
            let hub = BroadcastHub::new();
            let observed_hub = hub.clone();
            let server_handle =
                server::spawn_server(server_endpoint, server_socket, endpoint_path, hub)
                    .expect("bind test server");

            let resolver_endpoint = endpoint.clone();
            let subscriber = DaemonSubscriber::spawn_materializer_with_resolver(
                move || Ok(resolver_endpoint.clone()),
                vec![crate::runtime_daemon_events::SCHEDULER_CHANNEL.to_string()],
                |_channel, _payload| {},
            );
            // The subscriber acquires the presence lease once its session is live.
            while !observed_hub.scheduler_materializer_connected() {
                tokio::task::yield_now().await;
            }

            subscriber.stop();
            // A stopped subscriber releases the presence lease with its connection.
            while observed_hub.scheduler_materializer_connected() {
                tokio::task::yield_now().await;
            }

            server_handle.shutdown().await;
        });
    }

    #[test]
    fn gui_window_subscribe_marks_an_open_window_without_a_materializer_lease() {
        run_isolated_daemon_fixture(async {
            let temp = gwt_core::test_support::socket_tempdir().expect("tempdir");
            let scope = sample_scope(&temp);
            let socket_path = temp.path().join("daemon.sock");
            let endpoint_path = temp.path().join("endpoint.json");
            let endpoint = sample_endpoint(scope, &socket_path, "gui-window-secret");
            let server_endpoint = endpoint.clone();
            let server_socket = socket_path.clone();
            let hub = BroadcastHub::new();
            let observed_hub = hub.clone();
            let server_handle =
                server::spawn_server(server_endpoint, server_socket, endpoint_path, hub)
                    .expect("bind test server");

            let mut client = crate::cli::daemon::client::DaemonClient::connect(&endpoint)
                .await
                .expect("observer connects");
            client
                .send_frame(&gwt_core::daemon::ClientFrame::Subscribe {
                    channels: vec![crate::runtime_daemon_events::SCHEDULER_CHANNEL.to_string()],
                    gui_window: true,
                })
                .await
                .expect("gui window subscribe");
            assert_eq!(
                client.read_frame::<DaemonFrame>().await.expect("ack"),
                DaemonFrame::Ack
            );
            assert!(observed_hub.gui_window_open());
            assert!(!observed_hub.scheduler_materializer_connected());

            drop(client);
            // test-hygiene: allow-wall-clock-deadline The window lease drops on the connection task; this only bounds a stuck fixture.
            tokio::time::timeout(Duration::from_secs(1), async {
                while observed_hub.gui_window_count() != 0 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("window lease released on disconnect");
            assert!(observed_hub.gui_window_open());
            let detached = std::time::Instant::now();
            observed_hub.set_gui_window_detached_at_for_test(detached);
            assert!(observed_hub.gui_window_open_at(detached));
            assert!(!observed_hub.gui_window_open_at(
                detached + crate::cli::daemon::broadcast::GUI_WINDOW_RECONNECT_GRACE
            ));

            server_handle.shutdown().await;
        });
    }

    /// The fake daemon below speaks the wire protocol over a raw Unix
    /// listener so it can drop the connection mid-session.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn materializer_subscriber_reasserts_role_after_forced_disconnect() {
        let temp = gwt_core::test_support::socket_tempdir().expect("tempdir");
        let socket_path = temp.path().join("daemon.sock");
        let endpoint = sample_endpoint(
            sample_scope(&temp),
            &socket_path,
            "materializer-reconnect-secret",
        );
        let listener =
            UnixListener::bind(gwt_core::test_support::checked_socket_path(&socket_path))
                .expect("bind fake daemon");
        let accepted_sessions = Arc::new(AtomicUsize::new(0));
        let accepted_sessions_for_server = Arc::clone(&accepted_sessions);
        let server_endpoint = endpoint.clone();
        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let (stream, _) = listener.accept().await.expect("accept subscriber");
                let (read_half, mut write_half) = stream.into_split();
                let mut reader = BufReader::new(read_half);
                let mut line = String::new();
                reader.read_line(&mut line).await.expect("read handshake");
                let request: IpcHandshakeRequest =
                    serde_json::from_str(line.trim_end()).expect("decode handshake");
                assert_eq!(request.protocol_version, DAEMON_PROTOCOL_VERSION);
                assert_eq!(request.auth_token, server_endpoint.auth_token);
                assert_eq!(request.scope, server_endpoint.scope);
                let mut response = serde_json::to_vec(&IpcHandshakeResponse {
                    protocol_version: DAEMON_PROTOCOL_VERSION,
                    daemon_version: server_endpoint.daemon_version.clone(),
                    accepted: true,
                    rejection_reason: None,
                })
                .expect("encode handshake response");
                response.push(b'\n');
                write_half
                    .write_all(&response)
                    .await
                    .expect("write handshake response");

                line.clear();
                reader
                    .read_line(&mut line)
                    .await
                    .expect("read subscribe frame");
                assert!(matches!(
                    serde_json::from_str::<ClientFrame>(line.trim_end())
                        .expect("decode subscribe frame"),
                    ClientFrame::SubscribeMaterializer { channels }
                        if channels == [crate::runtime_daemon_events::SCHEDULER_CHANNEL]
                ));
                let mut ack = serde_json::to_vec(&DaemonFrame::Ack).expect("encode ack");
                ack.push(b'\n');
                write_half.write_all(&ack).await.expect("write ack");
                accepted_sessions_for_server.fetch_add(1, Ordering::SeqCst);
                // Dropping both halves forces the subscriber through its
                // reconnect path before the next accept.
            }
        });

        let resolver_endpoint = endpoint.clone();
        let subscriber = DaemonSubscriber::spawn_materializer_with_resolver(
            move || Ok(resolver_endpoint.clone()),
            vec![crate::runtime_daemon_events::SCHEDULER_CHANNEL.to_string()],
            |_channel, _payload| {},
        );
        // The materializer reconnects and reasserts its typed role on the second session.
        while accepted_sessions.load(Ordering::SeqCst) < 2 {
            tokio::task::yield_now().await;
        }

        subscriber.stop();
        server.await.expect("fake daemon sessions");
    }

    #[test]
    fn subscriber_with_resolver_picks_up_endpoint_after_initial_failure() {
        run_isolated_daemon_fixture(async {
            // Reflects the production race: a project tab opens before
            // `gwtd daemon start` is invoked, so the first resolver call
            // returns Err. Once the daemon comes up the resolver returns
            // the live endpoint and the subscriber starts receiving
            // events without needing a re-spawn.

            let temp = gwt_core::test_support::socket_tempdir().expect("tempdir");
            let scope = sample_scope(&temp);
            let socket_path = temp.path().join("daemon.sock");
            let endpoint_path = temp.path().join("endpoint.json");
            let endpoint = sample_endpoint(scope.clone(), &socket_path, "resolver-secret");

            // The resolver returns Err the first 3 times, then Ok. This
            // simulates the daemon coming up after the subscriber is
            // already retrying.
            let calls = Arc::new(Mutex::new(0usize));
            let endpoint_for_resolver = endpoint.clone();
            let calls_for_resolver = Arc::clone(&calls);
            let resolver = move || -> Result<DaemonEndpoint, String> {
                let mut guard = calls_for_resolver.lock().unwrap();
                *guard += 1;
                if *guard <= 3 {
                    Err("daemon not running".to_string())
                } else {
                    Ok(endpoint_for_resolver.clone())
                }
            };

            let received: Arc<Mutex<Vec<(String, serde_json::Value)>>> =
                Arc::new(Mutex::new(Vec::new()));
            let received_for_cb = Arc::clone(&received);
            let subscriber = DaemonSubscriber::spawn_with_resolver(
                resolver,
                vec!["board".to_string()],
                move |channel, payload| {
                    received_for_cb.lock().unwrap().push((channel, payload));
                },
            );

            // Observe the intended startup race, then begin binding the daemon
            // while the resolver still has two deterministic failures left. This
            // guarantees the socket is live before the fourth (successful)
            // resolve without depending on OS-thread scheduling or a fixed sleep.
            // The resolver records the initial pre-daemon failure.
            while *calls.lock().unwrap() < 1 {
                // test-hygiene: allow-short-duration Polling interval; the observed condition decides.
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let server_endpoint = endpoint.clone();
            let server_socket = socket_path.clone();
            let server_endpoint_path = endpoint_path.clone();
            let hub = BroadcastHub::new();
            let publisher = hub.clone();
            let server_handle =
                server::spawn_server(server_endpoint, server_socket, server_endpoint_path, hub)
                    .expect("bind test server");

            // The daemon socket is bound; publish until the subscriber reconnects.
            let event = DaemonFrame::Event {
                channel: "board".to_string(),
                payload: json!({"entries": 11}),
            };
            // Publish until the callback observes one event. This verifies the
            // end-to-end subscription instead of treating a transient forwarder
            // count as delivery proof.
            let mut delivered = false;
            for _ in 0..500 {
                publisher.publish("board", event.clone());
                if !received.lock().unwrap().is_empty() {
                    delivered = true;
                    break;
                }
                // test-hygiene: allow-short-duration Polling interval inside bounded loops; the observed condition decides.
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(
                delivered,
                "expected resolver-based subscriber to receive event after daemon came up"
            );
            assert!(
                *calls.lock().unwrap() >= 4,
                "expected resolver to retry at least 3 times before succeeding"
            );

            subscriber.stop();
            server_handle.shutdown().await;
        });
    }

    #[test]
    fn subscriber_resolver_picks_up_new_token_between_sessions() {
        run_isolated_daemon_fixture(async {
            // Production scenario: `gwtd daemon start` is killed and
            // respawned. The new daemon picks a fresh `auth_token`, so a
            // subscriber that cached the old endpoint at spawn time would
            // loop forever on handshake rejection. `spawn_with_resolver`
            // re-reads the persisted endpoint between sessions; this
            // regression test exercises the contract that the auth_token
            // is read FRESH per session, not cached at spawn.
            //
            // Locks in the Codex P1 fix from PR #2298.
            //
            // Test strategy: stand up exactly one daemon configured with
            // the "live" token, but seed the resolver with a stale token
            // first. The first connect attempt hits the daemon's
            // handshake check and is rejected. After we swap the
            // resolver's state to the live token, the next session
            // (driven by run_loop's reconnect-on-error path) succeeds and
            // events flow through.
            let temp = gwt_core::test_support::socket_tempdir().expect("tempdir");
            let scope = sample_scope(&temp);
            let socket_path = temp.path().join("daemon.sock");
            let endpoint_path = temp.path().join("endpoint.json");

            // The daemon expects "live-token". The resolver initially
            // returns "stale-token", which mirrors a subscriber holding a
            // pre-restart cache.
            let live_endpoint = sample_endpoint(scope.clone(), &socket_path, "live-token");
            let stale_endpoint = sample_endpoint(scope.clone(), &socket_path, "stale-token");

            // Start the daemon with the live token.
            let hub = BroadcastHub::new();
            let publisher = hub.clone();
            let server_endpoint = live_endpoint.clone();
            let server_socket = socket_path.clone();
            let server_endpoint_path = endpoint_path.clone();
            let server_handle =
                server::spawn_server(server_endpoint, server_socket, server_endpoint_path, hub)
                    .expect("bind test server");

            // Resolver state holds the currently-believed endpoint. We
            // mutate it during the test to simulate
            // `paths::gwt_home()` -> `endpoint.json` being rewritten by a
            // restarted daemon.
            //
            // Wrap each call in a counter so the test can wait on the
            // subscriber actually consuming the stale endpoint at least
            // once before we flip the resolver state. A wall-clock sleep
            // is unsafe here: on a slow CI runner the subscriber thread
            // may not reach `resolver()` until *after* a fixed sleep
            // window, in which case it would never observe the stale
            // token and the regression path (handshake rejected → run_loop
            // reconnects → second resolver call sees rotated token) would
            // not run.
            let resolver_state = Arc::new(Mutex::new(stale_endpoint.clone()));
            let resolver_calls = Arc::new(AtomicUsize::new(0));
            let resolver_state_for_resolver = Arc::clone(&resolver_state);
            let resolver_calls_for_resolver = Arc::clone(&resolver_calls);
            let resolver = move || -> Result<DaemonEndpoint, String> {
                let snapshot = resolver_state_for_resolver.lock().unwrap().clone();
                resolver_calls_for_resolver.fetch_add(1, Ordering::SeqCst);
                Ok(snapshot)
            };

            let received: Arc<Mutex<Vec<(String, serde_json::Value)>>> =
                Arc::new(Mutex::new(Vec::new()));
            let received_for_cb = Arc::clone(&received);
            let subscriber = DaemonSubscriber::spawn_with_resolver(
                resolver,
                vec!["board".to_string()],
                move |channel, payload| {
                    received_for_cb.lock().unwrap().push((channel, payload));
                },
            );

            // Wait for the subscriber thread to call the resolver at least
            // twice while the stale token is still installed. Two calls
            // proves the regression path actually fired:
            //
            // 1. First call: subscriber reads stale endpoint, attempts
            //    connect, handshake is rejected by the daemon.
            // 2. run_session returns Err, run_loop sleeps with backoff,
            //    then enters the next iteration which calls resolver
            //    again — the second call confirms the reconnect path was
            //    actually exercised, not just the initial spawn.
            //
            // Up to 5 s slack covers slow CI runners; the steady-state
            // first-connect attempt typically lands within a few ms after
            // `spawn_server` returns.
            let mut stale_sessions_observed = false;
            for _ in 0..500 {
                if resolver_calls.load(Ordering::SeqCst) >= 2 {
                    stale_sessions_observed = true;
                    break;
                }
                // test-hygiene: allow-short-duration Polling interval inside bounded loops; the observed condition decides.
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(
                stale_sessions_observed,
                "subscriber never attempted a stale-token session — regression path not exercised"
            );
            assert!(
                received.lock().unwrap().is_empty(),
                "stale token must not deliver events"
            );

            // Simulate the daemon-restart endpoint refresh: rewrite the
            // resolver's cache to the live token. The next resolver call
            // (driven by run_loop's reconnect-on-error path) should now
            // observe the rotated value and succeed.
            *resolver_state.lock().unwrap() = live_endpoint.clone();

            // Publish a marker event. The publish loop spins until the
            // subscriber's Subscribe is processed and a forwarder is
            // attached on the daemon side.
            let event = DaemonFrame::Event {
                channel: "board".to_string(),
                payload: json!({"phase": "post-restart"}),
            };
            for _ in 0..400 {
                if publisher.publish("board", event.clone()) > 0 {
                    break;
                }
                // test-hygiene: allow-short-duration Polling interval inside bounded loops; the observed condition decides.
                tokio::time::sleep(Duration::from_millis(20)).await;
            }

            // Wait up to 8 s for the callback to record the event. The
            // reconnect path can backoff up to 5 s between sessions, so
            // allow generous slack.
            let mut delivered = false;
            for _ in 0..800 {
                if received
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|(_, payload)| payload == &json!({"phase": "post-restart"}))
                {
                    delivered = true;
                    break;
                }
                // test-hygiene: allow-short-duration Polling interval inside bounded loops; the observed condition decides.
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(
                delivered,
                "expected subscriber to reconnect with rotated auth_token and receive event"
            );

            subscriber.stop();
            server_handle.shutdown().await;
        });
    }
}

#[cfg(test)]
mod project_owner_tests {
    use super::*;
    use gwt_core::deadline_budget::{ScopedDeadlineBudget, HANG_GUARD};

    #[test]
    fn explicit_quit_subscriber_closes_its_managed_owner_lease() {
        exercise_explicit_quit(QuitCheckpoint::Connected);
    }

    #[test]
    fn explicit_quit_before_project_owner_connection_closes_existing_managed_owner() {
        exercise_explicit_quit(QuitCheckpoint::BeforeConnection);
    }

    /// seat-host FR-025: GWT ends right after it told that it quits, which
    /// closes the socket. The owner must have read it by then.
    #[tokio::test]
    async fn quitting_waits_until_the_owner_has_read_it() {
        use futures_util::StreamExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/", listener.local_addr().unwrap());
        let (told, reason) = std::sync::mpsc::channel();
        let owner = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(socket).await.unwrap();
            // It is busy with something else first.
            for _ in 0..100 {
                tokio::task::yield_now().await;
            }
            while let Some(Ok(message)) = socket.next().await {
                if let tokio_tungstenite::tungstenite::Message::Close(frame) = message {
                    let _ = told.send(frame.unwrap().reason.to_string());
                    return;
                }
            }
        });
        let (socket, _) = tokio_tungstenite::connect_async(url).await.unwrap();
        let events = socket.map(|message| {
            message
                .map(|_| crate::project_runtime::events::OwnerEvent::Invalidated)
                .map_err(|error| error.to_string())
        });
        close_project_owner_for_quit(events).await.unwrap();
        assert_eq!(
            reason.try_recv().ok().as_deref(),
            Some(crate::project_runtime::presence::GUI_QUIT_CLOSE_REASON)
        );
        owner.await.unwrap();
    }

    #[test]
    fn explicit_quit_is_not_blocked_by_initial_discovery() {
        exercise_explicit_quit(QuitCheckpoint::BlockedDiscovery);
    }

    #[test]
    fn explicit_quit_retries_an_endpoint_published_during_delivery() {
        exercise_explicit_quit(QuitCheckpoint::PendingEndpoint);
    }

    /// runtime-daemon AC-084: an owner that is still starting hears no Quit.
    #[test]
    fn a_quit_that_reaches_no_owner_leaves_a_note_unless_it_is_an_update() {
        for noted in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
            let key = "0123456789abcdef";
            let (asked, answered) = std::sync::mpsc::channel();
            let subscriber = DaemonSubscriber::spawn_project_owner_with_resolver(
                key.to_string(),
                move || {
                    let _ = asked.send(());
                    Err("the daemon is still starting".to_string())
                },
                |_, _, _| {},
                |_, _, _| {},
            );
            gwt_core::test_support::recv_event(&answered, "owner discovery");
            if noted {
                subscriber.leave_quit_note();
            }
            subscriber.request_quit();
            subscriber.stop();
            let note = crate::project_runtime::quit_note::QuitNote::of(key);
            assert_eq!(note.is_for_this_process(), noted);
        }
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum QuitCheckpoint {
        Connected,
        BeforeConnection,
        BlockedDiscovery,
        PendingEndpoint,
    }

    fn exercise_explicit_quit(checkpoint: QuitCheckpoint) {
        // These cases exercise delivery and ordering under load. The live
        // subscriber's short production budget is a separate contract.
        let _quit_budget = ScopedDeadlineBudget::hang_guard(&GUI_QUIT_DELIVERY_BUDGET);
        let before_connection = checkpoint != QuitCheckpoint::Connected;
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        // A normal socket disconnect must remain resident even after its grace.
        // This makes the test depend on explicit Quit reaching the real lease.
        use gwt_core::project_execution_policy::{self as policy, Choice, ChoiceRequest};
        policy::choose(
            home.path(),
            &ChoiceRequest {
                operation_id: uuid::Uuid::new_v4().to_string(),
                expected_revision: 0,
                generation: 1,
                choice: Choice::Continue,
                consent_source_id: uuid::Uuid::new_v4().to_string(),
                actor: "browser:quit-fixture".into(),
                authorized_work_lineage: Vec::new(),
            },
        )
        .unwrap();
        let mut monitor = crate::SchedulerState::new(crate::SchedulerConfig::default());
        monitor.terminal_queue_push(&[100], "operator", "2026-11-03T00:00:00Z");
        crate::save_scheduler_prefs(
            &crate::scheduler_prefs_path_for_repo_path(home.path()),
            &monitor.prefs(),
        )
        .unwrap();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let scope = gwt_core::daemon::RuntimeScope::new(
                "abcdef0123456789",
                "feedfacecafebeef",
                home.path().to_path_buf(),
                gwt_core::daemon::RuntimeTarget::Host,
            )
            .unwrap();
            let mut endpoint = DaemonEndpoint::new(
                scope,
                std::process::id(),
                "unused".into(),
                "private-quit-test-token".into(),
                "test".into(),
            );
            endpoint.startup_intent = gwt_core::daemon::DaemonStartIntent::GuiManaged;
            let bound =
                crate::project_runtime::transport::BoundProjectTransport::bind(&endpoint).unwrap();
            endpoint.project_transport_url = Some(bound.private_url.clone());
            let transport = bound.serve().unwrap();
            // Keep background owner initialization outside the Quit budget.
            let client =
                crate::project_runtime::client::ProjectRuntimeClient::new(&endpoint).unwrap();
            if let Err(error) = inspect_project_owner(&client, &endpoint).await {
                transport.shutdown().await;
                panic!("project owner must be ready before Quit: {error}");
            }
            let mut residency = transport.residency();
            let (healthy, received) = std::sync::mpsc::channel();
            let (resolving, entered) = std::sync::mpsc::channel();
            let (resume, resumed) = std::sync::mpsc::channel();
            let release_discovery = resume.clone();
            let resumed = std::sync::Mutex::new(resumed);
            let first = AtomicBool::new(true);
            let resolutions = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let resolved_count = resolutions.clone();
            let subscriber = DaemonSubscriber::spawn_project_owner_with_resolver(
                endpoint.scope.repo_hash.clone(),
                move || {
                    let attempt = resolved_count.fetch_add(1, Ordering::SeqCst);
                    if before_connection && first.swap(false, Ordering::SeqCst) {
                        resolving.send(()).unwrap();
                        // The test releases discovery after stop (or its hang
                        // guard) in the blocked-discovery case.
                        resumed.lock().unwrap().recv().unwrap();
                    }
                    if checkpoint == QuitCheckpoint::PendingEndpoint && attempt == 1 {
                        return Err("pending owner has not published its endpoint yet".into());
                    }
                    Ok(endpoint.clone())
                },
                move |_, _, health| {
                    if health.state == crate::protocol::ProjectOwnerHealthState::Healthy {
                        let _ = healthy.send(());
                    }
                },
                |_, _, _| {},
            );
            let mut stopping = tokio::task::spawn_blocking(move || {
                if before_connection {
                    gwt_core::test_support::recv_event(&entered, "owner discovery checkpoint");
                } else {
                    gwt_core::test_support::recv_event(&received, "authenticated GUI lease");
                }
                subscriber.request_quit();
                if before_connection && checkpoint != QuitCheckpoint::BlockedDiscovery {
                    resume.send(()).unwrap();
                }
                subscriber.stop();
            });
            // test-hygiene: allow-wall-clock-deadline Bounds a hung join so the test can release the held discovery worker.
            let stopped = tokio::time::timeout(HANG_GUARD, &mut stopping).await;
            // Always release the exact held worker, including on RED, so no
            // failed regression can strand a resolver or the fixture cleanup.
            if checkpoint == QuitCheckpoint::BlockedDiscovery {
                let _ = release_discovery.send(());
            }
            if stopped.is_err() {
                stopping.await.unwrap();
            }
            // test-hygiene: allow-wall-clock-deadline Bounds a missing shutdown notification while Continue prevents idle retirement.
            let drained = tokio::time::timeout(HANG_GUARD, async {
                residency
                    .wait_for(|snapshot| snapshot.exit_started)
                    .await
                    .map(|_| ())
            })
            .await;
            transport.shutdown().await;
            stopped
                .expect("Quit must not wait for blocked endpoint discovery")
                .unwrap();
            drained
                .expect("explicit Quit must drain without reconnect grace")
                .expect("owner must publish its shutdown");
            assert_eq!(
                resolutions.load(Ordering::SeqCst),
                match checkpoint {
                    QuitCheckpoint::Connected => 1,
                    QuitCheckpoint::PendingEndpoint => 3,
                    _ => 2,
                },
                "only existing-endpoint discovery is allowed during Quit"
            );
        });
    }

    #[test]
    fn project_owner_subscriber_authenticates_identity_and_reports_loss() {
        let _env_lock = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let scope = gwt_core::daemon::RuntimeScope::new(
                "abcdef0123456789",
                "feedfacecafebeef",
                home.path().to_path_buf(),
                gwt_core::daemon::RuntimeTarget::Host,
            )
            .unwrap();
            let mut endpoint = DaemonEndpoint::new(
                scope,
                std::process::id(),
                "unused".into(),
                "private-test-token".into(),
                "test".into(),
            );
            let bound =
                crate::project_runtime::transport::BoundProjectTransport::bind(&endpoint).unwrap();
            endpoint.project_transport_url = Some(bound.private_url.clone());
            let transport = bound.serve().unwrap();
            let (tx, rx) = std::sync::mpsc::channel();
            let probe_endpoint = endpoint.clone();
            let subscriber = DaemonSubscriber::spawn_project_owner_with_resolver(
                "abcdef0123456789".into(),
                move || Ok(endpoint.clone()),
                move |connection_id, identity, health| {
                    let _ = tx.send((connection_id, identity, health));
                },
                |_, _, _| {},
            );
            let (connection_id, identity) = tokio::task::spawn_blocking(move || loop {
                let (connection_id, identity, health) = rx
                    .recv_timeout(gwt_core::deadline_budget::HANG_GUARD) // test-hygiene: allow-wall-clock-deadline Bounds receipt of the actual owner connection or loss event.
                    .unwrap();
                if health.state == crate::protocol::ProjectOwnerHealthState::Healthy {
                    break (connection_id, (identity.unwrap(), rx));
                }
            })
            .await
            .unwrap();
            assert_eq!(identity.0.pid, std::process::id());
            assert_eq!(
                Some(identity.0.host_started_at),
                crate::process::host_process_start_time(std::process::id())
            );
            assert!(!identity.0.host_instance_id.is_empty());
            let mut unavailable_health = serde_json::json!({
                "project_key": probe_endpoint.scope.repo_hash,
                "pid": identity.0.pid,
                "host_started_at": identity.0.host_started_at,
                "host_instance_id": identity.0.host_instance_id,
                "draining": true,
                "reconciliation_required": false,
            });
            let draining =
                validate_project_owner_health(unavailable_health.clone(), &probe_endpoint);
            unavailable_health["draining"] = false.into();
            unavailable_health["reconciliation_required"] = true.into();
            assert!(draining.is_err(), "an actual owner shutdown refuses new attachment");
            assert!(validate_project_owner_health(unavailable_health, &probe_endpoint).is_ok(),
                "one failed retirement must not disconnect the GUI and shut down unrelated live panes");
            transport.shutdown().await;
            tokio::task::spawn_blocking(move || {
                let (_, rx) = identity;
                loop {
                    let (lost_connection_id, _, health) = rx
                        .recv_timeout(gwt_core::deadline_budget::HANG_GUARD) // test-hygiene: allow-wall-clock-deadline Bounds receipt of the actual owner connection or loss event.
                        .unwrap();
                    if health.state == crate::protocol::ProjectOwnerHealthState::Degraded {
                        assert_eq!(lost_connection_id, connection_id);
                        break;
                    }
                }
                subscriber.stop();
            })
            .await
            .unwrap();
        });
    }
}

/// Exact authenticated execution owner. Kept in Rust; never sent to browsers.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct ProjectOwnerIdentity {
    pub pid: u32,
    pub host_started_at: u64,
    pub host_instance_id: String,
}

type OwnerHealthCallback = dyn Fn(u64, Option<ProjectOwnerIdentity>, crate::protocol::ProjectOwnerHealthView)
    + Send
    + Sync;
type OwnerEventCallback =
    dyn Fn(u64, ProjectOwnerIdentity, crate::project_runtime::events::OwnerEvent) + Send + Sync;
static NEXT_OWNER_CONNECTION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
/// How often an owner that says nothing is asked whether it still answers. A
/// lost one ends the event connection at once; this finds one that hangs. Every
/// open project is asked, so on a computer at rest the question itself was a
/// good part of the load.
const OWNER_HEALTH_INTERVAL: Duration = Duration::from_secs(6);
/// The longest time without the question, however much an owner says: it also
/// makes the owner try a failed setup of the shared registry again.
const OWNER_HEALTH_MAX_INTERVAL: Duration = Duration::from_secs(30);

/// When one owner is asked next. Its events come from the loop that answers, so
/// each of them starts the wait anew, up to the longest one.
struct OwnerHealthSchedule {
    answered: tokio::time::Instant,
    heard: tokio::time::Instant,
}

impl OwnerHealthSchedule {
    fn answered(now: tokio::time::Instant) -> Self {
        Self {
            answered: now,
            heard: now,
        }
    }

    fn due(&self) -> tokio::time::Instant {
        (self.heard + OWNER_HEALTH_INTERVAL).min(self.answered + OWNER_HEALTH_MAX_INTERVAL)
    }
}
pub(crate) const OWNER_REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const GUI_QUIT_DELIVERY_BUDGET: gwt_core::deadline_budget::DeadlineBudget =
    gwt_core::deadline_budget::DeadlineBudget::new("GUI_QUIT_DELIVERY", Duration::from_secs(1));

const HEALTH_TIMEOUT: &str = "Project health request timed out";

/// How long a new owner may take to its first answer. It reads the records of
/// its project before that, and right after gwt starts every owner does so at
/// the same time.
const OWNER_START_ALLOWANCE: Duration = Duration::from_secs(120);

#[derive(Default)]
struct OwnerWedgeTracker {
    identity: Option<(u32, u64)>,
    timeouts: u32,
    /// The last owner that answered: from then on silence is trouble.
    answered: Option<(u32, u64)>,
}

impl OwnerWedgeTracker {
    /// Whether `identity` is silent because it has not finished starting.
    fn is_starting(&self, identity: Option<(u32, u64)>, age: Option<Duration>) -> bool {
        identity.is_some()
            && self.answered != identity
            && age.is_some_and(|age| age < OWNER_START_ALLOWANCE)
    }

    fn answered(&mut self, owner: &ProjectOwnerIdentity) {
        self.observe(None, false);
        self.answered = Some((owner.pid, owner.host_started_at));
    }

    fn observe(&mut self, identity: Option<(u32, u64)>, timeout: bool) -> bool {
        if !timeout || identity.is_none() || self.identity != identity {
            self.timeouts = 0;
        }
        self.identity = identity;
        if timeout && identity.is_some() {
            self.timeouts += 1;
        }
        self.timeouts >= 3
    }
}

#[derive(Clone)]
struct WedgedOwner {
    recovery_id: String,
    endpoint: DaemonEndpoint,
    target: crate::owner_recovery::OwnerRecoveryTarget,
    diagnostics: Arc<std::sync::OnceLock<Result<std::path::PathBuf, String>>>,
}

fn wedged_owners() -> &'static std::sync::Mutex<std::collections::HashMap<String, WedgedOwner>> {
    static OWNERS: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, WedgedOwner>>,
    > = std::sync::OnceLock::new();
    OWNERS.get_or_init(Default::default)
}

fn clear_wedged_observation(project_key: &str, recovery_id: &str) {
    let mut owners = wedged_owners().lock().unwrap_or_else(|e| e.into_inner());
    if owners
        .get(project_key)
        .is_some_and(|owner| owner.recovery_id == recovery_id)
    {
        owners.remove(project_key);
    }
}

/// Called only from a confirmed GUI action on a blocking host worker.
/// No PID or credentials from the browser grant authority to signal a process.
pub fn restart_wedged_owner(
    project_key: &str,
    confirmed: bool,
    recovery_id: &str,
) -> Result<(), String> {
    if !confirmed {
        return Err("Daemon restart requires explicit confirmation".into());
    }
    let captured = wedged_owners()
        .lock()
        .map_err(|e| e.to_string())?
        .get(project_key)
        .cloned()
        .ok_or("This owner is no longer wedged")?;
    if captured.recovery_id != recovery_id {
        return Err("Owner changed; restart was cancelled".into());
    }
    let result = captured
        .diagnostics
        .get_or_init(|| crate::owner_recovery::collect(&captured.target, project_key));
    let diagnostics = match result {
        Ok(path) => path,
        Err(error) => {
            clear_wedged_observation(project_key, &captured.recovery_id);
            return Err(error.clone());
        }
    };
    // A healthy reply supersedes the confirmation. A generic connection failure
    // is not evidence of the same wedge and cannot authorize a signal either.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let client = crate::project_runtime::client::ProjectRuntimeClient::new(&captured.endpoint)?;
    match runtime.block_on(inspect_project_owner(&client, &captured.endpoint)) {
        Err(error) if error == HEALTH_TIMEOUT => {}
        _ => return Err("Owner recovered or changed; restart was cancelled".into()),
    }
    // Consume this exact observation once. A later recovered/new owner must
    // not inherit the old action, even if its PID happens to be reused.
    let mut owners = wedged_owners().lock().map_err(|e| e.to_string())?;
    if owners.get(project_key).is_none_or(|current| {
        current.target != captured.target || current.recovery_id != captured.recovery_id
    }) {
        return Err("Owner recovered or changed; restart was cancelled".into());
    }
    owners.remove(project_key);
    drop(owners);
    crate::owner_recovery::terminate(&captured.target, diagnostics)
}

const OWNER_STARTING: &str =
    "gwt is still starting this project. Right after gwt starts, this can take a minute.";

fn process_age(pid: u32) -> Option<Duration> {
    let started = std::time::UNIX_EPOCH
        + Duration::from_secs(crate::process::host_process_start_epoch_secs(pid)?);
    std::time::SystemTime::now().duration_since(started).ok()
}

/// What the page of a project is told whose record gwt refuses. Nothing of it
/// runs until a person says which side of the record is right.
fn refused_record_health(project_key: &str) -> Option<crate::protocol::ProjectOwnerHealthView> {
    let record_repair = crate::agent_registry::record_repair(project_key)
        .inspect_err(|error| tracing::warn!(%error, project_key, "could not look for a repair of the project's record"))
        .ok()
        .flatten()?;
    Some(crate::protocol::ProjectOwnerHealthView {
        recovery_id: None,
        record_repair: Some(record_repair),
        project_key: project_key.to_string(),
        state: crate::protocol::ProjectOwnerHealthState::Degraded,
        detail: Some("Something other than gwt changed gwt's record of this project, so nothing starts in it. Open the project to put it right.".into()),
    })
}

impl DaemonSubscriber {
    /// Observe one project's private execution owner without acquiring a Monitor role.
    pub fn spawn_project_owner_with_resolver<R, H, E>(
        project_key: String,
        resolver: R,
        on_health: H,
        on_event: E,
    ) -> Self
    where
        R: Fn() -> Result<DaemonEndpoint, String> + Send + Sync + 'static,
        H: Fn(u64, Option<ProjectOwnerIdentity>, crate::protocol::ProjectOwnerHealthView)
            + Send
            + Sync
            + 'static,
        E: Fn(u64, ProjectOwnerIdentity, crate::project_runtime::events::OwnerEvent)
            + Send
            + Sync
            + 'static,
    {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let quit_requested = Arc::new(AtomicBool::new(false));
        let shutdown = Arc::new(Notify::new());
        let stop = stop_flag.clone();
        let quit = quit_requested.clone();
        let leaves_quit_note = Arc::new(AtomicBool::new(false));
        let leaves_note = leaves_quit_note.clone();
        let quit_note = crate::project_runtime::quit_note::QuitNote::of(&project_key);
        let stop_notify = shutdown.clone();
        let on_health: Arc<OwnerHealthCallback> = Arc::new(on_health);
        let on_event: Arc<OwnerEventCallback> = Arc::new(on_event);
        let resolver: Arc<EndpointResolver> = Arc::new(resolver);
        // Resolve the budget on the caller thread so test pins follow the subscriber.
        let quit_delivery_timeout = GUI_QUIT_DELIVERY_BUDGET.resolve();
        let join_handle = thread::Builder::new().name("gwt-project-owner-subscriber".into()).spawn(move || {
            use crate::protocol::{ProjectOwnerHealthState as State, ProjectOwnerHealthView};
            let publish = |id, identity, state, detail| on_health(id, identity, ProjectOwnerHealthView { record_repair: None, recovery_id: if state == State::Wedged { wedged_owners().lock().ok().and_then(|owners| owners.get(&project_key).map(|owner| owner.recovery_id.clone())) } else { None }, project_key: project_key.clone(), state, detail });
            let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                Ok(runtime) => runtime,
                Err(error) => { publish(0, None, State::Degraded, Some(error.to_string())); return; }
            };
            let mut backoff = RETRY_BACKOFF_MIN;
            let mut first = true;
            let mut wedge = OwnerWedgeTracker::default();
            let mut quit_delivered = false;
            while !stop.load(Ordering::SeqCst) {
                let connection_id = NEXT_OWNER_CONNECTION.fetch_add(1, Ordering::SeqCst);
                if first { publish(connection_id, None, State::Connecting, None); first = false; }
                let mut observed_endpoint = None;
                let result = runtime.block_on(async {
                    let cancelled = stop_notify.notified();
                    tokio::pin!(cancelled);
                    cancelled.as_mut().enable();
                    if stop.load(Ordering::SeqCst) { return Ok(()); }
                    // Filesystem discovery may block. Keep cancellation on this
                    // thread so Quit can still reach the bounded fallback.
                    let discover = resolver.clone();
                    let resolution = tokio::task::spawn_blocking(move || discover());
                    let endpoint = tokio::select! {
                        biased;
                        _ = cancelled.as_mut() => return Ok(()),
                        result = resolution => result.map_err(|error| error.to_string())??,
                    };
                    if stop.load(Ordering::SeqCst) { return Ok(()); }
                    if endpoint.scope.repo_hash != project_key { return Err("Project owner discovery returned another project".into()); }
                    observed_endpoint = Some(endpoint.clone());
                    let client = crate::project_runtime::client::ProjectRuntimeClient::new(&endpoint)?;
                    let mut stream = None;
                    let session = async {
                        let identity = inspect_project_owner(&client, &endpoint).await?;
                        stream = Some(Box::pin(tokio::time::timeout(OWNER_REQUEST_TIMEOUT, client.gui_events()).await.map_err(|_| "Project event connection timed out".to_string())??));
                        wedged_owners().lock().unwrap_or_else(|e| e.into_inner()).remove(&project_key);
                        wedge.answered(&identity);
                        publish(connection_id, Some(identity.clone()), State::Healthy, None);
                        let mut schedule = OwnerHealthSchedule::answered(tokio::time::Instant::now());
                        let alarm = tokio::time::sleep_until(schedule.due());
                        tokio::pin!(alarm);
                        loop {
                            use futures_util::StreamExt;
                            tokio::select! {
                                event = stream.as_mut().expect("connected owner socket").next() => match event {
                                    Some(Ok(event)) => {
                                        if matches!(
                                            event,
                                            crate::project_runtime::events::OwnerEvent::Output { .. }
                                                | crate::project_runtime::events::OwnerEvent::Hook { .. }
                                        ) {
                                            schedule.heard = tokio::time::Instant::now();
                                        }
                                        on_event(connection_id, identity.clone(), event);
                                    }
                                    Some(Err(error)) => return Err(error),
                                    None => return Err("Project event connection ended".into()),
                                },
                                () = alarm.as_mut() => {
                                    if tokio::time::Instant::now() < schedule.due() {
                                        alarm.as_mut().reset(schedule.due());
                                        continue;
                                    }
                                    let current = inspect_project_owner(&client, &endpoint).await?;
                                    wedge.observe(None, false);
                                    if current != identity { return Err("Project execution owner identity changed".into()); }
                                    schedule = OwnerHealthSchedule::answered(tokio::time::Instant::now());
                                    alarm.as_mut().reset(schedule.due());
                                }
                            }
                        }
                    };
                    let result = tokio::select! { biased; _ = cancelled.as_mut() => Ok(()), result = session => result };
                    if quit.load(Ordering::SeqCst) {
                        if let Some(stream) = stream {
                            // The send is bounded independently of health polling and GUI cleanup.
                            match tokio::time::timeout(quit_delivery_timeout, close_project_owner_for_quit(stream)).await {
                                Ok(Ok(())) => quit_delivered = true,
                                Ok(Err(error)) => tracing::warn!(%error, "GUI Quit lease close failed"),
                                Err(error) => tracing::warn!(%error, "GUI Quit lease close timed out"),
                            }
                        }
                    }
                    result
                });
                if stop.load(Ordering::SeqCst) { break; }
                if let Err(error) = result {
                    let target = observed_endpoint.as_ref().and_then(|endpoint| crate::owner_recovery::OwnerRecoveryTarget::capture_endpoint(endpoint).ok());
                    let identity = target.as_ref().map(|target| (target.pid, target.started_at));
                    let starting = error == HEALTH_TIMEOUT
                        && wedge.is_starting(identity, identity.and_then(|(pid, _)| process_age(pid)));
                    let wedged = wedge.observe(identity, error == HEALTH_TIMEOUT && !starting);
                    if wedged {
                        let endpoint = observed_endpoint.expect("a live owner was observed");
                        let target = target.expect("a live identity was captured");
                        let mut owners = wedged_owners().lock().unwrap_or_else(|e| e.into_inner());
                        let is_new = !owners.contains_key(&project_key);
                        let captured = owners.entry(project_key.clone()).or_insert_with(|| WedgedOwner {
                            recovery_id: uuid::Uuid::new_v4().to_string(), endpoint, target, diagnostics: Arc::new(std::sync::OnceLock::new()),
                        }).clone();
                        drop(owners);
                        let diagnostics = captured.diagnostics.clone();
                        let diagnostic_project = project_key.clone();
                        if is_new {
                        let _ = thread::Builder::new().name("gwt-owner-diagnostics".into()).spawn(move || {
                            let result = diagnostics.get_or_init(|| crate::owner_recovery::collect(&captured.target, &diagnostic_project));
                            if result.is_err() { clear_wedged_observation(&diagnostic_project, &captured.recovery_id); }
                            match result {
                                Ok(path) => tracing::warn!(target: "gwt.terminal.delivery", path = %path.display(), "wedged owner diagnostics saved"),
                                Err(error) => tracing::warn!(target: "gwt.terminal.delivery", %error, "wedged owner diagnostics failed"),
                            }
                        });
                        }
                        publish(connection_id, None, State::Wedged, Some("Owner Health timed out three consecutive times. Diagnostics are being saved. Restart requires confirmation and stops this daemon's agents.".into()));
                    } else {
                        wedged_owners().lock().unwrap_or_else(|e| e.into_inner()).remove(&project_key);
                        let health = refused_record_health(&project_key).unwrap_or_else(|| ProjectOwnerHealthView {
                            record_repair: None, recovery_id: None, project_key: project_key.clone(),
                            state: if starting { State::Connecting } else { State::Degraded },
                            detail: Some(if starting { OWNER_STARTING.into() } else { error }),
                        });
                        on_health(connection_id, None, health);
                    }
                }
                runtime.block_on(async {
                    let cancelled = stop_notify.notified();
                    tokio::pin!(cancelled);
                    cancelled.as_mut().enable();
                    if stop.load(Ordering::SeqCst) { return; }
                    tokio::select! { _ = cancelled => {}, _ = tokio::time::sleep(backoff) => {} }
                });
                backoff = (backoff * 2).min(RETRY_BACKOFF_MAX);
            }
            if quit.load(Ordering::SeqCst) && !quit_delivered {
                // An owner that is still starting hears nothing within this
                // budget. It finds the note as soon as it looks (FR-059).
                if leaves_note.load(Ordering::SeqCst) {
                    if let Err(error) = quit_note.leave() {
                        tracing::warn!(%error, "the owner that is starting is not told that GWT quit");
                    }
                }
                // Quit may win before the subscriber attaches. Resolve only an
                // existing owner; never ensure, spawn, scan, or kill a daemon.
                // A pending ensure may publish during this same bounded budget.
                let result = runtime.block_on(async {
                    tokio::time::timeout(quit_delivery_timeout, async {
                        loop {
                            let discover = resolver.clone();
                            let resolution = tokio::task::spawn_blocking(move || discover());
                            if let Ok(endpoint) = resolution.await.map_err(|error| error.to_string())? {
                                if endpoint.scope.repo_hash != project_key {
                                    return Err("Project owner discovery returned another project".to_string());
                                }
                                let client = crate::project_runtime::client::ProjectRuntimeClient::new(&endpoint)?;
                                inspect_project_owner(&client, &endpoint).await?;
                                return close_project_owner_for_quit(Box::pin(client.gui_events().await?)).await;
                            }
                            tokio::time::sleep(RETRY_BACKOFF_MIN).await;
                        }
                    }).await
                });
                if !matches!(result, Ok(Ok(()))) {
                    tracing::warn!(?result, "GUI Quit existing-owner fallback was not delivered");
                }
            }
            // A cancelled filesystem lookup cannot be forcibly interrupted.
            // Do not turn runtime Drop into an unbounded join on that worker.
            runtime.shutdown_background();
        }).expect("project owner subscriber thread spawn");
        Self {
            stop_flag,
            quit_requested,
            leaves_quit_note,
            shutdown,
            join_handle: Some(join_handle),
        }
    }
}

/// One GUI's event connection to a project's owner, which it also closes.
pub(crate) trait GuiEventSocket:
    futures_util::Stream<Item = Result<crate::project_runtime::events::OwnerEvent, String>>
    + futures_util::Sink<
        tokio_tungstenite::tungstenite::Message,
        Error = tokio_tungstenite::tungstenite::Error,
    >
{
}
impl<S> GuiEventSocket for S where
    S: futures_util::Stream<Item = Result<crate::project_runtime::events::OwnerEvent, String>>
        + futures_util::Sink<
            tokio_tungstenite::tungstenite::Message,
            Error = tokio_tungstenite::tungstenite::Error,
        >
{
}

pub(crate) async fn close_project_owner_for_quit<S>(stream: S) -> Result<(), String>
where
    S: GuiEventSocket + Unpin,
{
    close_project_owner(
        stream,
        crate::project_runtime::presence::GUI_QUIT_CLOSE_REASON,
    )
    .await
}

/// Leave an owner for an updated GWT. Its hosted seats go on running.
pub(crate) async fn close_project_owner_for_update<S>(stream: S) -> Result<(), String>
where
    S: GuiEventSocket + Unpin,
{
    close_project_owner(
        stream,
        crate::project_runtime::presence::GUI_UPDATE_CLOSE_REASON,
    )
    .await
}

/// Tell the owner why this GUI leaves, and stay until the owner has read it.
/// A socket that closes with unread output resets the connection, which can
/// discard the reason: the owner would then keep its agents for a lost GUI.
async fn close_project_owner<S>(mut stream: S, reason: &'static str) -> Result<(), String>
where
    S: GuiEventSocket + Unpin,
{
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::{
        protocol::{frame::coding::CloseCode, CloseFrame},
        Message,
    };
    stream
        .send(Message::Close(Some(CloseFrame {
            code: CloseCode::Normal,
            reason: reason.into(),
        })))
        .await
        .map_err(|error| error.to_string())?;
    while stream.next().await.is_some() {}
    Ok(())
}

pub(crate) async fn inspect_project_owner(
    client: &crate::project_runtime::client::ProjectRuntimeClient,
    endpoint: &DaemonEndpoint,
) -> Result<ProjectOwnerIdentity, String> {
    inspect_project_owner_within(client, endpoint, OWNER_REQUEST_TIMEOUT).await
}

/// The caller owns the health deadline instead of inheriting the default.
pub(crate) async fn inspect_project_owner_within(
    client: &crate::project_runtime::client::ProjectRuntimeClient,
    endpoint: &DaemonEndpoint,
    deadline: Duration,
) -> Result<ProjectOwnerIdentity, String> {
    validate_project_owner_health(
        read_project_owner_health_within(client, deadline).await?,
        endpoint,
    )
}

/// The owner's raw health reply, read within the caller's deadline.
pub(crate) async fn read_project_owner_health_within(
    client: &crate::project_runtime::client::ProjectRuntimeClient,
    deadline: Duration,
) -> Result<serde_json::Value, String> {
    tokio::time::timeout(
        deadline,
        client.command(crate::project_runtime::events::OwnerCommand::Health),
    )
    .await
    .map_err(|_| HEALTH_TIMEOUT.to_string())?
}

pub(crate) fn validate_project_owner_health(
    value: serde_json::Value,
    endpoint: &DaemonEndpoint,
) -> Result<ProjectOwnerIdentity, String> {
    #[derive(serde::Deserialize)]
    struct Health {
        project_key: String,
        #[serde(flatten)]
        identity: ProjectOwnerIdentity,
        #[serde(default)]
        draining: bool,
    }
    let health: Health = serde_json::from_value(value)
        .map_err(|_| "Project health identity is missing or invalid".to_string())?;
    if health.project_key != endpoint.scope.repo_hash
        || health.identity.pid != endpoint.pid
        || health.identity.host_started_at == 0
        || health.identity.host_instance_id.is_empty()
        || crate::process::host_process_start_time(endpoint.pid)
            != Some(health.identity.host_started_at)
    {
        return Err("Project execution owner identity did not match discovery".into());
    }
    // A retained exact cleanup does not revoke the live owner's identity.
    // Disconnecting here drops GUI presence and can shut down unrelated panes.
    // The owner fences the affected operation while its finalizer reconciles.
    if health.draining {
        return Err("Project execution owner is draining".into());
    }
    Ok(health.identity)
}

#[cfg(test)]
mod wedge_tests {
    use super::*;

    #[test]
    fn restart_without_confirmation_is_refused() {
        assert!(restart_wedged_owner("missing-project", false, "stale")
            .unwrap_err()
            .contains("confirmation"));
    }

    #[test]
    fn stale_confirmation_cannot_restart_a_new_wedge() {
        let key = format!("test-wedge-{}", uuid::Uuid::new_v4());
        let root = tempfile::tempdir().unwrap();
        let scope = gwt_core::daemon::RuntimeScope::from_project_root(
            root.path(),
            gwt_core::daemon::RuntimeTarget::Host,
        )
        .unwrap();
        let endpoint = DaemonEndpoint::new(
            scope,
            std::process::id(),
            "unused".into(),
            "private".into(),
            "test".into(),
        );
        wedged_owners().lock().unwrap().insert(
            key.clone(),
            WedgedOwner {
                recovery_id: "new-observation".into(),
                endpoint,
                target: crate::owner_recovery::OwnerRecoveryTarget::capture(std::process::id())
                    .unwrap(),
                diagnostics: Arc::new(std::sync::OnceLock::new()),
            },
        );
        let result = restart_wedged_owner(&key, true, "old-observation");
        assert!(result.unwrap_err().contains("changed"));
        assert!(
            wedged_owners()
                .lock()
                .unwrap()
                .remove(&key)
                .unwrap()
                .diagnostics
                .get()
                .is_none(),
            "stale action cannot even begin diagnostics"
        );
    }

    /// An owner that hangs is asked as long after its last word as after an
    /// answer, and one that never falls silent is asked all the same.
    #[test]
    fn an_owner_is_asked_after_its_last_word_and_at_least_every_thirty_seconds() {
        let start = tokio::time::Instant::now();
        let second = Duration::from_secs(1);
        let mut schedule = OwnerHealthSchedule::answered(start);
        assert_eq!(schedule.due(), start + second * 6);
        schedule.heard = start + second;
        assert_eq!(schedule.due(), start + second * 7);
        for heard in 2..60 {
            schedule.heard = start + second * heard;
            assert!(schedule.due() <= start + second * 30);
        }
        let schedule = OwnerHealthSchedule::answered(start + second * 31);
        assert_eq!(schedule.due(), start + second * 37);
    }

    #[test]
    fn a_new_owner_is_starting_until_its_first_answer_or_two_minutes() {
        let owner = Some((42, 123));
        let young = Some(Duration::from_secs(119));
        let mut tracker = OwnerWedgeTracker::default();
        assert!(tracker.is_starting(owner, young));
        assert!(!tracker.is_starting(owner, Some(OWNER_START_ALLOWANCE)));
        assert!(!tracker.is_starting(owner, None), "its age is not known");
        assert!(!tracker.is_starting(None, young), "it has ended");
        tracker.answered(&ProjectOwnerIdentity {
            pid: 42,
            host_started_at: 123,
            host_instance_id: "instance".into(),
        });
        assert!(
            !tracker.is_starting(owner, young),
            "an owner that answered once has started"
        );
        assert!(
            tracker.is_starting(Some((43, 200)), young),
            "the one that replaces it starts anew"
        );
    }

    #[test]
    fn three_health_timeouts_for_same_live_owner_detect_wedge_and_reset() {
        let mut tracker = OwnerWedgeTracker::default();
        assert!(!tracker.observe(Some((42, 123)), true));
        assert!(!tracker.observe(Some((42, 123)), true));
        assert!(tracker.observe(Some((42, 123)), true));
        assert!(
            !tracker.observe(Some((42, 124)), true),
            "PID reuse resets the streak"
        );
        assert!(
            !tracker.observe(Some((42, 124)), false),
            "other failures are degraded"
        );
        assert!(!tracker.observe(Some((42, 124)), true));
        assert!(
            !tracker.observe(None, true),
            "an absent process is not wedged"
        );
        assert!(!tracker.observe(Some((42, 124)), true));
    }
}
