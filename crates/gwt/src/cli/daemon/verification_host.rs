//! The `verify.run` side of daemon-hosted verification (Issue #4409).
//!
//! [`locate`] answers the one question the placement decision needs — is there
//! a daemon that can launch this workload outside the caller's process tree —
//! and [`run_cancellable`] hands one command over to it.
//!
//! The connection is the leash. `run_cancellable` holds it open for the child's
//! whole lifetime, so a caller that dies mid-run drops the socket and the daemon
//! reclaims the workload without anyone having to notice (AC-2).

use std::path::Path;

use gwt_core::daemon::{
    ClientFrame, DaemonEndpoint, DaemonFrame, RuntimeScope, RuntimeTarget,
    VerificationSpawnAccepted, VerificationSpawnRequest, VERIFICATION_SPAWN_MIN_PROTOCOL_VERSION,
};
use gwt_core::verification_priority::DaemonAvailability;

use super::client::DaemonClient;

/// Where a `verify.run` launches its commands from (Issue #4409).
///
/// Resolved once per run rather than per command: the answer cannot change
/// mid-run, and a per-command resolution would put a daemon lookup in front of
/// every matrix entry.
#[derive(Debug, Default)]
pub(crate) enum VerificationHost {
    /// Launch from the calling process. Chosen only when that process is
    /// already at baseline priority, so there is nothing to escape.
    ///
    /// This is the default because a caller that never resolved a host has not
    /// asked to escape anything — internal fixtures and the low-level
    /// `run_verification` primitive. Defaulting the other way would put a
    /// daemon lookup in front of every such run.
    #[default]
    Inherit,
    /// Launch from the daemon, outside the caller's process tree.
    Daemon(Box<DaemonEndpoint>),
}

impl VerificationHost {
    /// How the lease record and the run transcript name this host (AC-4).
    pub(crate) fn label(&self) -> &'static str {
        match self {
            Self::Inherit => "inherit",
            Self::Daemon(_) => "daemon",
        }
    }
}

/// Decide where a run's commands are launched.
///
/// Refuse when a degraded launcher has no compatible daemon to escape to, or
/// when [`SPAWN_HOST_ENV`] is malformed. Callers must not launch on an error.
pub(crate) fn resolve(worktree: &Path) -> Result<(VerificationHost, String), String> {
    resolve_with(
        worktree,
        gwt_core::verification_priority::LauncherPriority::current(),
    )
}

/// Set by a launcher that has already decided its priority is acceptable, so
/// gwt must not look for an escape.
///
/// A harness that started gwtd itself, or a test exercising the record rather
/// than the placement, states the decision instead of having gwt guess it.
/// Every such run says so in its transcript and in its lease record, so the
/// choice never travels silently with the evidence.
const SPAWN_HOST_ENV: &str = "GWT_VERIFY_SPAWN_HOST";
const SPAWN_HOST_ENV_INHERIT: &str = "inherit";

/// [`resolve`] with the launcher's priority supplied rather than observed, so
/// placement can be tested without renicing the test runner.
fn resolve_with(
    worktree: &Path,
    launcher: gwt_core::verification_priority::LauncherPriority,
) -> Result<(VerificationHost, String), String> {
    use gwt_core::verification_priority::{decide_placement, SpawnPlacement};

    match gwt_core::env::var(SPAWN_HOST_ENV) {
        Ok(declared) if declared == SPAWN_HOST_ENV_INHERIT => {
            return Ok((
                VerificationHost::Inherit,
                format!(
                    "spawn-host: inherit (declared via {SPAWN_HOST_ENV}; the launcher runs at \
                     nice {} and its commands inherit that)\n",
                    launcher
                        .nice
                        .map(|nice| nice.to_string())
                        .unwrap_or_else(|| "unknown".to_string())
                ),
            ));
        }
        Ok(declared) => {
            return Err(format!(
                "{SPAWN_HOST_ENV} is set to '{declared}', which is not a spawn host. The only \
                 accepted value is '{SPAWN_HOST_ENV_INHERIT}', which declares that the launcher's \
                 own priority is acceptable for verification. Unset it to let gwt choose."
            ));
        }
        Err(_) => {}
    }

    let (availability, endpoint) = locate(worktree);
    match decide_placement(launcher, &availability) {
        SpawnPlacement::Refuse { reason } => Err(reason),
        SpawnPlacement::Inherit { reason } => Ok((
            VerificationHost::Inherit,
            format!("spawn-host: inherit ({reason})\n"),
        )),
        SpawnPlacement::Delegate => {
            let endpoint = endpoint.ok_or_else(|| {
                "the daemon was reported available without an endpoint".to_string()
            })?;
            let note = format!(
                "spawn-host: daemon pid {} (launcher runs at nice {}; commands are launched \
                 outside this process tree so they do not inherit it)\n",
                endpoint.pid,
                launcher
                    .nice
                    .map(|nice| nice.to_string())
                    .unwrap_or_else(|| "unknown".to_string()),
            );
            Ok((VerificationHost::Daemon(Box::new(endpoint)), note))
        }
    }
}

