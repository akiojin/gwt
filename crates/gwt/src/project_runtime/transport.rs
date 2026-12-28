//! Loopback private GUI control is separate from the capability agent listener.
use super::{
    events::{OwnerEvent, OwnerRequest},
    owner::{OwnerHandle, OwnerState},
    presence::GuiDetach,
};
use crate::{
    agent_capability::{constant_time_token_eq, AgentCapabilityIssuer, AgentCapabilityRegistry},
    project_transport::{
        agent_bridge_bind_ip, agent_router, AccessLogSink, ClientHub, TransportState,
    },
};
use axum::{
    extract::{
        ws::{Message, WebSocket},
        State, WebSocketUpgrade,
    },
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use std::{
    net::{SocketAddr, TcpListener},
    sync::Arc,
};

pub(crate) struct BoundProjectTransport {
    private_listener: TcpListener,
    agent_listener: TcpListener,
    pub(crate) private_url: String,
    pub(crate) owner: OwnerHandle,
    state: PrivateState,
    agent_state: TransportState,
}
#[derive(Clone)]
struct PrivateState {
    token: String,
    project_key: String,
    owner: OwnerHandle,
}
/// Agents that outlived the previous owner still call the port they were
/// started with (Issue #9051).
fn bind_agent_listener(project_key: &str) -> std::io::Result<TcpListener> {
    let ip = agent_bridge_bind_ip();
    let in_use = super::seat_takeover::agent_ports_in_use(project_key);
    if let Some(port) = in_use.own {
        match TcpListener::bind(SocketAddr::new(ip, port)) {
            Ok(listener) => return Ok(listener),
            Err(error) => {
                tracing::error!(target: "gwt.owner.recovery", port, %error,
                "running agents cannot report to this owner: their port is taken")
            }
        }
    }
    bind_lasting_port(ip, &in_use.other_projects)
}

/// Ports that no system hands out by itself: Linux begins at 32768, macOS and
/// Windows at 49152.
const LASTING_PORTS: std::ops::Range<u16> = 20_000..30_000;

/// A port the next owner can get back. Between two owners nobody holds it, and
/// one from the system's own range could go to any program in that moment.
/// The agents that report to it would then be ended.
fn bind_lasting_port(
    ip: std::net::IpAddr,
    taken: &std::collections::HashSet<u16>,
) -> std::io::Result<TcpListener> {
    let ports = u32::from(LASTING_PORTS.end - LASTING_PORTS.start);
    // Every project of a person starts its own owner, so do not all begin at
    // the same port.
    let first = uuid::Uuid::new_v4().as_u128() % u128::from(ports);
    (0..64)
        .map(|step| LASTING_PORTS.start + ((first as u32 + step) % ports) as u16)
        .filter(|port| !taken.contains(port))
        .find_map(|port| TcpListener::bind(SocketAddr::new(ip, port)).ok())
        // This machine may keep the whole range for something else.
        .map_or_else(|| TcpListener::bind(SocketAddr::new(ip, 0)), Ok)
}
impl BoundProjectTransport {
    pub(crate) fn bind(endpoint: &gwt_core::daemon::DaemonEndpoint) -> std::io::Result<Self> {
        let private_listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
        let agent_listener = bind_agent_listener(&endpoint.scope.repo_hash)?;
        private_listener.set_nonblocking(true)?;
        agent_listener.set_nonblocking(true)?;
        let private_url = format!("http://{}", private_listener.local_addr()?);
        let agent_port = agent_listener.local_addr()?.port();
        let capabilities = AgentCapabilityRegistry::default();
        let clients = ClientHub::default();
        let issuer = AgentCapabilityIssuer::new(
            format!("http://127.0.0.1:{agent_port}/internal/hook-live"),
            format!("ws://127.0.0.1:{agent_port}/internal/pane-ws"),
            format!("ws://127.0.0.1:{agent_port}/internal/pane-ws"),
            capabilities.clone(),
        );
        crate::cli::host_contract::mark_host_process();
        let host_instance_id = uuid::Uuid::new_v4().to_string();
        let owner = OwnerState::start(
            endpoint.scope.project_root.clone(),
            endpoint.scope.repo_hash.clone(),
            clients.clone(),
            issuer,
            host_instance_id.clone(),
            endpoint.startup_intent,
        );
        let sink = owner.clone();
        let agent_state = TransportState::new(
            clients,
            capabilities,
            host_instance_id,
            Arc::new(move |event| sink.transport_event(event)),
        );
        Ok(Self {
            private_listener,
            agent_listener,
            private_url,
            state: PrivateState {
                token: endpoint.auth_token.clone(),
                project_key: endpoint.scope.repo_hash.clone(),
                owner: owner.clone(),
            },
            owner,
            agent_state,
        })
    }
    pub(crate) fn serve(self) -> std::io::Result<ProjectTransportTask> {
        let private = tokio::net::TcpListener::from_std(self.private_listener)?;
        let agent = tokio::net::TcpListener::from_std(self.agent_listener)?;
        let router = Router::new()
            .route("/private/project/command", post(command))
            .route("/private/project/events", get(events))
            .with_state(self.state);
        let private_task = tokio::spawn(async move {
            if let Err(error) = axum::serve(private, router).await {
                tracing::error!(%error, "private project transport failed");
            }
        });
        let router = agent_router(self.agent_state, AccessLogSink::default());
        let agent_task = tokio::spawn(async move {
            if let Err(error) = axum::serve(
                agent,
                router.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            {
                tracing::error!(%error, "project agent transport failed");
            }
        });
        Ok(ProjectTransportTask {
            private_task,
            agent_task,
            owner: self.owner,
        })
    }
}
pub(crate) struct ProjectTransportTask {
    private_task: tokio::task::JoinHandle<()>,
    agent_task: tokio::task::JoinHandle<()>,
    owner: OwnerHandle,
}
impl ProjectTransportTask {
    pub(crate) fn residency(
        &self,
    ) -> tokio::sync::watch::Receiver<super::presence::ResidencySnapshot> {
        self.owner.residency()
    }
    pub(crate) async fn shutdown(self) {
        // Keep authenticated exact cleanup retries reachable while draining.
        self.owner.shutdown().await;
        self.private_task.abort();
        self.agent_task.abort();
    }
}
fn authorized(headers: &HeaderMap, state: &PrivateState) -> bool {
    headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .is_some_and(|token| constant_time_token_eq(token, &state.token))
}
async fn command(
    State(state): State<PrivateState>,
    headers: HeaderMap,
    Json(request): Json<OwnerRequest>,
) -> Response {
    if !authorized(&headers, &state) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    match state.owner.request(request).await {
        Ok(reply) => Json(reply).into_response(),
        Err(error) => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({"error":error})),
        )
            .into_response(),
    }
}
struct GuiPresenceLease {
    owner: OwnerHandle,
    id: u64,
    detach: GuiDetach,
}
impl Drop for GuiPresenceLease {
    fn drop(&mut self) {
        self.owner.detach_gui(self.id, self.detach);
    }
}

