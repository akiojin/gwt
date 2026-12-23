//! Best-effort synchronous daemon publisher for SPEC-2077 Phase H1+.
//!
//! `publish_event` is the sync convenience wrapper that gwt-side
//! domain handlers (Board projection writer, runtime status emitter,
//! launch lifecycle hooks) call after a state change to fan the change
//! out across other gwt instances connected to the same daemon.
//!
//! The function:
//!
//! 1. Resolves the [`RuntimeScope`] for `project_root` and reads the
//!    persisted [`gwt_core::daemon::DaemonEndpoint`].
//! 2. If no live daemon is registered, returns
//!    `Err("daemon not running")` so the caller can continue with the
//!    local file path as the source of truth.
//! 3. Otherwise opens a single-shot [`DaemonClient`] connection,
//!    sends one [`ClientFrame::Publish`], and waits for the daemon's
//!    `Ack`.
//!
//! Connect, publish, and ack are each bounded by `timeout` (default
//! 200 ms per stage, so the worst-case wall time is ~600 ms across
//! the three stages). Generic notifications remain best-effort. Issues
//! controls use a stricter typed path: after a live endpoint establishes daemon
//! authority, connection/send/receipt uncertainty never authorizes a local
//! fallback writer.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use gwt_core::{
    daemon::{
        resolve_bootstrap_action, ClientFrame, DaemonBootstrapAction, DaemonEndpoint, DaemonFrame,
        RuntimeScope, RuntimeTarget, DAEMON_PROTOCOL_VERSION,
    },
    paths,
};
use serde_json::Value;

use crate::cli::daemon::client::DaemonClient;
use crate::runtime_daemon_events::{
    IssueMonitorControlPublishError, ISSUE_MONITOR_CONTROL_BUSY_ERROR,
    ISSUE_MONITOR_CONTROL_CHANNEL, ISSUE_MONITOR_CONTROL_RECOVERY_BLOCKED_ERROR,
};

/// Default per-stage timeout for the GUI / CLI hot path. 200 ms is
/// generous for a local IPC round-trip (typical is < 5 ms) but
/// short enough that a hung daemon cannot freeze the caller for more
/// than 600 ms total (connect + send + ack — three independent
/// stages, see [`publish_event_with_timeout`]). Phase H1 GREEN handler
/// integration trades the small worst-case stall for code-path
/// simplicity. Callers needing a different budget should use
/// [`publish_event_with_timeout`].
const DEFAULT_TIMEOUT: Duration = Duration::from_millis(200);

/// Normal controls keep the hot-path default; outcome fixtures may pin it.
pub const ISSUE_MONITOR_CONTROL_BUDGET: gwt_core::deadline_budget::DeadlineBudget =
    gwt_core::deadline_budget::DeadlineBudget::new("ISSUE_MONITOR_CONTROL", DEFAULT_TIMEOUT);

/// Durable controls wait for the daemon's actual commit. Outcome fixtures pin
/// this incidental budget explicitly; production still gets five seconds.
pub const DURABLE_ISSUE_MONITOR_CONTROL_BUDGET: gwt_core::deadline_budget::DeadlineBudget =
    gwt_core::deadline_budget::DeadlineBudget::new(
        "DURABLE_ISSUE_MONITOR_CONTROL",
        Duration::from_secs(5),
    );

const ENDPOINT_RETRY_INTERVAL: Duration = Duration::from_secs(1);
const MAX_CACHED_PROJECT_ROOTS: usize = 32;

struct CachedEndpointError {
    retry_at: Instant,
    message: String,
}

/// Worker-owned publisher for repeated best-effort event notifications.
///
/// One runtime serves all project roots, with at most 32 cached connections.
/// Failed exchanges and cache eviction drop the affected session. The daemon
/// holds its authority lease while serving connections, so reconnecting through
/// the existing resolver picks up the current owner and token after a daemon
/// restart. Commands with fallback semantics must continue to use
/// [`publish_issue_monitor_control`].
pub struct PersistentEventPublisher {
    connections: HashMap<PathBuf, DaemonClient>,
    unavailable: HashMap<PathBuf, CachedEndpointError>,
    runtime: tokio::runtime::Runtime,
    timeout: Duration,
}

impl PersistentEventPublisher {
    pub fn new() -> Result<Self, String> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| format!("tokio runtime build failed: {error}"))?;
        Ok(Self {
            connections: HashMap::new(),
            unavailable: HashMap::new(),
            runtime,
            timeout: DEFAULT_TIMEOUT,
        })
    }

    pub fn publish(
        &mut self,
        project_root: &Path,
        channel: &str,
        payload: Value,
    ) -> Result<(), String> {
        if !self.connections.contains_key(project_root) {
            if let Some(cached) = self.unavailable.get(project_root) {
                if Instant::now() < cached.retry_at {
                    return Err(cached.message.clone());
                }
            }
            self.unavailable.remove(project_root);
            let endpoint = match resolve_project_daemon_endpoint(project_root)
                .and_then(|endpoint| endpoint.ok_or_else(|| "daemon not running".to_string()))
            {
                Ok(endpoint) => endpoint,
                Err(message) => {
                    // Missing or uncertain authority remains an error. Bound
                    // repeated filesystem resolution while a daemon is absent.
                    evict_cached_project_if_full(&mut self.unavailable);
                    self.unavailable.insert(
                        project_root.to_path_buf(),
                        CachedEndpointError {
                            retry_at: Instant::now() + ENDPOINT_RETRY_INTERVAL,
                            message: message.clone(),
                        },
                    );
                    return Err(message);
                }
            };
            let timeout = self.timeout;
            let client = self.runtime.block_on(async {
                tokio::time::timeout(timeout, DaemonClient::connect(&endpoint))
                    .await
                    .map_err(|_| format!("connect timeout after {}ms", timeout.as_millis()))?
            })?;
            evict_cached_project_if_full(&mut self.connections);
            self.connections.insert(project_root.to_path_buf(), client);
        }

        let client = self
            .connections
            .get_mut(project_root)
            .expect("connected event publisher");
        let result = self
            .runtime
            .block_on(send_event(client, channel, payload, self.timeout));
        if result.is_err() {
            // A send or receipt failure may follow delivery. Never retry that
            // frame; the next event resolves and authenticates a fresh session.
            self.connections.remove(project_root);
        }
        result
    }
}

fn evict_cached_project_if_full<T>(cache: &mut HashMap<PathBuf, T>) {
    if cache.len() >= MAX_CACHED_PROJECT_ROOTS {
        // Any cached session can be dropped safely: its next event resolves
        // the current authority again. No access-order bookkeeping is needed.
        if let Some(root) = cache.keys().next().cloned() {
            cache.remove(&root);
        }
    }
}

/// Publish `payload` to `channel` on the daemon for `project_root`.
///
/// Default per-stage timeout (200 ms) bounds connect, send, and ack
/// independently, so total wall time is at most 600 ms even when the
/// daemon is hung. See [`publish_event_with_timeout`] when callers
/// need a custom budget.
pub fn publish_event(project_root: &Path, channel: &str, payload: Value) -> Result<(), String> {
    publish_event_with_timeout(project_root, channel, payload, DEFAULT_TIMEOUT)
}

/// Publish an Issues command with an outcome classification that lets
/// the GUI distinguish a definitely-unsent transport failure from an
/// ambiguous or explicitly rejected command. Only the former may use the
/// local single-writer fallback.
pub fn publish_issue_monitor_control(
    project_root: &Path,
    payload: Value,
) -> Result<(), IssueMonitorControlPublishError> {
    publish_issue_monitor_control_with_timeout(
        project_root,
        payload,
        ISSUE_MONITOR_CONTROL_BUDGET.resolve(),
    )
}

/// Publish a durable command from a CLI or background worker. These callers
/// can wait for the serialized prefs commit without blocking the GUI event
/// loop. An ambiguous timeout still forbids replay or a local fallback.
pub fn publish_durable_issue_monitor_control(
    project_root: &Path,
    payload: Value,
) -> Result<(), IssueMonitorControlPublishError> {
    publish_issue_monitor_control_with_timeout(
        project_root,
        payload,
        DURABLE_ISSUE_MONITOR_CONTROL_BUDGET.resolve(),
    )
}

/// Use a bounded custom budget for controls outside the GUI hot path.
pub fn publish_issue_monitor_control_with_timeout(
    project_root: &Path,
    payload: Value,
    timeout: Duration,
) -> Result<(), IssueMonitorControlPublishError> {
    publish_issue_monitor_control_with_timeout_and_liveness(
        project_root,
        payload,
        timeout,
        is_alive,
    )
}

#[derive(Debug)]
enum EndpointAbsenceEvidence {
    Missing,
    DefinitelyDead,
    Unavailable(String),
    Uncertain(String),
}

