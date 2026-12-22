//! Exact handles for fixtures exercising the production project owner.

use std::sync::{atomic::AtomicBool, Arc, Mutex};

/// A process-preparation fixture that never starts an OS child. Its exact
/// reservation and provisional runtime still use the production PM guards.
pub struct PreparedPmLaunchFixture {
    pub completion: super::launch_payload::AgentLaunchCompletion,
    captured_runtime: Result<Option<Vec<u8>>, String>,
    restore_prior: Option<(
        gwt_agent::Session,
        Option<crate::agent_names::AgentMemberAssignment>,
    )>,
}

impl PreparedPmLaunchFixture {
    pub fn prepare(
        mut input: super::launch::AgentLaunchInput,
        source: Option<&gwt_agent::Session>,
    ) -> Result<Self, String> {
        let root = std::path::Path::new(&input.project_root);
        let reservation = uuid::Uuid::new_v4().to_string();
        let prepared = match source {
            Some(source) => crate::agent_registry::reserve_resume_pm_member(
                root,
                &input.sessions_dir,
                source,
                &reservation,
                false,
            ),
            None => crate::agent_registry::reserve_new_pm_member(
                root,
                &input.sessions_dir,
                input.config.working_dir.as_deref().ok_or("PM worktree")?,
                &reservation,
            ),
        }
        .map_err(|error| error.to_string())?;
        let revision = prepared
            .member
            .assignment
            .as_ref()
            .and_then(|assignment| assignment.pm_profile_revision.clone())
            .ok_or("captured PM profile revision")?;
        input.config.env_vars.extend([
            (
                "GWT_AGENT_MEMBER_ID".into(),
                prepared.member.agent_member_id,
            ),
            ("GWT_AGENT_RESERVATION_ID".into(), reservation),
            ("GWT_AGENT_NAME".into(), prepared.member.name),
            ("GWT_PM_PROFILE_REVISION".into(), revision),
        ]);
        input.pm_restore_prior = source.map(|source| (source.clone(), prepared.prior_assignment));
        let restore_prior = input.pm_restore_prior.clone();
        let sessions = input.sessions_dir.clone();
        let completion =
            super::launch::prepare_agent_launch(input, |_| {}).map_err(|error| error.detail)?;
        let captured_runtime =
            match std::fs::read(gwt_agent::runtime_state_path(&sessions, &completion.1)) {
                Ok(bytes) => Ok(Some(bytes)),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(error) => Err(error.to_string()),
            };
        Ok(Self {
            completion,
            captured_runtime,
            restore_prior,
        })
    }

    pub fn retire_unspawned(
        &self,
        root: &std::path::Path,
        sessions: &std::path::Path,
        expected: &gwt_agent::Session,
    ) -> Result<gwt_agent::Session, String> {
        if let Some(handshake) = self.completion.11.active_launch_handshake.as_ref() {
            crate::cli::execution_state::finish_active_session_launch_handshake(
                sessions, handshake,
            )
            .map_err(|error| error.to_string())?;
        }
        let stopped = super::owner::retire_unspawned_launch_runtime(
            sessions,
            expected,
            Some(&self.captured_runtime),
        )?;
        let env = &self.completion.0.env;
        if !crate::agent_registry::cancel_unspawned_pm_member(
            root,
            sessions,
            env.get("GWT_AGENT_MEMBER_ID").ok_or("PM member")?,
            env.get("GWT_AGENT_RESERVATION_ID")
                .ok_or("PM reservation")?,
            Some(&stopped),
            self.restore_prior
                .as_ref()
                .map(|(source, prior)| (source, prior.as_ref())),
        )
        .map_err(|error| error.to_string())?
        {
            return Err("exact unspawned PM fixture reservation changed".into());
        }
        Ok(stopped)
    }
}

/// Model a visible Project accepted by the fixture's live controller process.
/// This supplies only the actual-view prerequisite, never a Continue choice.
#[doc(hidden)]
pub fn seed_actual_project_view(root: &std::path::Path) -> Result<(), String> {
    let receipt = crate::project_execution_policy::ActualViewReceipt {
        receipt_id: uuid::Uuid::new_v4().to_string(),
        accepted_at: gwt_core::timestamp::UtcTimestamp::now(),
        admitted_policy_revision: gwt_core::project_execution_policy::load(root)
            .map_or(0, |policy| policy.revision),
    };
    crate::project_execution_policy::write_observation(
        root,
        &crate::project_execution_policy::RuntimeObservation {
            schema_version: 1,
            project_key: gwt_core::paths::resolve_project_scope(root)
                .hash
                .to_string(),
            project_root: root.to_path_buf(),
            generation: 1,
            host_pid: std::process::id(),
            host_started_at: crate::process::host_process_start_time(std::process::id())
                .ok_or("fixture process birth unavailable")?,
            view_set_revision: 0,
            views: std::collections::BTreeMap::from([(
                "fixture-visible-view".into(),
                receipt.clone(),
            )]),
            last_open_receipt: Some(receipt),
            close_intents: Default::default(),
            observed_at: gwt_core::timestamp::UtcTimestamp::now(),
        },
    )
    .map_err(|error| error.to_string())
}

