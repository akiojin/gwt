//! Exact handles for fixtures exercising the production project owner.

use std::sync::{atomic::AtomicBool, Arc, Mutex};

/// Captured only by the owner's mailbox after an exact pane/incarnation match.
/// These are the production resources, never a second GUI runtime or registry.
#[doc(hidden)]
pub struct OwnerRuntimeProbe {
    pub id: String,
    pub incarnation: u64,
    pub pane: Arc<Mutex<gwt_terminal::Pane>>,
    pub pty: Arc<gwt_terminal::pty::PtyHandle>,
    pub current: Arc<AtomicBool>,
    pub writer: Option<Arc<super::agent_dispatch::PtyWriterEntry>>,
    pub issuer: crate::agent_capability::AgentCapabilityIssuer,
    pub grant: Option<crate::agent_capability::AgentCapabilityGrant>,
    pub session: Option<gwt_agent::Session>,
}

/// A fixture owning the existing production actor and both authenticated listeners.
/// Its executor keeps HTTP completions alive while a synchronous GUI fixture drains.
#[doc(hidden)]
pub struct ProjectOwnerHarness {
    executor: Option<tokio::runtime::Runtime>,
    transport: Option<super::transport::ProjectTransportTask>,
    owner: super::owner::OwnerHandle,
    client: super::client::ProjectRuntimeClient,
    endpoint: gwt_core::daemon::DaemonEndpoint,
    endpoint_path: std::path::PathBuf,
}

impl ProjectOwnerHarness {
    pub async fn start(root: &std::path::Path) -> Result<Self, String> {
        let root = root.to_path_buf();
        let fixture_root = root.clone();
        let mut fixture = tokio::task::spawn_blocking(move || Self::bind(&fixture_root))
            .await
            .map_err(|error| error.to_string())??;
        fixture.client = super::client::ProjectRuntimeClient::from_current_project(
            &root,
            &gwt_core::paths::gwt_home(),
        )
        .await?;
        Ok(fixture)
    }

    fn bind(root: &std::path::Path) -> Result<Self, String> {
        let scope = gwt_core::daemon::RuntimeScope::from_project_root(
            root,
            gwt_core::daemon::RuntimeTarget::Host,
        )
        .map_err(|error| error.to_string())?;
        let endpoint_path = scope.endpoint_path(&gwt_core::paths::gwt_home());
        if endpoint_path.exists() {
            return Err("fixture project already has an owner endpoint".into());
        }
        let executor = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|error| error.to_string())?;
        let mut endpoint = gwt_core::daemon::DaemonEndpoint::new(
            scope,
            std::process::id(),
            String::new(),
            uuid::Uuid::new_v4().to_string(),
            env!("CARGO_PKG_VERSION").to_string(),
        );
        let (owner, transport) = {
            let _entered = executor.enter();
            let bound = super::transport::BoundProjectTransport::bind(&endpoint)
                .map_err(|error| error.to_string())?;
            endpoint.bind = bound.private_url.trim_start_matches("http://").to_string();
            endpoint.project_transport_url = Some(bound.private_url.clone());
            let owner = bound.owner.clone();
            (owner, bound.serve().map_err(|error| error.to_string())?)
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
        std::fs::write(
            &fixture.endpoint_path,
            serde_json::to_vec(&fixture.endpoint).map_err(|error| error.to_string())?,
        )
        .map_err(|error| error.to_string())?;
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

    pub async fn probe(&self, id: &str, incarnation: u64) -> Result<OwnerRuntimeProbe, String> {
        self.owner.test_probe_runtime(id, incarnation).await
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
#[derive(Debug, Clone)]
#[doc(hidden)]
pub struct OwnerLaunchEvidence {
    pub id: String,
    pub incarnation: u64,
    pub operation_id: String,
    pub session_id: Option<String>,
    pub current: Arc<AtomicBool>,
}

#[doc(hidden)]
#[derive(Default)]
pub struct OwnerLaunchCheckpoint {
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
    pub async fn pause_next_agent_launch(&self) -> Result<OwnerLaunchPauseGuard, String> {
        let checkpoint = Arc::new(OwnerLaunchCheckpoint::default());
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
        assert_eq!(exit_code, 0, "released PTY target failed");
    }
}

#[cfg(test)]
#[test]
fn pty_start_gate_helper() {
    run_pty_start_gate_helper();
}