fn authority_owned_endpoint(
    gwt_home: &Path,
    requested_scope: &RuntimeScope,
    fence: &crate::IssueMonitorAuthorityFence,
    is_process_alive: &impl Fn(u32) -> bool,
) -> Result<DaemonEndpoint, String> {
    let daemon_dir = requested_scope.daemon_dir(gwt_home);
    let entries = std::fs::read_dir(&daemon_dir).map_err(|error| {
        format!(
            "Issues authority fence pid {} endpoint directory {} is unavailable: {error}",
            fence.pid,
            daemon_dir.display()
        )
    })?;
    let mut matches = Vec::new();
    let mut unreadable = Vec::new();
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                unreadable.push(error.to_string());
                continue;
            }
        };
        let path = entry.path();
        if path.extension().and_then(|extension| extension.to_str()) != Some("json") {
            continue;
        }
        let payload = match std::fs::read(&path) {
            Ok(payload) => payload,
            Err(error) => {
                unreadable.push(format!("{}: {error}", path.display()));
                continue;
            }
        };
        let endpoint = match serde_json::from_slice::<DaemonEndpoint>(&payload) {
            Ok(endpoint) => endpoint,
            Err(error) => {
                unreadable.push(format!("{}: {error}", path.display()));
                continue;
            }
        };
        if endpoint.pid != fence.pid
            || endpoint.scope.repo_hash != requested_scope.repo_hash
            || endpoint.scope.target != requested_scope.target
            || endpoint.scope.endpoint_path(gwt_home) != path
        {
            continue;
        }
        if endpoint.protocol_version != DAEMON_PROTOCOL_VERSION {
            return Err(format!(
                "incompatible daemon protocol: actual={}, expected={DAEMON_PROTOCOL_VERSION}; use a compatible gwtd build before retrying",
                endpoint.protocol_version
            ));
        }
        if !endpoint.is_usable(&endpoint.scope, DAEMON_PROTOCOL_VERSION, is_process_alive) {
            continue;
        }
        matches.push(endpoint);
    }
    if !unreadable.is_empty() {
        return Err(format!(
            "Issues authority fence pid {} cannot prove a unique endpoint in {}; unreadable endpoint evidence: {}",
            fence.pid,
            daemon_dir.display(),
            unreadable.join(" | ")
        ));
    }
    match matches.len() {
        1 => Ok(matches.pop().expect("one authority endpoint")),
        // #3766 AC-3: diagnose the incident shape (fence held, descriptor
        // gone) instead of a bare permanent-looking failure. A live fence
        // holder self-heals its descriptor within seconds, so this state is
        // transient unless the fence pid is dead or the socket is gone.
        0 => {
            let descriptor_path = requested_scope.endpoint_path(gwt_home);
            let socket_present = gwt_core::daemon::resolve_daemon_socket_path(&descriptor_path)
                .map(|socket| crate::cli::daemon::transport::bind_is_present(&socket.path))
                .unwrap_or(false);
            Err(format!(
                "Issues authority fence pid {} has no usable endpoint in {} \
                 (diagnosis: fence pid alive={}, descriptor json present={}, \
                 socket present={}; a live fence-holding daemon rewrites its missing \
                 descriptor within seconds — retry, and restart the GWT app if this \
                 persists)",
                fence.pid,
                daemon_dir.display(),
                is_process_alive(fence.pid),
                descriptor_path.exists(),
                socket_present,
            ))
        }
        count => Err(format!(
            "Issues authority fence pid {} matched {count} endpoints in {}",
            fence.pid,
            daemon_dir.display()
        )),
    }
}

#[derive(Clone, Copy)]
enum AuthorityResolutionPurpose {
    Route,
    RecoverUnderLease,
}

enum ProjectAuthorityResolution {
    Missing,
    Live(Box<DaemonEndpoint>),
    Recover,
}

pub(crate) fn resolve_live_project_authority(
    gwt_home: &Path,
    scope: &RuntimeScope,
    is_process_alive: &dyn Fn(u32) -> bool,
) -> Result<Option<DaemonEndpoint>, String> {
    match resolve_project_authority(
        gwt_home,
        scope,
        is_process_alive,
        AuthorityResolutionPurpose::Route,
    )? {
        ProjectAuthorityResolution::Live(endpoint) => Ok(Some(*endpoint)),
        ProjectAuthorityResolution::Missing => Ok(None),
        ProjectAuthorityResolution::Recover => {
            Err("Issues authority fence retains pending crash recovery".to_string())
        }
    }
}

fn resolve_project_authority(
    gwt_home: &Path,
    scope: &RuntimeScope,
    is_process_alive: &dyn Fn(u32) -> bool,
    purpose: AuthorityResolutionPurpose,
) -> Result<ProjectAuthorityResolution, String> {
    let prefs_path = gwt_home
        .join("projects")
        .join(&scope.repo_hash)
        .join("project-state/issue-monitor.json");
    let fence = crate::load_issue_monitor_authority_fence(&prefs_path)
        .map_err(|error| format!("project daemon authority is malformed or unreadable: {error}"))?;
    if let (
        AuthorityResolutionPurpose::RecoverUnderLease,
        crate::IssueMonitorAuthorityFenceState::Active(fence),
    ) = (purpose, &fence)
    {
        // v2 identity is the process-lifetime kernel lease, not a reusable PID.
        if fence.version == 2 {
            // This probe also takes prefs.lock. Bound contention while the
            // supervisor owns its child table; an outer deadline stays shorter.
            let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
                gwt_core::operation_deadline::now() + Duration::from_secs(1),
            );
            match crate::issue_monitor::acquire_issue_monitor_daemon_lease(&prefs_path) {
                Ok(lease) => {
                    drop(lease);
                    return Ok(ProjectAuthorityResolution::Recover);
                }
                // Issue #8479: a shutdown that could not save its revocation
                // in time leaves its fence behind. Its process is gone, so the
                // holder is a replacement that has not saved its own fence yet.
                // Treat it as any daemon that is still starting; a server must
                // take the lease before it can bind.
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) && !is_process_alive(fence.pid) =>
                {
                    return Ok(ProjectAuthorityResolution::Missing);
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    return authority_owned_endpoint(gwt_home, scope, fence, &|pid| {
                        is_process_alive(pid)
                    })
                    .map(Box::new)
                    .map(ProjectAuthorityResolution::Live);
                }
                Err(error) => {
                    return Err(format!(
                        "project daemon authority lease probe failed: {error}"
                    ))
                }
            }
        }
    }
    match fence {
        crate::IssueMonitorAuthorityFenceState::Missing => Ok(ProjectAuthorityResolution::Missing),
        crate::IssueMonitorAuthorityFenceState::Active(fence) if is_process_alive(fence.pid) => {
            authority_owned_endpoint(gwt_home, scope, &fence, &|pid| is_process_alive(pid))
                .map(Box::new)
                .map(ProjectAuthorityResolution::Live)
        }
        crate::IssueMonitorAuthorityFenceState::Active(_)
        | crate::IssueMonitorAuthorityFenceState::LegacyShutdownRevoke => {
            match purpose {
                // The server must acquire the existing authority lease before
                // binding; selecting recovery here does not grant ownership.
                AuthorityResolutionPurpose::RecoverUnderLease => {
                    Ok(ProjectAuthorityResolution::Missing)
                }
                AuthorityResolutionPurpose::Route => {
                    Err("Issues authority fence retains pending crash recovery".to_string())
                }
            }
        }
    }
}

/// Resolve bootstrap through the project's existing authority before inspecting
/// the caller's endpoint slot. Dead-owner and legacy recovery still require
/// the server's existing authority lease before it can bind.
pub(crate) fn resolve_project_daemon_bootstrap(
    gwt_home: &Path,
    scope: &RuntimeScope,
    expected_version: Option<&str>,
    is_process_alive: &dyn Fn(u32) -> bool,
) -> Result<DaemonBootstrapAction, String> {
    match resolve_project_authority(
        gwt_home,
        scope,
        is_process_alive,
        AuthorityResolutionPurpose::RecoverUnderLease,
    )? {
        ProjectAuthorityResolution::Live(endpoint) => {
            let endpoint = *endpoint;
            return Ok(
                if expected_version.is_some_and(|version| endpoint.daemon_version != version) {
                    DaemonBootstrapAction::RetireStaleVersion { endpoint }
                } else {
                    DaemonBootstrapAction::Reuse(endpoint)
                },
            );
        }
        ProjectAuthorityResolution::Recover => {
            // Do not reselect the stale exact descriptor: its PID may now name
            // an unrelated process. The new server re-acquires the lease.
            return Ok(DaemonBootstrapAction::Spawn {
                endpoint_path: scope.endpoint_path(gwt_home),
            });
        }
        ProjectAuthorityResolution::Missing => {}
    }
    match expected_version {
        Some(version) => gwt_core::daemon::resolve_bootstrap_action_for_version(
            gwt_home,
            scope,
            DAEMON_PROTOCOL_VERSION,
            version,
            is_process_alive,
        ),
        None => {
            resolve_bootstrap_action(gwt_home, scope, DAEMON_PROTOCOL_VERSION, is_process_alive)
        }
    }
    .map_err(|error| format!("daemon bootstrap resolution failed: {error}"))
}

/// Resolve the single project daemon using its existing Monitor authority.
/// The returned scope belongs to the owner, which may be another worktree.
/// Uncertain ownership is an error, never permission to choose another owner.
pub fn resolve_project_daemon_endpoint(
    project_root: &Path,
) -> Result<Option<DaemonEndpoint>, String> {
    resolve_issue_monitor_endpoint_with_liveness(project_root, &is_alive)
        .map_err(|error| error.to_string())
}

fn resolve_issue_monitor_endpoint_with_liveness(
    project_root: &Path,
    is_process_alive: &impl Fn(u32) -> bool,
) -> Result<Option<DaemonEndpoint>, IssueMonitorControlPublishError> {
    use IssueMonitorControlPublishError::{OutcomeUnknown, TransportUnavailable};

    // Discovery failures have not sent a control. The local writer must still
    // recheck the authority fence under the prefs lock before committing.
    let scope = RuntimeScope::from_project_root(project_root, RuntimeTarget::Host)
        .map_err(|error| TransportUnavailable(format!("scope resolution failed: {error}")))?;
    let gwt_home = paths::gwt_home();
    if let Some(endpoint) = resolve_live_project_authority(&gwt_home, &scope, is_process_alive)
        .map_err(OutcomeUnknown)?
    {
        return Ok(Some(endpoint));
    }

    let endpoint_path = scope.endpoint_path(&gwt_home);
    let absence_evidence = endpoint_absence_evidence(&endpoint_path, is_process_alive);
    let action = resolve_bootstrap_action(&gwt_home, &scope, DAEMON_PROTOCOL_VERSION, |pid| {
        is_process_alive(pid)
    })
    .map_err(|error| TransportUnavailable(format!("bootstrap resolve failed: {error}")))?;
    match action {
        DaemonBootstrapAction::Reuse(endpoint) => Ok(Some(endpoint)),
        // Issue #4038: version-agnostic resolution never yields this arm; a
        // stale-version daemon is only ever named by the GUI supervisor.
        DaemonBootstrapAction::RetireStaleVersion { .. } => Err(OutcomeUnknown(
            "daemon endpoint belongs to another gwt version".to_string(),
        )),
        DaemonBootstrapAction::Spawn { .. } => match absence_evidence {
            EndpointAbsenceEvidence::Missing | EndpointAbsenceEvidence::DefinitelyDead => Ok(None),
            EndpointAbsenceEvidence::Unavailable(reason) => Err(TransportUnavailable(reason)),
            EndpointAbsenceEvidence::Uncertain(reason) => Err(OutcomeUnknown(reason)),
        },
    }
}