async fn events(
    State(state): State<PrivateState>,
    headers: HeaderMap,
    websocket: WebSocketUpgrade,
) -> Response {
    if !authorized(&headers, &state) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    // Subscribe before publishing presence: no event may fall into an attach gap.
    let receiver = state.owner.subscribe();
    let presence = if headers
        .get("x-gwt-gui-presence")
        .is_some_and(|value| value == "1")
    {
        let gui_instance = match headers.get(super::presence::GUI_INSTANCE_HEADER) {
            Some(value) => match value
                .to_str()
                .ok()
                .and_then(|value| uuid::Uuid::parse_str(value).ok())
            {
                Some(instance) => instance,
                None => return StatusCode::BAD_REQUEST.into_response(),
            },
            // Older clients supply no grouping evidence. Keep each legacy
            // connection independent instead of inheriting another GUI's Quit.
            None => uuid::Uuid::new_v4(),
        };
        match state.owner.attach_gui(gui_instance).await {
            Ok(id) => Some(GuiPresenceLease {
                owner: state.owner.clone(),
                id,
                detach: Default::default(),
            }),
            Err(error) => {
                return (
                    StatusCode::CONFLICT,
                    Json(serde_json::json!({"error":error})),
                )
                    .into_response()
            }
        }
    } else {
        None
    };
    upgrade_event_socket(websocket, &headers, receiver, presence, state.project_key)
}