/// Captured only by the owner's mailbox after an exact pane/incarnation match.
/// These are the production resources, never a second GUI runtime or registry.
#[doc(hidden)]
pub struct OwnerRuntimeProbe {
    pub id: String,
    pub incarnation: u64,
    pub output_bytes: u64,
    pub pane: Arc<Mutex<gwt_terminal::Pane>>,
    pub pty: Arc<gwt_terminal::pty::PtyHandle>,
    pub current: Arc<AtomicBool>,
    pub policy: super::runtime_events::RuntimePolicyState,
    pub status: crate::WindowProcessStatus,
    pub detail: Option<String>,
    pub capacity_resume: Option<OwnerCapacityResumeProbe>,
    pub monitor_startup_at: Option<std::time::Instant>,
    pub readiness_watch: Option<super::launch_readiness::ContinueWorkReadinessWatch>,
    pub pending_fresh_execution: Option<super::launch_payload::PendingFreshExecutionLaunch>,
    pub readiness_inflight: bool,
    pub readiness_waiters: usize,
    pub writer: Option<Arc<super::agent_dispatch::PtyWriterEntry>>,
    pub issuer: crate::agent_capability::AgentCapabilityIssuer,
    pub grant: Option<crate::agent_capability::AgentCapabilityGrant>,
    pub(crate) capability_token: Option<String>,
    pub session: Option<gwt_agent::Session>,
    pub active_session: Option<super::launch_payload::ActiveAgentSession>,
}

#[doc(hidden)]
pub struct OwnerCapacityResumeProbe {
    pub due: Option<std::time::Instant>,
    pub attempted: bool,
}

impl OwnerRuntimeProbe {
    /// Build the real capability socket request without minting or translating
    /// a grant in the GUI fixture. The captured bearer stays out of Debug/logs.
    pub fn agent_pane_request(
        &self,
    ) -> Result<tokio_tungstenite::tungstenite::http::Request<()>, String> {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let token = self
            .capability_token
            .as_ref()
            .ok_or("the captured runtime has no capability")?;
        let mut request = self
            .issuer
            .agent_pane_websocket_url()
            .into_client_request()
            .map_err(|error| error.to_string())?;
        request.headers_mut().insert(
            tokio_tungstenite::tungstenite::http::header::AUTHORIZATION,
            format!("Bearer {token}").parse().map_err(
                |error: tokio_tungstenite::tungstenite::http::header::InvalidHeaderValue| {
                    error.to_string()
                },
            )?,
        );
        Ok(request)
    }
}

/// A fixture owning the existing production actor and both authenticated listeners.
/// Its executor keeps HTTP completions alive while a synchronous GUI fixture drains.
#[doc(hidden)]
pub struct ProjectOwnerHarness {
    executor: Option<tokio::runtime::Runtime>,
    transport: Option<OwnerHarnessTransport>,
    owner: super::owner::OwnerHandle,
    client: super::client::ProjectRuntimeClient,
    endpoint: gwt_core::daemon::DaemonEndpoint,
    endpoint_path: std::path::PathBuf,
}

enum OwnerHarnessTransport {
    Private(super::transport::ProjectTransportTask),
    Daemon(Box<crate::cli::daemon::server::OwnerDaemonFixture>),
}

impl OwnerHarnessTransport {
    async fn shutdown(self) {
        match self {
            Self::Private(transport) => transport.shutdown().await,
            Self::Daemon(daemon) => daemon
                .shutdown()
                .await
                .expect("canonical fixture daemon drain"),
        }
    }
}

#[doc(hidden)]
pub struct OwnerMonitorScanPauseGuard {
    gate: Arc<crate::cli::daemon::server::OwnerMonitorScanGate>,
    baseline: usize,
}

impl OwnerMonitorScanPauseGuard {
    pub async fn wait(&self) {
        self.gate.wait(self.baseline).await;
    }
    pub fn scans_started(&self) -> usize {
        self.gate.count().saturating_sub(self.baseline)
    }
    pub fn release(&self) {
        self.gate.release();
    }
}
impl Drop for OwnerMonitorScanPauseGuard {
    fn drop(&mut self) {
        self.gate.release();
    }
}

#[doc(hidden)]
pub struct OwnerAgentClient {
    id: String,
    queue: Arc<crate::project_transport::ClientQueue>,
    owner: super::owner::OwnerHandle,
}

#[doc(hidden)]
pub struct OwnerAgentReply {
    pub events: Vec<serde_json::Value>,
    pub close: Option<crate::project_transport::ClientCloseFrame>,
}

impl OwnerAgentClient {
    pub fn enqueue(
        &self,
        grant: crate::agent_capability::AgentCapabilityGrant,
        request: crate::agent_capability::AgentFrontendRequest,
    ) {
        self.owner
            .transport_event(crate::project_transport::TransportEvent::AgentFrontend {
                client_id: self.id.clone(),
                grant,
                request,
            });
    }

    pub async fn request(
        &self,
        grant: crate::agent_capability::AgentCapabilityGrant,
        request: crate::agent_capability::AgentFrontendRequest,
    ) -> Result<OwnerAgentReply, String> {
        self.enqueue(grant, request);
        self.owner.test_agent_dispatch_barrier(false).await?;
        self.drain()
    }

    pub fn drain(&self) -> Result<OwnerAgentReply, String> {
        let mut reply = OwnerAgentReply {
            events: Vec::new(),
            close: None,
        };
        while let Some(step) = self.queue.try_next() {
            match step {
                crate::project_transport::DrainStep::Message { payload, .. } => {
                    reply
                        .events
                        .push(serde_json::from_str(&payload).map_err(|error| error.to_string())?);
                }
                crate::project_transport::DrainStep::Closed(reason) => {
                    reply.close = reason;
                    break;
                }
            }
        }
        Ok(reply)
    }
}