fn endpoint_absence_evidence(
    endpoint_path: &Path,
    is_process_alive: &impl Fn(u32) -> bool,
) -> EndpointAbsenceEvidence {
    let payload = match std::fs::read(endpoint_path) {
        Ok(payload) => payload,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return EndpointAbsenceEvidence::Missing;
        }
        Err(error) => {
            return EndpointAbsenceEvidence::Unavailable(format!(
                "endpoint evidence is unreadable: {error}"
            ));
        }
    };
    let endpoint = match serde_json::from_slice::<gwt_core::daemon::DaemonEndpoint>(&payload) {
        Ok(endpoint) => endpoint,
        Err(error) => {
            return EndpointAbsenceEvidence::Unavailable(format!(
                "endpoint evidence is malformed: {error}"
            ));
        }
    };
    if endpoint.pid > 0 && !is_process_alive(endpoint.pid) {
        EndpointAbsenceEvidence::DefinitelyDead
    } else if endpoint.protocol_version != DAEMON_PROTOCOL_VERSION {
        EndpointAbsenceEvidence::Uncertain(format!(
            "incompatible daemon protocol: actual={}, expected={DAEMON_PROTOCOL_VERSION}; use a compatible gwtd build before retrying",
            endpoint.protocol_version
        ))
    } else {
        EndpointAbsenceEvidence::Uncertain(format!(
            "live endpoint mismatch or invalid endpoint metadata for pid {}",
            endpoint.pid
        ))
    }
}

fn publish_issue_monitor_control_with_timeout_and_liveness(
    project_root: &Path,
    payload: Value,
    timeout: Duration,
    is_process_alive: impl Fn(u32) -> bool,
) -> Result<(), IssueMonitorControlPublishError> {
    use IssueMonitorControlPublishError::TransportUnavailable;

    let started = std::time::Instant::now();
    let endpoint =
        match resolve_issue_monitor_endpoint_with_liveness(project_root, &is_process_alive)? {
            Some(endpoint) => endpoint,
            None => return Err(TransportUnavailable("daemon not running".to_string())),
        };
    publish_issue_monitor_control_to_endpoint(endpoint, payload, timeout, started)
}

/// Hand one agent-window canvas snapshot to the daemon that owns the Issue
/// Monitor scan (Issue #4084 AC-1).
///
/// Absence from the snapshot is what makes a launch binding dead, so a daemon
/// that never receives one can never release the slot of a pane that died.
///
/// Issue #4131: this publish used to be `#[cfg(unix)]`. The daemon runs on
/// Windows too — over a named pipe rather than a Unix socket — and it is the
/// scan driver there, so the Windows daemon never saw a canvas at all:
/// `classify_idle_windows` found no fresh snapshot on every scan, and every
/// launch whose pane an auto-update restart killed held its slot until a PM
/// issued `issue.monitor.stop` by hand.
pub fn publish_issue_monitor_window_snapshot(
    project_root: &Path,
    snapshot: &crate::IssueMonitorWindowSnapshot,
    project_tab_ids: &std::collections::BTreeSet<String>,
) -> Result<(), IssueMonitorControlPublishError> {
    publish_issue_monitor_window_snapshot_with_timeout(
        project_root,
        snapshot,
        project_tab_ids,
        DEFAULT_TIMEOUT,
    )
}

/// Publish the same canvas control with a caller-owned timeout budget.
pub fn publish_issue_monitor_window_snapshot_with_timeout(
    project_root: &Path,
    snapshot: &crate::IssueMonitorWindowSnapshot,
    project_tab_ids: &std::collections::BTreeSet<String>,
    timeout: Duration,
) -> Result<(), IssueMonitorControlPublishError> {
    publish_issue_monitor_control_with_timeout(
        project_root,
        crate::runtime_daemon_events::issue_monitor_payload(
            "control",
            serde_json::json!({ "window_snapshot": snapshot, "window_snapshot_project_tabs": project_tab_ids }),
            std::process::id(),
        ),
        timeout,
    )
}

/// Read the daemon-owned atomic Issues projection. `Ok(None)` means no
/// live daemon has authority and callers may use their offline cache fallback.
/// A live daemon without a projection is an ambiguous read and fails closed.
pub fn read_issue_monitor_status(
    project_root: &Path,
) -> Result<Option<Value>, IssueMonitorControlPublishError> {
    read_issue_monitor_status_with_timeout(project_root, DEFAULT_TIMEOUT)
}

#[cfg(test)]
thread_local! {
    static ISSUE_MONITOR_STATUS_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Status reads this thread has asked of the daemon.
#[cfg(test)]
pub(crate) fn issue_monitor_status_reads_for_test() -> usize {
    ISSUE_MONITOR_STATUS_READS.with(std::cell::Cell::get)
}

/// CLI operations may wait beyond the GUI hot-path budget for an atomic snapshot.
pub(crate) fn read_issue_monitor_status_with_timeout(
    project_root: &Path,
    timeout: Duration,
) -> Result<Option<Value>, IssueMonitorControlPublishError> {
    #[cfg(test)]
    ISSUE_MONITOR_STATUS_READS.with(|reads| reads.set(reads.get() + 1));
    let started = std::time::Instant::now();
    let Some(endpoint) = resolve_issue_monitor_endpoint_with_liveness(project_root, &is_alive)
        .map_err(|error| match error {
            IssueMonitorControlPublishError::OutcomeUnknown(cause) => {
                let prefs = crate::issue_monitor_prefs_path_for_repo_path(project_root);
                IssueMonitorControlPublishError::OutcomeUnknown(format!(
                    "{cause}; prefs={} authority_marker={}. Recovery: preserve the prefs and \
                     authority marker, resolve the reported lock or invalid durable state with \
                     the PM, then restart only this project's daemon. Do not delete the \
                     authority marker or pending effects.",
                    prefs.display(),
                    crate::issue_monitor_authority_fence_path(&prefs).display(),
                ))
            }
            error => error,
        })?
    else {
        return Ok(None);
    };
    read_issue_monitor_status_from_endpoint(endpoint, timeout, started).map(Some)
}

fn read_issue_monitor_status_from_endpoint(
    endpoint: DaemonEndpoint,
    timeout: Duration,
    started: std::time::Instant,
) -> Result<Value, IssueMonitorControlPublishError> {
    use IssueMonitorControlPublishError::{OutcomeUnknown, Rejected};

    let remaining = timeout
        .checked_sub(started.elapsed())
        .filter(|remaining| !remaining.is_zero())
        .ok_or_else(|| {
            OutcomeUnknown(format!(
                "status budget exhausted during endpoint resolution after {}ms",
                timeout.as_millis()
            ))
        })?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| OutcomeUnknown(format!("tokio runtime build failed: {error}")))?;
    runtime.block_on(async move {
        let deadline = tokio::time::Instant::now() + remaining;
        let mut client = tokio::time::timeout_at(deadline, DaemonClient::connect(&endpoint))
            .await
            .map_err(|_| {
                OutcomeUnknown(format!(
                    "status connect timeout after {}ms",
                    timeout.as_millis()
                ))
            })?
            .map_err(OutcomeUnknown)?;
        tokio::time::timeout_at(deadline, client.send_frame(&ClientFrame::Status))
            .await
            .map_err(|_| {
                OutcomeUnknown(format!(
                    "status send timeout after {}ms",
                    timeout.as_millis()
                ))
            })?
            .map_err(|error| OutcomeUnknown(format!("status send failed: {error}")))?;
        let response: DaemonFrame = tokio::time::timeout_at(deadline, client.read_frame())
            .await
            .map_err(|_| {
                OutcomeUnknown(format!(
                    "status read timeout after {}ms",
                    timeout.as_millis()
                ))
            })?
            .map_err(OutcomeUnknown)?;
        match response {
            DaemonFrame::Status(status) => status.issue_monitor.ok_or_else(|| {
                OutcomeUnknown("live daemon omitted Issues status projection".to_string())
            }),
            DaemonFrame::Error { message } => Err(Rejected(message)),
            other => Err(OutcomeUnknown(format!(
                "expected daemon Status, got: {other:?}"
            ))),
        }
    })
}

