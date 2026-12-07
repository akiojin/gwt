//! `gwt -> gwtd` IPC client (SPEC-2077 Phase 2 prerequisite).
//!
//! This module is the front-door client used by `gwt` and the in-process
//! hook dispatcher to talk to a running `gwtd` daemon over the local
//! IPC transport (`super::transport`: Unix domain socket or Windows
//! named pipe).
//!
//! Wire format mirrors `super::server::handle_connection`:
//!
//! 1. Send one newline-delimited [`IpcHandshakeRequest`] line.
//! 2. Read one newline-delimited [`IpcHandshakeResponse`] line.
//! 3. Validate using [`validate_handshake`]; bail if the daemon
//!    rejected the handshake or reported a protocol mismatch.
//! 4. After handshake, [`DaemonClient::send_frame`] writes a typed
//!    `ClientFrame` JSON line and [`DaemonClient::read_frame`]
//!    deserializes the daemon's response (`DaemonFrame::Ack` /
//!    `Event` / `Error` / `Status`).
//!
//! Phase H1 (board projection daemon broadcast) uses this client
//! through [`crate::daemon_publisher::publish_event`] and
//! [`crate::daemon_subscriber::DaemonSubscriber`]. Phase H2-H4 will
//! reuse the same primitives for runtime status / hook events /
//! launch lifecycle without changing this module's surface — the
//! typed frame schema is already extensible via new
//! `ClientFrame` / `DaemonFrame` variants.