impl ProjectOwnerHarness {
    pub async fn agent_client(&self, id: &str) -> Result<OwnerAgentClient, String> {
        Ok(OwnerAgentClient {
            id: id.into(),
            queue: self.register_agent_client(id).await?,
            owner: self.owner.clone(),
        })
    }
    pub async fn set_issue_client_factory(
        &self,
        factory: super::launch::RuntimeIssueClientFactory,
    ) -> Result<(), String> {
        self.owner.test_set_issue_client_factory(factory).await
    }
    pub async fn register_agent_client(
        &self,
        id: &str,
    ) -> Result<Arc<crate::project_transport::ClientQueue>, String> {
        self.owner.test_register_agent_client(id.into()).await
    }

    /// Wait for canonical actor/dispatch completion, rather than sleeping for
    /// a guessed delay after enqueueing an authenticated transport request.
    pub async fn agent_dispatch_barrier(&self) -> Result<(), String> {
        self.owner.test_agent_dispatch_barrier(false).await
    }
    /// Observe the existing close ACK/finalizer completion after the origin
    /// acceptance is dropped or its exact captured ticket is replayed.
    pub async fn settled_self_closes(&self) -> Result<(), String> {
        self.owner.test_agent_dispatch_barrier(true).await
    }

    /// Drain the current census writer and pause the next one until the guard
    /// drops. Dispatch barriers alone do not synchronize this background worker.
    pub async fn pause_runtime_reconciliation(
        &self,
    ) -> Result<crate::monitor_duplicate_runtime::RuntimeReconciliationPause, String> {
        self.owner.test_pause_runtime_reconciliation().await
    }

    pub fn commit_self_close(
        &self,
        ticket: crate::agent_capability::AgentSelfCloseCapabilityTicket,
    ) -> Result<(), String> {
        self.owner.test_commit_self_close(ticket)
    }

    pub async fn pane_event(
        &self,
        event: crate::pane_runtime::PaneRuntimeEvent,
    ) -> Result<(), String> {
        self.owner.test_pane_event(event)?;
        let reply = self
            .owner
            .request(super::events::OwnerRequest {
                project_key: self.endpoint.scope.repo_hash.clone(),
                command: super::events::OwnerCommand::Health,
            })
            .await;
        reply.map(|_| ())
    }

    pub async fn start(root: &std::path::Path) -> Result<Self, String> {
        Self::start_mode(root, false, gwt_core::deadline_budget::HANG_GUARD).await
    }

    pub async fn start_with_monitor(root: &std::path::Path) -> Result<Self, String> {
        Self::start_with_monitor_control_budget(root, gwt_core::deadline_budget::HANG_GUARD).await
    }

    /// Deadline-contract fixtures can retain a finite publication refusal
    /// while ordinary outcome fixtures wait for the real daemon ACK.
    pub async fn start_with_monitor_control_budget(
        root: &std::path::Path,
        control_budget: std::time::Duration,
    ) -> Result<Self, String> {
        Self::start_mode(root, true, control_budget).await
    }

    async fn start_mode(
        root: &std::path::Path,
        with_monitor: bool,
        control_budget: std::time::Duration,
    ) -> Result<Self, String> {
        let root = root.to_path_buf();
        let fixture_root = root.clone();
        let home = gwt_config::home::user_home().ok_or("fixture user home unavailable")?;
        let dispatch = tracing::dispatcher::get_default(Clone::clone);
        let clock = gwt_core::operation_deadline::ScopedOperationClock::current();
        let wake_budget = fixture_wake_budget();
        let fixture_env = capture_owner_fixture_env();
        let mut fixture = tokio::task::spawn_blocking(move || {
            let _dispatch = tracing::dispatcher::set_default(&dispatch);
            let _home = gwt_core::test_support::ScopedGwtHome::set(&home);
            let _clock = clock.map(gwt_core::operation_deadline::ScopedOperationClock::set);
            let _fixture_env = pin_owner_fixture_env(&fixture_env);
            Self::bind(&fixture_root, with_monitor, control_budget, wake_budget)
        })
        .await
        .map_err(|error| error.to_string())??;
        if with_monitor {
            // test-hygiene: allow-wall-clock-deadline Bound the real fixture startup barrier; observe its initial scan before routing.
            tokio::time::timeout(
                gwt_core::deadline_budget::HANG_GUARD,
                fixture.wait_monitor_idle(),
            )
            .await
            .map_err(|_| {
                "fixture Monitor startup did not complete its initial scan".to_string()
            })??;
        }
        // Fixture startup waits for the bound owner's real health reply. The
        // production five-second budget would fail an outcome fixture on a
        // loaded runner, so the deadline only guards a wedged owner.
        fixture.client = super::client::ProjectRuntimeClient::from_current_project_within(
            &root,
            &gwt_core::paths::gwt_home(),
            gwt_core::deadline_budget::HANG_GUARD,
        )
        .await?;
        Ok(fixture)
    }