fn publish_issue_monitor_control_to_endpoint(
    endpoint: DaemonEndpoint,
    mut payload: Value,
    timeout: Duration,
    started: std::time::Instant,
) -> Result<(), IssueMonitorControlPublishError> {
    use IssueMonitorControlPublishError::{OutcomeUnknown, RecoveryBlocked, Rejected};

    let remaining_budget = || -> Result<Duration, IssueMonitorControlPublishError> {
        timeout
            .checked_sub(started.elapsed())
            .filter(|remaining| !remaining.is_zero())
            .ok_or_else(|| {
                OutcomeUnknown(format!(
                    "publish budget exhausted during scope/bootstrap resolution after {}ms",
                    timeout.as_millis()
                ))
            })
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| OutcomeUnknown(format!("tokio runtime build failed: {error}")))?;
    let remaining = remaining_budget()?;
    let control = &payload["payload"];
    let receipt_id = (control.get("wait").is_some() || control.get("review_verdict").is_some())
        .then(|| uuid::Uuid::new_v4().to_string());
    if let Some(id) = &receipt_id {
        payload["ack_receipt_id"] = Value::String(id.clone());
    }
    runtime.block_on(async move {
        let deadline = tokio::time::Instant::now() + remaining;
        let mut busy_backoff = Duration::from_millis(5);
        loop {
            let mut client = tokio::time::timeout_at(deadline, DaemonClient::connect(&endpoint))
                .await
                .map_err(|_| {
                    OutcomeUnknown(format!("connect timeout after {}ms", timeout.as_millis()))
                })?
                .map_err(OutcomeUnknown)?;
            let publish_frame = ClientFrame::Publish {
                channel: ISSUE_MONITOR_CONTROL_CHANNEL.to_string(),
                payload: payload.clone(),
            };
            tokio::time::timeout_at(deadline, client.send_frame(&publish_frame))
                .await
                .map_err(|_| {
                    OutcomeUnknown(format!(
                        "publish send timeout after {}ms",
                        timeout.as_millis()
                    ))
                })?
                .map_err(|error| OutcomeUnknown(format!("publish send failed: {error}")))?;
            let response = tokio::time::timeout_at(deadline, client.read_frame())
                .await
                .map_err(|_| {
                    OutcomeUnknown(format!(
                        "publish ack timeout after {}ms",
                        timeout.as_millis()
                    ))
                })
                .and_then(|frame| frame.map_err(OutcomeUnknown));
            let response = match response {
                Ok(frame) => frame,
                Err(error) => {
                    // This single read goes back to the exact authenticated daemon.
                    // An unavailable or missing receipt still leaves the outcome unknown.
                    let Some(id) = receipt_id else {
                        return Err(error);
                    };
                    let receipt = tokio::time::timeout(timeout, async {
                        let mut observer = DaemonClient::connect(&endpoint).await?;
                        observer
                            .send_frame(&ClientFrame::IssueMonitorControlReceipt { id })
                            .await?;
                        observer.read_frame::<DaemonFrame>().await
                    })
                    .await;
                    return if matches!(receipt, Ok(Ok(DaemonFrame::Ack))) {
                        Ok(())
                    } else {
                        Err(error)
                    };
                }
            };
            match response {
                DaemonFrame::Ack => return Ok(()),
                DaemonFrame::Error { message }
                    if message == ISSUE_MONITOR_CONTROL_RECOVERY_BLOCKED_ERROR =>
                {
                    return Err(RecoveryBlocked);
                }
                DaemonFrame::Error { message } if message == ISSUE_MONITOR_CONTROL_BUSY_ERROR => {
                    wait_for_control_retry(deadline, busy_backoff, message).await?;
                    busy_backoff = busy_backoff
                        .saturating_mul(2)
                        .min(Duration::from_millis(50));
                }
                DaemonFrame::Error { message } => return Err(Rejected(message)),
                other => {
                    return Err(OutcomeUnknown(format!("expected Ack, got: {other:?}")));
                }
            }
        }
    })
}

/// Wait only within the remaining control budget. Kept separate from IPC so
/// budget exhaustion can be observed with a stopped clock, without racing a
/// final socket exchange against the deadline (Issue #4599).
async fn wait_for_control_retry(
    deadline: tokio::time::Instant,
    backoff: Duration,
    message: String,
) -> Result<(), IssueMonitorControlPublishError> {
    use IssueMonitorControlPublishError::Busy;

    let now = tokio::time::Instant::now();
    let Some(remaining) = deadline.checked_duration_since(now) else {
        return Err(Busy(message));
    };
    if remaining.is_zero() {
        return Err(Busy(message));
    }
    tokio::time::sleep(remaining.min(backoff)).await;
    if tokio::time::Instant::now() >= deadline {
        return Err(Busy(message));
    }
    Ok(())
}

/// Same as [`publish_event`] but lets the caller override the
/// connect / read / ack timeout budget. Each individual stage is
/// bounded by `timeout` so a stuck daemon cannot pin the calling
/// thread for longer than `3 * timeout` in the worst case.
pub fn publish_event_with_timeout(
    project_root: &Path,
    channel: &str,
    payload: Value,
    timeout: Duration,
) -> Result<(), String> {
    let endpoint = resolve_project_daemon_endpoint(project_root)?
        .ok_or_else(|| "daemon not running".to_string())?;

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| format!("tokio runtime build failed: {err}"))?;
    runtime.block_on(async move {
        let mut client = tokio::time::timeout(timeout, DaemonClient::connect(&endpoint))
            .await
            .map_err(|_| format!("connect timeout after {}ms", timeout.as_millis()))??;
        send_event(&mut client, channel, payload, timeout).await
    })
}

async fn send_event(
    client: &mut DaemonClient,
    channel: &str,
    payload: Value,
    timeout: Duration,
) -> Result<(), String> {
    // Bound the write as well as the receipt, including when the daemon
    // accepts a connection but stops reading a full socket buffer.
    let publish_frame = ClientFrame::Publish {
        channel: channel.to_string(),
        payload,
    };
    tokio::time::timeout(timeout, client.send_frame(&publish_frame))
        .await
        .map_err(|_| format!("publish send timeout after {}ms", timeout.as_millis()))?
        .map_err(|error| format!("publish send failed: {error}"))?;
    let ack: DaemonFrame = tokio::time::timeout(timeout, client.read_frame())
        .await
        .map_err(|_| format!("publish ack timeout after {}ms", timeout.as_millis()))??;
    match ack {
        DaemonFrame::Ack => Ok(()),
        DaemonFrame::Error { message } => Err(format!("daemon rejected publish: {message}")),
        other => Err(format!("expected Ack, got: {other:?}")),
    }
}

// Liveness probe shared with `cli::daemon` and `main`; see
// `crate::process::is_process_alive`.
use crate::process::is_process_alive as is_alive;

#[cfg(test)]
mod issue_monitor_status_tests {
    #[test]
    fn issue_4193_monitor_status_reports_incompatible_protocol_versions() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let project = temp.path().join("repo");
        std::fs::create_dir_all(&project).unwrap();
        let scope =
            super::RuntimeScope::from_project_root(&project, super::RuntimeTarget::Host).unwrap();
        let mut endpoint = super::DaemonEndpoint::new(
            scope.clone(),
            std::process::id(),
            "unused-incompatible-bind".into(),
            "token".into(),
            "test-daemon".into(),
        );
        for (actual, fenced) in [
            (super::DAEMON_PROTOCOL_VERSION - 1, false),
            (super::DAEMON_PROTOCOL_VERSION + 1, true),
        ] {
            endpoint.protocol_version = actual;
            gwt_core::daemon::persist_endpoint(
                &scope.endpoint_path(&super::paths::gwt_home()),
                &endpoint,
            )
            .unwrap();
            if fenced {
                crate::persist_issue_monitor_authority_fence(
                    &crate::issue_monitor_prefs_path_for_repo_path(&project),
                    &crate::IssueMonitorAuthorityFence::current_process(),
                )
                .unwrap();
            }
            let error =
                super::read_issue_monitor_status(&project).expect_err("incompatible protocol");
            assert!(!error.allows_local_fallback());
            let message = error.to_string();
            assert!(message.contains(&format!("actual={actual}")), "{message}");
            assert!(
                message.contains(&format!("expected={}", super::DAEMON_PROTOCOL_VERSION)),
                "{message}"
            );
        }
    }

    #[test]
    fn issue_5694_blocked_status_reports_authority_cause_and_recovery_without_fallback() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let project = temp.path().join("repo");
        std::fs::create_dir_all(&project).expect("project");
        let prefs = crate::issue_monitor_prefs_path_for_repo_path(&project);
        crate::save_issue_monitor_prefs(&prefs, &crate::IssueMonitorPrefs::default())
            .expect("prefs");
        let marker = crate::issue_monitor_authority_fence_path(&prefs);
        std::fs::write(&marker, "{broken").expect("malformed authority marker");

        let error = super::read_issue_monitor_status(&project).expect_err("blocked authority");
        assert!(!error.allows_local_fallback());
        let diagnostic = error.to_string();
        assert!(
            diagnostic.contains("malformed or unreadable"),
            "{diagnostic}"
        );
        assert!(diagnostic.contains("Recovery:"), "{diagnostic}");
        assert!(
            diagnostic.contains(&prefs.display().to_string()),
            "{diagnostic}"
        );
        assert!(
            diagnostic.contains(&marker.display().to_string()),
            "{diagnostic}"
        );
        assert_eq!(
            std::fs::read_to_string(marker).expect("retained marker"),
            "{broken"
        );
    }
}

/// Issue #4131: the canvas publish must reach the transport on every host the
/// daemon runs on, Windows included. Kept out of the `unix`-only module below
/// on purpose — that is exactly the gate this regression is about.
#[cfg(test)]
mod window_snapshot_publish_tests {
    use gwt_core::test_support::ScopedGwtHome;
    use tempfile::TempDir;

    use crate::runtime_daemon_events::IssueMonitorControlPublishError;

    /// Without a daemon the publish must report a real transport outcome. A
    /// platform where it silently does nothing leaves Issues' idle
    /// classifier blind and its slots leaked (Issue #4131 AC-1).
    #[test]
    fn window_snapshot_publish_reaches_the_transport_on_every_platform() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let project = TempDir::new().expect("project tempdir");
        let home = TempDir::new().expect("home tempdir");
        let _home_guard = ScopedGwtHome::set(home.path());

        let snapshot = crate::IssueMonitorWindowSnapshot {
            project_tab_id: "tab-1".to_string(),
            observed_at: "2026-09-08T01:11:27Z".to_string(),
            windows: vec![crate::IssueMonitorWindowObservation {
                monitor_owned: false,
                window_id: "tab-1::agent-149".to_string(),
                issue_number: Some(4009),
                status: crate::WindowState::Stopped,
                review_dispatch: false,
                hold_reason: None,
                last_output_at: None,
                session_id: None,
            }],
        };

        let error = super::publish_issue_monitor_window_snapshot(
            project.path(),
            &snapshot,
            &std::collections::BTreeSet::from([snapshot.project_tab_id.clone()]),
        )
        .expect_err("no daemon is running for this project root");

