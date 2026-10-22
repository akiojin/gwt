//! Existing agent route contracts run against the daemon's shared router.
use super::*;
use crate::agent_capability::{AgentCapabilityIssuer, AgentSelfCloseCapabilityTicket};
use crate::{HookForwardTarget, RuntimeHookEventKind};
use std::{pin::Pin, task::{Context, Poll}};
use axum::extract::ws::Message as AxumMessage;
use futures_util::Sink;
use gwt_core::test_support::ScopedEnvVar;
use reqwest::StatusCode as HttpStatusCode;
use tokio::runtime::Runtime;
use tokio_tungstenite::{connect_async, tungstenite::{client::IntoClientRequest, Error as WebSocketError, Message as WebSocketMessage}};

#[derive(Clone, Default)]
struct TestProxy(Arc<Mutex<Vec<RecordedEvent>>>);
#[derive(Debug)]
enum RecordedEvent {
    RuntimeHook(RuntimeHookEvent),
    AgentFrontend { client_id:String, grant:AgentCapabilityGrant, request:AgentFrontendRequest },
    CommitAgentSelfClose { ticket:AgentSelfCloseCapabilityTicket },
    WorkspaceProjectionChanged,
}
impl TestProxy {
    fn stub() -> (Self, Arc<Mutex<Vec<RecordedEvent>>>) { let events=Arc::new(Mutex::new(Vec::new())); (Self(events.clone()),events) }
    fn send(&self,event:RecordedEvent) { self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(event); }
}
struct AgentTestServer {
    url:String, issuer:AgentCapabilityIssuer, access_log:AccessLogSink,
    servers:Vec<tokio::task::JoinHandle<()>>,
}
impl AgentTestServer {
    fn start(runtime:&Runtime, proxy:TestProxy, clients:ClientHub)->std::io::Result<Self> {
        crate::cli::host_contract::mark_host_process();
        let (browser, agent)=runtime.block_on(async { Ok::<_,std::io::Error>((
            tokio::net::TcpListener::bind("127.0.0.1:0").await?,
            tokio::net::TcpListener::bind((agent_bridge_bind_ip(),0)).await?,
        )) })?;
        let browser_addr=browser.local_addr()?; let agent_port=agent.local_addr()?.port();
        let capabilities=AgentCapabilityRegistry::default();
        let issuer=AgentCapabilityIssuer::new(format!("http://127.0.0.1:{agent_port}/internal/hook-live"),
            format!("ws://{browser_addr}/ws"),format!("ws://127.0.0.1:{agent_port}/internal/pane-ws"),capabilities.clone());
        let state=TransportState::new(clients,capabilities,"test-host".into(),Arc::new(move |event| match event {
            TransportEvent::RuntimeHook(event)=>proxy.send(RecordedEvent::RuntimeHook(event)),
            TransportEvent::AgentFrontend {client_id,grant,request}=>proxy.send(RecordedEvent::AgentFrontend {client_id,grant,request}),
            TransportEvent::WorkspaceProjectionChanged {..}=>proxy.send(RecordedEvent::WorkspaceProjectionChanged),
            _=>{},
        }));
        let access_log=AccessLogSink::default();
        async fn browser_ws(State(state):State<TransportState>,ws:WebSocketUpgrade)->Response {
            ws.on_upgrade(move |socket| client_session(socket,state,ClientScope::Hub)).into_response()
        }
        let browser_app=Router::new().route("/ws",get(browser_ws)).route("/healthz",get(||async { "ok" })).with_state(state.clone()).layer(middleware::from_fn_with_state(AccessLogPolicy::browser(access_log.clone()), access_log_middleware));
        let agent_app=agent_router(state,access_log.clone());
        let servers=vec![runtime.spawn(async move { axum::serve(browser,browser_app.into_make_service_with_connect_info::<SocketAddr>()).await.unwrap(); }),
            runtime.spawn(async move { axum::serve(agent,agent_app.into_make_service_with_connect_info::<SocketAddr>()).await.unwrap(); })];
        Ok(Self {url:format!("http://{browser_addr}/"),issuer,access_log,servers})
    }
    fn url(&self)->&str { &self.url }
    fn agent_capability_issuer(&self)->AgentCapabilityIssuer { self.issuer.clone() }
    fn access_log(&self)->&AccessLogSink { &self.access_log }
    fn hook_forward_target(&self)->HookForwardTarget { self.issuer.issue(&std::env::current_dir().unwrap(),"session-1").unwrap() }
    fn shutdown(&mut self) { for server in self.servers.drain(..) {server.abort();} }
}
impl Drop for AgentTestServer { fn drop(&mut self) {self.shutdown();} }

    struct FailingMessageSink;

    impl Sink<AxumMessage> for FailingMessageSink {
        type Error = &'static str;

        fn poll_ready(
            self: Pin<&mut Self>,
            _context: &mut Context<'_>,
        ) -> Poll<Result<(), Self::Error>> {
            Poll::Ready(Err("socket closed"))
        }

        fn start_send(self: Pin<&mut Self>, _item: AxumMessage) -> Result<(), Self::Error> {
            Err("socket closed")
        }

        fn poll_flush(
            self: Pin<&mut Self>,
            _context: &mut Context<'_>,
        ) -> Poll<Result<(), Self::Error>> {
            Poll::Ready(Ok(()))
        }

        fn poll_close(
            self: Pin<&mut Self>,
            _context: &mut Context<'_>,
        ) -> Poll<Result<(), Self::Error>> {
            Poll::Ready(Ok(()))
        }
    }

    struct PendingMessageSink;

    impl Sink<AxumMessage> for PendingMessageSink {
        type Error = &'static str;

        fn poll_ready(
            self: Pin<&mut Self>,
            _context: &mut Context<'_>,
        ) -> Poll<Result<(), Self::Error>> {
            Poll::Pending
        }

        fn start_send(self: Pin<&mut Self>, _item: AxumMessage) -> Result<(), Self::Error> {
            Ok(())
        }

        fn poll_flush(
            self: Pin<&mut Self>,
            _context: &mut Context<'_>,
        ) -> Poll<Result<(), Self::Error>> {
            Poll::Pending
        }

        fn poll_close(
            self: Pin<&mut Self>,
            _context: &mut Context<'_>,
        ) -> Poll<Result<(), Self::Error>> {
            Poll::Pending
        }
    }

    fn sample_runtime_hook_event() -> RuntimeHookEvent {
        RuntimeHookEvent {
            kind: RuntimeHookEventKind::RuntimeState,
            source_event: Some("PreToolUse".to_string()),
            gwt_session_id: Some("session-1".to_string()),
            continuation_readiness_nonce: None,
            agent_session_id: Some("agent-1".to_string()),
            project_root: Some("E:/gwt/test-repo".to_string()),
            branch: Some("feature/runtime".to_string()),
            status: Some("Running".to_string()),
            tool_name: Some("Bash".to_string()),
            message: None,
            occurred_at: "2026-04-21T00:00:00Z".to_string(),
        }
    }

    fn direct_acceptance_for_test(
        proxy: TestProxy,
        ticket_id: &str,
    ) -> AgentSelfCloseDirectAcceptance {
        AgentSelfCloseDirectAcceptance::new(
            "e544de42-fd9f-49a7-9ba2-b8b16ca1572a".to_string(),
            "tab-owned::agent-1".to_string(),
            AgentSelfCloseCapabilityTicket::for_test(ticket_id.to_string()),
            Arc::new(move |ticket| proxy.send(RecordedEvent::CommitAgentSelfClose { ticket })),
        )
    }

    fn recorded_self_close_commit_ids(events: &Arc<Mutex<Vec<RecordedEvent>>>) -> Vec<String> {
        events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter_map(|event| match event {
                RecordedEvent::CommitAgentSelfClose { ticket } => Some(ticket.id().to_string()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn accepted_self_close_send_error_still_finalizes_exactly_once() {
        let runtime = Runtime::new().expect("tokio runtime");
        let (proxy, events) = TestProxy::stub();
        let mut sink = FailingMessageSink;

        runtime.block_on(send_agent_self_close_acceptance(
            &mut sink,
            direct_acceptance_for_test(proxy, "send-error-ticket"),
            Duration::from_secs(1),
        ));

        assert_eq!(
            recorded_self_close_commit_ids(&events),
            vec!["send-error-ticket"]
        );
    }

    #[test]
    fn accepted_self_close_send_timeout_still_finalizes_exactly_once() {
        let runtime = Runtime::new().expect("tokio runtime");
        let (proxy, events) = TestProxy::stub();
        let mut sink = PendingMessageSink;

        runtime.block_on(send_agent_self_close_acceptance(
            &mut sink,
            direct_acceptance_for_test(proxy, "send-timeout-ticket"),
            Duration::from_millis(100),
        ));

        assert_eq!(
            recorded_self_close_commit_ids(&events),
            vec!["send-timeout-ticket"]
        );
    }

    #[test]
    fn accepted_self_close_task_cancellation_still_finalizes_exactly_once() {
        let runtime = Runtime::new().expect("tokio runtime");
        let (proxy, events) = TestProxy::stub();

        runtime.block_on(async {
            let acceptance = direct_acceptance_for_test(proxy, "cancelled-task-ticket");
            let task = tokio::spawn(async move {
                let mut sink = PendingMessageSink;
                send_agent_self_close_acceptance(&mut sink, acceptance, Duration::from_secs(60))
                    .await;
            });
            tokio::task::yield_now().await;
            task.abort();
            assert!(task
                .await
                .expect_err("task must be cancelled")
                .is_cancelled());
        });

        assert_eq!(
            recorded_self_close_commit_ids(&events),
            vec!["cancelled-task-ticket"]
        );
    }

    #[test]
    fn dropping_pm_origin_cancels_its_pending_mutation() {
        let (responder, _result, cancellation) = super::AgentPmSendResponder::channel();
        assert!(responder.mutation_is_current());

        drop(cancellation);

        assert!(
            !responder.mutation_is_current(),
            "an aborted origin task must revoke a pending PTY mutation"
        );
    }

    #[test]
    fn pm_origin_timeout_distinguishes_zero_mutation_from_committed_input() {
        let (pending, _pending_result, pending_cancellation) =
            super::AgentPmSendResponder::channel();
        assert!(
            !pending_cancellation.cancel(),
            "cancellation that wins the CAS proves zero mutation"
        );
        assert!(!pending.try_commit_mutation());

        let (committed, _committed_result, committed_cancellation) =
            super::AgentPmSendResponder::channel();
        assert!(committed.try_commit_mutation());
        assert!(
            committed_cancellation.cancel(),
            "timeout after the commit CAS must be reported as ambiguous"
        );
    }

    #[test]
    fn correlated_agent_self_close_acceptance_uses_only_the_origin_socket() {
        let runtime = Runtime::new().expect("tokio runtime");
        let (proxy, events) = TestProxy::stub();
        let finalizer_proxy = proxy.clone();
        let clients = ClientHub::default();
        let mut server = AgentTestServer::start(&runtime, proxy, clients.clone())
        .expect("embedded server");
        let project = tempfile::tempdir().expect("project tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(project.path());
        let issuer = server.agent_capability_issuer();
        let target = issuer
            .issue(project.path(), "session-1")
            .expect("current target");
        let pane_url = issuer.agent_pane_websocket_url().to_string();
        let request_id = "e544de42-fd9f-49a7-9ba2-b8b16ca1572a";
        let window_id = "tab-owned::agent-1";

        let ticket = runtime.block_on(async {
            let mut request = pane_url
                .as_str()
                .into_client_request()
                .expect("agent pane WebSocket request");
            request.headers_mut().insert(
                AUTHORIZATION,
                format!("Bearer {}", target.token)
                    .parse()
                    .expect("bearer header value"),
            );
            let (mut socket, _) = connect_async(request).await.expect("agent pane WebSocket");

            let pane_queue = tokio::time::timeout(Duration::from_secs(1), async {
                loop {
                    let queue = clients.first_agent_queue_for_test();
                    if let Some(queue) = queue {
                        break queue;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("pane client registration");
            assert!(!pane_queue.enqueue_workspace_for_test(Arc::from(
                serde_json::json!({
                    "kind": "workspace_state",
                    "workspace": {
                        "active_tab_id": "tab-owned",
                        "recent_projects": [],
                        "tabs": [{
                            "id": "tab-owned",
                            "project_root": project.path(),
                            "workspace": { "windows": [{ "id": window_id }] }
                        }]
                    }
                })
                .to_string()
            )));
            let workspace = tokio::time::timeout(Duration::from_secs(1), socket.next())
                .await
                .expect("scoped workspace response")
                .expect("workspace frame")
                .expect("valid workspace frame");
            assert!(matches!(workspace, WebSocketMessage::Text(_)));

            socket
                .send(WebSocketMessage::Text(
                    serde_json::json!({
                        "kind": "close_window",
                        "id": window_id,
                        "request_id": request_id,
                    })
                    .to_string()
                    .into(),
                ))
                .await
                .expect("send correlated close");

            let (grant, responder) = tokio::time::timeout(Duration::from_secs(1), async {
                loop {
                    let dispatched = {
                        let mut recorded = events
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        let position = recorded
                            .iter()
                            .position(|event| matches!(event, RecordedEvent::AgentFrontend { .. }));
                        position.map(|position| recorded.remove(position))
                    };
                    if let Some(RecordedEvent::AgentFrontend {
                        grant,
                        request:
                            AgentFrontendRequest::CloseWindow {
                                id,
                                request_id: Some(correlation),
                                responder: Some(responder),
                            },
                        ..
                    }) = dispatched
                    {
                        assert_eq!(id, window_id);
                        assert_eq!(correlation, request_id);
                        break (grant, responder);
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("agent close dispatch");
            let ticket = issuer
                .begin_self_close_if_current(&grant)
                .expect("accept current self-close generation");
            responder
                .send(AgentSelfCloseDirectAcceptance::new(
                    request_id.to_string(),
                    window_id.to_string(),
                    ticket,
                    Arc::new({
                        let proxy = finalizer_proxy.clone();
                        move |ticket| proxy.send(RecordedEvent::CommitAgentSelfClose { ticket })
                    }),
                ))
                .expect("origin response task is waiting");

            let response = tokio::time::timeout(Duration::from_secs(1), socket.next())
                .await
                .expect("direct close acceptance")
                .expect("acceptance frame")
                .expect("valid acceptance frame");
            let WebSocketMessage::Text(response) = response else {
                panic!("acceptance must be text");
            };
            let response: serde_json::Value =
                serde_json::from_str(response.as_ref()).expect("acceptance JSON");
            assert_eq!(response["kind"], "pane_close_accepted");
            assert_eq!(response["request_id"], request_id);
            assert_eq!(response["window_id"], window_id);
            assert_eq!(
                pane_queue.len_for_test(),
                0,
                "the direct acceptance must not pass through ClientHub"
            );

            tokio::time::timeout(Duration::from_secs(1), async {
                loop {
                    let ticket = {
                        let mut recorded = events
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        let position = recorded.iter().position(|event| {
                            matches!(event, RecordedEvent::CommitAgentSelfClose { .. })
                        });
                        position.map(|position| match recorded.remove(position) {
                            RecordedEvent::CommitAgentSelfClose { ticket } => ticket,
                            _ => unreachable!("matched self-close finalizer"),
                        })
                    };
                    if let Some(ticket) = ticket {
                        break ticket;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("accepted response attempt must schedule finalization")
        });
        assert!(issuer.finish_self_close(&ticket));
        server.shutdown();
    }

    #[test]
    fn authenticated_pm_send_routes_to_runtime_and_returns_only_on_origin_socket() {
        let runtime = Runtime::new().expect("tokio runtime");
        let (proxy, events) = TestProxy::stub();
        let clients = ClientHub::default();
        let mut server = AgentTestServer::start(&runtime, proxy, clients.clone())
        .expect("embedded server");
        let project = tempfile::tempdir().expect("project tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(project.path());
        let issuer = server.agent_capability_issuer();
        let target = issuer
            .issue(project.path(), "pm-session")
            .expect("PM capability");
        let pane_url = issuer.agent_pane_websocket_url().to_string();
        let operation_id = "72fc3cd4-ad49-43e3-bf3d-d791357643b0";
        let window_id = "tab-owned::agent-1";

        runtime.block_on(async {
            let mut request = pane_url
                .as_str()
                .into_client_request()
                .expect("agent pane WebSocket request");
            request.headers_mut().insert(
                AUTHORIZATION,
                format!("Bearer {}", target.token)
                    .parse()
                    .expect("bearer header value"),
            );
            let (mut socket, _) = connect_async(request).await.expect("agent pane WebSocket");
            let pane_queue = tokio::time::timeout(Duration::from_secs(1), async {
                loop {
                    let queue = clients.first_agent_queue_for_test();
                    if let Some(queue) = queue {
                        break queue;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("pane client registration");
            assert!(!pane_queue.enqueue_workspace_for_test(Arc::from(
                serde_json::json!({
                    "kind": "workspace_state",
                    "workspace": {
                        "active_tab_id": "tab-owned",
                        "recent_projects": [],
                        "tabs": [{
                            "id": "tab-owned",
                            "project_root": project.path(),
                            "workspace": { "windows": [{
                                "id": window_id,
                                "preset": "agent",
                                "status": "idle",
                                "session_id": "target-session"
                            }] }
                        }]
                    }
                })
                .to_string()
            )));
            let _workspace = tokio::time::timeout(Duration::from_secs(1), socket.next())
                .await
                .expect("scoped workspace response")
                .expect("workspace frame")
                .expect("valid workspace frame");

            socket
                .send(WebSocketMessage::Text(
                    serde_json::json!({
                        "kind": "pm_pane_send_input",
                        "operation_id": operation_id,
                        "window_id": window_id,
                        "text": "report status\r",
                    })
                    .to_string()
                    .into(),
                ))
                .await
                .expect("send PM request");

            let responder = tokio::time::timeout(Duration::from_secs(1), async {
                loop {
                    let dispatched = {
                        let mut recorded = events
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        let position = recorded
                            .iter()
                            .position(|event| matches!(event, RecordedEvent::AgentFrontend { .. }));
                        position.map(|position| recorded.remove(position))
                    };
                    if let Some(RecordedEvent::AgentFrontend {
                        grant,
                        request:
                            AgentFrontendRequest::PmSendInput {
                                operation_id: routed_operation,
                                window_id: routed_window,
                                responder: Some(responder),
                                ..
                            },
                        ..
                    }) = dispatched
                    {
                        assert_eq!(grant.principal().session_id(), "pm-session");
                        assert_eq!(routed_operation, operation_id);
                        assert_eq!(routed_window, window_id);
                        break responder;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("PM runtime dispatch");
            responder
                .send(BackendEvent::PmMessageSendResult {
                    operation_id: operation_id.to_string(),
                    status: "delivered".to_string(),
                    window_id: Some(window_id.to_string()),
                    reason: None,
                })
                .expect("origin response task is waiting");

            let response = tokio::time::timeout(Duration::from_secs(1), socket.next())
                .await
                .expect("direct PM terminal result")
                .expect("terminal frame")
                .expect("valid terminal frame");
            let WebSocketMessage::Text(response) = response else {
                panic!("PM result must be text");
            };
            let response: serde_json::Value =
                serde_json::from_str(response.as_ref()).expect("PM result JSON");
            assert_eq!(response["kind"], "pm_message_send_result");
            assert_eq!(response["operation_id"], operation_id);
            assert_eq!(response["status"], "delivered");
            assert_eq!(response["window_id"], window_id);
            assert_eq!(
                pane_queue.len_for_test(),
                0,
                "the correlated PM result must not enter ClientHub"
            );
        });
        server.shutdown();
    }

    #[test]
    fn authenticated_monitor_scan_routes_scope_guard_and_result_only_to_origin_socket() {
        let runtime = Runtime::new().expect("tokio runtime");
        let (proxy, events) = TestProxy::stub();
        let clients = ClientHub::default();
        let decoy = clients.register_pane_for_test("decoy-client".to_string());
        let mut server = AgentTestServer::start(&runtime, proxy, clients.clone())
        .expect("embedded server");
        let project = tempfile::tempdir().expect("project tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(project.path());
        let issuer = server.agent_capability_issuer();
        let target = issuer
            .issue(project.path(), "pm-session")
            .expect("PM capability");
        let pane_url = issuer.agent_pane_websocket_url().to_string();
        let expected_project_scope = gwt_core::paths::project_scope_hash(project.path())
            .as_str()
            .to_string();

        runtime.block_on(async {
            let mut request = pane_url
                .as_str()
                .into_client_request()
                .expect("agent pane WebSocket request");
            request.headers_mut().insert(
                AUTHORIZATION,
                format!("Bearer {}", target.token)
                    .parse()
                    .expect("bearer header value"),
            );
            let (mut socket, _) = connect_async(request).await.expect("agent pane WebSocket");
            socket
                .send(WebSocketMessage::Text(
                    serde_json::json!({
                        "kind": "agent_issue_monitor_scan_now",
                        "expected_project_scope": expected_project_scope,
                    })
                    .to_string()
                    .into(),
                ))
                .await
                .expect("send Monitor scan request");

            let client_id = tokio::time::timeout(Duration::from_secs(1), async {
                loop {
                    let dispatched = {
                        let mut recorded = events
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        let position = recorded
                            .iter()
                            .position(|event| matches!(event, RecordedEvent::AgentFrontend { .. }));
                        position.map(|position| recorded.remove(position))
                    };
                    if let Some(RecordedEvent::AgentFrontend {
                        client_id,
                        grant,
                        request:
                            AgentFrontendRequest::IssueMonitorScanNow {
                                expected_project_scope: routed_scope,
                            },
                    }) = dispatched
                    {
                        assert_eq!(grant.principal().session_id(), "pm-session");
                        assert_eq!(routed_scope, expected_project_scope);
                        break client_id;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("Monitor scan runtime dispatch");

            clients.dispatch(vec![OutboundEvent::reply(
                client_id,
                BackendEvent::IssueMonitorScanRequestResult {
                    accepted: true,
                    reason: None,
                },
            )]);
            let response = tokio::time::timeout(Duration::from_secs(1), socket.next())
                .await
                .expect("origin Monitor result")
                .expect("Monitor result frame")
                .expect("valid Monitor result frame");
            let WebSocketMessage::Text(response) = response else {
                panic!("Monitor result must be text");
            };
            let response: serde_json::Value =
                serde_json::from_str(response.as_ref()).expect("Monitor result JSON");
            assert_eq!(response["kind"], "issue_monitor_scan_request_result");
            assert_eq!(response["accepted"], true);
            assert!(
                decoy.try_recv().is_none(),
                "the Monitor result must not reach another pane client"
            );
        });
        server.shutdown();
    }

    #[test]
    fn correlated_agent_self_close_is_rejected_before_enqueue_after_rotation() {
        let runtime = Runtime::new().expect("tokio runtime");
        let (proxy, events) = TestProxy::stub();
        let clients = ClientHub::default();
        let mut server = AgentTestServer::start(&runtime, proxy, clients.clone())
        .expect("embedded server");
        let project = tempfile::tempdir().expect("project tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(project.path());
        let issuer = server.agent_capability_issuer();
        let original = issuer
            .issue(project.path(), "session-1")
            .expect("original target");
        let pane_url = issuer.agent_pane_websocket_url().to_string();

        runtime.block_on(async {
            let mut request = pane_url
                .as_str()
                .into_client_request()
                .expect("agent pane WebSocket request");
            request.headers_mut().insert(
                AUTHORIZATION,
                format!("Bearer {}", original.token)
                    .parse()
                    .expect("bearer header value"),
            );
            let (mut socket, _) = connect_async(request).await.expect("agent pane WebSocket");
            let pane_queue = tokio::time::timeout(Duration::from_secs(1), async {
                loop {
                    let queue = clients.first_agent_queue_for_test();
                    if let Some(queue) = queue {
                        break queue;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("pane client registration");
            assert!(!pane_queue.enqueue_workspace_for_test(Arc::from(
                serde_json::json!({
                    "kind": "workspace_state",
                    "workspace": {
                        "active_tab_id": "tab-owned",
                        "recent_projects": [],
                        "tabs": [{
                            "id": "tab-owned",
                            "project_root": project.path(),
                            "workspace": {
                                "windows": [{ "id": "tab-owned::agent-1" }]
                            }
                        }]
                    }
                })
                .to_string()
            )));
            let _workspace = tokio::time::timeout(Duration::from_secs(1), socket.next())
                .await
                .expect("scoped workspace response")
                .expect("workspace frame")
                .expect("valid workspace frame");

            issuer
                .issue(project.path(), "session-1")
                .expect("rotate capability");
            socket
                .send(WebSocketMessage::Text(
                    serde_json::json!({
                        "kind": "close_window",
                        "id": "tab-owned::agent-1",
                        "request_id": "52185ac8-3d18-470f-bfc3-73fa5eac2ff5",
                    })
                    .to_string()
                    .into(),
                ))
                .await
                .expect("send close after rotation");
            let _ = tokio::time::timeout(Duration::from_secs(1), socket.next())
                .await
                .expect("rotated correlated socket must close");
        });

        assert!(
            events
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_empty(),
            "a rotated correlated close must not enqueue AgentFrontend"
        );
        server.shutdown();
    }

    #[test]
    fn agent_bridge_bind_policy_widens_only_for_native_linux_container_access() {
        let expected = if cfg!(target_os = "linux") {
            IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED)
        } else {
            IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)
        };

        assert_eq!(agent_bridge_bind_ip(), expected);
    }

    #[test]
    fn agent_pane_websocket_route_requires_its_capability_and_keeps_browser_ws_open() {
        let runtime = Runtime::new().expect("tokio runtime");
        let (proxy, _events) = TestProxy::stub();
        let mut server = AgentTestServer::start(&runtime, proxy, ClientHub::default())
        .expect("embedded server");
        let project = tempfile::tempdir().expect("project tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(project.path());
        let issuer = server.agent_capability_issuer();
        let target = issuer
            .issue(project.path(), "session-1")
            .expect("current target");
        let foreign_token = AgentCapabilityRegistry::default()
            .issue(project.path(), "session-1")
            .expect("foreign-registry capability");
        let agent_pane_url = issuer.agent_pane_websocket_url().to_string();
        let browser_pane_url = issuer.pane_websocket_url().to_string();

        runtime.block_on(async {
            for (case, token) in [("missing", None), ("foreign", Some(foreign_token.as_str()))] {
                let mut request = agent_pane_url
                    .as_str()
                    .into_client_request()
                    .expect("agent pane WebSocket request");
                if let Some(token) = token {
                    request.headers_mut().insert(
                        AUTHORIZATION,
                        format!("Bearer {token}")
                            .parse()
                            .expect("bearer header value"),
                    );
                }

                match connect_async(request).await {
                    Err(WebSocketError::Http(response)) => assert_eq!(
                        response.status().as_u16(),
                        StatusCode::UNAUTHORIZED.as_u16(),
                        "{case} capability must be rejected during the handshake"
                    ),
                    Err(error) => panic!("{case} handshake returned the wrong error: {error}"),
                    Ok((socket, _)) => {
                        drop(socket);
                        panic!("{case} capability unexpectedly upgraded")
                    }
                }
            }

            let mut authorized_request = agent_pane_url
                .as_str()
                .into_client_request()
                .expect("authorized agent pane WebSocket request");
            authorized_request.headers_mut().insert(
                AUTHORIZATION,
                format!("Bearer {}", target.token)
                    .parse()
                    .expect("authorized bearer header value"),
            );
            let (mut authorized_socket, response) = connect_async(authorized_request)
                .await
                .expect("authorized agent pane WebSocket upgrade");
            assert_eq!(
                response.status().as_u16(),
                StatusCode::SWITCHING_PROTOCOLS.as_u16()
            );
            authorized_socket
                .close(None)
                .await
                .expect("close authorized agent pane WebSocket");

            let (mut browser_socket, response) = connect_async(browser_pane_url.as_str())
                .await
                .expect("browser WebSocket remains token-free");
            assert_eq!(
                response.status().as_u16(),
                StatusCode::SWITCHING_PROTOCOLS.as_u16()
            );
            browser_socket
                .close(None)
                .await
                .expect("close browser WebSocket");
        });

        let records = server.access_log().snapshot();
        assert!(records.iter().any(|record| {
            record.path == "/internal/pane-ws" && record.status == StatusCode::UNAUTHORIZED.as_u16()
        }));
        assert!(records.iter().any(|record| {
            record.path == "/internal/pane-ws"
                && record.status == StatusCode::SWITCHING_PROTOCOLS.as_u16()
        }));
        assert!(records.iter().any(|record| {
            record.path == "/ws" && record.status == StatusCode::SWITCHING_PROTOCOLS.as_u16()
        }));

        server.shutdown();
    }

    /// Issue #3667 AC-1/AC-2/AC-3/AC-4: a settled session (in-memory Active
    /// binding whose durable record no longer matches) keeps pane observation
    /// on the agent WebSocket while producing mutation stays refused on the
    /// very same connection.
    #[test]
    fn settled_session_pane_socket_allows_observation_and_refuses_mutation() {
        let _env_lock = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // The durable authority check runs on spawn_blocking threads where the
        // thread-local ScopedGwtHome does not apply, so isolate HOME itself.
        let home = tempfile::tempdir().expect("isolated home");
        let _home = ScopedEnvVar::set("HOME", home.path());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", home.path());

        let runtime = Runtime::new().expect("tokio runtime");
        let (proxy, events) = TestProxy::stub();
        let mut server = AgentTestServer::start(&runtime, proxy, ClientHub::default())
        .expect("embedded server");
        let project = tempfile::tempdir().expect("project tempdir");
        // No durable session file exists for this id, so every durable check
        // resolves Stale — the same authority a session holds right after its
        // Execution Control Record settles.
        let session_id = "session-issue-3667-settled";
        let binding = gwt_agent::SessionExecutionBinding {
            schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
            session_id: session_id.to_string(),
            repo_hash: "repo-3667".to_string(),
            owner_kind: "issue".to_string(),
            owner_number: 3667,
            identity: gwt_agent::ExecutionBindingIdentity {
                generation_id: "generation-3667".to_string(),
                binding_id: "binding-3667".to_string(),
                ledger_head_hash: "head-3667".to_string(),
            },
            capability_generation: 1,
        };
        let issuer = server.agent_capability_issuer();
        let target = issuer
            .issue_bound(project.path(), session_id, binding)
            .expect("settled capability");
        let pane_url = issuer.agent_pane_websocket_url().to_string();

        runtime.block_on(async {
            let mut request = pane_url
                .as_str()
                .into_client_request()
                .expect("agent pane WebSocket request");
            request.headers_mut().insert(
                AUTHORIZATION,
                format!("Bearer {}", target.token)
                    .parse()
                    .expect("bearer header value"),
            );
            let (mut socket, response) = connect_async(request)
                .await
                .expect("settled session must keep the pane observation transport");
            assert_eq!(
                response.status().as_u16(),
                StatusCode::SWITCHING_PROTOCOLS.as_u16()
            );

            socket
                .send(WebSocketMessage::Text(
                    r#"{"kind":"list_windows"}"#.to_string().into(),
                ))
                .await
                .expect("send list_windows on settled socket");
            tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    if events
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .iter()
                        .any(|event| {
                            matches!(
                                event,
                                RecordedEvent::AgentFrontend {
                                    request: AgentFrontendRequest::ListWindows,
                                    ..
                                }
                            )
                        })
                    {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("settled observation request must reach runtime dispatch");

            socket
                .send(WebSocketMessage::Text(
                    serde_json::json!({
                        "kind": "pane_send_input",
                        "session_id": session_id,
                        "text": "must-not-dispatch"
                    })
                    .to_string()
                    .into(),
                ))
                .await
                .expect("send pane input on settled socket");
            let close = tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    match socket.next().await {
                        Some(Ok(WebSocketMessage::Close(frame))) => break frame,
                        Some(Ok(_)) => continue,
                        other => {
                            panic!("settled mutation must end in a close frame, got {other:?}")
                        }
                    }
                }
            })
            .await
            .expect("settled mutation must be fenced")
            .expect("explicit close frame");
            assert_eq!(u16::from(close.code), 1008);
            assert_eq!(close.reason, "execution binding is no longer current");
            assert!(
                !events
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .iter()
                    .any(|event| {
                        matches!(
                            event,
                            RecordedEvent::AgentFrontend {
                                request: AgentFrontendRequest::SendInput { .. },
                                ..
                            }
                        )
                    }),
                "settled mutation must not reach AgentFrontend dispatch"
            );
        });

        server.shutdown();
    }

    #[test]
    fn connected_agent_pane_socket_stops_dispatching_after_rotation_and_revoke() {
        let runtime = Runtime::new().expect("tokio runtime");
        let (proxy, events) = TestProxy::stub();
        let mut server = AgentTestServer::start(&runtime, proxy, ClientHub::default())
        .expect("embedded server");
        let project = tempfile::tempdir().expect("project tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(project.path());
        let issuer = server.agent_capability_issuer();
        let original = issuer
            .issue(project.path(), "session-1")
            .expect("original capability");
        let pane_url = issuer.agent_pane_websocket_url().to_string();
        let ready = r#"{"kind":"frontend_ready"}"#.to_string();

        runtime.block_on(async {
            let connect = |token: &str| {
                let mut request = pane_url
                    .as_str()
                    .into_client_request()
                    .expect("agent pane WebSocket request");
                request.headers_mut().insert(
                    AUTHORIZATION,
                    format!("Bearer {token}")
                        .parse()
                        .expect("bearer header value"),
                );
                request
            };

            let (mut original_socket, _) = connect_async(connect(&original.token))
                .await
                .expect("original agent pane WebSocket");
            original_socket
                .send(WebSocketMessage::Text(ready.clone().into()))
                .await
                .expect("send ready on original socket");
            tokio::time::timeout(Duration::from_secs(1), async {
                loop {
                    if !events
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .is_empty()
                    {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("original ready dispatch");
            events
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clear();

            let current = issuer
                .issue(project.path(), "session-1")
                .expect("rotated capability");
            original_socket
                .send(WebSocketMessage::Text(ready.clone().into()))
                .await
                .expect("send ready after rotation");
            let _ = tokio::time::timeout(Duration::from_secs(1), original_socket.next())
                .await
                .expect("rotated socket must be closed by the server");
            assert!(
                events
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .is_empty(),
                "a rotated socket must not enqueue an AgentFrontend event"
            );

            let (mut current_socket, _) = connect_async(connect(&current.token))
                .await
                .expect("current agent pane WebSocket");
            current_socket
                .send(WebSocketMessage::Text(ready.clone().into()))
                .await
                .expect("send ready on current socket");
            tokio::time::timeout(Duration::from_secs(1), async {
                loop {
                    if !events
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .is_empty()
                    {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("current ready dispatch");
            events
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clear();

            assert!(issuer.revoke_token(&current.token));
            current_socket
                .send(WebSocketMessage::Text(ready.into()))
                .await
                .expect("send ready after revoke");
            let _ = tokio::time::timeout(Duration::from_secs(1), current_socket.next())
                .await
                .expect("revoked socket must be closed by the server");
            assert!(
                events
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .is_empty(),
                "a revoked socket must not enqueue an AgentFrontend event"
            );
        });

        server.shutdown();
    }

    #[test]
    fn accepted_self_close_makes_grant_non_current_until_ticket_finishes() {
        let project = tempfile::tempdir().expect("project tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(project.path());
        let issuer = AgentCapabilityIssuer::for_test(
            "http://127.0.0.1:1/internal/hook-live",
            "ws://127.0.0.1:1/ws",
            "ws://127.0.0.1:2/internal/pane-ws",
        );
        let original = issuer
            .issue(project.path(), "session-1")
            .expect("original capability");
        let grant = issuer
            .grant_for_test(&original.token)
            .expect("current grant");

        let ticket = issuer
            .begin_self_close_if_current(&grant)
            .expect("begin self-close");
        assert!(!issuer.grant_is_current(&grant));
        assert!(!issuer.authenticates_token(&original.token));
        assert!(
            issuer.issue(project.path(), "session-1").is_err(),
            "the same principal cannot reissue while its close ticket is pending"
        );

        assert!(issuer.rollback_self_close(&ticket));
        assert!(issuer.grant_is_current(&grant));
        assert!(issuer.authenticates_token(&original.token));

        let ticket = issuer
            .begin_self_close_if_current(&grant)
            .expect("begin accepted self-close");
        assert!(issuer.revoke_token(&original.token));
        assert!(
            !issuer.rollback_self_close(&ticket),
            "an independently revoked closing grant must never become active again"
        );
        assert!(!issuer.grant_is_current(&grant));

        let replacement = issuer
            .issue(project.path(), "session-1")
            .expect("reissue after revoked ticket clears");
        let replacement_grant = issuer
            .grant_for_test(&replacement.token)
            .expect("replacement grant");
        let ticket = issuer
            .begin_self_close_if_current(&replacement_grant)
            .expect("begin replacement self-close");
        assert!(issuer.finish_self_close(&ticket));
        assert!(
            !issuer.finish_self_close(&ticket),
            "ticket replay must be a no-op"
        );
        assert!(issuer.issue(project.path(), "session-1").is_ok());
    }

    #[test]
    fn agent_bridge_uses_capability_only_listener_and_rejects_stale_or_foreign_tokens() {
        let runtime = Runtime::new().expect("tokio runtime");
        let (proxy, events) = TestProxy::stub();
        let mut server = AgentTestServer::start(&runtime, proxy, ClientHub::default())
        .expect("embedded server");
        let project = tempfile::tempdir().expect("project tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(project.path());
        let foreign_project = tempfile::tempdir().expect("foreign project tempdir");
        let issuer = server.agent_capability_issuer();
        let pane_websocket_url = issuer.pane_websocket_url().to_string();
        let stale = issuer
            .issue(project.path(), "session-1")
            .expect("stale target");
        let current = issuer
            .issue(project.path(), "session-1")
            .expect("current target");
        let foreign = issuer
            .issue(foreign_project.path(), "session-2")
            .expect("foreign target");
        let client = reqwest::blocking::Client::new();

        assert_ne!(
            reqwest::Url::parse(server.url())
                .expect("browser URL")
                .port_or_known_default(),
            reqwest::Url::parse(&current.url)
                .expect("agent URL")
                .port_or_known_default(),
        );
        assert_eq!(
            reqwest::Url::parse(&pane_websocket_url)
                .expect("pane WebSocket URL")
                .port_or_known_default(),
            reqwest::Url::parse(server.url())
                .expect("browser URL")
                .port_or_known_default(),
        );
        assert_ne!(
            reqwest::Url::parse(&pane_websocket_url)
                .expect("pane WebSocket URL")
                .port_or_known_default(),
            reqwest::Url::parse(&current.url)
                .expect("agent URL")
                .port_or_known_default(),
        );
        assert_eq!(
            reqwest::Url::parse(&current.url)
                .expect("agent URL")
                .host_str(),
            Some("127.0.0.1")
        );

        let agent_health = client
            .get(
                reqwest::Url::parse(&current.url)
                    .expect("agent URL")
                    .join("/healthz")
                    .expect("agent health URL"),
            )
            .send()
            .expect("agent health request");
        assert_eq!(agent_health.status(), HttpStatusCode::NOT_FOUND);

        let browser_hook = client
            .post(format!("{}internal/hook-live", server.url()))
            .json(&sample_runtime_hook_event())
            .send()
            .expect("browser hook request");
        assert_eq!(browser_hook.status(), HttpStatusCode::NOT_FOUND);

        let stale_response = client
            .post(&stale.url)
            .bearer_auth(&stale.token)
            .json(&sample_runtime_hook_event())
            .send()
            .expect("stale hook request");
        assert_eq!(stale_response.status(), HttpStatusCode::UNAUTHORIZED);

        let foreign_response = client
            .post(&foreign.url)
            .bearer_auth(&foreign.token)
            .json(&sample_runtime_hook_event())
            .send()
            .expect("foreign hook request");
        assert_eq!(foreign_response.status(), HttpStatusCode::UNAUTHORIZED);

        let accepted = client
            .post(&current.url)
            .bearer_auth(&current.token)
            .json(&sample_runtime_hook_event())
            .send()
            .expect("current hook request");
        assert_eq!(accepted.status(), HttpStatusCode::NO_CONTENT);

        let recorded = events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let [RecordedEvent::RuntimeHook(recorded_event)] = recorded.as_slice() else {
            panic!("only the current matching capability should dispatch: {recorded:?}");
        };
        let canonical_project = dunce::canonicalize(project.path())
            .expect("canonical project")
            .to_string_lossy()
            .into_owned();
        assert_eq!(recorded_event.gwt_session_id.as_deref(), Some("session-1"));
        assert_eq!(
            recorded_event.project_root.as_deref(),
            Some(canonical_project.as_str())
        );

        drop(recorded);
        server.shutdown();
    }

    // SPEC #3248 FR-242 / Issue #4546 AC-1: the preflight is authenticated,
    // reachable only on the agent router, and — unlike every other agent
    // route — answerable to a principal that holds no execution authority
    // yet. That last property is the whole point: the contract has to be
    // provable *before* a generation exists, or the launch mints one first
    // and discovers the mismatch afterwards.
    #[test]
    fn host_contract_route_authenticates_without_demanding_execution_authority() {
        let runtime = Runtime::new().expect("tokio runtime");
        let (proxy, _events) = TestProxy::stub();
        let mut server = AgentTestServer::start(&runtime, proxy, ClientHub::default())
        .expect("embedded server");
        let project = tempfile::tempdir().expect("project tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(project.path());
        let issuer = server.agent_capability_issuer();
        // An Inspection principal: authenticated, but carrying no execution
        // binding — exactly the state a launch is in before genesis.
        let inspection = issuer
            .issue(project.path(), "session-preflight")
            .expect("inspection capability");
        let mut host_contract_url = reqwest::Url::parse(&inspection.url).expect("agent hook URL");
        host_contract_url.set_path("/internal/host-contract");
        let request = serde_json::json!({
            "schema_version": crate::AGENT_HOST_CONTRACT_SCHEMA_VERSION,
            "operation_id": "host-contract:genesis",
            "nonce": "nonce-route",
        });
        let client = reqwest::blocking::Client::new();

        // The browser surface must not expose it at all.
        let browser_response = client
            .post(format!("{}internal/host-contract", server.url()))
            .json(&request)
            .send()
            .expect("browser host-contract request");
        assert_eq!(browser_response.status(), HttpStatusCode::NOT_FOUND);

        // An unauthenticated caller learns nothing.
        let anonymous = client
            .post(host_contract_url.clone())
            .json(&request)
            .send()
            .expect("anonymous host-contract request");
        assert_eq!(anonymous.status(), HttpStatusCode::UNAUTHORIZED);

        let response = client
            .post(host_contract_url.clone())
            .bearer_auth(&inspection.token)
            .json(&request)
            .send()
            .expect("authenticated host-contract request");
        assert_eq!(response.status(), HttpStatusCode::OK);
        let receipt = response
            .json::<crate::AgentHostContractReceipt>()
            .expect("host contract receipt");
        assert_eq!(receipt.operation_id, "host-contract:genesis");
        assert_eq!(receipt.nonce, "nonce-route");
        assert_eq!(receipt.session_id, "session-preflight");
        assert_eq!(
            receipt.execution_generation_contract_version,
            crate::EXECUTION_GENERATION_CONTRACT_VERSION
        );
        assert!(!receipt.host_instance_id.trim().is_empty());
        assert_eq!(receipt.host_version, env!("CARGO_PKG_VERSION"));
        // No generation exists yet, so the capability generation is zero —
        // and that must not read as a defective receipt.
        assert_eq!(receipt.capability_generation, 0);

        // A malformed question is refused without inventing an answer.
        let malformed = client
            .post(host_contract_url)
            .bearer_auth(&inspection.token)
            .json(&serde_json::json!({
                "schema_version": crate::AGENT_HOST_CONTRACT_SCHEMA_VERSION,
                "operation_id": "",
                "nonce": "nonce-route",
            }))
            .send()
            .expect("malformed host-contract request");
        assert_eq!(malformed.status(), HttpStatusCode::BAD_REQUEST);

        server.shutdown();
    }

    #[test]
    fn workspace_update_route_authenticates_before_host_mutation_service() {
        let runtime = Runtime::new().expect("tokio runtime");
        let (proxy, events) = TestProxy::stub();
        let mut server = AgentTestServer::start(&runtime, proxy, ClientHub::default())
        .expect("embedded server");
        let project = tempfile::tempdir().expect("project tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(project.path());
        let foreign_project = tempfile::tempdir().expect("foreign project tempdir");
        let issuer = server.agent_capability_issuer();
        let stale = issuer
            .issue(project.path(), "session-1")
            .expect("stale target");
        let current = issuer
            .issue(project.path(), "session-1")
            .expect("current target");
        let foreign = AgentCapabilityIssuer::new(
            current.url.clone(),
            issuer.pane_websocket_url().to_string(),
            issuer.agent_pane_websocket_url().to_string(),
            AgentCapabilityRegistry::default(),
        )
        .issue(foreign_project.path(), "session-1")
        .expect("foreign-registry target");
        let mut workspace_update_url = reqwest::Url::parse(&current.url).expect("agent hook URL");
        workspace_update_url.set_path("/internal/workspace-update");
        let request = serde_json::json!({
            "schema_version": 1,
            "claimed_session_id": "different-session",
            "observation": {
                "cwd": "/workspace/repo",
                "git_toplevel": "/workspace/repo",
                "repo_hash": "observed-repo-hash",
                "branch": "work/observed"
            },
            "intent": {}
        });
        let client = reqwest::blocking::Client::new();

        let browser_response = client
            .post(format!("{}internal/workspace-update", server.url()))
            .json(&request)
            .send()
            .expect("browser workspace-update request");
        assert_eq!(browser_response.status(), HttpStatusCode::NOT_FOUND);

        for (case, token) in [
            ("missing", None),
            ("stale", Some(stale.token.as_str())),
            ("foreign", Some(foreign.token.as_str())),
        ] {
            let mut request_builder = client.post(workspace_update_url.clone()).json(&request);
            if let Some(token) = token {
                request_builder = request_builder.bearer_auth(token);
            }
            let response = request_builder
                .send()
                .unwrap_or_else(|error| panic!("{case} workspace-update request: {error}"));
            assert_eq!(
                response.status(),
                HttpStatusCode::UNAUTHORIZED,
                "{case} bearer must be rejected before Host mutation"
            );
            let body = response.text().expect("unauthorized response body");
            assert!(!body.contains(&stale.token));
            assert!(!body.contains(&foreign.token));
        }

        let current_response = client
            .post(workspace_update_url)
            .bearer_auth(&current.token)
            .json(&request)
            .send()
            .expect("current workspace-update request");
        assert_eq!(current_response.status(), HttpStatusCode::CONFLICT);
        let error: serde_json::Value = current_response
            .json()
            .expect("Host mutation service error body");
        assert_eq!(error["code"], "execution_binding_mismatch");
        assert!(error["message"]
            .as_str()
            .is_some_and(|message| message.contains("Execution binding")));
        assert!(!error.to_string().contains(&current.token));
        assert!(events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty());

        server.shutdown();
    }

    #[test]
    fn execution_binding_probe_route_rejects_inspection_principal_without_mutation() {
        let runtime = Runtime::new().expect("tokio runtime");
        let (proxy, events) = TestProxy::stub();
        let mut server = AgentTestServer::start(&runtime, proxy, ClientHub::default())
        .expect("embedded server");
        let project = tempfile::tempdir().expect("project tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(project.path());
        let target = server
            .agent_capability_issuer()
            .issue(project.path(), "session-inspection")
            .expect("inspection target");
        let mut url = reqwest::Url::parse(&target.url).expect("agent hook URL");
        url.set_path("/internal/execution-binding-probe");
        let request = serde_json::json!({
            "schema_version": crate::AGENT_EXECUTION_BINDING_PROBE_SCHEMA_VERSION,
            "operation_id": "operation-inspection",
            "nonce": "nonce-inspection"
        });
        let client = reqwest::blocking::Client::new();

        let response = client
            .post(url)
            .bearer_auth(&target.token)
            .json(&request)
            .send()
            .expect("inspection binding probe");

        assert_eq!(response.status(), HttpStatusCode::CONFLICT);
        let error: serde_json::Value = response.json().expect("binding probe error");
        assert_eq!(error["code"], "execution_binding_mismatch");
        assert_eq!(error["reason"], "authority_mismatch");
        assert!(events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty());
        server.shutdown();
    }

    #[test]
    fn execution_binding_probe_route_rejects_prepared_authority_until_activation() {
        let _env_lock = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated home");
        let _home = ScopedEnvVar::set("HOME", home.path());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", home.path());
        let repo = home.path().join("repo");
        std::fs::create_dir_all(&repo).expect("create repository");
        for args in [
            vec!["init", "-q"],
            vec![
                "remote",
                "add",
                "origin",
                "https://example.invalid/acme/prepared-probe.git",
            ],
        ] {
            let output = gwt_core::process::hidden_command("git")
                .args(&args)
                .current_dir(&repo)
                .output()
                .expect("run fixture git");
            assert!(
                output.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        let repo = dunce::canonicalize(repo).expect("canonical repository");
        let owner = crate::cli::execution_state::ExecutionOwnerKey {
            kind: crate::cli::execution_state::ExecutionOwnerKind::Issue,
            number: 2359,
        };
        let completed_at = chrono::Utc::now();
        crate::cli::execution_state::save(
            &repo,
            &crate::cli::execution_state::ExecutionControlRecord {
                owner_kind: owner.kind,
                owner_number: owner.number,
                primary_session_id: "session-predecessor".to_string(),
                entrypoint: "gwt-execute".to_string(),
                bundled_required_owners: Vec::new(),
                status: crate::cli::execution_state::ExecutionControlStatus::Completed,
                blocked_reason: None,
                missing_verification: None,
                launched_at: completed_at,
                settled_at: Some(completed_at),
                completion_evidence: None,
                transfers: Vec::new(),
                recoveries: Vec::new(),
                content_hash: String::new(),
                permission_decision: None,
            },
        )
        .expect("save completed predecessor");
        crate::cli::execution_state::ensure_generation_ledger(
            &repo,
            owner,
            crate::cli::execution_state::LegacyActiveDisposition::Unknown,
        )
        .expect("import completed predecessor");
        let continuation_session_id = "session-prepared-probe";
        let request = crate::cli::execution_state::SuccessorRequest {
            operation_id: "operation-prepared-probe".to_string(),
            principal_id: "host-prepared-probe".to_string(),
            work_id: Some("work-prepared-probe".to_string()),
            source: "continue-work".to_string(),
            session_binding_id: "binding-prepared-probe".to_string(),
            initial_session_id: continuation_session_id.to_string(),
            entrypoint: "resume".to_string(),
            requested_at: chrono::Utc::now(),
        };
        crate::cli::execution_state::prepare_successor(&repo, owner, &request)
            .expect("prepare successor");
        let planned_identity =
            crate::cli::execution_state::prepared_successor_execution_binding(&repo, owner, &request)
                .expect("derive Prepared binding");
        let mut session =
            gwt_agent::Session::new(&repo, "work/prepared-probe", gwt_agent::AgentId::Codex);
        session.id = continuation_session_id.to_string();
        session.project_state_root = Some(repo.clone());
        session.linked_issue_number = Some(owner.number);
        let binding = gwt_agent::SessionExecutionBinding {
            schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
            session_id: session.id.clone(),
            repo_hash: session.repo_hash.clone().expect("repository hash"),
            owner_kind: owner.kind.as_str().to_string(),
            owner_number: owner.number,
            identity: planned_identity.clone(),
            capability_generation: 1,
        };
        session
            .set_execution_binding(Some(binding.clone()))
            .expect("bind Prepared Session");
        session
            .save(&gwt_core::paths::gwt_sessions_dir())
            .expect("persist Prepared Session");

        let runtime = Runtime::new().expect("tokio runtime");
        let (proxy, events) = TestProxy::stub();
        let mut server = AgentTestServer::start(&runtime, proxy, ClientHub::default())
        .expect("embedded server");
        let target = server
            .agent_capability_issuer()
            .issue_prepared(&repo, continuation_session_id, binding.clone())
            .expect("Prepared Host capability");
        let mut url = reqwest::Url::parse(&target.url).expect("agent hook URL");
        url.set_path("/internal/execution-binding-probe");
        let response = reqwest::blocking::Client::new()
            .post(url)
            .bearer_auth(&target.token)
            .json(&serde_json::json!({
                "schema_version": crate::AGENT_EXECUTION_BINDING_PROBE_SCHEMA_VERSION,
                "operation_id": "operation-prepared-probe",
                "nonce": "nonce-prepared-probe"
            }))
            .send()
            .expect("Prepared binding probe");

        assert_eq!(
            response.status(),
            HttpStatusCode::CONFLICT,
            "the agent-facing mutation probe must require Active authority",
        );
        assert!(
            crate::cli::execution_state::prepared_execution_binding_matches(
                &repo,
                owner,
                continuation_session_id,
                &binding.identity,
            )
            .expect("Prepared authority remains pending")
        );
        assert_eq!(
            crate::cli::execution_state::load_generation_ledger(&repo, owner)
                .expect("read generation ledger")
                .expect("generation ledger")
                .current_effective_status(),
            Some(crate::cli::execution_state::ExecutionControlStatus::Completed),
            "an HTTP probe must not activate the successor"
        );
        assert!(
            events
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_empty(),
            "the probe is side-effect-free at the runtime dispatch boundary"
        );
        server.shutdown();
    }

    #[test]
    fn execution_adoption_synchronizes_host_binding_before_terminal_work_update() {
        let _env_lock = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedEnvVar::set("HOME", home.path());
        let _profile = ScopedEnvVar::set("USERPROFILE", home.path());
        let _runtime_path = ScopedEnvVar::unset(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV);
        let repo = home.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        for args in [
            vec!["init", "-q"],
            vec!["config", "user.email", "test@example.com"],
            vec!["config", "user.name", "Test User"],
            vec!["checkout", "-b", "work/adoption"],
            vec![
                "remote",
                "add",
                "origin",
                "https://example.invalid/acme/adoption.git",
            ],
            vec!["commit", "--allow-empty", "-m", "initial"],
        ] {
            assert!(gwt_core::process::run_git_logged(&args, Some(&repo))
                .unwrap()
                .status
                .success());
        }
        let repo = dunce::canonicalize(repo).unwrap();
        let owner = crate::cli::execution_state::ExecutionOwnerKey {
            kind: crate::cli::execution_state::ExecutionOwnerKind::Issue,
            number: 4278,
        };
        let mut session =
            gwt_agent::Session::new(&repo, "work/adoption", gwt_agent::AgentId::Codex);
        session.id = "adoption-successor".into();
        session.project_state_root = Some(repo.clone());
        session.linked_issue_number = Some(owner.number);
        crate::cli::execution_state::materialize_at_launch(
            &repo,
            owner.kind,
            owner.number,
            "adoption-predecessor",
            "gwt-execute",
            false,
        )
        .unwrap();
        crate::cli::execution_state::ensure_generation_ledger(
            &repo,
            owner,
            crate::cli::execution_state::LegacyActiveDisposition::Live,
        )
        .unwrap();
        let before = gwt_agent::SessionExecutionBinding {
            schema_version: 1,
            session_id: session.id.clone(),
            repo_hash: session.repo_hash.clone().unwrap(),
            owner_kind: "issue".into(),
            owner_number: owner.number,
            identity: crate::cli::execution_state::current_execution_binding(&repo, owner)
                .unwrap()
                .unwrap(),
            capability_generation: 1,
        };
        session.set_execution_binding(Some(before.clone())).unwrap();
        session.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
        let _session = ScopedEnvVar::set(gwt_agent::GWT_SESSION_ID_ENV, &session.id);
        let runtime = Runtime::new().unwrap();
        let (proxy, _) = TestProxy::stub();
        let mut server = AgentTestServer::start(&runtime, proxy, ClientHub::default())
        .unwrap();
        let issuer = server.agent_capability_issuer();
        let target = issuer
            .issue_bound(&repo, &session.id, before.clone())
            .unwrap();
        let _bridge_url = ScopedEnvVar::set(gwt_agent::GWT_HOOK_FORWARD_URL_ENV, &target.url);
        let _bridge_token = ScopedEnvVar::set(gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV, &target.token);
        let mut env = crate::cli::TestEnv::new(repo.clone());
        let code = crate::cli::run(
            &mut env,
            crate::cli::CliCommand::Execution(crate::cli::execution_state::ExecutionCommand::Adopt {
                reason: "recover the previous execution".into(),
            }),
        )
        .unwrap();
        assert_eq!(code, 0, "{}", String::from_utf8_lossy(&env.stdout));
        let client = reqwest::blocking::Client::new();
        let mut url = reqwest::Url::parse(&target.url).unwrap();
        url.set_path("/internal/execution-adoption");
        let request = serde_json::json!({"schema_version":1, "claimed_session_id":session.id, "reason":"recover the previous execution"});
        let adopted = gwt_agent::Session::load(
            &gwt_core::paths::gwt_sessions_dir().join(format!("{}.toml", session.id)),
        )
        .unwrap();
        let after = adopted.execution_binding.unwrap();
        assert_ne!(after.identity, before.identity);
        assert_eq!(
            after.capability_generation,
            before.capability_generation + 1
        );
        assert_eq!(
            issuer.active_execution_binding_for_token(&target.token),
            Some(after.clone())
        );
        let replay = client
            .post(url.clone())
            .bearer_auth(&target.token)
            .json(&request)
            .send()
            .unwrap();
        assert_eq!(
            replay.status(),
            HttpStatusCode::OK,
            "{}",
            replay.text().unwrap()
        );
        assert_eq!(
            issuer.active_execution_binding_for_token(&target.token),
            Some(after.clone())
        );

        let result = crate::cli::run(
            &mut env,
            crate::cli::CliCommand::Workspace(crate::cli::WorkspaceCommand::Ensure {
                agent_session: session.id.clone(),
                title_summary: "Host adoption synchronization".into(),
                current_focus: None,
                spec: None,
                issue: Some(owner.number),
                topic: None,
                boundary: None,
            }),
        )
        .unwrap();
        assert_eq!(result, 0, "{}", String::from_utf8_lossy(&env.stdout));
        url.set_path("/internal/workspace-update");
        let response = client
            .post(url)
            .bearer_auth(&target.token)
            .json(&serde_json::json!({
                "schema_version":1, "claimed_session_id":session.id,
                "observation":crate::observe_agent_runtime(&repo).unwrap(),
                "intent":{"status_category":"done"}
            }))
            .send()
            .unwrap();
        assert_eq!(
            response.status(),
            HttpStatusCode::OK,
            "{}",
            response.text().unwrap()
        );
        server.shutdown();
    }

    /// Issue #4443 AC-10 / AC-2: no request may drive the adoption bridge to
    /// `http_status=500 code=internal`, the shape the PM recorded when #3697's
    /// 409 turned into a 500 in the same session. A caller-input refusal answers
    /// `400 invalid_request`, and a state refusal answers `409` carrying the
    /// operation the agent can actually run.
    #[test]
    fn execution_adoption_refuses_without_an_internal_server_error() {
        let _env_lock = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedEnvVar::set("HOME", home.path());
        let _profile = ScopedEnvVar::set("USERPROFILE", home.path());
        let _runtime_path = ScopedEnvVar::unset(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV);
        let repo = home.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        for args in [
            vec!["init", "-q"],
            vec!["config", "user.email", "test@example.com"],
            vec!["config", "user.name", "Test User"],
            vec!["checkout", "-b", "work/legacy-adoption"],
            vec![
                "remote",
                "add",
                "origin",
                "https://example.invalid/acme/legacy-adoption.git",
            ],
            vec!["commit", "--allow-empty", "-m", "initial"],
        ] {
            assert!(gwt_core::process::run_git_logged(&args, Some(&repo))
                .unwrap()
                .status
                .success());
        }
        let repo = dunce::canonicalize(repo).unwrap();
        let owner = crate::cli::execution_state::ExecutionOwnerKey {
            kind: crate::cli::execution_state::ExecutionOwnerKind::Issue,
            number: 4443,
        };
        let mut session =
            gwt_agent::Session::new(&repo, "work/legacy-adoption", gwt_agent::AgentId::Codex);
        session.id = "legacy-adoption-successor".into();
        session.project_state_root = Some(repo.clone());
        session.linked_issue_number = Some(owner.number);
        crate::cli::execution_state::materialize_at_launch(
            &repo,
            owner.kind,
            owner.number,
            "legacy-adoption-predecessor",
            "gwt-execute",
            false,
        )
        .unwrap();
        crate::cli::execution_state::ensure_generation_ledger(
            &repo,
            owner,
            crate::cli::execution_state::LegacyActiveDisposition::Live,
        )
        .unwrap();
        let binding = gwt_agent::SessionExecutionBinding {
            schema_version: 1,
            session_id: session.id.clone(),
            repo_hash: session.repo_hash.clone().unwrap(),
            owner_kind: "issue".into(),
            owner_number: owner.number,
            identity: crate::cli::execution_state::current_execution_binding(&repo, owner)
                .unwrap()
                .unwrap(),
            capability_generation: 1,
        };
        session
            .set_execution_binding(Some(binding.clone()))
            .unwrap();
        session.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
        // The dead host left the flat record behind without its owner
        // generation ledger: the state the relaunched Session inherits.
        let trusted = crate::cli::trusted_store::trusted_dir_for_worktree(&repo)
            .expect("trusted store for the fixture worktree");
        let owners = trusted
            .parent()
            .expect("trusted store root")
            .join("execution-owners");
        assert!(owners.is_dir(), "fixture never wrote an owner ledger");
        std::fs::remove_dir_all(&owners).unwrap();

        let _session = ScopedEnvVar::set(gwt_agent::GWT_SESSION_ID_ENV, &session.id);
        let runtime = Runtime::new().unwrap();
        let (proxy, _) = TestProxy::stub();
        let mut server = AgentTestServer::start(&runtime, proxy, ClientHub::default())
        .unwrap();
        let issuer = server.agent_capability_issuer();
        let target = issuer
            .issue_bound(&repo, &session.id, binding.clone())
            .unwrap();
        let client = reqwest::blocking::Client::new();
        let mut url = reqwest::Url::parse(&target.url).unwrap();
        url.set_path("/internal/execution-adoption");
        let adopt = |reason: &str| {
            let response = client
                .post(url.clone())
                .bearer_auth(&target.token)
                .json(&serde_json::json!({
                    "schema_version": 1,
                    "claimed_session_id": session.id,
                    "reason": reason,
                }))
                .send()
                .unwrap();
            (response.status(), response.text().unwrap())
        };

        // A reserved-namespace reason is a caller input error. It used to reach
        // the CLI guard and come back as an opaque `500 code=internal`.
        let (status, body) = adopt("gwt:execution-recovery:v1:forged");
        assert_ne!(
            status,
            HttpStatusCode::INTERNAL_SERVER_ERROR,
            "a caller input error answered as an unhandled exception: {body}"
        );
        assert_eq!(status, HttpStatusCode::BAD_REQUEST, "{body}");

        // The inherited record refuses on state, and the refusal must name the
        // operation this agent can run to get out of it.
        let (status, body) = adopt("recover the dead host's record");
        assert_ne!(
            status,
            HttpStatusCode::INTERNAL_SERVER_ERROR,
            "a state refusal answered as an unhandled exception: {body}"
        );
        assert_eq!(status, HttpStatusCode::CONFLICT, "{body}");
        let refusal = serde_json::from_str::<serde_json::Value>(&body).unwrap();
        assert_eq!(
            refusal["recovery_operations"],
            serde_json::json!(["execution.repair"]),
            "the refusal names no recovery operation: {body}"
        );

        // AC-2: the route out must survive the agent-side bridge client, which
        // previously reported only `code=` and `bridge_reason=`.
        let bridge_target = crate::HookForwardTarget {
            url: target.url.clone(),
            token: target.token.clone(),
        };
        let bridged = crate::daemon_runtime::send_execution_adoption_via_agent_bridge(
            &bridge_target,
            &crate::AgentExecutionAdoptionRequest {
                schema_version: 1,
                claimed_session_id: session.id.clone(),
                reason: "recover the dead host's record".into(),
            },
            &session,
        )
        .expect_err("the inherited record refuses adoption");
        assert!(
            bridged.contains("execution.repair"),
            "the agent-visible refusal dropped the Host's recovery route: {bridged}"
        );
        assert!(
            !binding.identity.generation_id.is_empty(),
            "fixture binding is structurally valid"
        );
        server.shutdown();
    }

    #[test]
    fn execution_binding_probe_fences_an_older_host_with_the_durable_capability_epoch() {
        let _env_lock = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated home");
        let _home = ScopedEnvVar::set("HOME", home.path());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", home.path());
        let fixture = tempfile::tempdir().expect("fixture root");
        let repo = fixture.path().join("repo");
        std::fs::create_dir_all(&repo).expect("create repository fixture");
        for args in [
            vec!["init"],
            vec!["config", "user.email", "test@example.com"],
            vec!["config", "user.name", "Test User"],
            vec!["checkout", "-b", "work/execution-binding-probe"],
            vec![
                "remote",
                "add",
                "origin",
                "https://example.invalid/acme/execution-binding-probe.git",
            ],
            vec!["commit", "--allow-empty", "-m", "initial"],
        ] {
            let output =
                gwt_core::process::run_git_logged(&args, Some(&repo)).expect("run fixture git");
            assert!(
                output.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        let repo = dunce::canonicalize(repo).expect("canonical repository fixture");
        let mut session = gwt_agent::Session::new(
            &repo,
            "work/execution-binding-probe",
            gwt_agent::AgentId::Codex,
        );
        session.id = "session-two-host".to_string();
        session.project_state_root = Some(repo.clone());
        session.linked_issue_number = Some(2359);
        session
            .save(&gwt_core::paths::gwt_sessions_dir())
            .expect("save durable Session");
        let owner = crate::cli::execution_state::ExecutionOwnerKey {
            kind: crate::cli::execution_state::ExecutionOwnerKind::Issue,
            number: 2359,
        };
        crate::cli::execution_state::materialize_at_launch(
            &repo,
            owner.kind,
            owner.number,
            &session.id,
            "gwt-execute",
            false,
        )
        .expect("materialize execution projection");
        crate::cli::execution_state::ensure_generation_ledger(
            &repo,
            owner,
            crate::cli::execution_state::LegacyActiveDisposition::Live,
        )
        .expect("materialize owner ledger");
        let identity = crate::cli::execution_state::current_execution_binding(&repo, owner)
            .expect("read current binding")
            .expect("active generation binding");
        let binding = gwt_agent::SessionExecutionBinding {
            schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
            session_id: session.id.clone(),
            repo_hash: session
                .repo_hash
                .clone()
                .expect("Session repository identity"),
            owner_kind: owner.kind.as_str().to_string(),
            owner_number: owner.number,
            identity,
            capability_generation: 1,
        };
        session
            .set_execution_binding(Some(binding.clone()))
            .expect("bind Session to active generation");
        session
            .save(&gwt_core::paths::gwt_sessions_dir())
            .expect("persist initial execution binding");
        let work_id = "work-materialization-probe-route";
        let now = chrono::Utc::now();
        let mut projection =
            gwt_core::workspace_projection::WorkspaceProjection::default_for_project(&repo);
        projection.agents = vec![gwt_core::workspace_projection::WorkspaceAgentSummary {
            session_id: session.id.clone(),
            window_id: Some("project::agent-materialization-probe".to_string()),
            agent_id: "codex".to_string(),
            display_name: "Codex".to_string(),
            status_category: gwt_core::workspace_projection::WorkspaceStatusCategory::Active,
            current_focus: None,
            title_summary: None,
            worktree_path: Some(repo.clone()),
            branch: Some(session.branch.clone()),
            last_board_entry_id: None,
            last_board_entry_kind: None,
            coordination_scope: None,
            affiliation_status:
                gwt_core::workspace_projection::WorkspaceAgentAffiliationStatus::Assigned,
            workspace_id: Some(work_id.to_string()),
            updated_at: now,
        }];
        gwt_core::workspace_projection::save_workspace_projection(&repo, &projection)
            .expect("save materialization probe assignment");
        let mut work_items =
            gwt_core::workspace_projection::WorkItemsProjection::empty(chrono::Utc::now());
        let mut work_event = gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Start,
            work_id,
            now,
        );
        work_event.title = Some("Materialization probe route".to_string());
        work_event.owner = Some("Issue #2359".to_string());
        work_event.agent_id = Some("codex".to_string());
        work_event.status_category =
            Some(gwt_core::workspace_projection::WorkspaceStatusCategory::Active);
        work_event.agent_session_id = Some(session.id.clone());
        work_event.execution_container = Some(
            gwt_core::workspace_projection::WorkspaceExecutionContainerRef {
                branch: Some(session.branch.clone()),
                worktree_path: Some(repo.clone()),
                pr_number: None,
                pr_url: None,
                pr_state: None,
            },
        );
        work_items.apply_event(work_event);
        let work_items_path = gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(&repo);
        gwt_core::workspace_projection::save_workspace_work_items_projection_to_path(
            &work_items_path,
            &work_items,
        )
        .expect("save materialized Work");

        let runtime = Runtime::new().expect("tokio runtime");
        let (proxy_a, events_a) = TestProxy::stub();
        let mut server_a = AgentTestServer::start(&runtime, proxy_a, ClientHub::default())
        .expect("first Host");
        let target_a = server_a
            .agent_capability_issuer()
            .issue_bound(&repo, &session.id, binding)
            .expect("first Host binding");
        let pane_url_a = server_a
            .agent_capability_issuer()
            .agent_pane_websocket_url()
            .to_string();
        let mut pane_request_a = pane_url_a
            .as_str()
            .into_client_request()
            .expect("old Host pane request");
        pane_request_a.headers_mut().insert(
            AUTHORIZATION,
            format!("Bearer {}", target_a.token)
                .parse()
                .expect("old Host bearer"),
        );
        let (mut old_host_socket, _) = runtime
            .block_on(connect_async(pane_request_a))
            .expect("old Host socket is current before rotation");

        let (proxy_b, events_b) = TestProxy::stub();
        let mut server_b = AgentTestServer::start(&runtime, proxy_b, ClientHub::default())
        .expect("second Host");
        let rotated = gwt_agent::rotate_session_execution_capability(
            &gwt_core::paths::gwt_sessions_dir(),
            &session.id,
        )
        .expect("rotate durable Host epoch");
        let target_b = server_b
            .agent_capability_issuer()
            .issue_bound(&repo, &session.id, rotated.clone())
            .expect("second Host binding");

        runtime.block_on(async {
            old_host_socket
                .send(WebSocketMessage::Text(
                    serde_json::json!({
                        "kind": "pane_send_input",
                        "session_id": &session.id,
                        "text": "must-not-dispatch"
                    })
                    .to_string()
                    .into(),
                ))
                .await
                .expect("send input through old Host socket");
            let close = tokio::time::timeout(Duration::from_secs(2), old_host_socket.next())
                .await
                .expect("old Host socket must be fenced")
                .expect("old Host close frame")
                .expect("valid old Host close frame");
            let WebSocketMessage::Close(Some(close)) = close else {
                panic!("old Host socket must receive an explicit policy close");
            };
            assert_eq!(u16::from(close.code), 1008);
            assert_eq!(close.reason, "execution binding is no longer current");
            assert!(!close.reason.contains(&target_a.token));
            assert!(!close.reason.contains(&rotated.identity.binding_id));
            assert!(!close.reason.contains(repo.to_string_lossy().as_ref()));
        });
        assert!(
            events_a
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_empty(),
            "old Host input must be rejected before AgentFrontend dispatch"
        );

        let mut stale_handshake = pane_url_a
            .as_str()
            .into_client_request()
            .expect("stale Host pane request");
        stale_handshake.headers_mut().insert(
            AUTHORIZATION,
            format!("Bearer {}", target_a.token)
                .parse()
                .expect("stale Host bearer"),
        );
        // Issue #3667: a durably stale capability keeps the observation
        // transport, so the handshake upgrades; producing mutation on that
        // socket is still fenced by the per-request durable check.
        let (mut stale_socket, _) = runtime
            .block_on(connect_async(stale_handshake))
            .expect("durably stale Host capability keeps the observation transport");
        runtime.block_on(async {
            stale_socket
                .send(WebSocketMessage::Text(
                    serde_json::json!({
                        "kind": "pane_send_input",
                        "session_id": &session.id,
                        "text": "must-not-dispatch-after-reconnect"
                    })
                    .to_string()
                    .into(),
                ))
                .await
                .expect("send input through the stale reconnect socket");
            let close = tokio::time::timeout(Duration::from_secs(2), stale_socket.next())
                .await
                .expect("stale reconnect socket must be fenced")
                .expect("stale reconnect close frame")
                .expect("valid stale reconnect close frame");
            let WebSocketMessage::Close(Some(close)) = close else {
                panic!("stale reconnect socket must receive an explicit policy close");
            };
            assert_eq!(u16::from(close.code), 1008);
            assert_eq!(close.reason, "execution binding is no longer current");
        });
        assert!(
            events_a
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_empty(),
            "stale reconnect input must be rejected before AgentFrontend dispatch"
        );

        let pane_url_b = server_b
            .agent_capability_issuer()
            .agent_pane_websocket_url()
            .to_string();
        let mut pane_request_b = pane_url_b
            .as_str()
            .into_client_request()
            .expect("current Host pane request");
        pane_request_b.headers_mut().insert(
            AUTHORIZATION,
            format!("Bearer {}", target_b.token)
                .parse()
                .expect("current Host bearer"),
        );
        runtime.block_on(async {
            let (mut current_host_socket, _) = connect_async(pane_request_b)
                .await
                .expect("current Host socket upgrades");
            current_host_socket
                .send(WebSocketMessage::Text(
                    serde_json::json!({
                        "kind": "pane_send_input",
                        "session_id": &session.id,
                        "text": "current-dispatch"
                    })
                    .to_string()
                    .into(),
                ))
                .await
                .expect("send input through current Host socket");
            tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    if events_b
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .iter()
                        .any(|event| matches!(event, RecordedEvent::AgentFrontend { .. }))
                    {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("current Host input reaches runtime dispatch queue");
            current_host_socket
                .close(None)
                .await
                .expect("close current Host socket");
        });

        let request = serde_json::json!({
            "schema_version": crate::AGENT_EXECUTION_BINDING_PROBE_SCHEMA_VERSION,
            "operation_id": "operation-two-host",
            "nonce": "nonce-two-host"
        });
        let client = reqwest::blocking::Client::new();
        let probe = |target: &HookForwardTarget| {
            let mut url = reqwest::Url::parse(&target.url).expect("agent hook URL");
            url.set_path("/internal/execution-binding-probe");
            client
                .post(url)
                .bearer_auth(&target.token)
                .json(&request)
                .send()
                .expect("binding probe request")
        };

        let stale = probe(&target_a);
        assert_eq!(stale.status(), HttpStatusCode::CONFLICT);
        let diagnostic: serde_json::Value = stale.json().expect("stale binding diagnostic");
        assert_eq!(
            diagnostic["diagnostic_reason"],
            "session_binding_identity_mismatch"
        );
        assert_eq!(
            diagnostic["mismatched_fields"],
            serde_json::json!(["capability_generation"])
        );
        let session_path = gwt_core::paths::gwt_sessions_dir().join(format!("{}.toml", session.id));
        let before_adopt = std::fs::read(&session_path).unwrap();
        let mut adoption_url = reqwest::Url::parse(&target_a.url).unwrap();
        adoption_url.set_path("/internal/execution-adoption");
        let rejected_adopt = client.post(adoption_url).bearer_auth(&target_a.token)
            .json(&serde_json::json!({"schema_version":1,"claimed_session_id":session.id,"reason":"stale Host must not recover itself"}))
            .send().unwrap();
        assert_eq!(rejected_adopt.status(), HttpStatusCode::CONFLICT);
        assert_eq!(std::fs::read(&session_path).unwrap(), before_adopt);
        let current = probe(&target_b);
        assert_eq!(current.status(), HttpStatusCode::OK);
        let receipt: crate::AgentExecutionBindingProbeReceipt =
            current.json().expect("current Host receipt");
        assert_eq!(receipt.execution_binding, rotated.identity);
        assert_eq!(receipt.capability_generation, rotated.capability_generation);
        assert!(!receipt.host_instance_id.trim().is_empty());

        let materialization_request = crate::AgentWorkMaterializationProbeRequest {
            schema_version: crate::AGENT_WORK_MATERIALIZATION_PROBE_SCHEMA_VERSION,
            claimed_session_id: session.id.clone(),
            owner_number: 2359,
            observation: crate::observe_agent_runtime(&repo).expect("runtime observation"),
        };
        let materialization_probe = |target: &HookForwardTarget| {
            let mut url = reqwest::Url::parse(&target.url).expect("agent hook URL");
            url.set_path("/internal/work-materialization-probe");
            client
                .post(url)
                .bearer_auth(&target.token)
                .json(&materialization_request)
                .send()
                .expect("Work materialization probe request")
        };
        let projection_path = gwt_core::paths::gwt_workspace_projection_path_for_repo_path(&repo);
        let projection_before =
            std::fs::read(&projection_path).expect("projection before route probes");
        let work_items_before =
            std::fs::read(&work_items_path).expect("WorkItems before route probes");
        let stale_materialization = materialization_probe(&target_a);
        assert_eq!(stale_materialization.status(), HttpStatusCode::CONFLICT);
        let current_materialization = materialization_probe(&target_b);
        assert_eq!(current_materialization.status(), HttpStatusCode::OK);
        let materialization_receipt: crate::AgentWorkMaterializationProbeReceipt =
            current_materialization
                .json()
                .expect("current Work materialization receipt");
        assert_eq!(materialization_receipt.owner_number, 2359);
        assert_eq!(materialization_receipt.work_id, work_id);
        assert_eq!(
            std::fs::read(&projection_path).expect("projection after route probes"),
            projection_before,
            "materialization route must not mutate Workspace projection"
        );
        assert_eq!(
            std::fs::read(&work_items_path).expect("WorkItems after route probes"),
            work_items_before,
            "materialization route must not mutate WorkItems"
        );
        let missing_work_items =
            gwt_core::workspace_projection::WorkItemsProjection::empty(chrono::Utc::now());
        gwt_core::workspace_projection::save_workspace_work_items_projection_to_path(
            &work_items_path,
            &missing_work_items,
        )
        .expect("remove assigned Work from route fixture");
        let missing_before =
            std::fs::read(&work_items_path).expect("missing WorkItems before rejection");
        let missing_materialization = materialization_probe(&target_b);
        assert_eq!(missing_materialization.status(), HttpStatusCode::CONFLICT);
        let missing_error: serde_json::Value = missing_materialization
            .json()
            .expect("missing Work rejection wire response");
        let missing_code: crate::AgentWorkspaceUpdateErrorCode =
            serde_json::from_value(missing_error["code"].clone())
                .expect("typed missing Work error code");
        assert_eq!(
            missing_code,
            crate::AgentWorkspaceUpdateErrorCode::WorkspaceEnsureRequired
        );
        assert_eq!(missing_error["reason"], "workspace_ensure_required");
        assert!(missing_error["message"]
            .as_str()
            .is_some_and(|message| message.contains("workspace.ensure")));
        assert_eq!(
            missing_error["recovery_operations"],
            serde_json::json!(["workspace.ensure"])
        );
        assert_eq!(
            std::fs::read(&work_items_path).expect("WorkItems after missing rejection"),
            missing_before,
            "missing Work rejection must not mutate WorkItems"
        );

        let dispatched_before_corruption = events_b
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len();
        let mut corrupt_session_request = pane_url_b
            .as_str()
            .into_client_request()
            .expect("corrupt Session pane request");
        corrupt_session_request.headers_mut().insert(
            AUTHORIZATION,
            format!("Bearer {}", target_b.token)
                .parse()
                .expect("current Host bearer"),
        );
        runtime.block_on(async {
            let (mut current_host_socket, _) = connect_async(corrupt_session_request)
                .await
                .expect("current Host socket upgrades before Session corruption");
            std::fs::write(
                gwt_core::paths::gwt_sessions_dir().join(format!("{}.toml", session.id)),
                "{",
            )
            .expect("corrupt durable Session fixture");
            current_host_socket
                .send(WebSocketMessage::Text(
                    serde_json::json!({
                        "kind": "pane_send_input",
                        "session_id": &session.id,
                        "text": "must-not-dispatch-when-authority-is-unavailable"
                    })
                    .to_string()
                    .into(),
                ))
                .await
                .expect("send input after Session corruption");
            let close = tokio::time::timeout(Duration::from_secs(2), current_host_socket.next())
                .await
                .expect("current Host socket must fail closed")
                .expect("current Host close frame")
                .expect("valid current Host close frame");
            let WebSocketMessage::Close(Some(close)) = close else {
                panic!("unknown durable authority must receive an explicit internal-error close");
            };
            assert_eq!(u16::from(close.code), 1011);
            assert_eq!(close.reason, "execution authority is unavailable");
            assert!(!close.reason.contains(&target_b.token));
            assert!(!close.reason.contains(&session.id));
            assert!(!close.reason.contains(repo.to_string_lossy().as_ref()));
        });
        assert_eq!(
            events_b
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .len(),
            dispatched_before_corruption,
            "corrupt durable authority must be rejected before AgentFrontend dispatch"
        );

        server_a.shutdown();
        server_b.shutdown();
    }

    #[test]
    fn work_terminalization_route_authenticates_before_host_mutation_service() {
        let runtime = Runtime::new().expect("tokio runtime");
        let (proxy, events) = TestProxy::stub();
        let mut server = AgentTestServer::start(&runtime, proxy, ClientHub::default())
        .expect("embedded server");
        let project = tempfile::tempdir().expect("project tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(project.path());
        let target = server
            .agent_capability_issuer()
            .issue(project.path(), "session-1")
            .expect("terminalization target");
        let mut url = reqwest::Url::parse(&target.url).expect("agent hook URL");
        url.set_path("/internal/work-terminalization");
        let request = serde_json::json!({
            "schema_version": 1,
            "claimed_session_id": "different-session",
            "observation": {
                "cwd": "/workspace/repo",
                "git_toplevel": "/workspace/repo",
                "repo_hash": "observed-repo-hash",
                "branch": "work/observed"
            },
            "terminal_kind": "done"
        });
        let client = reqwest::blocking::Client::new();

        let browser_response = client
            .post(format!("{}internal/work-terminalization", server.url()))
            .json(&request)
            .send()
            .expect("browser terminalization request");
        assert_eq!(browser_response.status(), HttpStatusCode::NOT_FOUND);

        let unauthorized = client
            .post(url.clone())
            .json(&request)
            .send()
            .expect("unauthorized terminalization request");
        assert_eq!(unauthorized.status(), HttpStatusCode::UNAUTHORIZED);

        let authenticated = client
            .post(url)
            .bearer_auth(&target.token)
            .json(&request)
            .send()
            .expect("authenticated terminalization request");
        assert_eq!(authenticated.status(), HttpStatusCode::CONFLICT);
        let error: serde_json::Value = authenticated
            .json()
            .expect("terminalization service error body");
        assert_eq!(error["code"], "execution_binding_mismatch");
        assert!(error["message"]
            .as_str()
            .is_some_and(|message| message.contains("Execution binding")));
        assert!(events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty());

        server.shutdown();
    }

    #[test]
    fn blocked_build_abort_route_is_dedicated_and_authenticates_before_mutation() {
        let runtime = Runtime::new().expect("tokio runtime");
        let (proxy, events) = TestProxy::stub();
        let mut server = AgentTestServer::start(&runtime, proxy, ClientHub::default())
        .expect("embedded server");
        let project = tempfile::tempdir().expect("project tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(project.path());
        let target = server
            .agent_capability_issuer()
            .issue(project.path(), "session-1")
            .expect("build abort target");
        let mut url = reqwest::Url::parse(&target.url).expect("agent hook URL");
        url.set_path("/internal/build-abort-terminalization");
        let request = serde_json::json!({
            "schema_version": crate::AGENT_BUILD_ABORT_TERMINALIZATION_SCHEMA_VERSION,
            "claimed_session_id": "session-1",
            "owner_number": 3580,
            "reason": "canonical verification cannot proceed",
            "observation": {
                "cwd": "/workspace/repo",
                "git_toplevel": "/workspace/repo",
                "repo_hash": "observed-repo-hash",
                "branch": "work/observed"
            }
        });
        let client = reqwest::blocking::Client::new();

        let browser_response = client
            .post(format!(
                "{}internal/build-abort-terminalization",
                server.url()
            ))
            .json(&request)
            .send()
            .expect("browser build abort request");
        assert_eq!(browser_response.status(), HttpStatusCode::NOT_FOUND);

        let unauthorized = client
            .post(url.clone())
            .json(&request)
            .send()
            .expect("unauthorized build abort request");
        assert_eq!(unauthorized.status(), HttpStatusCode::UNAUTHORIZED);

        let authenticated = client
            .post(url)
            .bearer_auth(&target.token)
            .json(&request)
            .send()
            .expect("authenticated build abort request");
        assert_eq!(authenticated.status(), HttpStatusCode::CONFLICT);
        let error: serde_json::Value = authenticated.json().expect("build abort error body");
        assert_eq!(error["code"], "execution_binding_mismatch");
        assert!(events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty());

        server.shutdown();
    }

    #[test]
    fn blocked_build_abort_route_discards_exact_bound_work_under_terminal_execution() {
        let _env_lock = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated home");
        let _home = ScopedEnvVar::set("HOME", home.path());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", home.path());
        let repo = home.path().join("repo");
        std::fs::create_dir_all(&repo).expect("create repository");
        for args in [
            vec!["init", "-q"],
            vec!["config", "user.email", "test@example.com"],
            vec!["config", "user.name", "Test User"],
            vec!["checkout", "-b", "work/blocked-build-abort"],
            vec![
                "remote",
                "add",
                "origin",
                "https://example.invalid/acme/blocked-build-abort.git",
            ],
            vec!["commit", "--allow-empty", "-m", "initial"],
        ] {
            let output =
                gwt_core::process::run_git_logged(&args, Some(&repo)).expect("run fixture git");
            assert!(output.status.success(), "git {args:?} failed");
        }
        let repo = dunce::canonicalize(repo).expect("canonical repository");
        let owner = crate::cli::execution_state::ExecutionOwnerKey {
            kind: crate::cli::execution_state::ExecutionOwnerKind::Issue,
            number: 3580,
        };
        let mut session =
            gwt_agent::Session::new(&repo, "work/blocked-build-abort", gwt_agent::AgentId::Codex);
        session.id = "session-blocked-build-abort-http".to_string();
        session.project_state_root = Some(repo.clone());
        session.linked_issue_number = Some(owner.number);
        session
            .save(&gwt_core::paths::gwt_sessions_dir())
            .expect("save unbound Session");
        crate::cli::execution_state::materialize_at_launch(
            &repo,
            owner.kind,
            owner.number,
            &session.id,
            "gwt-execute",
            false,
        )
        .expect("materialize execution control");
        crate::cli::execution_state::ensure_generation_ledger(
            &repo,
            owner,
            crate::cli::execution_state::LegacyActiveDisposition::Live,
        )
        .expect("materialize generation ledger");
        let binding = gwt_agent::SessionExecutionBinding {
            schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
            session_id: session.id.clone(),
            repo_hash: session.repo_hash.clone().expect("repository hash"),
            owner_kind: owner.kind.as_str().to_string(),
            owner_number: owner.number,
            identity: crate::cli::execution_state::current_execution_binding(&repo, owner)
                .expect("read active binding")
                .expect("active binding"),
            capability_generation: 1,
        };
        session
            .set_execution_binding(Some(binding.clone()))
            .expect("bind Session");
        session
            .save(&gwt_core::paths::gwt_sessions_dir())
            .expect("save bound Session");

        let work_id = "work-blocked-build-abort-http";
        let now = chrono::Utc::now();
        let mut current =
            gwt_core::workspace_projection::WorkspaceProjection::default_for_project(&repo);
        current
            .agents
            .push(gwt_core::workspace_projection::WorkspaceAgentSummary {
                session_id: session.id.clone(),
                window_id: Some("project::blocked-build-abort-http".to_string()),
                agent_id: session.agent_id.command().to_string(),
                display_name: session.agent_id.display_name().to_string(),
                status_category: gwt_core::workspace_projection::WorkspaceStatusCategory::Active,
                current_focus: None,
                title_summary: None,
                worktree_path: Some(repo.clone()),
                branch: Some(session.branch.clone()),
                last_board_entry_id: None,
                last_board_entry_kind: None,
                coordination_scope: None,
                affiliation_status:
                    gwt_core::workspace_projection::WorkspaceAgentAffiliationStatus::Assigned,
                workspace_id: Some(work_id.to_string()),
                updated_at: now,
            });
        gwt_core::workspace_projection::save_workspace_projection(&repo, &current)
            .expect("save current projection");
        gwt_core::workspace_projection::update_workspace_projection_with_journal_for_work_event_root(
            &repo,
            &repo,
            gwt_core::workspace_projection::WorkspaceProjectionUpdate {
                title: Some("Blocked build abort".to_string()),
                status_category: Some(
                    gwt_core::workspace_projection::WorkspaceStatusCategory::Active,
                ),
                status_text: None,
                owner: Some(format!("Issue #{}", owner.number)),
                next_action: None,
                summary: Some("active build".to_string()),
                progress_summary: None,
                agent_session_id: Some(session.id.clone()),
                agent_current_focus: None,
                agent_title_summary: None,
            },
            gwt_core::workspace_projection::TrackedWorkEventPolicy::Persist,
        )
        .expect("seed Work event surfaces");
        let mut works = gwt_core::workspace_projection::WorkItemsProjection::empty(now);
        let mut start = gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Start,
            work_id,
            now,
        );
        start.title = Some("Blocked build abort".to_string());
        start.owner = Some(format!("Issue #{}", owner.number));
        start.status_category =
            Some(gwt_core::workspace_projection::WorkspaceStatusCategory::Active);
        start.agent_session_id = Some(session.id.clone());
        start.agent_id = Some(session.agent_id.command().to_string());
        start.execution_container = Some(
            gwt_core::workspace_projection::WorkspaceExecutionContainerRef {
                branch: Some(session.branch.clone()),
                worktree_path: Some(repo.clone()),
                pr_number: None,
                pr_url: None,
                pr_state: None,
            },
        );
        works.apply_event(start);
        gwt_core::workspace_projection::save_workspace_work_items_projection_to_path(
            &gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(&repo),
            &works,
        )
        .expect("save WorkItems");
        gwt_core::skill_state::save(
            &repo,
            "build-spec",
            &gwt_core::skill_state::SkillState {
                start_evidence: None,
                active: true,
                owner_spec: Some(owner.number),
                started_at: now,
                phase: Some("verify".to_string()),
                session_id: session.id.clone(),
            },
        )
        .expect("save active build lifecycle");

        let runtime = Runtime::new().expect("tokio runtime");
        let (proxy, events) = TestProxy::stub();
        let mut server = AgentTestServer::start(&runtime, proxy, ClientHub::default())
        .expect("embedded server");
        let target = server
            .agent_capability_issuer()
            .issue_bound(&repo, &session.id, binding)
            .expect("issue active Host capability");
        assert!(matches!(
            crate::cli::execution_state::settle(
                &repo,
                &session.id,
                crate::cli::execution_state::ExecutionSettlement::Blocked {
                    reason: "canonical verification is externally blocked".to_string(),
                    missing_verification: Some("full matrix".to_string()),
                },
            )
            .expect("settle execution"),
            crate::cli::execution_state::SettleResult::Settled(_)
        ));

        let mut url = reqwest::Url::parse(&target.url).expect("agent hook URL");
        url.set_path("/internal/build-abort-terminalization");
        let response = reqwest::blocking::Client::new()
            .post(url)
            .bearer_auth(&target.token)
            .json(&serde_json::json!({
                "schema_version": crate::AGENT_BUILD_ABORT_TERMINALIZATION_SCHEMA_VERSION,
                "claimed_session_id": session.id,
                "owner_number": owner.number,
                "reason": "canonical verification cannot proceed",
                "observation": crate::observe_agent_runtime(&repo).expect("observe runtime")
            }))
            .send()
            .expect("send dedicated build abort");

        assert_eq!(response.status(), HttpStatusCode::OK);
        let receipt: crate::AgentWorkTerminalizationReceipt =
            response.json().expect("build abort receipt");
        assert_eq!(
            receipt.outcome,
            crate::AgentWorkTerminalizationOutcome::Emitted
        );
        let work = gwt_core::workspace_projection::load_workspace_work_items(&repo)
            .expect("load WorkItems")
            .expect("WorkItems")
            .work_items
            .into_iter()
            .find(|work| work.id == work_id)
            .expect("terminal Work");
        assert!(work.is_terminal());
        assert!(work.discarded);
        assert_eq!(
            events
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .len(),
            1
        );
        server.shutdown();
    }

    #[test]
    fn successful_hook_live_requests_do_not_fill_access_log_ring() {
        let runtime = Runtime::new().expect("tokio runtime");
        let (proxy, _events) = TestProxy::stub();
        let clients = ClientHub::default();
        let mut server = AgentTestServer::start(&runtime, proxy, clients)
        .expect("server");

        let hook = server.hook_forward_target();
        let client = reqwest::blocking::Client::new();
        let accepted = client
            .post(&hook.url)
            .bearer_auth(&hook.token)
            .json(&sample_runtime_hook_event())
            .send()
            .expect("authorized hook request");
        assert_eq!(accepted.status(), HttpStatusCode::NO_CONTENT);

        let records = server.access_log().snapshot();
        assert!(
            records
                .iter()
                .all(|record| record.path != "/internal/hook-live"),
            "successful internal hook-live traffic must not evict operator-relevant access records"
        );

        server.shutdown();
    }

    #[test]
    fn unsuccessful_hook_live_requests_remain_in_access_log_ring() {
        let runtime = Runtime::new().expect("tokio runtime");
        let (proxy, _events) = TestProxy::stub();
        let clients = ClientHub::default();
        let mut server = AgentTestServer::start(&runtime, proxy, clients)
        .expect("server");

        let hook = server.hook_forward_target();
        let client = reqwest::blocking::Client::new();
        let unauthorized = client
            .post(&hook.url)
            .json(&sample_runtime_hook_event())
            .send()
            .expect("unauthorized hook request");
        assert_eq!(unauthorized.status(), HttpStatusCode::UNAUTHORIZED);

        let records = server.access_log().snapshot();
        let hook_record = records
            .iter()
            .find(|record| record.path == "/internal/hook-live")
            .expect("failed hook-live access should remain visible");
        assert_eq!(hook_record.method, "POST");
        assert_eq!(hook_record.status, 401);

        server.shutdown();
    }

    #[test]
    fn failed_agent_routes_never_record_client_metadata_that_can_repeat_capability_secrets() {
        const TOKEN_SENTINEL: &str = "agent-capability-secret-sentinel";

        let runtime = Runtime::new().expect("tokio runtime");
        let (proxy, _events) = TestProxy::stub();
        let mut server = AgentTestServer::start(&runtime, proxy, ClientHub::default())
        .expect("server");
        let hook = server.hook_forward_target();
        let mut workspace_update_url = reqwest::Url::parse(&hook.url).expect("agent hook URL");
        workspace_update_url.set_path("/internal/workspace-update");
        let mut work_terminalization_url = reqwest::Url::parse(&hook.url).expect("agent hook URL");
        work_terminalization_url.set_path("/internal/work-terminalization");
        let mut work_materialization_probe_url =
            reqwest::Url::parse(&hook.url).expect("agent hook URL");
        work_materialization_probe_url.set_path("/internal/work-materialization-probe");
        let mut build_abort_url = reqwest::Url::parse(&hook.url).expect("agent hook URL");
        build_abort_url.set_path("/internal/build-abort-terminalization");
        let mut execution_binding_probe_url =
            reqwest::Url::parse(&hook.url).expect("agent hook URL");
        execution_binding_probe_url.set_path("/internal/execution-binding-probe");
        let workspace_request = serde_json::json!({
            "schema_version": 1,
            "claimed_session_id": "session-1",
            "observation": {
                "cwd": "/workspace/repo",
                "git_toplevel": "/workspace/repo",
                "repo_hash": "observed-repo-hash",
                "branch": "work/observed"
            },
            "intent": {}
        });
        let terminalization_request = serde_json::json!({
            "schema_version": 1,
            "claimed_session_id": "session-1",
            "observation": {
                "cwd": "/workspace/repo",
                "git_toplevel": "/workspace/repo",
                "repo_hash": "observed-repo-hash",
                "branch": "work/observed"
            },
            "terminal_kind": "done"
        });
        let materialization_probe_request = serde_json::json!({
            "schema_version": 1,
            "claimed_session_id": "session-1",
            "owner_number": 2359,
            "observation": {
                "cwd": "/workspace/repo",
                "git_toplevel": "/workspace/repo",
                "repo_hash": "observed-repo-hash",
                "branch": "work/observed"
            }
        });
        let binding_probe_request = serde_json::json!({
            "schema_version": crate::AGENT_EXECUTION_BINDING_PROBE_SCHEMA_VERSION,
            "operation_id": "operation-access-log",
            "nonce": "nonce-access-log"
        });
        let build_abort_request = serde_json::json!({
            "schema_version": crate::AGENT_BUILD_ABORT_TERMINALIZATION_SCHEMA_VERSION,
            "claimed_session_id": "session-1",
            "owner_number": 3580,
            "reason": "blocked",
            "observation": {
                "cwd": "/workspace/repo",
                "git_toplevel": "/workspace/repo",
                "repo_hash": "observed-repo-hash",
                "branch": "work/observed"
            }
        });
        let client = reqwest::blocking::Client::new();

        let hook_response = client
            .post(&hook.url)
            .header(reqwest::header::USER_AGENT, TOKEN_SENTINEL)
            .json(&sample_runtime_hook_event())
            .send()
            .expect("unauthorized hook request");
        assert_eq!(hook_response.status(), HttpStatusCode::UNAUTHORIZED);

        let workspace_response = client
            .post(workspace_update_url)
            .header(reqwest::header::USER_AGENT, TOKEN_SENTINEL)
            .json(&workspace_request)
            .send()
            .expect("unauthorized workspace-update request");
        assert_eq!(workspace_response.status(), HttpStatusCode::UNAUTHORIZED);

        let terminalization_response = client
            .post(work_terminalization_url)
            .header(reqwest::header::USER_AGENT, TOKEN_SENTINEL)
            .json(&terminalization_request)
            .send()
            .expect("unauthorized Work terminalization request");
        assert_eq!(
            terminalization_response.status(),
            HttpStatusCode::UNAUTHORIZED
        );

        let materialization_probe_response = client
            .post(work_materialization_probe_url)
            .header(reqwest::header::USER_AGENT, TOKEN_SENTINEL)
            .json(&materialization_probe_request)
            .send()
            .expect("unauthorized Work materialization probe request");
        assert_eq!(
            materialization_probe_response.status(),
            HttpStatusCode::UNAUTHORIZED
        );
        let build_abort_response = client
            .post(build_abort_url)
            .header(reqwest::header::USER_AGENT, TOKEN_SENTINEL)
            .json(&build_abort_request)
            .send()
            .expect("unauthorized build abort request");
        assert_eq!(build_abort_response.status(), HttpStatusCode::UNAUTHORIZED);

        let binding_probe_response = client
            .post(execution_binding_probe_url)
            .header(reqwest::header::USER_AGENT, TOKEN_SENTINEL)
            .json(&binding_probe_request)
            .send()
            .expect("unauthorized execution binding probe request");
        assert_eq!(
            binding_probe_response.status(),
            HttpStatusCode::UNAUTHORIZED
        );

        let records = server.access_log().snapshot();
        for path in [
            "/internal/hook-live",
            "/internal/execution-binding-probe",
            "/internal/workspace-update",
            "/internal/work-materialization-probe",
            "/internal/work-terminalization",
            "/internal/build-abort-terminalization",
        ] {
            let record = records
                .iter()
                .find(|record| record.path == path)
                .unwrap_or_else(|| panic!("failed {path} access should remain visible"));
            assert_eq!(record.status, 401);
            assert_eq!(
                record.user_agent, None,
                "agent access records must not retain caller-controlled metadata"
            );
        }
        assert!(
            !format!("{records:?}").contains(TOKEN_SENTINEL),
            "agent access records must stay capability-secret-free"
        );

        server.shutdown();
    }

#[test]
fn authenticated_hook_live_preserves_runtime_event() {
    let runtime = Runtime::new().unwrap();
    let (proxy, events) = TestProxy::stub();
    let mut server = AgentTestServer::start(&runtime, proxy, ClientHub::default()).unwrap();
    let hook = server.hook_forward_target();
    let client = reqwest::blocking::Client::new();
        let event = sample_runtime_hook_event();

        let unauthorized = client
            .post(&hook.url)
            .json(&event)
            .send()
            .expect("unauthorized hook request");
        assert_eq!(unauthorized.status(), HttpStatusCode::UNAUTHORIZED);

        let wrong_token = client
            .post(&hook.url)
            .bearer_auth("wrong-token")
            .json(&event)
            .send()
            .expect("wrong token hook request");
        assert_eq!(wrong_token.status(), HttpStatusCode::UNAUTHORIZED);

        let accepted = client
            .post(&hook.url)
            .bearer_auth(&hook.token)
            .json(&event)
            .send()
            .expect("authorized hook request");
        assert_eq!(accepted.status(), HttpStatusCode::NO_CONTENT);

        let recorded = events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(recorded.iter().any(|user_event| {
            matches!(
                user_event,
                RecordedEvent::RuntimeHook(recorded_event)
                    if recorded_event.kind == RuntimeHookEventKind::RuntimeState
                        && recorded_event.source_event.as_deref() == Some("PreToolUse")
                        && recorded_event.agent_session_id.as_deref() == Some("agent-1")
            )
        }));

    server.shutdown();
}