    fn bind(
        root: &std::path::Path,
        with_monitor: bool,
        control_budget: std::time::Duration,
        wake_budget: std::time::Duration,
    ) -> Result<Self, String> {
        // Pin before spawning the actor so cleanup workers inherit the
        // fixture's explicit outcome or deadline-contract budget.
        let _control_budget = gwt_core::deadline_budget::ScopedDeadlineBudget::pin(
            &crate::daemon_publisher::DURABLE_ISSUE_MONITOR_CONTROL_BUDGET,
            control_budget,
        );
        let _wake_budget = gwt_core::deadline_budget::ScopedDeadlineBudget::pin(
            &super::pm_delivery::PM_WAKE_DELIVERY_BUDGET,
            wake_budget,
        );
        // A physical owner can attach to its controller's accepted view.
        // Other owner fixtures model an already opened Project; policy
        // rejection tests remove that receipt rather than bypassing admission.
        if !crate::project_execution_policy::actual_open(root).unwrap_or(false) {
            seed_actual_project_view(root)?;
        }
        let scope = gwt_core::daemon::RuntimeScope::from_project_root(
            root,
            gwt_core::daemon::RuntimeTarget::Host,
        )
        .map_err(|error| error.to_string())?;
        let endpoint_path = scope.endpoint_path(&gwt_core::paths::gwt_home());
        if endpoint_path.exists() {
            return Err("fixture project already has an owner endpoint".into());
        }
        let executor = build_fixture_runtime_with_budgets(
            tokio::runtime::Builder::new_multi_thread().worker_threads(2),
            control_budget,
            wake_budget,
        )?;
        let mut endpoint = gwt_core::daemon::DaemonEndpoint::new(
            scope,
            std::process::id(),
            String::new(),
            uuid::Uuid::new_v4().to_string(),
            env!("CARGO_PKG_VERSION").to_string(),
        );
        let (owner, transport) = if with_monitor {
            let _entered = executor.enter();
            let daemon =
                crate::cli::daemon::server::OwnerDaemonFixture::bind(root, &endpoint_path)?;
            endpoint = daemon.endpoint.clone();
            (
                daemon.owner.clone(),
                OwnerHarnessTransport::Daemon(Box::new(daemon)),
            )
        } else {
            let _entered = executor.enter();
            let bound = super::transport::BoundProjectTransport::bind(&endpoint)
                .map_err(|error| error.to_string())?;
            endpoint.bind = bound.private_url.trim_start_matches("http://").to_string();
            endpoint.project_transport_url = Some(bound.private_url.clone());
            let owner = bound.owner.clone();
            (
                owner,
                OwnerHarnessTransport::Private(bound.serve().map_err(|error| error.to_string())?),
            )
        };
        let client = super::client::ProjectRuntimeClient::new(&endpoint)?;
        let fixture = Self {
            executor: Some(executor),
            transport: Some(transport),
            owner,
            client,
            endpoint,
            endpoint_path,
        };
        if let Some(parent) = fixture.endpoint_path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        if !with_monitor {
            // Startup persistence also discovers this endpoint concurrently.
            gwt_core::daemon::persist_endpoint(&fixture.endpoint_path, &fixture.endpoint)
                .map_err(|error| error.to_string())?;
        }
        Ok(fixture)
    }

    pub fn pane_id(&self, raw_id: &str) -> String {
        format!("{}::{raw_id}", self.endpoint.scope.repo_hash)
    }

    pub fn client(&self) -> super::client::ProjectRuntimeClient {
        self.client.clone()
    }

    pub fn transport_event(&self, event: crate::project_transport::TransportEvent) {
        self.owner.transport_event(event);
    }

    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<super::events::OwnerEvent> {
        self.owner.subscribe()
    }

    pub async fn command(&self, command: super::events::OwnerCommand) -> super::events::OwnerReply {
        self.client.command(command).await
    }

    pub async fn set_operation_clock(
        &self,
        clock: Option<std::time::Instant>,
    ) -> Result<(), String> {
        self.owner.test_set_operation_clock(clock).await
    }

    /// Lose only the exact operation's Commit response after its actual write
    /// and physical worker completion. The returned flag observes that loss.
    pub async fn suppress_mobile_commit_reply(
        &self,
        ready: super::events::OwnerMobileInputReady,
    ) -> Result<Arc<AtomicBool>, String> {
        self.owner.test_suppress_mobile_commit_reply(ready).await
    }

    pub async fn agent_switch_source_exited(
        &self,
        proof: crate::issue_monitor::IssueMonitorRuntimeStopRequest,
        pty: Arc<gwt_terminal::PtyHandle>,
    ) -> Result<(), String> {
        self.owner.test_agent_switch_source_exited(proof, pty)?;
        self.command(super::events::OwnerCommand::Health)
            .await
            .map(|_| ())
    }

    pub async fn probe(&self, id: &str, incarnation: u64) -> Result<OwnerRuntimeProbe, String> {
        self.owner.test_probe_runtime(id, incarnation).await
    }

    pub async fn observe_runtime_policy(
        &self,
        id: &str,
        incarnation: u64,
        wall: gwt_core::timestamp::UtcTimestamp,
        now: std::time::Instant,
    ) -> Result<(), String> {
        self.owner
            .test_observe_runtime_policy(id, incarnation, wall, now)
            .await
    }

    pub async fn tick_runtime_policy(&self, now: std::time::Instant) -> Result<(), String> {
        self.owner.test_tick_runtime_policy(now).await
    }

    pub async fn check_readiness_deadline(
        &self,
        id: &str,
        incarnation: u64,
        watch: super::launch_readiness::ContinueWorkReadinessWatch,
    ) -> Result<(), String> {
        self.owner
            .test_check_readiness_deadline(id, incarnation, watch)
            .await
    }

    pub async fn check_monitor_deadlines(&self, now: std::time::Instant) -> Result<(), String> {
        self.owner.test_check_monitor_deadlines(now).await
    }