        assert!(
            matches!(
                &error,
                IssueMonitorControlPublishError::TransportUnavailable(message)
                    if message.contains("daemon not running")
            ),
            "the publish must be attempted, not skipped: {error:?}"
        );
    }
}

#[cfg(test)]
mod persistent_event_publish_tests {
    use std::{path::Path, thread::JoinHandle, time::Duration};

    use gwt_core::{
        daemon::{
            persist_endpoint, ClientFrame, DaemonEndpoint, DaemonFrame, IpcHandshakeRequest,
            IpcHandshakeResponse, RuntimeScope, RuntimeTarget, DAEMON_PROTOCOL_VERSION,
        },
        test_support::ScopedGwtHome,
    };
    use serde_json::{json, Value};
    use tempfile::TempDir;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    use super::{CachedEndpointError, PersistentEventPublisher, MAX_CACHED_PROJECT_ROOTS};
    use crate::cli::daemon::transport::IpcListener;

    #[tokio::test]
    async fn committed_wait_and_review_verdict_survive_ack_timeout() {
        let temp = gwt_core::test_support::socket_tempdir().unwrap();
        let scope = RuntimeScope::from_project_root(temp.path(), RuntimeTarget::Host).unwrap();
        let bind = temp.path().join("control-receipt.sock");
        #[cfg(windows)]
        let bind = std::path::PathBuf::from(gwt_core::daemon::windows_pipe_name_for(
            &bind.to_string_lossy(),
        ));
        let mut listener =
            IpcListener::bind(gwt_core::test_support::checked_socket_path(&bind)).unwrap();
        let endpoint = DaemonEndpoint::new(
            scope,
            std::process::id(),
            bind.to_string_lossy().into_owned(),
            "test-token".into(),
            "test-daemon".into(),
        );
        let server = tokio::spawn(async move {
            for committed in [true, true, false] {
                let mut request_id = Value::Null;
                let mut publish_connection = None;
                for publish in [true, false] {
                    let (reader, mut writer) = listener.accept().await.unwrap().into_split();
                    let mut lines = BufReader::new(reader).lines();
                    let _: IpcHandshakeRequest =
                        serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
                    let handshake = IpcHandshakeResponse {
                        protocol_version: DAEMON_PROTOCOL_VERSION,
                        daemon_version: "test-daemon".into(),
                        accepted: true,
                        rejection_reason: None,
                    };
                    writer
                        .write_all(
                            format!("{}\n", serde_json::to_string(&handshake).unwrap()).as_bytes(),
                        )
                        .await
                        .unwrap();
                    let frame: Value =
                        serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
                    if publish {
                        assert_eq!(frame["type"], "publish");
                        request_id = frame["payload"]["ack_receipt_id"].clone();
                        // Keep the connection open without an ACK until the read-only query.
                        publish_connection = Some((lines, writer));
                    } else {
                        assert_eq!(frame["type"], "issue_monitor_control_receipt");
                        assert!(request_id.is_string());
                        assert_eq!(frame["id"], request_id);
                        let reply = if committed {
                            DaemonFrame::Ack
                        } else {
                            DaemonFrame::Error {
                                message: "no commit receipt".into(),
                            }
                        };
                        writer
                            .write_all(
                                format!("{}\n", serde_json::to_string(&reply).unwrap()).as_bytes(),
                            )
                            .await
                            .unwrap();
                    }
                }
                drop(publish_connection);
            }
        });

        for (command, committed) in [
            (json!({"wait": {"issue_number": 42}}), true),
            (json!({"review_verdict": {"issue_number": 42}}), true),
            (json!({"wait": {"issue_number": 43}}), false),
        ] {
            let payload =
                crate::runtime_daemon_events::issue_monitor_payload("control", command, 1);
            let endpoint = endpoint.clone();
            let result = tokio::task::spawn_blocking(move || {
                super::publish_issue_monitor_control_to_endpoint(
                    endpoint,
                    payload,
                    Duration::from_secs(2),
                    std::time::Instant::now(),
                )
            })
            .await
            .unwrap();
            if committed {
                assert_eq!(result, Ok(()));
            } else {
                assert!(matches!(
                    result,
                    Err(super::IssueMonitorControlPublishError::OutcomeUnknown(message))
                        if message.contains("publish ack timeout")
                ));
            }
        }
        server.await.unwrap();
    }

    #[test]
    fn persistent_event_publisher_reuses_connection_without_resolving_each_frame() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let project = TempDir::new().unwrap();
        let home = gwt_core::test_support::socket_tempdir().unwrap();
        let _home_guard = ScopedGwtHome::set(home.path());
        let scope = RuntimeScope::from_project_root(project.path(), RuntimeTarget::Host).unwrap();
        let endpoint_path = scope.endpoint_path(&gwt_core::paths::gwt_home());
        let (endpoint, server) = start_test_daemon(scope, &home.path().join("reuse.sock"), 2);
        persist_endpoint(&endpoint_path, &endpoint).unwrap();
        let mut publisher = PersistentEventPublisher::new().unwrap();
        publisher.timeout = Duration::from_secs(5);

        publisher
            .publish(project.path(), "runtime", json!(1))
            .unwrap();
        // A live connection owns its resolved endpoint until disconnect. The
        // descriptor disappearing must not force another resolution/handshake.
        std::fs::remove_file(&endpoint_path).unwrap();
        let second = publisher.publish(project.path(), "runtime", json!(2));
        let received = server.join().expect("event daemon joins");

        second.expect("second frame reuses the existing connection");
        assert_eq!(received, vec![json!(1), json!(2)]);
        assert_eq!(publisher.connections.len(), 1);
    }

    #[test]
    fn persistent_event_publisher_resolves_after_disconnect_without_retrying_failed_frame() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let project = TempDir::new().unwrap();
        let home = gwt_core::test_support::socket_tempdir().unwrap();
        let _home_guard = ScopedGwtHome::set(home.path());
        let scope = RuntimeScope::from_project_root(project.path(), RuntimeTarget::Host).unwrap();
        let endpoint_path = scope.endpoint_path(&gwt_core::paths::gwt_home());
        let (endpoint, first_server) =
            start_test_daemon(scope.clone(), &home.path().join("first.sock"), 1);
        persist_endpoint(&endpoint_path, &endpoint).unwrap();
        let mut publisher = PersistentEventPublisher::new().unwrap();
        publisher.timeout = Duration::from_secs(5);

        publisher
            .publish(project.path(), "runtime", json!(1))
            .unwrap();
        assert_eq!(first_server.join().unwrap(), vec![json!(1)]);
        let (replacement, next_server) =
            start_test_daemon(scope, &home.path().join("replacement.sock"), 1);
        persist_endpoint(&endpoint_path, &replacement).unwrap();

        let disconnected = publisher.publish(project.path(), "runtime", json!(2));
        let recovered = publisher.publish(project.path(), "runtime", json!(3));
        let received = next_server.join().expect("replacement daemon joins");

        assert!(
            disconnected.is_err(),
            "the uncertain frame is never retried"
        );
        recovered.expect("the next frame resolves the replacement endpoint");
        assert_eq!(received, vec![json!(3)]);
    }

    #[test]
    fn persistent_event_publisher_bounds_missing_endpoint_cache_until_retry() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let project = TempDir::new().unwrap();
        let home = gwt_core::test_support::socket_tempdir().unwrap();
        let _home_guard = ScopedGwtHome::set(home.path());
        let mut publisher = PersistentEventPublisher::new().unwrap();
        publisher.timeout = Duration::from_secs(5);
        for index in 0..MAX_CACHED_PROJECT_ROOTS {
            publisher.unavailable.insert(
                home.path().join(format!("unused-root-{index}")),
                CachedEndpointError {
                    // test-hygiene: allow-wall-clock-deadline Input value, not a wait: a retry time this test never reaches.
                    retry_at: std::time::Instant::now() + Duration::from_secs(3600),
                    message: "daemon not running".to_string(),
                },
            );
        }
        assert!(publisher
            .publish(project.path(), "runtime", json!(1))
            .unwrap_err()
            .contains("daemon not running"));
        assert_eq!(publisher.unavailable.len(), MAX_CACHED_PROJECT_ROOTS);
        let scope = RuntimeScope::from_project_root(project.path(), RuntimeTarget::Host).unwrap();
        let endpoint_path = scope.endpoint_path(&gwt_core::paths::gwt_home());
        let (endpoint, server) = start_test_daemon(scope, &home.path().join("retry.sock"), 1);
        persist_endpoint(&endpoint_path, &endpoint).unwrap();

        publisher
            .unavailable
            .get_mut(project.path())
            .unwrap()
            // test-hygiene: allow-wall-clock-deadline Input value, not a wait: a retry time this test never reaches.
            .retry_at = std::time::Instant::now() + Duration::from_secs(3600);
        let cached = publisher.publish(project.path(), "runtime", json!(2));
        // Advance only the stored deadline; expiry must not rely on scheduling
        // the test thread within the real one-second cache interval.
        publisher
            .unavailable
            .get_mut(project.path())
            .unwrap()
            .retry_at = std::time::Instant::now();
        let recovered = publisher.publish(project.path(), "runtime", json!(3));
        let received = server.join().expect("retry daemon joins");

        assert!(cached.is_err(), "missing endpoint resolution is throttled");
        recovered.expect("expired negative cache picks up the live daemon");
        assert_eq!(received, vec![json!(3)]);
    }

    fn start_test_daemon(
        scope: RuntimeScope,
        bind: &Path,
        frame_count: usize,
    ) -> (DaemonEndpoint, JoinHandle<Vec<Value>>) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let mut listener = {
            let _entered = runtime.enter();
            IpcListener::bind(gwt_core::test_support::checked_socket_path(bind)).unwrap()
        };
        let endpoint = DaemonEndpoint::new(
            scope,
            std::process::id(),
            bind.to_string_lossy().to_string(),
            "persistent-publisher-token".to_string(),
            "test-daemon".to_string(),
        );
        let expected_scope = endpoint.scope.clone();
        let server = std::thread::spawn(move || {
            runtime.block_on(async move {
                // A hang guard, not a timing assertion: all ordering comes
                // from completed ACKs and joining the closed first server.
                // test-hygiene: allow-wall-clock-deadline Hang guard only; completed ACKs decide the verdict.
                tokio::time::timeout(gwt_core::deadline_budget::HANG_GUARD, async move {
                    let stream = listener.accept().await.unwrap();
                    let (reader, mut writer) = stream.into_split();
                    let mut reader = BufReader::new(reader);
                    let mut line = String::new();
                    reader.read_line(&mut line).await.unwrap();
                    let handshake: IpcHandshakeRequest = serde_json::from_str(line.trim()).unwrap();
                    assert_eq!(handshake.scope, expected_scope);
                    let response = IpcHandshakeResponse {
                        protocol_version: DAEMON_PROTOCOL_VERSION,
                        daemon_version: "test-daemon".to_string(),
                        accepted: true,
                        rejection_reason: None,
                    };
                    let mut response = serde_json::to_vec(&response).unwrap();
                    response.push(b'\n');
                    writer.write_all(&response).await.unwrap();
                    let mut received = Vec::new();
                    for _ in 0..frame_count {
                        line.clear();
                        assert_ne!(reader.read_line(&mut line).await.unwrap(), 0);
                        let ClientFrame::Publish { payload, .. } =
                            serde_json::from_str(line.trim()).unwrap()
                        else {
                            panic!("expected event publish");
                        };
                        received.push(payload);
                        let mut ack = serde_json::to_vec(&DaemonFrame::Ack).unwrap();
                        ack.push(b'\n');
                        writer.write_all(&ack).await.unwrap();
                    }
                    received
                })
                .await
                .expect("event daemon hang guard")
            })
        });
        (endpoint, server)
    }
}