fn upgrade_event_socket(
    websocket: WebSocketUpgrade,
    headers: &HeaderMap,
    receiver: tokio::sync::broadcast::Receiver<OwnerEvent>,
    presence: Option<GuiPresenceLease>,
    project_key: String,
) -> Response {
    use super::output_wire::{
        OutputCodec, OUTPUT_WIRE_HEADER, OUTPUT_WIRE_PANES_HEADER, OUTPUT_WIRE_VERSION,
    };
    let output = headers
        .get(OUTPUT_WIRE_HEADER)
        .filter(|value| *value == OUTPUT_WIRE_VERSION)
        .map(|_| {
            let panes = headers
                .get(OUTPUT_WIRE_PANES_HEADER)
                .and_then(|panes| panes.to_str().ok()?.parse().ok());
            OutputCodec::for_panes(panes.unwrap_or(1))
        });
    websocket
        .on_upgrade(move |socket| async move {
            let mut presence = presence;
            let detach = event_socket(socket, receiver, project_key, output).await;
            if let Some(presence) = presence.as_mut() {
                presence.detach = detach;
            }
        })
        .into_response()
}
/// Relay the owner's events until the client leaves, and say why it left.
async fn event_socket(
    socket: WebSocket,
    mut receiver: tokio::sync::broadcast::Receiver<OwnerEvent>,
    project_key: String,
    mut output: Option<super::output_wire::OutputCodec>,
) -> GuiDetach {
    use futures_util::{SinkExt, StreamExt};
    let (mut writer, mut reader) = socket.split();
    loop {
        tokio::select! {
            message = reader.next() => match message {
                Some(Ok(Message::Close(frame))) => {
                    return GuiDetach::from_close_reason(frame.as_ref().map(|frame| frame.reason.as_str()));
                },
                None | Some(Err(_)) => return GuiDetach::Lost,
                _ => {},
            },
            event = receiver.recv() => {
                let event = match event {
                    Ok(event) => event,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(discarded_count)) => {
                        tracing::debug!(
                            target: "gwt.terminal.delivery",
                            stage = "owner_broadcast_lag",
                            process_id = std::process::id(),
                            project_key = project_key.as_str(),
                            discarded_count,
                            "private owner broadcast discarded observations"
                        );
                        OwnerEvent::Invalidated
                    },
                    Err(_) => return GuiDetach::Lost,
                };
                let payload = match &mut output {
                    Some(output) if matches!(&event, OwnerEvent::Output { .. }) => {
                        Message::Binary(output.encode(event).expect("owner output event").into())
                    }
                    _ => Message::Text(serde_json::to_string(&event).expect("private event serializes").into()),
                };
                let send = writer.send(payload);
                futures_util::pin_mut!(send);
                loop {
                    tokio::select! {
                        result = &mut send => {
                            if result.is_err() {
                                return last_detach(&mut reader).await;
                            }
                            break;
                        },
                        message = reader.next() => match message {
                            Some(Ok(Message::Close(frame))) => {
                                return GuiDetach::from_close_reason(frame.as_ref().map(|frame| frame.reason.as_str()));
                            },
                            None | Some(Err(_)) => return GuiDetach::Lost,
                            _ => {},
                        },
                    }
                }
            }
        }
    }
}