    pub async fn expire_monitor_windowless_launches_at(&self, now: String) -> Result<(), String> {
        let Some(OwnerHarnessTransport::Daemon(daemon)) = self.transport.as_ref() else {
            return Err("canonical Monitor driver is required".into());
        };
        *daemon.scan.expire_at.lock().unwrap() = Some(now);
        let root = self.endpoint.scope.project_root.clone();
        let home = gwt_core::test_support::gwt_home_override();
        tokio::task::spawn_blocking(move || {
            let _home = home
                .as_ref()
                .map(gwt_core::test_support::ScopedGwtHome::set);
            crate::daemon_publisher::publish_durable_issue_monitor_control(
                &root,
                crate::runtime_daemon_events::issue_monitor_payload(
                    "control",
                    serde_json::json!({"scan_now":{}}),
                    std::process::id(),
                ),
            )
            .map_err(|error| error.to_string())
        })
        .await
        .map_err(|error| error.to_string())??;
        daemon.scan.wait_idle().await;
        Ok(())
    }

    pub fn monitor_snapshot(&self) -> Result<Option<crate::IssueMonitorWindowSnapshot>, String> {
        match self.transport.as_ref() {
            Some(OwnerHarnessTransport::Daemon(daemon)) => {
                Ok(daemon.monitor_snapshot.borrow().clone())
            }
            _ => Err("the canonical Monitor daemon fixture is required".into()),
        }
    }

    /// Observe the same published projection served by the daemon's status RPC,
    /// without coupling fixture ordering to the GUI client's latency budget.
    pub fn monitor_status(&self) -> Result<Option<serde_json::Value>, String> {
        match self.transport.as_ref() {
            Some(OwnerHarnessTransport::Daemon(daemon)) => Ok(daemon.hub.issue_monitor_status()),
            _ => Err("the canonical Monitor daemon fixture is required".into()),
        }
    }

    pub fn pause_next_monitor_scan(&self) -> Result<OwnerMonitorScanPauseGuard, String> {
        let Some(OwnerHarnessTransport::Daemon(daemon)) = self.transport.as_ref() else {
            return Err("fixture has no canonical Monitor driver".into());
        };
        let gate = daemon.scan.clone();
        let baseline = gate.pause();
        Ok(OwnerMonitorScanPauseGuard { gate, baseline })
    }

    pub async fn wait_monitor_idle(&self) -> Result<(), String> {
        let Some(OwnerHarnessTransport::Daemon(daemon)) = self.transport.as_ref() else {
            return Err("fixture has no canonical Monitor driver".into());
        };
        daemon.scan.wait_idle().await;
        Ok(())
    }

    pub async fn shutdown(mut self) {
        if let Some(transport) = self.transport.take() {
            transport.shutdown().await;
        }
        if let Some(executor) = self.executor.take() {
            executor.shutdown_background();
        }
        self.remove_exact_endpoint();
    }

    fn remove_exact_endpoint(&self) {
        let current = std::fs::read(&self.endpoint_path).ok().and_then(|bytes| {
            serde_json::from_slice::<gwt_core::daemon::DaemonEndpoint>(&bytes).ok()
        });
        if current.is_some_and(|endpoint| {
            endpoint.auth_token == self.endpoint.auth_token
                && endpoint.pid == self.endpoint.pid
                && endpoint.scope == self.endpoint.scope
        }) {
            let _ = std::fs::remove_file(&self.endpoint_path);
        }
    }
}

/// Build a test executor whose worker and blocking threads resolve the fixture HOME.
pub fn build_fixture_runtime(
    builder: &mut tokio::runtime::Builder,
) -> Result<tokio::runtime::Runtime, String> {
    build_fixture_runtime_with_budgets(
        builder,
        crate::daemon_publisher::DURABLE_ISSUE_MONITOR_CONTROL_BUDGET.resolve(),
        fixture_wake_budget(),
    )
}

/// SPEC #4740: the wake delivery budget an owner fixture carries to its own
/// threads, where the owner delivers a wake. A test about the deadline pins
/// the value it asserts on, and the fixture hands that over.
///
/// Otherwise the fixture states the production value instead of resolving it.
/// A fixture PM never acknowledges a wake, so the delivery waits its budget
/// out and that expiry is part of the outcome: a hang guard would never
/// settle. Load mode's spent budget is not that outcome either, because the
/// same budget bounds the PM prefs lock the delivery takes first. No event
/// marks "the unacknowledged delivery is over" short of the expiry itself.
pub fn fixture_wake_budget() -> std::time::Duration {
    let budget = &super::pm_delivery::PM_WAKE_DELIVERY_BUDGET;
    budget.pinned().unwrap_or(budget.default_value())
}