// The fixtures below stand up a fake daemon on a raw `std` Unix listener;
// the transport-neutral publisher path is exercised end-to-end through
// `cli::daemon::client` and `daemon_subscriber` tests on every host.
#[cfg(all(test, unix))]
mod tests {
    use std::{
        io::{BufRead, Write},
        os::unix::net::UnixListener,
        sync::{
            atomic::{AtomicBool, Ordering},
            Arc, Mutex,
        },
        time::Duration,
    };

    use gwt_core::daemon::{
        persist_endpoint, ClientFrame, DaemonEndpoint, DaemonFrame, IpcHandshakeRequest,
        IpcHandshakeResponse, RuntimeScope, RuntimeTarget, DAEMON_PROTOCOL_VERSION,
    };
    use serde_json::json;
    use tempfile::TempDir;

    use super::{
        authority_owned_endpoint, publish_event_with_timeout,
        publish_issue_monitor_control_with_timeout,
        publish_issue_monitor_control_with_timeout_and_liveness,
    };

    /// Safety ceiling for the real-IPC retry-to-ACK test, not a budget that
    /// successful tests must exhaust. Exhaustion uses a stopped clock below.
    const PUBLISH_HANG_GUARD: Duration = Duration::from_secs(5);

    #[test]
    fn publish_returns_error_when_no_daemon_registered() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Use a tempdir for the project root and a tempdir for $HOME so
        // the resolver looks for the endpoint inside an empty
        // `~/.gwt/projects/.../runtime/daemon/` tree and finds nothing.
        let project = TempDir::new().expect("project tempdir");
        let home = TempDir::new().expect("home tempdir");
        std::fs::create_dir_all(project.path()).expect("project dir");

        let _home_guard = ScopedGwtHome::set(home.path());