/// The lease record's answer to "is this holder's workload inside the agent
/// tree, and at what priority" (Issue #4409 AC-4).
///
/// `refused` covers unavailable baseline placement or a malformed declaration.
pub(crate) fn describe_for_lease(worktree: &Path) -> (String, Option<i32>) {
    let nice = gwt_core::verification_priority::LauncherPriority::current().nice;
    let label = match resolve(worktree) {
        Ok((host, _)) => host.label().to_string(),
        Err(_) => "refused".to_string(),
    };
    (label, nice)
}

/// What a delegated command produced.
pub(crate) struct DelegatedRun {
    pub exit_code: i32,
    /// The signal that killed the child, when the daemon reports one.
    pub signal: Option<i32>,
    pub accepted: VerificationSpawnAccepted,
    /// The daemon had to kill descendants that outlived the runner.
    pub reclaimed_survivors: bool,
}

/// Owned stops are distinct from an external termination signal.
#[derive(Debug)]
pub(crate) enum DelegatedRunError {
    Failed(String),
    TimedOut(std::time::Duration),
    Cancelled,
    InteractiveAuthentication(String),
}

/// Find a daemon that can host verification for `worktree`.
///
/// The exact endpoint for this worktree is preferred, but any live daemon in
/// the same project will do: the request carries its own working directory, so
/// a daemon is a launcher for the project rather than for one checkout. That
/// distinction is what makes the feature deliverable — one GUI owns a single
/// daemon while a project can have hundreds of agent worktrees, and requiring
/// a per-worktree daemon would refuse verification almost everywhere.
///
/// A running daemon that is too old is reported as
/// [`DaemonAvailability::Incompatible`] rather than folded into "absent",
/// because the two need different advice: one is started, the other upgraded.
pub(crate) fn locate(worktree: &Path) -> (DaemonAvailability, Option<DaemonEndpoint>) {
    let Ok(scope) = RuntimeScope::from_project_root(worktree, RuntimeTarget::Host) else {
        return (DaemonAvailability::Absent, None);
    };
    let gwt_home = gwt_core::paths::gwt_home();
    let exact_path = scope.endpoint_path(&gwt_home);
    let Ok(entries) = std::fs::read_dir(scope.daemon_dir(&gwt_home)) else {
        return (DaemonAvailability::Absent, None);
    };

    let mut best: Option<(bool, DaemonEndpoint)> = None;
    let mut outdated: Option<DaemonEndpoint> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|extension| extension.to_str()) != Some("json") {
            continue;
        }
        let Ok(payload) = std::fs::read(&path) else {
            continue;
        };
        let Ok(endpoint) = serde_json::from_slice::<DaemonEndpoint>(&payload) else {
            continue;
        };
        // Liveness is checked apart from the protocol version on purpose: a
        // live daemon of the wrong version is a different answer from no
        // daemon at all, and `is_usable` collapses the two.
        if endpoint.scope.repo_hash != scope.repo_hash
            || endpoint.scope.target != scope.target
            || endpoint.bind.trim().is_empty()
            || endpoint.auth_token.trim().is_empty()
            || !has_live_writer(&endpoint)
        {
            continue;
        }
        if endpoint.protocol_version < VERIFICATION_SPAWN_MIN_PROTOCOL_VERSION {
            outdated.get_or_insert(endpoint);
            continue;
        }
        let exact = path == exact_path;
        if exact {
            return (DaemonAvailability::Available, Some(endpoint));
        }
        best.get_or_insert((exact, endpoint));
    }

    match (best, outdated) {
        (Some((_, endpoint)), _) => (DaemonAvailability::Available, Some(endpoint)),
        (None, Some(endpoint)) => (
            DaemonAvailability::Incompatible {
                protocol_version: endpoint.protocol_version,
            },
            Some(endpoint),
        ),
        (None, None) => (DaemonAvailability::Absent, None),
    }
}

/// Whether the daemon that wrote this descriptor still runs.
///
/// A pid alone does not say so: after a crash or a restart the same number can
/// belong to an unrelated process. A process that started after the descriptor
/// was written cannot be its writer. Because a clock step looks the same, the
/// bind address has the last word.
fn has_live_writer(endpoint: &DaemonEndpoint) -> bool {
    const CLOCK_SLACK_MS: i64 = 5_000;
    if !endpoint.has_live_owner(crate::process::is_process_alive) {
        return false;
    }
    let started_later =
        crate::process::host_process_start_epoch_secs(endpoint.pid).is_some_and(|started| {
            i64::try_from(started).is_ok_and(|started| {
                started.saturating_mul(1_000)
                    > endpoint.updated_at_unix_ms.saturating_add(CLOCK_SLACK_MS)
            })
        });
    !started_later || super::transport::bind_is_served(endpoint.bind.trim())
}