/// SPEC #4740: a thread pin does not cross threads, so each executor thread
/// takes the budgets the fixture was started with. The daemon commits accepted
/// controls and takes the prefs lock on these threads.
fn build_fixture_runtime_with_budgets(
    builder: &mut tokio::runtime::Builder,
    control_budget: std::time::Duration,
    wake_budget: std::time::Duration,
) -> Result<tokio::runtime::Runtime, String> {
    let fixture_home = gwt_config::home::user_home().ok_or("fixture user home unavailable")?;
    let fixture_env = capture_owner_fixture_env();
    builder
        .on_thread_start(move || {
            // The dedicated fixture executor owns these threads until
            // shutdown; preserve its captured home across async callbacks.
            // Initialize the override's TLS dependencies before the TLS
            // slot owning its guard, so that guard drops before them.
            let home = gwt_core::test_support::ScopedGwtHome::set(&fixture_home);
            let wake = gwt_core::deadline_budget::ScopedDeadlineBudget::pin(
                &super::pm_delivery::PM_WAKE_DELIVERY_BUDGET,
                wake_budget,
            );
            let control = gwt_core::deadline_budget::ScopedDeadlineBudget::pin(
                &crate::daemon_publisher::DURABLE_ISSUE_MONITOR_CONTROL_BUDGET,
                control_budget,
            );
            let prefs = crate::cli::daemon::server::OwnerDaemonFixture::prefs_budget_pin();
            let env = pin_owner_fixture_env(&fixture_env);
            FIXTURE_THREAD_GUARDS
                .with(|guard| *guard.borrow_mut() = Some((home, wake, control, prefs, env)));
        })
        .on_thread_stop(|| {
            FIXTURE_THREAD_GUARDS.with(|guard| {
                guard.borrow_mut().take();
            });
        })
        .enable_all()
        .build()
        .map_err(|error| error.to_string())
}

pub type OwnerFixtureEnv = Vec<(&'static str, Option<std::ffi::OsString>)>;

/// The thread-local environment an owner fixture carries to its own threads.
///
/// SPEC #4740: the hot-path Monitor control budget is in the list because the
/// owner admits a PM scan request through it on one of these threads. A test
/// that overrides it would otherwise leave the owner on the production 200ms.
pub fn capture_owner_fixture_env() -> OwnerFixtureEnv {
    [
        "CODEX_HOME",
        "GROK_HOME",
        "PATH",
        "GWT_TEST_BUDGET_ISSUE_MONITOR_CONTROL_MS",
        gwt_agent::GWT_SESSION_ID_ENV,
        gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV,
        gwt_agent::GWT_CONTINUE_WORK_READY_NONCE_ENV,
    ]
    .into_iter()
    .filter_map(|key| gwt_core::env::override_for(key).map(|value| (key, value)))
    .collect()
}

pub fn pin_owner_fixture_env(
    env: &OwnerFixtureEnv,
) -> Vec<gwt_core::test_support::ScopedEnvOverride> {
    use gwt_core::test_support::ScopedEnvOverride;
    env.iter()
        .map(|(key, value)| match value {
            Some(value) => ScopedEnvOverride::set(key, value),
            None => ScopedEnvOverride::unset(key),
        })
        .collect()
}

type FixtureThreadGuards = (
    gwt_core::test_support::ScopedGwtHome,
    gwt_core::deadline_budget::ScopedDeadlineBudget,
    gwt_core::deadline_budget::ScopedDeadlineBudget,
    Option<gwt_core::deadline_budget::ScopedDeadlineBudget>,
    Vec<gwt_core::test_support::ScopedEnvOverride>,
);

thread_local! {
    static FIXTURE_THREAD_GUARDS: std::cell::RefCell<Option<FixtureThreadGuards>> =
        const { std::cell::RefCell::new(None) };
}

impl Drop for ProjectOwnerHarness {
    fn drop(&mut self) {
        if let (Some(transport), Some(executor)) = (self.transport.take(), self.executor.take()) {
            // The captured fixture owns these exact resources. Joining outside
            // any caller's Tokio executor also keeps synchronous tests usable.
            let cleanup = std::thread::spawn(move || executor.block_on(transport.shutdown()));
            let _ = cleanup.join();
        }
        self.remove_exact_endpoint();
    }
}

/// Exact evidence captured by the real launch worker before mailbox publication.
#[derive(Clone)]
#[doc(hidden)]
pub struct OwnerLaunchEvidence {
    pub id: String,
    pub incarnation: u64,
    pub operation_id: String,
    pub session_id: Option<String>,
    pub current: Arc<AtomicBool>,
    pub session: Option<gwt_agent::Session>,
    pub pty: Option<Arc<gwt_terminal::pty::PtyHandle>>,
    pub issuer: crate::agent_capability::AgentCapabilityIssuer,
    pub grant: Option<crate::agent_capability::AgentCapabilityGrant>,
    pub pending_continue_work: Option<super::launch_payload::PendingContinueWork>,
    pub pending_fresh_execution: Option<super::launch_payload::PendingFreshExecutionLaunch>,
}

impl OwnerRuntimeProbe {
    pub fn current_capability_grant(
        &self,
    ) -> Option<crate::agent_capability::AgentCapabilityGrant> {
        self.capability_token
            .as_deref()
            .and_then(|token| self.issuer.grant_for_test(token))
    }

    /// Run the real CLI forwarding path with this runtime's captured bearer.
    /// The scope serializes its own process environment writes (Issue #8238):
    /// an unlocked caller let a sibling fixture replace the hook target, so
    /// the notification reached another owner. The lock is reentrant, so a
    /// caller that already holds it for its whole fixture is unaffected.
    pub fn with_agent_environment<T>(&self, operation: impl FnOnce() -> T) -> T {
        let _env_lock = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let session = self.session.as_ref().expect("captured agent Session");
        let token = self
            .capability_token
            .as_ref()
            .expect("captured agent bearer");
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            &session.id,
        );
        let _url = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_HOOK_FORWARD_URL_ENV,
            self.issuer.hook_forward_url(),
        );
        let _token = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV,
            token,
        );
        let _runtime = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV,
            gwt_agent::runtime_state_path(&gwt_core::paths::gwt_sessions_dir(), &session.id),
        );
        operation()
    }

    pub async fn workspace_update(
        &self,
        request: &crate::AgentWorkspaceUpdateRequest,
    ) -> Result<(reqwest::StatusCode, serde_json::Value), String> {
        let token = self
            .capability_token
            .as_ref()
            .ok_or("captured runtime has no capability")?;
        let url = reqwest::Url::parse(self.issuer.hook_forward_url())
            .map_err(|error| error.to_string())?
            .join("/internal/workspace-update")
            .map_err(|error| error.to_string())?;
        let response = reqwest::Client::new()
            .post(url)
            .bearer_auth(token)
            .json(request)
            .send()
            .await
            .map_err(|error| error.to_string())?;
        let status = response.status();
        let body = response.json().await.map_err(|error| error.to_string())?;
        Ok((status, body))
    }

    pub fn has_capability_bearer(
        &self,
        grant: &crate::agent_capability::AgentCapabilityGrant,
    ) -> bool {
        self.capability_token
            .as_deref()
            .is_some_and(|token| grant.matches_token(token))
    }

    /// Submit an observation through the actual authenticated hook listener.
    pub async fn runtime_hook(
        &self,
        event: &crate::RuntimeHookEvent,
    ) -> Result<reqwest::StatusCode, String> {
        let token = self
            .capability_token
            .as_ref()
            .ok_or("captured runtime has no capability")?;
        let response = reqwest::Client::new()
            .post(self.issuer.hook_forward_url())
            .bearer_auth(token)
            .json(event)
            .send()
            .await
            .map_err(|error| error.to_string())?;
        Ok(response.status())
    }

    pub async fn execution_continue(
        &self,
        request: &crate::AgentExecutionContinuationRequest,
    ) -> Result<(reqwest::StatusCode, serde_json::Value), String> {
        let token = self
            .capability_token
            .as_ref()
            .ok_or("captured runtime has no capability")?;
        let url = reqwest::Url::parse(self.issuer.hook_forward_url())
            .map_err(|error| error.to_string())?
            .join("/internal/execution-continuation")
            .map_err(|error| error.to_string())?;
        let response = reqwest::Client::new()
            .post(url)
            .bearer_auth(token)
            .json(request)
            .send()
            .await
            .map_err(|error| error.to_string())?;
        let status = response.status();
        let body = response.json().await.map_err(|error| error.to_string())?;
        Ok((status, body))
    }
}