        let err = publish_event_with_timeout(
            project.path(),
            "board",
            json!({"entries": 1}),
            Duration::from_millis(200),
        )
        .expect_err("expected error when no daemon is running");
        assert!(
            err.contains("daemon not running"),
            "unexpected error message: {err}"
        );
    }

    #[test]
    fn live_endpoint_connect_failure_is_outcome_unknown_not_fallback() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let project = TempDir::new().expect("project tempdir");
        let home = TempDir::new().expect("home tempdir");
        let _home_guard = ScopedGwtHome::set(home.path());
        let scope = RuntimeScope::from_project_root(project.path(), RuntimeTarget::Host)
            .expect("runtime scope");
        let endpoint = DaemonEndpoint::new(
            scope.clone(),
            std::process::id(),
            project
                .path()
                .join("refused.sock")
                .to_string_lossy()
                .to_string(),
            "test-token".to_string(),
            "test-daemon".to_string(),
        );
        persist_endpoint(
            &scope.endpoint_path(&gwt_core::paths::gwt_home()),
            &endpoint,
        )
        .expect("persist live endpoint");

        let error = publish_issue_monitor_control_with_timeout(
            project.path(),
            json!({"enabled": false}),
            Duration::from_millis(100),
        )
        .expect_err("live endpoint connection is refused");

        assert!(
            !error.allows_local_fallback(),
            "Reuse establishes daemon authority even when this connection fails: {error}"
        );
        assert!(matches!(
            error,
            crate::runtime_daemon_events::IssueMonitorControlPublishError::OutcomeUnknown(_)
        ));
    }

    #[test]
    fn scope_resolution_failure_allows_local_fallback() {
        let error = publish_issue_monitor_control_with_timeout(
            Path::new("relative-project-root"),
            json!({"enabled": false}),
            Duration::from_millis(100),
        )
        .expect_err("scope failure prevents sending the control");

        assert!(error.allows_local_fallback());
        assert!(matches!(
            error,
            crate::runtime_daemon_events::IssueMonitorControlPublishError::TransportUnavailable(message)
                if message.contains("scope resolution failed")
        ));
    }

    #[test]
    fn bootstrap_resolution_failure_allows_local_fallback() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let project = TempDir::new().expect("project tempdir");
        let home = TempDir::new().expect("home tempdir");
        let _home_guard = ScopedGwtHome::set(home.path());
        let scope = RuntimeScope::from_project_root(project.path(), RuntimeTarget::Host)
            .expect("runtime scope");
        std::fs::create_dir_all(scope.endpoint_path(&gwt_core::paths::gwt_home()))
            .expect("replace endpoint file with a directory");

        let error = publish_issue_monitor_control_with_timeout(
            project.path(),
            json!({"enabled": false}),
            Duration::from_millis(100),
        )
        .expect_err("unreadable endpoint prevents sending the control");

        assert!(error.allows_local_fallback());
        assert!(matches!(
            error,
            crate::runtime_daemon_events::IssueMonitorControlPublishError::TransportUnavailable(message)
                if message.contains("bootstrap resolve failed")
        ));
    }

    #[test]
    fn malformed_endpoint_spawn_allows_local_fallback() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let project = TempDir::new().expect("project tempdir");
        let home = TempDir::new().expect("home tempdir");
        let _home_guard = ScopedGwtHome::set(home.path());
        let scope = RuntimeScope::from_project_root(project.path(), RuntimeTarget::Host)
            .expect("runtime scope");
        let endpoint_path = scope.endpoint_path(&gwt_core::paths::gwt_home());
        std::fs::create_dir_all(endpoint_path.parent().expect("endpoint parent"))
            .expect("create endpoint parent");
        std::fs::write(&endpoint_path, b"{\"pid\":").expect("seed malformed endpoint");

        let error = publish_issue_monitor_control_with_timeout(
            project.path(),
            json!({"enabled": false}),
            Duration::from_millis(100),
        )
        .expect_err("malformed endpoint prevents sending the control");

        assert!(error.allows_local_fallback());
        assert!(matches!(
            error,
            crate::runtime_daemon_events::IssueMonitorControlPublishError::TransportUnavailable(message)
                if message.contains("endpoint evidence")
        ));
    }

    #[test]
    fn live_protocol_mismatch_spawn_is_outcome_unknown_not_fallback() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let project = TempDir::new().expect("project tempdir");
        let home = TempDir::new().expect("home tempdir");
        let _home_guard = ScopedGwtHome::set(home.path());
        let scope = RuntimeScope::from_project_root(project.path(), RuntimeTarget::Host)
            .expect("runtime scope");
        let mut endpoint = DaemonEndpoint::new(
            scope.clone(),
            std::process::id(),
            home.path()
                .join("mismatch.sock")
                .to_string_lossy()
                .to_string(),
            "mismatch-token".to_string(),
            "test-daemon".to_string(),
        );
        endpoint.protocol_version = DAEMON_PROTOCOL_VERSION.wrapping_add(1);
        persist_endpoint(
            &scope.endpoint_path(&gwt_core::paths::gwt_home()),
            &endpoint,
        )
        .expect("persist live mismatched endpoint");

        let error = publish_issue_monitor_control_with_timeout(
            project.path(),
            json!({"enabled": false}),
            Duration::from_millis(100),
        )
        .expect_err("live mismatch cannot prove daemon absence");

        assert!(!error.allows_local_fallback());
        assert!(matches!(
            error,
            crate::runtime_daemon_events::IssueMonitorControlPublishError::OutcomeUnknown(message)
                if message.contains("incompatible daemon protocol")
                    && message.contains(&format!("actual={}", DAEMON_PROTOCOL_VERSION + 1))
                    && message.contains(&format!("expected={DAEMON_PROTOCOL_VERSION}"))
        ));
    }

    #[test]
    fn live_scope_mismatch_spawn_is_outcome_unknown_not_fallback() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let project = TempDir::new().expect("project tempdir");
        let other_project = TempDir::new().expect("other project tempdir");
        let home = TempDir::new().expect("home tempdir");
        let _home_guard = ScopedGwtHome::set(home.path());
        let scope = RuntimeScope::from_project_root(project.path(), RuntimeTarget::Host)
            .expect("runtime scope");
        let other_scope =
            RuntimeScope::from_project_root(other_project.path(), RuntimeTarget::Host)
                .expect("other runtime scope");
        let endpoint = DaemonEndpoint::new(
            other_scope,
            std::process::id(),
            home.path()
                .join("scope-mismatch.sock")
                .to_string_lossy()
                .to_string(),
            "scope-mismatch-token".to_string(),
            "test-daemon".to_string(),
        );
        persist_endpoint(
            &scope.endpoint_path(&gwt_core::paths::gwt_home()),
            &endpoint,
        )
        .expect("persist live scope-mismatched endpoint");

        let error = publish_issue_monitor_control_with_timeout(
            project.path(),
            json!({"enabled": false}),
            Duration::from_millis(100),
        )
        .expect_err("live scope mismatch cannot prove daemon absence");

        assert!(!error.allows_local_fallback());
        assert!(matches!(
            error,
            crate::runtime_daemon_events::IssueMonitorControlPublishError::OutcomeUnknown(message)
                if message.contains("live endpoint mismatch")
        ));
    }

    #[test]
    fn missing_or_definitely_dead_endpoint_allows_local_fallback() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let project = TempDir::new().expect("project tempdir");
        let home = TempDir::new().expect("home tempdir");
        let _home_guard = ScopedGwtHome::set(home.path());

        let missing = publish_issue_monitor_control_with_timeout_and_liveness(
            project.path(),
            json!({"enabled": false}),
            Duration::from_millis(100),
            |_| false,
        )
        .expect_err("missing endpoint uses local fallback");
        assert!(missing.allows_local_fallback());

        let scope = RuntimeScope::from_project_root(project.path(), RuntimeTarget::Host)
            .expect("runtime scope");
        let endpoint = DaemonEndpoint::new(
            scope.clone(),
            424_242,
            home.path().join("dead.sock").to_string_lossy().to_string(),
            "dead-token".to_string(),
            "test-daemon".to_string(),
        );
        persist_endpoint(
            &scope.endpoint_path(&gwt_core::paths::gwt_home()),
            &endpoint,
        )
        .expect("persist dead endpoint");
        let dead = publish_issue_monitor_control_with_timeout_and_liveness(
            project.path(),
            json!({"enabled": false}),
            Duration::from_millis(100),
            |_| false,
        )
        .expect_err("definitely dead endpoint uses local fallback");
        assert!(dead.allows_local_fallback());
    }

    #[test]
    fn missing_endpoint_with_active_authority_fence_is_outcome_unknown() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let project = TempDir::new().expect("project tempdir");
        let home = TempDir::new().expect("home tempdir");
        let _home_guard = ScopedGwtHome::set(home.path());
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(project.path());
        crate::save_issue_monitor_prefs(&prefs_path, &crate::IssueMonitorPrefs::default())
            .expect("seed prefs");
        crate::persist_issue_monitor_authority_fence(
            &prefs_path,
            &crate::IssueMonitorAuthorityFence::current_process(),
        )
        .expect("persist active authority fence");

        let error = publish_issue_monitor_control_with_timeout_and_liveness(
            project.path(),
            json!({"enabled": false}),
            Duration::from_millis(100),
            |_| false,
        )
        .expect_err("active fence prevents missing-endpoint fallback");

        assert!(!error.allows_local_fallback());
        assert!(matches!(
            error,
            crate::runtime_daemon_events::IssueMonitorControlPublishError::OutcomeUnknown(message)
                if message.contains("authority fence")
        ));
    }

    /// Issue #3766 AC-3: when a fence is active but no descriptor matches it,
    /// the error must carry a diagnosis (fence pid liveness, descriptor and
    /// socket presence) instead of the bare permanent-looking failure.
    #[test]
    fn fence_without_descriptor_reports_endpoint_diagnosis() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let project = TempDir::new().expect("project tempdir");
        let home = TempDir::new().expect("home tempdir");
        let _home_guard = ScopedGwtHome::set(home.path());
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(project.path());
        crate::save_issue_monitor_prefs(&prefs_path, &crate::IssueMonitorPrefs::default())
            .expect("seed prefs");
        crate::persist_issue_monitor_authority_fence(
            &prefs_path,
            &crate::IssueMonitorAuthorityFence::current_process(),
        )
        .expect("persist active authority fence");
        // The #3766 incident shape: the daemon dir exists (socket bound by the
        // fence holder) but the descriptor json is gone.
        let scope = RuntimeScope::from_project_root(project.path(), RuntimeTarget::Host)
            .expect("runtime scope");
        let descriptor_path = scope.endpoint_path(&gwt_core::paths::gwt_home());
        std::fs::create_dir_all(descriptor_path.parent().expect("daemon dir parent"))
            .expect("create daemon dir");

        let error = publish_issue_monitor_control_with_timeout_and_liveness(
            project.path(),
            json!({"enabled": false}),
            Duration::from_millis(100),
            |_| true,
        )
        .expect_err("fence without descriptor cannot resolve an endpoint");

        let message = match error {
            crate::runtime_daemon_events::IssueMonitorControlPublishError::OutcomeUnknown(
                message,
            ) => message,
            other => panic!("expected OutcomeUnknown, got {other:?}"),
        };
        assert!(
            message.contains("has no usable endpoint"),
            "diagnosis keeps the stable failure prefix: {message}"
        );
        assert!(
            message.contains("fence pid alive=true"),
            "diagnosis must report fence pid liveness: {message}"
        );
        assert!(
            message.contains("descriptor json present=false"),
            "diagnosis must report descriptor presence: {message}"
        );
        assert!(
            message.contains("socket present="),
            "diagnosis must report socket presence: {message}"
        );
    }

    #[test]
    fn active_authority_fence_routes_control_to_sibling_worktree_endpoint() {
        assert_publish_routes_to_sibling(|root, payload, timeout| {
            publish_issue_monitor_control_with_timeout(root, payload, timeout)
                .map_err(|error| format!("{error:?}"))
        });
    }

    #[test]
    fn active_authority_fence_routes_events_to_sibling_worktree_endpoint() {
        assert_publish_routes_to_sibling(|root, payload, timeout| {
            publish_event_with_timeout(root, "board", payload, timeout)
        });
    }

    fn assert_publish_routes_to_sibling(
        publish: impl FnOnce(&std::path::Path, serde_json::Value, Duration) -> Result<(), String>,
    ) {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let project = TempDir::new().expect("project tempdir");
        let sibling = TempDir::new().expect("sibling worktree tempdir");
        let home = gwt_core::test_support::socket_tempdir().expect("home tempdir");
        let _home_guard = ScopedGwtHome::set(home.path());
        let caller_scope = RuntimeScope::from_project_root(project.path(), RuntimeTarget::Host)
            .expect("caller runtime scope");
        let sibling_scope = RuntimeScope::new(
            caller_scope.repo_hash.clone(),
            "sibling-worktree-hash",
            sibling.path().to_path_buf(),
            RuntimeTarget::Host,
        )
        .expect("sibling runtime scope");
        let socket_path = home.path().join("sibling-control.sock");
        let listener =
            UnixListener::bind(gwt_core::test_support::checked_socket_path(&socket_path))
                .expect("bind sibling daemon");
        listener
            .set_nonblocking(true)
            .expect("nonblocking sibling daemon");
        let endpoint = DaemonEndpoint::new(
            sibling_scope.clone(),
            std::process::id(),
            socket_path.to_string_lossy().to_string(),
            "sibling-token".to_string(),
            "test-daemon".to_string(),
        );
        persist_endpoint(
            &sibling_scope.endpoint_path(&gwt_core::paths::gwt_home()),
            &endpoint,
        )
        .expect("persist sibling endpoint");
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(project.path());
        crate::save_issue_monitor_prefs(&prefs_path, &crate::IssueMonitorPrefs::default())
            .expect("seed prefs");
        crate::persist_issue_monitor_authority_fence(
            &prefs_path,
            &crate::IssueMonitorAuthorityFence::current_process(),
        )
        .expect("persist active authority fence");

        let stop = Arc::new(AtomicBool::new(false));
        let server_stop = Arc::clone(&stop);
        let server = std::thread::spawn(move || {
            // The publisher decides when this ends: it either connects or
            // returns, and the caller then raises the stop flag.
            while !server_stop.load(Ordering::Acquire) {
                let (stream, _) = match listener.accept() {
                    Ok(accepted) => accepted,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(100));
                        continue;
                    }
                    Err(error) => panic!("accept sibling publisher: {error}"),
                };
                stream
                    .set_nonblocking(false)
                    .expect("blocking sibling publisher stream");
                let mut reader =
                    std::io::BufReader::new(stream.try_clone().expect("clone sibling stream"));
                let mut writer = stream;
                let mut line = String::new();
                reader.read_line(&mut line).expect("read sibling handshake");
                let request: IpcHandshakeRequest =
                    serde_json::from_str(line.trim_end()).expect("parse sibling handshake");
                assert_eq!(request.scope, sibling_scope);
                writeln!(
                    writer,
                    "{}",
                    serde_json::to_string(&IpcHandshakeResponse {
                        protocol_version: DAEMON_PROTOCOL_VERSION,
                        daemon_version: "test-daemon".to_string(),
                        accepted: true,
                        rejection_reason: None,
                    })
                    .expect("serialize sibling handshake")
                )
                .expect("write sibling handshake");
                line.clear();
                reader.read_line(&mut line).expect("read sibling publish");
                assert!(matches!(
                    serde_json::from_str::<ClientFrame>(line.trim_end())
                        .expect("parse sibling publish"),
                    ClientFrame::Publish { .. }
                ));
                writeln!(
                    writer,
                    "{}",
                    serde_json::to_string(&DaemonFrame::Ack).expect("serialize sibling ack")
                )
                .expect("write sibling ack");
                return;
            }
        });

        let result = publish(
            project.path(),
            json!({"enabled": false}),
            Duration::from_secs(5),
        );
        stop.store(true, Ordering::Release);
        server.join().expect("sibling daemon joins");

        result.expect("publish routes to authority-owning sibling daemon");
    }

    #[test]
    fn authority_endpoint_resolution_rejects_unreadable_sibling_evidence() {
        let project = TempDir::new().expect("project tempdir");
        let sibling = TempDir::new().expect("sibling worktree tempdir");
        let home = TempDir::new().expect("home tempdir");
        let caller_scope = RuntimeScope::from_project_root(project.path(), RuntimeTarget::Host)
            .expect("caller runtime scope");
        let sibling_scope = RuntimeScope::new(
            caller_scope.repo_hash.clone(),
            "sibling-worktree-hash",
            sibling.path().to_path_buf(),
            RuntimeTarget::Host,
        )
        .expect("sibling runtime scope");
        let fence = crate::IssueMonitorAuthorityFence::current_process();
        let endpoint = DaemonEndpoint::new(
            sibling_scope.clone(),
            fence.pid,
            home.path().join("sibling.sock").display().to_string(),
            "sibling-token".to_string(),
            "test-daemon".to_string(),
        );
        persist_endpoint(&sibling_scope.endpoint_path(home.path()), &endpoint)
            .expect("persist sibling endpoint");
        std::fs::write(
            caller_scope.daemon_dir(home.path()).join("unreadable.json"),
            b"not-json",
        )
        .expect("persist ambiguous endpoint evidence");

        let error = authority_owned_endpoint(home.path(), &caller_scope, &fence, &|_| true)
            .expect_err("unreadable sibling evidence must fail closed");

        assert!(error.contains("unreadable endpoint evidence"), "{error}");
    }

    #[test]
    fn missing_endpoint_with_malformed_authority_fence_is_outcome_unknown_and_retained() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let project = TempDir::new().expect("project tempdir");
        let home = TempDir::new().expect("home tempdir");
        let _home_guard = ScopedGwtHome::set(home.path());
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(project.path());
        crate::save_issue_monitor_prefs(&prefs_path, &crate::IssueMonitorPrefs::default())
            .expect("seed prefs");
        let fence_path = crate::issue_monitor_authority_fence_path(&prefs_path);
        let malformed = b"{\"version\":1,";
        std::fs::write(&fence_path, malformed).expect("seed malformed authority fence");

        let error = publish_issue_monitor_control_with_timeout_and_liveness(
            project.path(),
            json!({"enabled": false}),
            Duration::from_millis(100),
            |_| false,
        )
        .expect_err("ambiguous fence prevents missing-endpoint fallback");

        assert!(!error.allows_local_fallback());
        assert!(matches!(
            error,
            crate::runtime_daemon_events::IssueMonitorControlPublishError::OutcomeUnknown(message)
                if message.contains("malformed or unreadable")
        ));
        assert_eq!(
            std::fs::read(fence_path).expect("reload malformed fence"),
            malformed
        );
    }

    #[test]
    fn routing_rejects_uncertain_fence_even_with_live_exact_endpoint() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let project = TempDir::new().unwrap();
        let home = TempDir::new().unwrap();
        let _home_guard = ScopedGwtHome::set(home.path());
        let scope = RuntimeScope::from_project_root(project.path(), RuntimeTarget::Host).unwrap();
        let endpoint = DaemonEndpoint::new(
            scope.clone(),
            std::process::id(),
            home.path().join("live.sock").display().to_string(),
            "token".into(),
            "test".into(),
        );
        persist_endpoint(
            &scope.endpoint_path(&gwt_core::paths::gwt_home()),
            &endpoint,
        )
        .unwrap();
        let prefs = crate::issue_monitor_prefs_path_for_repo_path(project.path());
        crate::save_issue_monitor_prefs(&prefs, &crate::IssueMonitorPrefs::default()).unwrap();
        crate::persist_legacy_issue_monitor_shutdown_revoke_fence(&prefs).unwrap();
        let fence_path = crate::issue_monitor_authority_fence_path(&prefs);
        for malformed in [false, true] {
            if malformed {
                std::fs::write(&fence_path, b"not-json").unwrap();
            }
            let before = std::fs::read(&fence_path).unwrap();
            assert!(
                super::resolve_issue_monitor_endpoint_with_liveness(project.path(), &|_| true)
                    .is_err(),
                "uncertain fence must not route to a live local endpoint (malformed={malformed})"
            );
            assert_eq!(std::fs::read(&fence_path).unwrap(), before);
        }
    }

    #[test]
    fn bootstrap_elapsed_time_consumes_the_control_budget() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let project = TempDir::new().expect("project tempdir");
        let home = TempDir::new().expect("home tempdir");
        let _home_guard = ScopedGwtHome::set(home.path());
        let scope = RuntimeScope::from_project_root(project.path(), RuntimeTarget::Host)
            .expect("runtime scope");
        let endpoint = DaemonEndpoint::new(
            scope.clone(),
            424_242,
            home.path()
                .join("budget-exhausted.sock")
                .to_string_lossy()
                .to_string(),
            "budget-token".to_string(),
            "test-daemon".to_string(),
        );
        persist_endpoint(
            &scope.endpoint_path(&gwt_core::paths::gwt_home()),
            &endpoint,
        )
        .expect("persist live endpoint fixture");

        let error = publish_issue_monitor_control_with_timeout_and_liveness(
            project.path(),
            json!({"enabled": false}),
            // test-hygiene: allow-short-duration Publish budget the bootstrap below must exhaust; the sleep is longer by construction and load only lengthens it.
            Duration::from_millis(5),
            |_| {
                // test-hygiene: allow-short-duration Bootstrap work that outlasts the 5ms budget above; sleeping never returns early.
                std::thread::sleep(Duration::from_millis(10));
                true
            },
        )
        .expect_err("bootstrap work consumes the absolute publish budget");

        assert!(!error.allows_local_fallback());
        assert!(matches!(
            error,
            crate::runtime_daemon_events::IssueMonitorControlPublishError::OutcomeUnknown(message)
                if message.contains("budget exhausted during scope/bootstrap")
        ));
    }

    #[test]
    fn busy_control_is_retried_with_the_same_payload_until_committed_ack() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let project = TempDir::new().expect("project tempdir");
        let home = gwt_core::test_support::socket_tempdir().expect("home tempdir");
        let _home_guard = ScopedGwtHome::set(home.path());
        let scope = RuntimeScope::from_project_root(project.path(), RuntimeTarget::Host)
            .expect("runtime scope");
        let socket_path = home.path().join("busy-retry.sock");
        let listener =
            UnixListener::bind(gwt_core::test_support::checked_socket_path(&socket_path))
                .expect("bind test daemon");
        let endpoint = DaemonEndpoint::new(
            scope.clone(),
            std::process::id(),
            socket_path.to_string_lossy().to_string(),
            "busy-retry-token".to_string(),
            "test-daemon".to_string(),
        );
        persist_endpoint(
            &scope.endpoint_path(&gwt_core::paths::gwt_home()),
            &endpoint,
        )
        .expect("persist live endpoint");
        let received = Arc::new(Mutex::new(Vec::new()));
        let server_received = Arc::clone(&received);
        let server = std::thread::spawn(move || {
            for response in [
                DaemonFrame::Error {
                    message: crate::runtime_daemon_events::ISSUE_MONITOR_CONTROL_BUSY_ERROR
                        .to_string(),
                },
                DaemonFrame::Ack,
            ] {
                let (stream, _) = listener.accept().expect("accept publisher");
                let mut reader =
                    std::io::BufReader::new(stream.try_clone().expect("clone publisher stream"));
                let mut writer = stream;
                let mut line = String::new();
                reader.read_line(&mut line).expect("read handshake");
                let request: IpcHandshakeRequest =
                    serde_json::from_str(line.trim_end()).expect("parse handshake");
                assert_eq!(request.scope, scope);
                let handshake = IpcHandshakeResponse {
                    protocol_version: DAEMON_PROTOCOL_VERSION,
                    daemon_version: "test-daemon".to_string(),
                    accepted: true,
                    rejection_reason: None,
                };
                writeln!(
                    writer,
                    "{}",
                    serde_json::to_string(&handshake).expect("serialize handshake")
                )
                .expect("write handshake");
                line.clear();
                reader.read_line(&mut line).expect("read publish");
                let frame: ClientFrame =
                    serde_json::from_str(line.trim_end()).expect("parse publish");
                let ClientFrame::Publish { payload, .. } = frame else {
                    panic!("expected control publish");
                };
                server_received
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(payload);
                writeln!(
                    writer,
                    "{}",
                    serde_json::to_string(&response).expect("serialize response")
                )
                .expect("write response");
            }
        });
        let payload = json!({"enabled": false, "source": "busy-retry"});

        publish_issue_monitor_control_with_timeout(
            project.path(),
            payload.clone(),
            PUBLISH_HANG_GUARD,
        )
        .expect("explicit Busy is safely retried");
        server.join().expect("test daemon joins");

        assert_eq!(
            *received
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            vec![payload.clone(), payload]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn busy_control_budget_exhaustion_is_a_non_fallback_busy_error() {
        use crate::runtime_daemon_events::{
            IssueMonitorControlPublishError, ISSUE_MONITOR_CONTROL_BUSY_ERROR,
        };

        let budget = Duration::from_millis(100);
        let started = tokio::time::Instant::now();
        let retry = super::wait_for_control_retry(
            started + budget,
            budget,
            ISSUE_MONITOR_CONTROL_BUSY_ERROR.to_string(),
        );
        tokio::pin!(retry);
        assert!(futures_util::poll!(&mut retry).is_pending());

        // Simulate a descheduled publisher. Real scheduler delay must not
        // consume the stopped clock's budget or select a different outcome.
        std::thread::sleep(budget);
        assert_eq!(tokio::time::Instant::now(), started);
        assert!(futures_util::poll!(&mut retry).is_pending());

        tokio::time::advance(budget).await;
        assert_eq!(tokio::time::Instant::now(), started + budget);
        let error = retry
            .await
            .expect_err("observed budget exhaustion returns Busy");
        assert!(!error.allows_local_fallback());
        assert!(matches!(
            error,
            IssueMonitorControlPublishError::Busy(message)
                if message == ISSUE_MONITOR_CONTROL_BUSY_ERROR
        ));
    }

    use gwt_core::test_support::ScopedGwtHome;
    use std::path::Path;
}