/// Every live daemon in this project, by pid (Issue #4561).
///
/// A holder whose lease records `spawn_host: daemon` launched its commands
/// from one of these instead of from its own process tree, so this is where a
/// waiter has to look for the work the lease is protecting. Liveness is the
/// only filter: the protocol version decides whether a daemon can *accept* a
/// new workload, not whether it is already running one.
pub(crate) fn live_daemon_pids(worktree: &Path) -> Vec<u32> {
    let Ok(scope) = RuntimeScope::from_project_root(worktree, RuntimeTarget::Host) else {
        return Vec::new();
    };
    live_daemon_pids_in(&scope)
}

/// Every live daemon of the project a verification lease target belongs to
/// (Issue #4633).
///
/// The lease is host-wide, so its holder may belong to another project than
/// the caller's worktree. The target's first segment is the holder's project
/// scope hash — the same hash that names the daemon directory — so the
/// holder's own daemons are found from the lease itself. `None` when the
/// target does not carry a project scope.
pub(crate) fn live_daemon_pids_for_lease_target(target: &str) -> Option<Vec<u32>> {
    let (repo_hash, _) = target.split_once("--verification--")?;
    let scope = RuntimeScope::new(
        repo_hash,
        "lease-target",
        std::path::PathBuf::new(),
        RuntimeTarget::Host,
    )
    .ok()?;
    Some(live_daemon_pids_in(&scope))
}

fn live_daemon_pids_in(scope: &RuntimeScope) -> Vec<u32> {
    let gwt_home = gwt_core::paths::gwt_home();
    let Ok(entries) = std::fs::read_dir(scope.daemon_dir(&gwt_home)) else {
        return Vec::new();
    };
    let mut pids = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|extension| extension.to_str()) != Some("json") {
            continue;
        }
        let Ok(payload) = std::fs::read(&path) else {
            continue;
        };
        let Ok(endpoint) = serde_json::from_slice::<DaemonEndpoint>(&payload) else {
            continue;
        };
        if endpoint.scope.repo_hash != scope.repo_hash
            || endpoint.scope.target != scope.target
            || !has_live_writer(&endpoint)
            || pids.contains(&endpoint.pid)
        {
            continue;
        }
        pids.push(endpoint.pid);
    }
    pids
}

/// Cancellation closes only this command's connection leash.
pub(crate) fn run_cancellable<G>(
    endpoint: &DaemonEndpoint,
    request: &VerificationSpawnRequest,
    on_started: impl FnOnce(u32) -> G,
    timeout: Option<std::time::Duration>,
    check_cancelled: Option<&(dyn Fn() -> Result<bool, String> + Sync)>,
) -> Result<DelegatedRun, DelegatedRunError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| DelegatedRunError::Failed(format!("tokio runtime build failed: {err}")))?;
    runtime.block_on(run_async_cancellable(
        endpoint,
        request,
        on_started,
        timeout,
        check_cancelled,
    ))
}

#[cfg(test)]
async fn run_async<G>(
    endpoint: &DaemonEndpoint,
    request: &VerificationSpawnRequest,
    on_started: impl FnOnce(u32) -> G,
    timeout: Option<std::time::Duration>,
) -> Result<DelegatedRun, DelegatedRunError> {
    run_async_cancellable(endpoint, request, on_started, timeout, None).await
}

async fn run_async_cancellable<G>(
    endpoint: &DaemonEndpoint,
    request: &VerificationSpawnRequest,
    on_started: impl FnOnce(u32) -> G,
    timeout: Option<std::time::Duration>,
    check_cancelled: Option<&(dyn Fn() -> Result<bool, String> + Sync)>,
) -> Result<DelegatedRun, DelegatedRunError> {
    let mut detector =
        crate::cli::verification_record::interactive_process::InteractiveProcessDetector::default();
    run_async_cancellable_with_detector(
        endpoint,
        request,
        on_started,
        timeout,
        check_cancelled,
        &mut |pid| detector.detect(pid),
    )
    .await
}