/// Why a client left that no longer takes what is written to it. It may have
/// told its reason and ended before this socket was read again.
async fn last_detach<S, E>(reader: &mut S) -> GuiDetach
where
    S: futures_util::Stream<Item = Result<Message, E>> + Unpin,
{
    use futures_util::StreamExt;
    let told = async {
        while let Some(Ok(message)) = reader.next().await {
            if let Message::Close(frame) = message {
                return GuiDetach::from_close_reason(
                    frame.as_ref().map(|frame| frame.reason.as_str()),
                );
            }
        }
        GuiDetach::Lost
    };
    tokio::time::timeout(std::time::Duration::from_secs(1), told)
        .await
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{pin_mut, StreamExt};
    use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message as ClientMessage};

    /// seat-host AC-019: agents that go on without an owner keep reporting to
    /// this port, so the system must not give it to another program meanwhile.
    #[test]
    fn the_agent_port_is_not_one_the_system_hands_out() {
        let ip = agent_bridge_bind_ip();
        let taken = Default::default();
        let held: Vec<_> = (0..8)
            .map(|_| bind_lasting_port(ip, &taken).unwrap())
            .collect();
        for listener in held {
            let port = listener.local_addr().unwrap().port();
            assert!(LASTING_PORTS.contains(&port), "{port}");
        }
        #[cfg(target_os = "linux")]
        {
            let range = std::fs::read_to_string("/proc/sys/net/ipv4/ip_local_port_range").unwrap();
            let first: u16 = range.split_whitespace().next().unwrap().parse().unwrap();
            assert!(LASTING_PORTS.end <= first, "the system hands out {range}");
        }
    }

    /// seat-host AC-019: an update restarts the owner of every project at about
    /// the same time, and the agents of one must keep their port from the rest.
    #[test]
    fn the_agent_port_is_not_one_another_project_waits_for() {
        let ip = agent_bridge_bind_ip();
        let free = LASTING_PORTS.start + 7;
        let taken = LASTING_PORTS
            .filter(|port| port % 32 != free % 32)
            .collect();
        for _ in 0..8 {
            let listener = bind_lasting_port(ip, &taken).unwrap();
            let port = listener.local_addr().unwrap().port();
            assert!(!taken.contains(&port), "{port}");
        }
    }

    #[tokio::test]
    async fn private_output_wire_negotiates_only_for_clients_that_request_it() {
        let home = tempfile::tempdir().unwrap();
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let (sender, _) = tokio::sync::broadcast::channel(4);
        let relay = sender.clone();
        let router = Router::new().route(
            "/private/project/events",
            get(move |headers: HeaderMap, websocket: WebSocketUpgrade| {
                let receiver = relay.subscribe();
                async move {
                    upgrade_event_socket(websocket, &headers, receiver, None, "fixture".into())
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

        // test-hygiene: allow-wall-clock-deadline Bounds real socket setup and message delivery.
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            let url = format!("ws://{address}/private/project/events");
            let (mut legacy, _) = tokio_tungstenite::connect_async(url.as_str())
                .await
                .unwrap();
            let mut request = url.into_client_request().unwrap();
            request.headers_mut().insert(
                crate::project_runtime::output_wire::OUTPUT_WIRE_HEADER,
                crate::project_runtime::output_wire::OUTPUT_WIRE_VERSION
                    .parse()
                    .unwrap(),
            );
            let (mut binary, _) = tokio_tungstenite::connect_async(request).await.unwrap();

            let scope = gwt_core::daemon::RuntimeScope::new(
                "abcdef0123456789",
                "feedfacecafebeef",
                home.path().into(),
                gwt_core::daemon::RuntimeTarget::Host,
            )
            .unwrap();
            let mut endpoint = gwt_core::daemon::DaemonEndpoint::new(
                scope,
                std::process::id(),
                "unused".into(),
                "fixture".into(),
                "test".into(),
            );
            endpoint.project_transport_url = Some(format!("http://{address}"));
            let client =
                crate::project_runtime::client::ProjectRuntimeClient::new(&endpoint).unwrap();
            let current = client.events().await.unwrap();
            pin_mut!(current);
            let mut decoder = crate::project_runtime::output_wire::OutputCodec::default();
            for seq in [21, 22] {
                let output = OwnerEvent::Output {
                    id: "fixture-pane".into(),
                    incarnation: 3,
                    data: vec![27, 10, 0, 255],
                    seq,
                    previous_seq: Some(seq - 1),
                    screen: format!("fixed screen {seq}"),
                    screen_ansi: format!("\x1b[31mfixed screen {seq}").into_bytes(),
                    screen_seq: seq,
                };
                let expected = serde_json::to_value(&output).unwrap();
                sender.send(output).unwrap();
                let ClientMessage::Text(text) = legacy.next().await.unwrap().unwrap() else {
                    panic!("old clients must continue to receive a JSON text frame");
                };
                assert_eq!(
                    serde_json::from_str::<serde_json::Value>(&text).unwrap(),
                    expected
                );
                let ClientMessage::Binary(bytes) = binary.next().await.unwrap().unwrap() else {
                    panic!("the requested output format must be a binary frame");
                };
                assert_eq!(
                    serde_json::to_value(decoder.decode(&bytes).unwrap()).unwrap(),
                    expected
                );
                assert_eq!(
                    serde_json::to_value(current.next().await.unwrap().unwrap()).unwrap(),
                    expected
                );
            }
        })
        .await
        .unwrap();
        server.abort();
    }

    /// seat-host FR-025: GWT says that it quits and ends at once. An owner that
    /// is busy writing to it learns of that end first, and must still read why.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_client_that_told_why_it_leaves_is_heard_after_it_has_gone() {
        use futures_util::SinkExt;
        use tokio_tungstenite::tungstenite::protocol::{frame::coding::CloseCode, CloseFrame};
        for _ in 0..8 {
            let (sender, _) = tokio::sync::broadcast::channel(64);
            let relay = sender.clone();
            let (gone, left) = tokio::sync::watch::channel(false);
            let (told, mut reason) = tokio::sync::mpsc::unbounded_channel();
            let router = Router::new().route(
                "/",
                get(move |websocket: WebSocketUpgrade| {
                    let (receiver, mut left, told) =
                        (relay.subscribe(), left.clone(), told.clone());
                    async move {
                        websocket.on_upgrade(move |socket| async move {
                            left.wait_for(|gone| *gone).await.unwrap();
                            let detach =
                                event_socket(socket, receiver, "fixture".into(), None).await;
                            told.send(detach).unwrap();
                        })
                    }
                }),
            );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
            let (mut client, _) = tokio_tungstenite::connect_async(format!("ws://{address}/"))
                .await
                .unwrap();
            client
                .send(ClientMessage::Close(Some(CloseFrame {
                    code: CloseCode::Normal,
                    reason: super::super::presence::GUI_QUIT_CLOSE_REASON.into(),
                })))
                .await
                .unwrap();
            drop(client);
            for _ in 0..64 {
                sender.send(OwnerEvent::Invalidated).unwrap();
            }
            gone.send(true).unwrap();
            assert_eq!(reason.recv().await, Some(GuiDetach::Quit));
            server.abort();
        }
    }
}