use gwt_core::daemon::{
    validate_handshake, DaemonEndpoint, IpcHandshakeRequest, IpcHandshakeResponse,
    DAEMON_PROTOCOL_VERSION,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use super::transport::{check_server_identity, IpcReadHalf, IpcStream, IpcWriteHalf};

/// Connected, post-handshake daemon client.
///
/// `DaemonClient` owns the split read/write halves of the underlying
/// `IpcStream`; dropping the value closes the connection.
pub struct DaemonClient {
    reader: BufReader<IpcReadHalf>,
    writer: IpcWriteHalf,
}

/// Why [`DaemonClient::connect_classified`] did not produce a client.
#[derive(Debug)]
pub(crate) enum DaemonConnectError {
    /// Nothing serves the endpoint's bind; the descriptor is stale.
    Unreachable(String),
    /// Any other failure, including a live daemon refusing the handshake.
    Failed(String),
}

impl DaemonConnectError {
    pub(crate) fn into_message(self) -> String {
        match self {
            Self::Unreachable(message) | Self::Failed(message) => message,
        }
    }
}

impl DaemonClient {
    /// Connect to the daemon at `endpoint.bind` and complete the
    /// handshake. The returned client is ready for [`Self::send_frame`].
    pub async fn connect(endpoint: &DaemonEndpoint) -> Result<Self, String> {
        Self::connect_classified(endpoint)
            .await
            .map_err(DaemonConnectError::into_message)
    }

    /// [`Self::connect`], but reports separately an endpoint whose bind
    /// nobody serves (Unix ECONNREFUSED / missing socket, Windows missing
    /// pipe). Such a descriptor is stale: no live daemon can be behind it.
    pub(crate) async fn connect_classified(
        endpoint: &DaemonEndpoint,
    ) -> Result<Self, DaemonConnectError> {
        if endpoint.protocol_version != DAEMON_PROTOCOL_VERSION {
            return Err(DaemonConnectError::Failed(format!(
                "incompatible daemon protocol: actual={}, expected={DAEMON_PROTOCOL_VERSION}; use a compatible gwtd build before retrying",
                endpoint.protocol_version
            )));
        }
        let stream = IpcStream::connect(&endpoint.bind).await.map_err(|err| {
            let message = if crate::process::host_process_liveness(endpoint.pid) == Some(false) {
                format!(
                    "daemon owner exited (pid={}, bind={}): {err}; retry after the supervisor restarts the daemon",
                    endpoint.pid, endpoint.bind
                )
            } else {
                format!("daemon connect failed ({}): {err}", endpoint.bind)
            };
            if matches!(
                err.kind(),
                std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound
            ) {
                DaemonConnectError::Unreachable(message)
            } else {
                DaemonConnectError::Failed(message)
            }
        })?;
        Self::handshake(stream, endpoint)
            .await
            .map_err(DaemonConnectError::Failed)
    }

    async fn handshake(stream: IpcStream, endpoint: &DaemonEndpoint) -> Result<Self, String> {
        check_server_identity(&stream, endpoint.pid)?;
        let (read_half, mut write_half) = stream.into_split();
        let mut reader = BufReader::new(read_half);

        let request = IpcHandshakeRequest {
            protocol_version: DAEMON_PROTOCOL_VERSION,
            auth_token: endpoint.auth_token.clone(),
            scope: endpoint.scope.clone(),
        };
        write_json_line(&mut write_half, &request).await?;

        let response: IpcHandshakeResponse = read_json_line(&mut reader)
            .await?
            .ok_or_else(|| "daemon closed connection during handshake".to_string())?;

        validate_handshake(endpoint, &request, &response)
            .map_err(|err| format!("daemon handshake validation failed: {err}"))?;

        Ok(Self {
            reader,
            writer: write_half,
        })
    }

    /// Send one newline-delimited JSON frame to the daemon.
    pub async fn send_frame<T: serde::Serialize>(&mut self, value: &T) -> Result<(), String> {
        write_json_line(&mut self.writer, value).await
    }

    /// Read a typed JSON frame from the daemon. The caller picks the
    /// concrete `T` (typically `DaemonFrame`) so the deserializer
    /// validates the wire shape against the protocol enum.
    pub async fn read_frame<T: serde::de::DeserializeOwned>(&mut self) -> Result<T, String> {
        read_json_line(&mut self.reader)
            .await?
            .ok_or_else(|| "daemon closed connection while awaiting frame".to_string())
    }
}

async fn write_json_line<T, W>(writer: &mut W, value: &T) -> Result<(), String>
where
    T: serde::Serialize,
    W: tokio::io::AsyncWrite + Unpin,
{
    let mut payload =
        serde_json::to_vec(value).map_err(|err| format!("frame serialize failed: {err}"))?;
    payload.push(b'\n');
    writer
        .write_all(&payload)
        .await
        .map_err(|err| format!("frame write failed: {err}"))?;
    Ok(())
}

async fn read_json_line<T>(reader: &mut BufReader<IpcReadHalf>) -> Result<Option<T>, String>
where
    T: serde::de::DeserializeOwned,
{
    let mut line = String::new();
    let n = reader
        .read_line(&mut line)
        .await
        .map_err(|err| format!("frame read failed: {err}"))?;
    if n == 0 {
        return Ok(None);
    }
    let trimmed = line.trim_end();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let value =
        serde_json::from_str(trimmed).map_err(|err| format!("frame parse failed: {err}"))?;
    Ok(Some(value))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gwt_core::daemon::{
        ClientFrame, DaemonEndpoint, DaemonFrame, HookEnvelope, RuntimeScope, RuntimeTarget,
        DAEMON_PROTOCOL_VERSION,
    };
    use tempfile::TempDir;

    use super::DaemonClient;
    use crate::cli::daemon::{broadcast::BroadcastHub, server};
    use crate::project_runtime::events::{OwnerCommand, OwnerRequest};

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

    #[tokio::test]
    async fn issue_4193_client_rejects_incompatible_endpoints_before_connecting() {
        let temp = TempDir::new().expect("tempdir");
        let mut endpoint = sample_endpoint(
            sample_scope(&temp),
            &temp.path().join("absent.sock"),
            "token",
        );
        for actual in [DAEMON_PROTOCOL_VERSION - 1, DAEMON_PROTOCOL_VERSION + 1] {
            endpoint.protocol_version = actual;
            let error = DaemonClient::connect(&endpoint)
                .await
                .err()
                .expect("incompatible endpoints must be rejected before connecting");
            assert!(error.contains(&format!("actual={actual}")), "{error}");
            assert!(
                error.contains(&format!("expected={DAEMON_PROTOCOL_VERSION}")),
                "{error}"
            );
        }
    }

    #[tokio::test]
    async fn exited_daemon_connect_error_names_the_dead_owner_and_recovery() {
        let temp = TempDir::new().expect("tempdir");
        let mut endpoint =
            sample_endpoint(sample_scope(&temp), &temp.path().join("dead.sock"), "dead");
        endpoint.pid = u32::MAX;
        let error = DaemonClient::connect(&endpoint)
            .await
            .err()
            .expect("an exited daemon cannot accept a connection");
        assert!(error.contains("daemon owner exited"), "{error}");
        assert!(error.contains(&endpoint.pid.to_string()), "{error}");
        assert!(error.contains("supervisor"), "{error}");
    }

    #[tokio::test]
    async fn client_connects_to_daemon_and_round_trips_a_frame() {
        let temp = gwt_core::test_support::socket_tempdir().expect("tempdir");
        let scope = sample_scope(&temp);
        let socket_path = temp.path().join("daemon.sock");
        let endpoint_path = temp.path().join("endpoint.json");
        let endpoint = sample_endpoint(scope.clone(), &socket_path, "client-secret");

        let server_endpoint = endpoint.clone();
        let server_socket = socket_path.clone();
        let server_endpoint_path = endpoint_path.clone();
        let server_hub = BroadcastHub::new();
        let server_handle = server::spawn_server(
            server_endpoint,
            server_socket,
            server_endpoint_path,
            server_hub,
        )
        .expect("bind test server");
        let owner = server_handle.owner.clone();

        assert!(
            crate::cli::daemon::transport::bind_is_present(&socket_path),
            "test server must bind before returning its task handle"
        );

        let mut client = DaemonClient::connect(&endpoint)
            .await
            .expect("client connects");

        let hook_frame = ClientFrame::Hook(HookEnvelope {
            protocol_version: DAEMON_PROTOCOL_VERSION,
            scope: scope.clone(),
            hook_name: "runtime-state".to_string(),
            session_id: None,
            cwd: temp.path().to_path_buf(),
            payload: serde_json::json!({}),
        });
        client.send_frame(&hook_frame).await.expect("send frame");

        let ack: DaemonFrame = client.read_frame().await.expect("read ack");
        assert_eq!(ack, DaemonFrame::Ack);

        // Send a Subscribe frame and confirm it also acks.
        let subscribe = ClientFrame::Subscribe {
            channels: vec!["board".to_string()],
            gui_window: false,
        };
        client.send_frame(&subscribe).await.expect("send subscribe");
        let ack2: DaemonFrame = client.read_frame().await.expect("read second ack");
        assert_eq!(ack2, DaemonFrame::Ack);

        drop(client);
        server_handle.shutdown().await;
        assert!(
            owner
                .request(OwnerRequest {
                    project_key: scope.repo_hash,
                    command: OwnerCommand::Health,
                })
                .await
                .is_err(),
            "fixture shutdown must drain its physical owner"
        );
    }

    #[tokio::test]
    async fn client_handshake_fails_when_auth_token_mismatches() {
        let temp = gwt_core::test_support::socket_tempdir().expect("tempdir");
        let scope = sample_scope(&temp);
        let socket_path = temp.path().join("daemon.sock");
        let endpoint_path = temp.path().join("endpoint.json");
        let server_endpoint = sample_endpoint(scope.clone(), &socket_path, "expected");

        let server_endpoint_clone = server_endpoint.clone();
        let server_socket = socket_path.clone();
        let server_endpoint_path = endpoint_path.clone();
        let server_hub = BroadcastHub::new();
        let server_handle = server::spawn_server(
            server_endpoint_clone,
            server_socket,
            server_endpoint_path,
            server_hub,
        )
        .expect("bind test server");

        // Client uses a different auth_token than the daemon expects.
        let mut bad_endpoint = server_endpoint.clone();
        bad_endpoint.auth_token = "wrong-token".to_string();

        let result = DaemonClient::connect(&bad_endpoint).await;
        assert!(result.is_err(), "client connect should fail");
        let message = result.err().unwrap();
        assert!(
            message.contains("handshake")
                || message.contains("token")
                || message.contains("rejected"),
            "unexpected error message: {message}"
        );

        server_handle.shutdown().await;
    }

    #[tokio::test]
    async fn client_handshake_fails_when_protocol_version_mismatches() {
        let temp = gwt_core::test_support::socket_tempdir().expect("tempdir");
        let scope = sample_scope(&temp);
        let socket_path = temp.path().join("daemon.sock");
        let endpoint_path = temp.path().join("endpoint.json");
        let server_endpoint = sample_endpoint(scope.clone(), &socket_path, "tok");

        let server_endpoint_clone = server_endpoint.clone();
        let server_socket = socket_path.clone();
        let server_endpoint_path = endpoint_path.clone();
        let server_hub = BroadcastHub::new();
        let server_handle = server::spawn_server(
            server_endpoint_clone,
            server_socket,
            server_endpoint_path,
            server_hub,
        )
        .expect("bind test server");

        let mut bad_endpoint = server_endpoint.clone();
        bad_endpoint.protocol_version = DAEMON_PROTOCOL_VERSION + 99;

        let result = DaemonClient::connect(&bad_endpoint).await;
        assert!(result.is_err(), "client connect should fail");

        server_handle.shutdown().await;
    }

    #[tokio::test]
    async fn client_status_request_returns_daemon_snapshot() {
        // The initial monitor load runs after spawn_server returns, on this
        // current-thread runtime. Keep its fixture budget pinned through Status.
        let _prefs_budget = server::pin_prefs_hang_guard();
        let temp = gwt_core::test_support::socket_tempdir().expect("tempdir");
        let scope = sample_scope(&temp);
        let socket_path = temp.path().join("daemon.sock");
        let endpoint_path = temp.path().join("endpoint.json");
        let endpoint = sample_endpoint(scope.clone(), &socket_path, "status-secret");

        let server_endpoint = endpoint.clone();
        let server_socket = socket_path.clone();
        let server_endpoint_path = endpoint_path.clone();
        let server_hub = BroadcastHub::new();
        // Pre-create one channel so the snapshot has a known nonzero
        // value to assert against.
        let _initial_rx = server_hub.subscribe("warmup");
        let server_handle = server::spawn_server(
            server_endpoint,
            server_socket,
            server_endpoint_path,
            server_hub,
        )
        .expect("bind test server");

        let mut client = DaemonClient::connect(&endpoint)
            .await
            .expect("client connects");

        client
            .send_frame(&ClientFrame::Status)
            .await
            .expect("send status");
        let frame: DaemonFrame = client.read_frame().await.expect("read status");
        match frame {
            DaemonFrame::Status(status) => {
                assert_eq!(status.protocol_version, DAEMON_PROTOCOL_VERSION);
                assert_eq!(status.daemon_version, "test-daemon");
                // uptime_seconds may be 0 for very fast tests; just check
                // that the field exists in the response by reading it.
                let _uptime = status.uptime_seconds;
                assert!(
                    status.broadcast_channels >= 1,
                    "expected at least the warmup channel, got {}",
                    status.broadcast_channels
                );
                // The asking client itself counts as one connection;
                // the daemon should always report >= 1 from inside the
                // ClientFrame::Status arm.
                assert!(
                    status.connections >= 1,
                    "expected at least one tracked connection, got {}",
                    status.connections
                );
                let issue_monitor = status
                    .issue_monitor
                    .expect("live daemon exposes Issues projection");
                assert_eq!(issue_monitor["queue"], serde_json::json!([]));
            }
            other => panic!("expected Status frame, got: {other:?}"),
        }

        drop(client);
        server_handle.shutdown().await;
    }

    #[tokio::test]
    async fn publish_frame_fans_out_to_subscriber_through_daemon() {
        let temp = gwt_core::test_support::socket_tempdir().expect("tempdir");
        let scope = sample_scope(&temp);
        let socket_path = temp.path().join("daemon.sock");
        let endpoint_path = temp.path().join("endpoint.json");
        let endpoint = sample_endpoint(scope.clone(), &socket_path, "publish-secret");

        let server_endpoint = endpoint.clone();
        let server_socket = socket_path.clone();
        let server_endpoint_path = endpoint_path.clone();
        let server_hub = BroadcastHub::new();
        let server_handle = server::spawn_server(
            server_endpoint,
            server_socket,
            server_endpoint_path,
            server_hub,
        )
        .expect("bind test server");

        // Client A: subscribes to "board" and waits for events.
        let mut subscriber = DaemonClient::connect(&endpoint).await.expect("subscriber");
        subscriber
            .send_frame(&ClientFrame::Subscribe {
                channels: vec!["board".to_string()],
                gui_window: false,
            })
            .await
            .expect("subscribe send");
        let sub_ack: DaemonFrame = subscriber.read_frame().await.expect("subscribe ack");
        assert_eq!(sub_ack, DaemonFrame::Ack);

        // Client B: publishes a payload via ClientFrame::Publish.
        let mut publisher = DaemonClient::connect(&endpoint).await.expect("publisher");
        let payload = serde_json::json!({"entries": 9});
        publisher
            .send_frame(&ClientFrame::Publish {
                channel: "board".to_string(),
                payload: payload.clone(),
            })
            .await
            .expect("publish send");
        let pub_ack: DaemonFrame = publisher.read_frame().await.expect("publish ack");
        assert_eq!(pub_ack, DaemonFrame::Ack);

        // Subscriber must observe the matching Event frame.
        let event: DaemonFrame = tokio::time::timeout(
            Duration::from_millis(500),
            subscriber.read_frame::<DaemonFrame>(),
        )
        .await
        .expect("subscriber read timeout")
        .expect("subscriber read");
        assert_eq!(
            event,
            DaemonFrame::Event {
                channel: "board".to_string(),
                payload,
            }
        );

        drop(subscriber);
        drop(publisher);
        server_handle.shutdown().await;
    }

    #[tokio::test]
    async fn publish_fans_out_to_multiple_subscribers_on_same_channel() {
        // Locks in the multi-subscriber fan-out invariant: a single
        // `ClientFrame::Publish` reaches every connection that has
        // subscribed to the same channel. Phase H2-H4 will rely on
        // this — runtime status / hook events / launch lifecycle all
        // assume "broadcast to N gwt instances" is the default.
        let temp = gwt_core::test_support::socket_tempdir().expect("tempdir");
        let scope = sample_scope(&temp);
        let socket_path = temp.path().join("daemon.sock");
        let endpoint_path = temp.path().join("endpoint.json");
        let endpoint = sample_endpoint(scope.clone(), &socket_path, "fan-out-secret");

        let server_endpoint = endpoint.clone();
        let server_socket = socket_path.clone();
        let server_endpoint_path = endpoint_path.clone();
        let server_hub = BroadcastHub::new();
        let server_handle = server::spawn_server(
            server_endpoint,
            server_socket,
            server_endpoint_path,
            server_hub,
        )
        .expect("bind test server");

        // Three independent subscribers on the same "board" channel.
        let mut subscribers = Vec::with_capacity(3);
        for _ in 0..3 {
            let mut client = DaemonClient::connect(&endpoint)
                .await
                .expect("subscriber connects");
            client
                .send_frame(&ClientFrame::Subscribe {
                    channels: vec!["board".to_string()],
                    gui_window: false,
                })
                .await
                .expect("subscribe send");
            let ack: DaemonFrame = client.read_frame().await.expect("subscribe ack");
            assert_eq!(ack, DaemonFrame::Ack);
            subscribers.push(client);
        }

        // Single publisher, single Publish frame.
        let mut publisher = DaemonClient::connect(&endpoint)
            .await
            .expect("publisher connects");
        let payload = serde_json::json!({"entries": 11});
        publisher
            .send_frame(&ClientFrame::Publish {
                channel: "board".to_string(),
                payload: payload.clone(),
            })
            .await
            .expect("publish send");
        let pub_ack: DaemonFrame = publisher.read_frame().await.expect("publish ack");
        assert_eq!(pub_ack, DaemonFrame::Ack);

        // Every subscriber must observe the same Event payload.
        let expected = DaemonFrame::Event {
            channel: "board".to_string(),
            payload,
        };
        for (idx, mut client) in subscribers.into_iter().enumerate() {
            let event: DaemonFrame = tokio::time::timeout(
                Duration::from_millis(500),
                client.read_frame::<DaemonFrame>(),
            )
            .await
            .unwrap_or_else(|_| panic!("subscriber {idx} timeout"))
            .unwrap_or_else(|err| panic!("subscriber {idx} read: {err}"));
            assert_eq!(
                event, expected,
                "subscriber {idx} got unexpected frame: {event:?}"
            );
            drop(client);
        }

        drop(publisher);
        server_handle.shutdown().await;
    }

    #[tokio::test]
    async fn subscribed_client_receives_published_broadcast_events() {
        let temp = gwt_core::test_support::socket_tempdir().expect("tempdir");
        let scope = sample_scope(&temp);
        let socket_path = temp.path().join("daemon.sock");
        let endpoint_path = temp.path().join("endpoint.json");
        let endpoint = sample_endpoint(scope.clone(), &socket_path, "broadcast-secret");

        let server_endpoint = endpoint.clone();
        let server_socket = socket_path.clone();
        let server_endpoint_path = endpoint_path.clone();
        // Pass a hub clone the test keeps so we can publish into it.
        let server_hub = BroadcastHub::new();
        let publisher = server_hub.clone();
        let server_handle = server::spawn_server(
            server_endpoint,
            server_socket,
            server_endpoint_path,
            server_hub,
        )
        .expect("bind test server");

        let mut client = DaemonClient::connect(&endpoint)
            .await
            .expect("client connects");

        // Subscribe to the "board" channel and wait for the ack so we
        // know the per-channel forwarder has been spawned before we
        // publish.
        let subscribe = ClientFrame::Subscribe {
            channels: vec!["board".to_string()],
            gui_window: false,
        };
        client.send_frame(&subscribe).await.expect("send subscribe");
        let subscribe_ack: DaemonFrame = client.read_frame().await.expect("subscribe ack");
        assert_eq!(subscribe_ack, DaemonFrame::Ack);

        // Publish a board event into the hub from outside the daemon
        // (Phase H1 GREEN will make a real handler call this).
        let event = DaemonFrame::Event {
            channel: "board".to_string(),
            payload: serde_json::json!({"entries": 7}),
        };
        // Retry briefly: the per-channel forwarder may need a moment to
        // register on the broadcast::Sender after the Subscribe ack.
        let mut delivered = 0;
        for _ in 0..20 {
            delivered = publisher.publish("board", event.clone());
            if delivered > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(
            delivered > 0,
            "expected hub to have at least one subscriber"
        );

        let received: DaemonFrame = tokio::time::timeout(
            Duration::from_millis(500),
            client.read_frame::<DaemonFrame>(),
        )
        .await
        .expect("event timeout")
        .expect("read event");
        assert_eq!(received, event);

        drop(client);
        server_handle.shutdown().await;
    }
}