async fn run_async_cancellable_with_detector<G>(
    endpoint: &DaemonEndpoint,
    request: &VerificationSpawnRequest,
    on_started: impl FnOnce(u32) -> G,
    timeout: Option<std::time::Duration>,
    check_cancelled: Option<&(dyn Fn() -> Result<bool, String> + Sync)>,
    detect: &mut (impl FnMut(u32) -> Option<String> + Send),
) -> Result<DelegatedRun, DelegatedRunError> {
    if let Some(check_cancelled) = check_cancelled {
        if check_cancelled().map_err(DelegatedRunError::Failed)? {
            return Err(DelegatedRunError::Cancelled);
        }
    }
    let completion = async {
        let mut start_acknowledged = false;
        let execution = async {
            let mut client = DaemonClient::connect(endpoint)
                .await
                .map_err(DelegatedRunError::Failed)?;
            client
                .send_frame(&ClientFrame::SpawnVerification(request.clone()))
                .await
                .map_err(DelegatedRunError::Failed)?;

            let accepted = match client
                .read_frame::<DaemonFrame>()
                .await
                .map_err(DelegatedRunError::Failed)?
            {
                DaemonFrame::VerificationAccepted(accepted) => accepted,
                DaemonFrame::Error { message } => {
                    return Err(DelegatedRunError::Failed(format!(
                        "daemon refused the verification spawn: {message}"
                    )))
                }
                other => {
                    return Err(DelegatedRunError::Failed(format!(
                        "expected VerificationAccepted, got: {other:?}"
                    )))
                }
            };
            start_acknowledged = true;
            // Keep the caller's command scope alive until completion or error.
            // The PID is already part of the existing protocol response.
            let _command_scope = on_started(accepted.pid);
            let command_pid = accepted.pid;
            let frames = async {
                loop {
                    match client.read_frame::<DaemonFrame>().await? {
                        DaemonFrame::VerificationFinished(finished) => {
                            return Ok(DelegatedRun {
                                exit_code: finished.exit_code,
                                signal: finished.signal,
                                accepted,
                                reclaimed_survivors: finished.reclaimed_survivors,
                            })
                        }
                        DaemonFrame::Error { message } => {
                            return Err(format!("daemon reported a spawn failure: {message}"))
                        }
                        // Unrelated control frames do not end this run.
                        _ => continue,
                    }
                }
            };
            // read_frame uses read_line: keep the same future alive between
            // probes so an interval tick cannot discard a partial JSON frame.
            tokio::pin!(frames);
            let mut probe = tokio::time::interval(std::time::Duration::from_millis(100));
            probe.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    biased;
                    // Completion must win if a host-wide process snapshot
                    // takes longer than the interval on a saturated host.
                    result = &mut frames => return result.map_err(DelegatedRunError::Failed),
                    _ = probe.tick() => {
                        if let Some(diagnostic) = detect(command_pid) {
                            // Dropping this client invokes the daemon's
                            // existing connection-owned reclamation handle.
                            return Err(DelegatedRunError::InteractiveAuthentication(diagnostic));
                        }
                    }
                }
            }
        };
        match timeout {
            // The whole exchange is bounded, including connect and Accepted.
            // Expiry drops the client and reclaims only its owned workload.
            Some(timeout) => tokio::time::timeout(timeout, execution)
                .await
                .map_err(|_| {
                    if start_acknowledged {
                        DelegatedRunError::TimedOut(timeout)
                    } else {
                        DelegatedRunError::Failed(format!(
                            "daemon verification exchange timed out after {timeout:?} before \
                             command start was acknowledged; inspect the daemon connection and health"
                        ))
                    }
                })?,
            None => execution.await,
        }
    };
    match check_cancelled {
        Some(check_cancelled) => {
            let cancellation = async {
                loop {
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    if check_cancelled().map_err(DelegatedRunError::Failed)? {
                        return Err(DelegatedRunError::Cancelled);
                    }
                }
            };
            // Dropping completion drops the active client. The daemon's
            // connection-owned VerificationReclaim leaves other runs alone.
            tokio::select! {
                biased;
                result = cancellation => result,
                result = completion => result,
            }
        }
        None => completion.await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_core::verification_priority::LauncherPriority;

    fn scratch() -> tempfile::TempDir {
        gwt_core::test_support::socket_tempdir().expect("temp dir")
    }

    fn fixture_endpoint(root: &Path) -> DaemonEndpoint {
        DaemonEndpoint::new(
            RuntimeScope::from_project_root(root, RuntimeTarget::Host).unwrap(),
            std::process::id(),
            root.join("daemon.sock").to_string_lossy().into_owned(),
            "token".into(),
            "fixture".into(),
        )
    }

    fn held_command(root: &Path, name: &str) -> VerificationSpawnRequest {
        VerificationSpawnRequest {
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                format!(
                    "sleep 120 & echo $! > {name}-grandchild.pid; \
                     echo partial-stdout; echo partial-stderr >&2; touch {name}-ready; \
                     while [ ! -f {name}-release ]; do sleep 0.1; done; \
                     kill $(cat {name}-grandchild.pid); wait; exit 0"
                ),
            ],
            cwd: root.into(),
            env: std::env::vars().collect(),
            stdout_path: root.join(format!("{name}-stdout")),
            stderr_path: root.join(format!("{name}-stderr")),
        }
    }

    #[tokio::test]
    async fn cancellation_before_connect_returns_cancelled() {
        let directory = scratch();
        let root = directory.path();
        let result = run_async_cancellable(
            &fixture_endpoint(root),
            &held_command(root, "cancelled"),
            |_| panic!("a cancelled run must not start a command"),
            None,
            Some(&|| Ok(true)),
        )
        .await;
        assert!(matches!(result, Err(DelegatedRunError::Cancelled)));
    }

    #[tokio::test]
    async fn cancellation_check_error_fails_closed_before_connect() {
        let directory = scratch();
        let root = directory.path();
        let result = run_async_cancellable(
            &fixture_endpoint(root),
            &held_command(root, "failed"),
            |_| panic!("a failed cancellation check must not start a command"),
            None,
            Some(&|| Err("cancellation state unreadable".into())),
        )
        .await;
        assert!(matches!(result, Err(DelegatedRunError::Failed(message))
            if message == "cancellation state unreadable"));
    }

    #[tokio::test]
    async fn timeout_before_start_acknowledgement_is_transport_failure() {
        use gwt_core::daemon::IpcHandshakeResponse;
        use std::time::Duration;
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

        // Both handshake and spawn acceptance are transport work, not a
        // running command. Observe the blocked exchange before expiring it.
        for complete_handshake in [false, true] {
            let directory = scratch();
            let endpoint = fixture_endpoint(directory.path());
            let mut listener = super::super::transport::IpcListener::bind(
                gwt_core::test_support::checked_socket_path(Path::new(&endpoint.bind)),
            )
            .unwrap();
            let response = IpcHandshakeResponse {
                protocol_version: endpoint.protocol_version,
                daemon_version: "fixture".into(),
                accepted: true,
                rejection_reason: None,
            };
            let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
            let server = tokio::spawn(async move {
                let mut stream = BufReader::new(listener.accept().await.unwrap());
                let mut line = String::new();
                stream.read_line(&mut line).await.unwrap();
                if complete_handshake {
                    let payload = format!("{}\n", serde_json::to_string(&response).unwrap());
                    stream
                        .get_mut()
                        .write_all(payload.as_bytes())
                        .await
                        .unwrap();
                    line.clear();
                    stream.read_line(&mut line).await.unwrap();
                    assert!(matches!(
                        serde_json::from_str::<ClientFrame>(&line).unwrap(),
                        ClientFrame::SpawnVerification(_)
                    ));
                }
                ready_tx.send(()).unwrap();
                assert_eq!(stream.read(&mut [0]).await.unwrap(), 0);
            });
            let request = held_command(directory.path(), "never-started");
            let runner = tokio::spawn(async move {
                run_async(
                    &endpoint,
                    &request,
                    |_| panic!("the daemon never acknowledged command start"),
                    Some(Duration::from_secs(60)),
                )
                .await
            });
            tokio::time::timeout(Duration::from_secs(30), ready_rx)
                .await
                .expect("fixture received the exchange")
                .unwrap();
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(60)).await;
            let result = runner.await.unwrap();
            tokio::time::resume();
            server.await.unwrap();
            assert!(
                matches!(result, Err(DelegatedRunError::Failed(message))
                if message.contains("timed out") && message.contains("acknowledged")
                    && message.contains("60")),
                "start acknowledgement timeout must be a transport failure"
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn interactive_authentication_disconnects_only_its_delegated_tree() {
        use std::time::Duration;

        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let directory = scratch();
        let root = directory.path();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root);
        let endpoint = fixture_endpoint(root);
        let server = super::super::server::spawn_server(
            endpoint.clone(),
            root.join("daemon.sock"),
            root.join("endpoint.json"),
            super::super::broadcast::BroadcastHub::new(),
        )
        .unwrap();
        let mut unrelated = DaemonClient::connect(&endpoint).await.unwrap();
        unrelated
            .send_frame(&ClientFrame::SpawnVerification(held_command(
                root,
                "unrelated-auth",
            )))
            .await
            .unwrap();
        let unrelated_pid = match unrelated.read_frame::<DaemonFrame>().await.unwrap() {
            DaemonFrame::VerificationAccepted(accepted) => accepted.pid,
            other => panic!("expected unrelated command acceptance, got {other:?}"),
        };
        let mut child_pid = None;
        let result = run_async_cancellable_with_detector(
            &endpoint,
            &held_command(root, "authentication"),
            |pid| child_pid = Some(pid),
            Some(Duration::from_secs(30)),
            None,
            &mut |_| {
                root.join("authentication-ready")
                    .exists()
                    .then(|| "interactive authentication fixture".to_string())
            },
        )
        .await;
        let grandchild_pid = std::fs::read_to_string(root.join("authentication-grandchild.pid"))
            .unwrap()
            .trim()
            .parse::<u32>()
            .unwrap();
        let child_pid = child_pid.unwrap();
        // test-hygiene: allow-wall-clock-deadline OS process reclamation has no completion event available to this fixture.
        let safety = std::time::Instant::now() + Duration::from_secs(30);
        while (crate::process::is_process_alive(child_pid)
            || crate::process::is_process_alive(grandchild_pid))
            // test-hygiene: allow-wall-clock-deadline Observe actual process death rather than assert a scheduling budget.
            && std::time::Instant::now() < safety
        {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let unrelated_survived = crate::process::is_process_alive(unrelated_pid);
        std::fs::write(root.join("unrelated-auth-release"), "release").unwrap();
        let unrelated_result = unrelated.read_frame::<DaemonFrame>().await.unwrap();
        server.shutdown().await;
        assert!(
            matches!(result, Err(DelegatedRunError::InteractiveAuthentication(message))
            if message == "interactive authentication fixture")
        );
        assert!(!crate::process::is_process_alive(child_pid));
        assert!(!crate::process::is_process_alive(grandchild_pid));
        assert!(
            unrelated_survived,
            "only the owned command tree may be reclaimed"
        );
        assert!(
            matches!(unrelated_result, DaemonFrame::VerificationFinished(finished)
            if finished.exit_code == 0)
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancellation_disconnects_only_its_delegated_tree() {
        use std::{
            sync::{
                atomic::{AtomicBool, Ordering},
                Arc,
            },
            time::Duration,
        };

        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let directory = scratch();
        let root = directory.path();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root);
        let endpoint = fixture_endpoint(root);
        let server = super::super::server::spawn_server(
            endpoint.clone(),
            root.join("daemon.sock"),
            root.join("endpoint.json"),
            super::super::broadcast::BroadcastHub::new(),
        )
        .unwrap();
        let request = held_command(root, "cancelled");
        let cancel = Arc::new(AtomicBool::new(false));
        let runner_cancel = Arc::clone(&cancel);
        let runner_endpoint = endpoint.clone();
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let mut runner = tokio::spawn(async move {
            run_async_cancellable(
                &runner_endpoint,
                &request,
                |pid| {
                    let _ = started_tx.send(pid);
                },
                None,
                Some(&|| Ok(runner_cancel.load(Ordering::SeqCst))),
            )
            .await
        });
        let child_pid = started_rx.await.unwrap();
        let mut unrelated = DaemonClient::connect(&endpoint).await.unwrap();
        unrelated
            .send_frame(&ClientFrame::SpawnVerification(held_command(
                root,
                "unrelated",
            )))
            .await
            .unwrap();
        let unrelated_pid = match unrelated.read_frame::<DaemonFrame>().await.unwrap() {
            DaemonFrame::VerificationAccepted(accepted) => accepted.pid,
            other => panic!("expected unrelated command acceptance, got {other:?}"),
        };
        let safety = std::time::Instant::now() + Duration::from_secs(30);
        while !root.join("cancelled-ready").exists() || !root.join("unrelated-ready").exists() {
            assert!(std::time::Instant::now() < safety, "fixtures did not start");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let grandchild_pid = std::fs::read_to_string(root.join("cancelled-grandchild.pid"))
            .unwrap()
            .trim()
            .parse::<u32>()
            .unwrap();
        cancel.store(true, Ordering::SeqCst);
        // Both commands are held by their release files. This deadline is
        // only a fixture safety guard, not a command or lease timeout.
        let outcome = tokio::time::timeout(Duration::from_secs(30), &mut runner).await;
        if outcome.is_err() {
            std::fs::write(root.join("cancelled-release"), "release").unwrap();
            let _ = runner.await;
        }
        let safety = std::time::Instant::now() + Duration::from_secs(30);
        while (crate::process::is_process_alive(child_pid)
            || crate::process::is_process_alive(grandchild_pid))
            && std::time::Instant::now() < safety
        {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let unrelated_survived = crate::process::is_process_alive(unrelated_pid);
        std::fs::write(root.join("unrelated-release"), "release").unwrap();
        let unrelated_result = unrelated.read_frame::<DaemonFrame>().await.unwrap();
        server.shutdown().await;
        let cancelled = outcome
            .ok()
            .and_then(Result::ok)
            .is_some_and(|result| matches!(result, Err(DelegatedRunError::Cancelled)));
        assert!(cancelled, "the delegated exchange ignored cancellation");
        assert!(!crate::process::is_process_alive(child_pid));
        assert!(!crate::process::is_process_alive(grandchild_pid));
        assert!(
            unrelated_survived,
            "cancellation killed another connection's command"
        );
        assert!(
            matches!(unrelated_result, DaemonFrame::VerificationFinished(finished)
            if finished.exit_code == 0)
        );
        assert!(std::fs::read_to_string(root.join("cancelled-stdout"))
            .unwrap()
            .contains("partial-stdout"));
        assert!(std::fs::read_to_string(root.join("cancelled-stderr"))
            .unwrap()
            .contains("partial-stderr"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn short_command_timeout_disconnects_and_reclaims_the_delegated_tree() {
        use std::time::Duration;

        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let directory = scratch();
        let root = directory.path();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root);
        let socket = root.join("daemon.sock");
        let scope = RuntimeScope::from_project_root(root, RuntimeTarget::Host).unwrap();
        let endpoint = DaemonEndpoint::new(
            scope,
            std::process::id(),
            socket.to_string_lossy().into_owned(),
            "token".into(),
            "fixture".into(),
        );
        let server = super::super::server::spawn_server(
            endpoint.clone(),
            socket,
            root.join("endpoint.json"),
            super::super::broadcast::BroadcastHub::new(),
        )
        .unwrap();
        let request = VerificationSpawnRequest {
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                "sleep 120 & echo $! > grandchild.pid; echo partial-stdout; \
                 echo partial-stderr >&2; touch ready; \
                 while [ ! -f release ]; do sleep 0.1; done; \
                 kill $(cat grandchild.pid); wait; exit 0"
                    .into(),
            ],
            cwd: root.into(),
            env: std::env::vars().collect(),
            stdout_path: root.join("stdout"),
            stderr_path: root.join("stderr"),
        };
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let mut runner = tokio::spawn(async move {
            run_async(
                &endpoint,
                &request,
                |pid| {
                    let _ = started_tx.send(pid);
                },
                Some(Duration::from_secs(60)),
            )
            .await
        });
        let child_pid = started_rx.await.unwrap();
        let safety = std::time::Instant::now() + Duration::from_secs(30);
        while !root.join("ready").exists() {
            assert!(std::time::Instant::now() < safety, "fixture did not start");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let grandchild_pid = std::fs::read_to_string(root.join("grandchild.pid"))
            .unwrap()
            .trim()
            .parse::<u32>()
            .unwrap();
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(60)).await;
        let outcome = tokio::time::timeout(Duration::from_secs(1), &mut runner);
        tokio::time::advance(Duration::from_secs(1)).await;
        let outcome = outcome.await;
        tokio::time::resume();
        // Release the old unbounded runner before making the RED assertion.
        if outcome.is_err() {
            std::fs::write(root.join("release"), "release").unwrap();
            let _ = runner.await;
        }
        let safety = std::time::Instant::now() + Duration::from_secs(30);
        while (crate::process::is_process_alive(child_pid)
            || crate::process::is_process_alive(grandchild_pid))
            && std::time::Instant::now() < safety
        {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        server.shutdown().await;
        let timed_out = outcome.ok().and_then(Result::ok).is_some_and(|result| {
            matches!(result,
                Err(DelegatedRunError::TimedOut(timeout)) if timeout == Duration::from_secs(60))
        });
        assert!(
            timed_out,
            "the daemon execution deadline was never enforced"
        );
        assert!(!crate::process::is_process_alive(child_pid));
        assert!(!crate::process::is_process_alive(grandchild_pid));
        assert!(std::fs::read_to_string(root.join("stdout"))
            .unwrap()
            .contains("partial-stdout"));
        assert!(std::fs::read_to_string(root.join("stderr"))
            .unwrap()
            .contains("partial-stderr"));
    }

    /// Hold the env lock with `GWT_VERIFY_SPAWN_HOST` cleared.
    ///
    /// `resolve_with` consults that variable before anything else, so a test
    /// asserting what gwt *chooses* is otherwise decided by whoever launched
    /// the test binary. That is not hypothetical: an agent worktree cannot run
    /// `verify.run` on a host without a current daemon unless it declares
    /// `inherit`, and under that declaration the refusal test below inverts —
    /// it was observed failing for exactly this reason. The placement tests
    /// have to pin the variable rather than inherit it.
    fn without_declared_spawn_host() -> (
        gwt_core::test_support::EnvLockGuard,
        gwt_core::test_support::ScopedEnvOverride,
    ) {
        let guard = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let cleared = gwt_core::test_support::ScopedEnvOverride::unset(SPAWN_HOST_ENV);
        (guard, cleared)
    }

    /// Issue #4473: missing infrastructure refuses before a workload can
    /// silently inherit the degraded launcher's priority.
    #[test]
    fn a_degraded_launcher_without_a_daemon_is_refused_with_recovery() {
        let _env = without_declared_spawn_host();
        let dir = scratch();
        let error = resolve_with(dir.path(), LauncherPriority { nice: Some(10) })
            .expect_err("a missing daemon cannot provide baseline priority");
        for expected in ["nice 10", "nice 0", "no gwt daemon", "GUI", "retry"] {
            assert!(error.contains(expected), "missing {expected}: {error}");
        }
    }

    /// The same launcher at baseline priority runs in place: there is nothing
    /// to escape, so requiring a daemon would break every plain terminal and
    /// CI invocation for no gain.
    #[test]
    fn a_baseline_launcher_runs_in_place_without_a_daemon() {
        let _env = without_declared_spawn_host();
        let dir = scratch();
        let (host, note) =
            resolve_with(dir.path(), LauncherPriority { nice: Some(0) }).expect("no escape needed");
        assert_eq!(host.label(), "inherit");
        assert!(note.starts_with("spawn-host: inherit"), "{note}");
    }

    /// AC-4 feeds the lease record from the same decision, so a waiter never
    /// sees a spawn host that disagrees with what the run actually did.
    #[test]
    fn the_lease_description_names_the_same_host_the_run_uses() {
        let _env = without_declared_spawn_host();
        let dir = scratch();
        let (label, _) = describe_for_lease(dir.path());
        let expected = resolve(dir.path()).map_or("refused", |(host, _)| host.label());
        assert_eq!(label, expected);
    }

    /// A worktree with no endpoint descriptor at all is `Absent`, not a
    /// crash — the ordinary case for a project whose GUI is not running.
    #[test]
    fn a_worktree_without_a_daemon_endpoint_reports_absent() {
        let dir = scratch();
        let (availability, endpoint) = locate(dir.path());
        assert_eq!(availability, DaemonAvailability::Absent);
        assert!(endpoint.is_none());
    }

    /// Measured on a live host before this was allowed: 455 agent worktrees
    /// shared 2 daemon endpoints, because one GUI owns one daemon for the
    /// project rather than one per checkout. Requiring the worktree's own
    /// endpoint would have refused verification in every agent worktree, so a
    /// daemon is a launcher for the project — the request carries its own
    /// working directory.
    #[test]
    fn a_sibling_worktrees_daemon_can_host_this_worktree() {
        let home = scratch();
        let project = scratch();
        let scope = RuntimeScope::from_project_root(project.path(), RuntimeTarget::Host)
            .expect("project scope");
        let mut sibling = scope.clone();
        sibling.worktree_hash = "a-different-checkout".to_string();
        let endpoint = DaemonEndpoint::new(
            sibling.clone(),
            std::process::id(),
            "/tmp/sibling.sock".to_string(),
            "token".to_string(),
            "9.99.0".to_string(),
        );
        let gwt_home = home.path().join(".gwt");
        std::fs::create_dir_all(sibling.daemon_dir(&gwt_home)).expect("daemon dir");
        std::fs::write(
            sibling.endpoint_path(&gwt_home),
            serde_json::to_vec(&endpoint).expect("serialize endpoint"),
        )
        .expect("write sibling endpoint");

        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let (availability, found) = locate(project.path());
        assert_eq!(availability, DaemonAvailability::Available);
        assert_eq!(
            found.expect("sibling endpoint").scope.worktree_hash,
            "a-different-checkout"
        );
    }

    /// After a crash the number of the daemon can belong to another process.
    #[test]
    fn a_process_that_started_after_the_descriptor_is_not_its_daemon() {
        let root = scratch();
        let mut endpoint = fixture_endpoint(root.path());
        let written = u64::try_from(endpoint.updated_at_unix_ms).unwrap() / 1_000;
        assert!(has_live_writer(&endpoint));

        let _later =
            crate::process::test_clock::ProcessClock::new(endpoint.pid, 100, written + 3_600);
        endpoint.bind = root
            .path()
            .join("nobody.sock")
            .to_string_lossy()
            .into_owned();
        assert!(!has_live_writer(&endpoint));

        // A clock step looks the same, so an address that answers decides.
        #[cfg(unix)]
        {
            let socket = root.path().join("served.sock");
            let _served = std::os::unix::net::UnixListener::bind(
                gwt_core::test_support::checked_socket_path(&socket),
            )
            .unwrap();
            endpoint.bind = socket.to_string_lossy().into_owned();
            assert!(has_live_writer(&endpoint));
        }
    }
}