#[doc(hidden)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum OwnerLaunchStage {
    ManualPredecessorStoppedBeforePreparation,
    FinalizedBeforeRuntimePublication,
    MaterializedBeforeInstall,
    #[default]
    PreparedBeforeMailbox,
}

#[doc(hidden)]
#[derive(Default)]
pub struct OwnerLaunchCheckpoint {
    pub(crate) stage: OwnerLaunchStage,
    state: Mutex<(Option<OwnerLaunchEvidence>, bool)>,
    arrived: tokio::sync::Notify,
    released: std::sync::Condvar,
}

impl OwnerLaunchCheckpoint {
    pub(crate) fn pause(&self, evidence: OwnerLaunchEvidence) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.0 = Some(evidence);
        self.arrived.notify_waiters();
        while !state.1 {
            state = self
                .released
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    pub async fn wait(&self) -> OwnerLaunchEvidence {
        loop {
            let arrived = self.arrived.notified();
            tokio::pin!(arrived);
            arrived.as_mut().enable();
            if let Some(evidence) = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0
                .clone()
            {
                return evidence;
            }
            arrived.await;
        }
    }

    pub fn release(&self) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .1 = true;
        self.released.notify_all();
    }
}

/// Fixture cleanup always releases its captured worker before draining the owner.
#[doc(hidden)]
pub struct OwnerLaunchPauseGuard(Arc<OwnerLaunchCheckpoint>);
impl OwnerLaunchPauseGuard {
    pub async fn wait(&self) -> OwnerLaunchEvidence {
        self.0.wait().await
    }
    pub fn release(&self) {
        self.0.release();
    }
}
impl Drop for OwnerLaunchPauseGuard {
    fn drop(&mut self) {
        self.0.release();
    }
}

impl ProjectOwnerHarness {
    /// Exercise a legacy durable Prepared receipt through the real launch and
    /// readiness finalizer. This in-process seam adds no transport authority.
    pub async fn launch_prepared_continuation(
        &self,
        config: Box<gwt_agent::LaunchConfig>,
        pending: Box<super::launch_payload::PendingContinueWork>,
    ) -> Result<serde_json::Value, String> {
        self.owner
            .test_launch_prepared_continuation(config, pending)
            .await
    }

    pub async fn disconnect_preparing_mailbox(&self) -> Result<(), String> {
        self.owner.test_disconnect_preparing_mailbox().await
    }

    pub async fn pause_next_agent_launch(&self) -> Result<OwnerLaunchPauseGuard, String> {
        self.pause_next_agent_launch_at(OwnerLaunchStage::PreparedBeforeMailbox)
            .await
    }

    pub async fn pause_next_agent_launch_at(
        &self,
        stage: OwnerLaunchStage,
    ) -> Result<OwnerLaunchPauseGuard, String> {
        let checkpoint = Arc::new(OwnerLaunchCheckpoint {
            stage,
            ..Default::default()
        });
        self.owner
            .test_pause_next_agent_launch(checkpoint.clone())
            .await?;
        Ok(OwnerLaunchPauseGuard(checkpoint))
    }
}

/// Fixture-selected gate executable; production resolution is unchanged.
#[doc(hidden)]
#[derive(Clone)]
pub struct OwnerTestGate {
    pub program: std::path::PathBuf,
    pub args: Vec<String>,
}

impl ProjectOwnerHarness {
    pub async fn set_pty_start_gate(
        &self,
        program: std::path::PathBuf,
        args: Vec<String>,
    ) -> Result<(), String> {
        self.owner
            .test_set_pty_start_gate(OwnerTestGate { program, args })
            .await
    }
}

/// Shared entry for existing libtest-hosted real PTY start gates.
#[doc(hidden)]
pub fn run_pty_start_gate_helper() {
    if std::env::var_os("GWT_INTERNAL_PTY_GATE_ENDPOINT").is_none() {
        return;
    }
    let outcome = gwt_terminal::pty::run_start_gate_from_env();
    // Issue #4628: a released helper execs its target, so it only returns
    // here on an aborted or failed gate — exactly when the owner SIGKILLs the
    // group without waiting (#3705). Exiting through libtest would run the
    // coverage runtime's exit handler, and a kill in the middle of that write
    // leaves a truncated raw profile that fails the whole coverage merge.
    #[cfg(unix)]
    {
        if let Err(error) = &outcome {
            eprintln!("test PTY start gate failed: {error}");
        }
        // SAFETY: `_exit` only ends this helper process; skipping exit
        // handlers is the point.
        unsafe { libc::_exit(if matches!(outcome, Ok(0)) { 0 } else { 1 }) }
    }
    #[cfg(not(unix))]
    {
        let exit_code = outcome.expect("run test PTY start gate");
        std::process::exit(exit_code.clamp(0, 255));
    }
}

#[cfg(test)]
#[test]
fn pty_start_gate_helper() {
    run_pty_start_gate_helper();
}

/// One-shot observer at the existing capacity worker's pre-revalidation boundary.
#[doc(hidden)]
#[derive(Default)]
pub struct OwnerPolicyRetryCheckpoint {
    state: Mutex<(bool, bool, bool)>,
    changed: tokio::sync::Notify,
    released: std::sync::Condvar,
}
impl OwnerPolicyRetryCheckpoint {
    pub(crate) fn pause(self: &Arc<Self>) -> OwnerPolicyRetryWorker {
        let mut state = self.state.lock().unwrap();
        state.0 = true;
        self.changed.notify_waiters();
        while !state.1 {
            state = self.released.wait(state).unwrap();
        }
        OwnerPolicyRetryWorker(self.clone())
    }
    async fn observe(&self, finished: bool) {
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let state = *self.state.lock().unwrap();
            if if finished { state.2 } else { state.0 } {
                return;
            }
            changed.await;
        }
    }
    fn release(&self) {
        self.state.lock().unwrap().1 = true;
        self.released.notify_all();
    }
}
pub(crate) struct OwnerPolicyRetryWorker(Arc<OwnerPolicyRetryCheckpoint>);
impl Drop for OwnerPolicyRetryWorker {
    fn drop(&mut self) {
        self.0.state.lock().unwrap().2 = true;
        self.0.changed.notify_waiters();
    }
}
#[doc(hidden)]
pub struct OwnerPolicyRetryPauseGuard(Arc<OwnerPolicyRetryCheckpoint>);
impl OwnerPolicyRetryPauseGuard {
    pub async fn wait(&self) {
        self.0.observe(false).await;
    }
    pub async fn finished(&self) {
        self.0.observe(true).await;
    }
    pub fn release(&self) {
        self.0.release();
    }
}
impl Drop for OwnerPolicyRetryPauseGuard {
    fn drop(&mut self) {
        self.0.release();
    }
}
impl ProjectOwnerHarness {
    pub async fn pause_next_capacity_retry(
        &self,
        id: &str,
        incarnation: u64,
    ) -> Result<OwnerPolicyRetryPauseGuard, String> {
        let checkpoint = Arc::new(OwnerPolicyRetryCheckpoint::default());
        self.owner
            .test_pause_capacity_retry(id.into(), incarnation, checkpoint.clone())
            .await?;
        Ok(OwnerPolicyRetryPauseGuard(checkpoint))
    }
}

/// Bind the exact on-disk launch, then let the physical owner's normal close
/// choose its transport and settle the launch without any GUI callbacks.
pub fn close_bound_monitor_launch(
    root: &std::path::Path,
    id: &str,
    feedback: super::launch_payload::LaunchFeedbackContext,
) -> Result<(), String> {
    let prefs =
        crate::load_issue_monitor_prefs(&crate::issue_monitor_prefs_path_for_repo_path(root))
            .map_err(|error| error.to_string())?;
    let monitor = crate::IssueMonitorState::with_prefs(Default::default(), prefs);
    let issue_number = monitor.launched_window_issue(id).ok_or("missing launch")?;
    super::monitor::MonitorLaunch {
        root: root.into(),
        id: id.into(),
        incarnation: 1,
        session_id: "closed-session".into(),
        agent_id: "codex".into(),
        materializer_id: "local".into(),
        feedback,
        current: Arc::new(AtomicBool::new(true)),
        source: Some(
            crate::runtime_daemon_events::IssueMonitorAgentFailureSource::Bound {
                issue_number,
                identity: monitor.launch_identity(issue_number),
            },
        ),
    }
    .closed(None, false)
}
