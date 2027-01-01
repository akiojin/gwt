use super::*;
use gwt_core::timestamp::UtcTimestamp;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Event-loop-owned admission for every apply route. Successful commits stay
/// latched until process exit; failures release admission for a later retry.
#[derive(Default)]
pub enum UpdateApplyAdmission {
    #[default]
    Idle,
    Resolving,
    Committing,
}

impl UpdateApplyAdmission {
    pub fn accepts_discovery(&self) -> bool {
        !matches!(self, Self::Committing)
    }

    pub fn begin_resolution(&mut self) -> bool {
        if !matches!(self, Self::Idle) {
            return false;
        }
        *self = Self::Resolving;
        true
    }

    pub fn begin_commit(&mut self) -> bool {
        if !matches!(self, Self::Resolving) {
            return false;
        }
        *self = Self::Committing;
        true
    }

    pub fn failed(&mut self) {
        *self = Self::Idle;
    }
}

/// Initial delay after GUI launch before the first update check (FR-001 / FR-035).
pub const STARTUP_INITIAL_DELAY: Duration = Duration::from_millis(3000);

/// FR-002: gap between fast retries on the very first startup check.
const STARTUP_RETRY_GAP: Duration = Duration::from_millis(3000);

/// FR-002: number of fast retries on the very first startup check before the
/// 5min steady-state poll loop takes over.
const STARTUP_RETRY_ATTEMPTS: u32 = 3;

/// Steady-state polling intervals used by the exponential backoff in
/// [`PollState`] (FR-037). Index 0 is the success-path interval; subsequent
/// indices are reached after consecutive failures.
const POLL_INTERVAL_LADDER: &[Duration] = &[
    Duration::from_secs(5 * 60),  // 0 failures (or after success): 5 min
    Duration::from_secs(10 * 60), // 1 failure : 10 min
    Duration::from_secs(20 * 60), // 2 failures: 20 min
    Duration::from_secs(60 * 60), // 3+ failures: 60 min (cap)
];

/// State machine for the GUI auto-update polling loop (FR-035 / FR-036 / FR-037).
///
/// Tracks the last broadcasted `latest` version (so the same release is not
/// re-broadcasted) and the consecutive failure count (so retries back off).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PollState {
    failure_count: usize,
    last_seen: Option<String>,
    retry_at: Option<UtcTimestamp>,
}

impl PollState {
    /// Current sleep interval before the next poll attempt.
    pub fn current_interval(&self) -> Duration {
        self.interval_at(UtcTimestamp::now())
    }

    fn interval_at(&self, now: UtcTimestamp) -> Duration {
        if let Some(deadline) = self.retry_at {
            return Duration::try_from(deadline - now).unwrap_or_default();
        }
        let idx = self.failure_count.min(POLL_INTERVAL_LADDER.len() - 1);
        POLL_INTERVAL_LADDER[idx]
    }

    /// Latest version that was last broadcasted (test introspection).
    #[cfg(test)]
    pub fn last_seen(&self) -> Option<&str> {
        self.last_seen.as_deref()
    }

    /// Successful poll that returned `UpToDate` (or `Available` without an
    /// applicable asset). Resets the backoff to the base interval and returns
    /// the next sleep duration.
    pub fn on_success_uptodate(&mut self) -> Duration {
        self.failure_count = 0;
        self.retry_at = None;
        self.current_interval()
    }

    /// Successful poll that returned `Available` with an applicable asset.
    /// Returns `(should_broadcast, next_interval)`. `should_broadcast` is
    /// `true` only when `latest` differs from the last broadcasted version,
    /// implementing FR-036's duplicate suppression.
    pub fn on_success_available(&mut self, latest: &str) -> (bool, Duration) {
        let should_broadcast = self.last_seen.as_deref() != Some(latest);
        if should_broadcast {
            self.last_seen = Some(latest.to_string());
        }
        self.failure_count = 0;
        self.retry_at = None;
        (should_broadcast, self.current_interval())
    }

    /// Failed poll (network error, transient API failure). Advances the
    /// backoff one step (capped at 60 min) and returns the next sleep duration.
    pub fn on_failure(&mut self) -> Duration {
        self.failure_count = self.failure_count.saturating_add(1);
        self.retry_at = None;
        self.current_interval()
    }

    fn on_rate_limit(&mut self, retry_at: UtcTimestamp) -> Duration {
        self.failure_count = self.failure_count.saturating_add(1);
        self.retry_at = Some(retry_at);
        self.current_interval()
    }
}

/// Backoff for one version whose automatic download failed. Discovery
/// publishes each version once, so nothing else starts that download again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutomaticDownloadRetry {
    version: String,
    failure_count: usize,
}

impl AutomaticDownloadRetry {
    /// Record a failed download. Another version starts from the first wait.
    pub fn after_failure(previous: Option<&Self>, version: &str) -> Self {
        let failures = previous
            .filter(|retry| retry.version == version)
            .map_or(0, |retry| retry.failure_count);
        Self {
            version: version.to_string(),
            failure_count: failures.saturating_add(1),
        }
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    /// Wait before the next attempt, capped like the update check.
    pub fn wait(&self) -> Duration {
        let idx = self.failure_count.saturating_sub(1);
        POLL_INTERVAL_LADDER[idx.min(POLL_INTERVAL_LADDER.len() - 1)]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupUpdateAction {
    Publish,
    Stop,
    Retry,
    RetryAt(UtcTimestamp),
}

pub fn classify_startup_update_state(state: &gwt_core::update::UpdateState) -> StartupUpdateAction {
    match state {
        gwt_core::update::UpdateState::Available {
            asset_url: Some(_), ..
        } => StartupUpdateAction::Publish,
        gwt_core::update::UpdateState::Available {
            asset_url: None, ..
        }
        | gwt_core::update::UpdateState::UpToDate { .. } => StartupUpdateAction::Stop,
        gwt_core::update::UpdateState::Failed {
            retry_at: Some(deadline),
            ..
        } => StartupUpdateAction::RetryAt(*deadline),
        gwt_core::update::UpdateState::Failed { .. } => StartupUpdateAction::Retry,
    }
}

pub fn spawn_startup_update_check(
    runtime: &Runtime,
    _clients: ClientHub,
    update_proxy: AppEventProxy,
) {
    if gwt_core::update::is_ci() {
        gwt_core::update::log_update_event("poll_skipped", &[("reason", "ci")]);
        return;
    }
    log_poll_schedule("poll_started", &[], STARTUP_INITIAL_DELAY);
    runtime.spawn(async move {
        tokio::time::sleep(STARTUP_INITIAL_DELAY).await;
        let current_exe = std::env::current_exe().ok();
        let mut state = PollState::default();

        // FR-002: the first startup check uses up to 3 fast retries (3s gap)
        // so transient boot-time network failures still surface a toast in
        // under 10 seconds. Once any outcome lands (or all retries are
        // exhausted), the 5min steady-state poll loop (FR-035 / FR-037) takes
        // over and exponential backoff governs further failures.
        let mut initial_resolved = false;
        for attempt in 0..STARTUP_RETRY_ATTEMPTS {
            if attempt > 0 {
                tokio::time::sleep(STARTUP_RETRY_GAP).await;
            }
            gwt_core::update::log_update_event(
                "check_started",
                &[
                    ("source", "startup"),
                    ("attempt", &(attempt + 1).to_string()),
                ],
            );
            let exe = current_exe.clone();
            let join = tokio::task::spawn_blocking(move || {
                gwt_core::update::UpdateManager::new().check_for_executable(true, exe.as_deref())
            })
            .await;
            let update_state = match join {
                Ok(state) => state,
                Err(error) => gwt_core::update::UpdateState::Failed {
                    message: format!("update check worker failed: {error}"),
                    failed_at: UtcTimestamp::now(),
                    retry_at: None,
                },
            };
            match classify_startup_update_state(&update_state) {
                StartupUpdateAction::Retry => {
                    let next = if attempt + 1 < STARTUP_RETRY_ATTEMPTS {
                        STARTUP_RETRY_GAP
                    } else {
                        POLL_INTERVAL_LADDER[1]
                    };
                    log_poll_outcome(&update_state, "startup_retry", next);
                    continue;
                }
                _ => {
                    handle_poll_outcome(&mut state, update_state, &update_proxy);
                    initial_resolved = true;
                    break;
                }
            }
        }
        if !initial_resolved {
            // All initial retries failed: enter the loop with a single
            // failure recorded so the next attempt is 10 minutes away.
            state.on_failure();
        }

        loop {
            tokio::time::sleep(state.current_interval()).await;
            gwt_core::update::log_update_event("check_started", &[("source", "periodic")]);
            let exe = current_exe.clone();
            let outcome = tokio::task::spawn_blocking(move || {
                gwt_core::update::UpdateManager::new().check_for_executable(true, exe.as_deref())
            })
            .await;
            match outcome {
                Ok(update_state) => {
                    handle_poll_outcome(&mut state, update_state, &update_proxy);
                }
                Err(error) => {
                    let next = state.on_failure();
                    log_poll_outcome(
                        &gwt_core::update::UpdateState::Failed {
                            message: format!("update check worker failed: {error}"),
                            failed_at: UtcTimestamp::now(),
                            retry_at: None,
                        },
                        "retry",
                        next,
                    );
                }
            }
        }
    });
}

fn handle_poll_outcome(
    state: &mut PollState,
    outcome: gwt_core::update::UpdateState,
    update_proxy: &AppEventProxy,
) -> Duration {
    let (next, decision) = match classify_startup_update_state(&outcome) {
        StartupUpdateAction::Publish => {
            let latest = match &outcome {
                gwt_core::update::UpdateState::Available { latest, .. } => latest.clone(),
                _ => return state.on_success_uptodate(),
            };
            let (should_publish, next) = state.on_success_available(&latest);
            let decision = if !should_publish {
                "duplicate"
            } else if pending_manifest_covers(&latest) {
                "already_staged"
            } else if update_proxy
                .send_event(UserEvent::UpdateAvailable(outcome.clone()))
                .is_ok()
            {
                "published"
            } else {
                "event_loop_closed"
            };
            (next, decision)
        }
        StartupUpdateAction::Stop => (state.on_success_uptodate(), "no_applicable_update"),
        StartupUpdateAction::Retry => (state.on_failure(), "retry"),
        StartupUpdateAction::RetryAt(deadline) => {
            (state.on_rate_limit(deadline), "rate_limit_retry")
        }
    };
    log_poll_outcome(&outcome, decision, next);
    next
}

fn log_poll_schedule(stage: &str, fields: &[(&str, &str)], next: Duration) {
    let next_check_at =
        (UtcTimestamp::now() + time::Duration::seconds(next.as_secs() as i64)).to_rfc3339();
    let seconds = next.as_secs().to_string();
    let mut fields = fields.to_vec();
    fields.extend([
        ("next_check_in_secs", seconds.as_str()),
        ("next_check_at", next_check_at.as_str()),
    ]);
    gwt_core::update::log_update_event(stage, &fields);
}

fn log_poll_outcome(outcome: &gwt_core::update::UpdateState, decision: &str, next: Duration) {
    let mut fields = vec![("decision", decision)];
    match outcome {
        gwt_core::update::UpdateState::Available {
            current,
            latest,
            asset_url,
            ..
        } => {
            fields.extend([
                ("result", "available"),
                ("current", current.as_str()),
                ("version", latest.as_str()),
                (
                    "applicable_asset",
                    if asset_url.is_some() { "true" } else { "false" },
                ),
            ]);
        }
        gwt_core::update::UpdateState::UpToDate { .. } => fields.push(("result", "up_to_date")),
        gwt_core::update::UpdateState::Failed { message, .. } => {
            fields.extend([("result", "failed"), ("error", message.as_str())]);
        }
    }
    log_poll_schedule("check_completed", &fields, next);
}

/// SPEC-2041 Phase 19 (T-134): suppress polling broadcasts for versions the
/// user has already deferred via `Later`. Without this guard the same release
/// would re-pop the CTA every 5 minutes even though the binary is already
/// staged in `~/.gwt/pending-update/`.
fn pending_manifest_covers(latest: &str) -> bool {
    gwt_core::update::load_pending_update_manifest()
        .map(|m| m.version == latest)
        .unwrap_or(false)
}

/// Invalidate a staged older release before announcing its replacement.
/// Same-version discovery (including Later) leaves the staged update intact.
pub fn discard_superseded_pending_update(latest: &str) -> Result<Option<String>, String> {
    let Some(manifest) = gwt_core::update::load_pending_update_manifest() else {
        return Ok(None);
    };
    if !gwt_core::update::pending_version_is_newer(latest, &manifest.version) {
        return Ok(None);
    }
    // The semver comparison above also validates the version before using it
    // as a directory name.
    remove_staged_release(&manifest.version)?;
    gwt_core::update::log_update_event(
        "pending_superseded",
        &[("version", &manifest.version), ("latest", latest)],
    );
    Ok(Some(manifest.version))
}

/// Drop the staged `version`, which the chosen releases no longer include.
pub fn discard_staged_update(version: &str) -> Result<(), String> {
    let staged = gwt_core::update::load_pending_update_manifest()
        .is_some_and(|manifest| manifest.version == version);
    // Only a version names a download tree, so nothing else is ever removed.
    if !staged || semver::Version::parse(version.trim().trim_start_matches('v')).is_err() {
        return Ok(());
    }
    remove_staged_release(version)?;
    gwt_core::update::log_update_event("pending_not_offered", &[("version", version)]);
    Ok(())
}

/// Remove only this release's managed download tree, then its manifest.
fn remove_staged_release(version: &str) -> Result<(), String> {
    let directory = gwt_core::paths::gwt_updates_dir()
        .join(format!("v{}", version.trim().trim_start_matches('v')));
    match std::fs::remove_dir_all(&directory) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("Failed to remove superseded update: {error}")),
    }
    gwt_core::update::clear_pending_update_manifest()
}

trait UpdateApplyOps {
    fn write_restart_args_file(
        &mut self,
        path: &Path,
        args: Vec<String>,
        allow_elevation: bool,
    ) -> Result<(), String>;
    fn make_helper_copy(&mut self, current_exe: &Path, latest: &str) -> Result<PathBuf, String>;
    fn spawn_internal_apply_update(
        &mut self,
        helper_exe: &Path,
        old_pid: u32,
        current_exe: &Path,
        payload: &Path,
        args_file: &Path,
    ) -> Result<(), String>;
    fn spawn_internal_run_installer(
        &mut self,
        helper_exe: &Path,
        old_pid: u32,
        current_exe: &Path,
        installer: &Path,
        kind: gwt_core::update::InstallerKind,
        args_file: &Path,
    ) -> Result<(), String>;
}

struct RealUpdateApplyOps {
    mgr: gwt_core::update::UpdateManager,
}

impl Default for RealUpdateApplyOps {
    fn default() -> Self {
        Self {
            mgr: gwt_core::update::UpdateManager::new(),
        }
    }
}

impl UpdateApplyOps for RealUpdateApplyOps {
    fn write_restart_args_file(
        &mut self,
        path: &Path,
        args: Vec<String>,
        allow_elevation: bool,
    ) -> Result<(), String> {
        self.mgr
            .write_restart_args_file_with_elevation(path, args, allow_elevation)
    }

    fn make_helper_copy(&mut self, current_exe: &Path, latest: &str) -> Result<PathBuf, String> {
        self.mgr.make_helper_copy(current_exe, latest)
    }

    fn spawn_internal_apply_update(
        &mut self,
        helper_exe: &Path,
        old_pid: u32,
        current_exe: &Path,
        payload: &Path,
        args_file: &Path,
    ) -> Result<(), String> {
        self.mgr
            .spawn_internal_apply_update(helper_exe, old_pid, current_exe, payload, args_file)
            .map(|_| ())
    }

    fn spawn_internal_run_installer(
        &mut self,
        helper_exe: &Path,
        old_pid: u32,
        current_exe: &Path,
        installer: &Path,
        kind: gwt_core::update::InstallerKind,
        args_file: &Path,
    ) -> Result<(), String> {
        self.mgr
            .spawn_internal_run_installer(
                helper_exe,
                old_pid,
                current_exe,
                installer,
                kind,
                args_file,
            )
            .map(|_| ())
    }
}

/// SPEC-2041 Phase 19 (T-130): a download that has been completed but not yet
/// committed via the helper subprocess. Constructed by
/// [`prepare_update_payload`] from a verified `UpdateState::Available`, then
/// persisted as a pending manifest for the graceful commit (Issue #4038). The
/// struct intentionally owns the on-disk path so the apply path does not have
/// to re-derive it from the asset URL.
#[derive(Debug, Clone)]
pub struct PreparedUpdate {
    pub latest: String,
    /// Source URL persisted with the pending update manifest.
    pub asset_url: String,
    pub payload: gwt_core::update::PreparedPayload,
}

impl PreparedUpdate {
    /// Filesystem path of the prepared payload (binary or installer).
    pub fn payload_path(&self) -> PathBuf {
        match &self.payload {
            gwt_core::update::PreparedPayload::PortableBinary { path }
            | gwt_core::update::PreparedPayload::Installer { path, .. } => path.clone(),
        }
    }
}

/// SPEC-2041 Phase 19 (FR-052/056): download and stage the update payload
/// without spawning the helper subprocess. The caller (typically the
/// `UserEvent::ApplyUpdateStart` worker thread in `main.rs`) broadcasts
/// [`crate::BackendEvent::UpdateReady`] when this returns `Ok`.
///
/// This is the explicit no-side-effects half of the apply: it never calls
/// `exit(0)`, never spawns the helper, and never mutates the running binary.
/// The commit half is [`stage_graceful_update_apply`] (Issue #4038).
///
/// Convenience wrapper that drops download-progress events. Kept on the
/// public API for future non-streaming callers (CLI, automated tests) so the
/// progress-aware variant does not have to be re-discovered.
pub fn prepare_update_payload(
    state: gwt_core::update::UpdateState,
) -> Result<PreparedUpdate, String> {
    prepare_update_payload_cancellable(state, &mut |_, _| {}, None)
}

/// SPEC-2041 Phase 19 (FR-054): like [`prepare_update_payload`] but routes
/// download chunk progress to `progress`. The closure must be cheap because
/// it fires once per chunk; callers that broadcast progress over
/// WebSocket should throttle inside the closure (e.g. by `Instant::elapsed`).
pub fn prepare_update_payload_cancellable(
    state: gwt_core::update::UpdateState,
    progress: &mut dyn FnMut(u64, Option<u64>),
    cancelled: Option<tokio::sync::watch::Receiver<bool>>,
) -> Result<PreparedUpdate, String> {
    let (latest, asset_url) = match state {
        gwt_core::update::UpdateState::Available {
            latest,
            asset_url: Some(asset_url),
            ..
        } => (latest, asset_url),
        gwt_core::update::UpdateState::Available { .. } => {
            return Err("No applicable update asset is available for this platform.".to_string());
        }
        gwt_core::update::UpdateState::UpToDate { .. } => {
            return Err("No pending update is available.".to_string());
        }
        gwt_core::update::UpdateState::Failed { message, .. } => {
            return Err(format!("Update check failed: {message}"));
        }
    };
    let mgr = gwt_core::update::UpdateManager::new();
    let payload = mgr
        .prepare_update_cancellable(&latest, &asset_url, progress, cancelled)
        .map_err(|err| format!("Failed to prepare update payload: {err}"))?;
    Ok(PreparedUpdate {
        latest,
        asset_url,
        payload,
    })
}

/// Issue #4038 (AC-1 / AC-2): download the payload for an already-detected
/// update state and persist the pending manifest without spawning the helper
/// or exiting. Used by the pre-manifest fallbacks (legacy toast click, or
/// `Restart now` before the download persisted) so every apply reaches the
/// graceful `ApplyUpdateGraceful` commit instead of a worker-thread `exit`.
pub fn prepare_and_persist_pending_update(
    state: gwt_core::update::UpdateState,
) -> Result<gwt_core::update::PendingUpdateManifest, String> {
    let prepared = prepare_update_payload(state)?;
    let manifest = gwt_core::update::PendingUpdateManifest {
        version: prepared.latest.clone(),
        asset_url: prepared.asset_url.clone(),
        payload: prepared.payload.clone(),
        downloaded_at: UtcTimestamp::now().to_rfc3339(),
        origin: gwt_core::update::PendingUpdateOrigin::ManualLater,
        auto_apply_deferred: false,
        target_exe: std::env::current_exe().ok(),
    };
    gwt_core::update::persist_pending_update_manifest(&manifest)?;
    Ok(manifest)
}

/// SPEC-2041 Phase 19 (T-130): commit an already-prepared update by writing
/// the restart-args file, optionally creating a helper copy on Windows, and
/// spawning the helper subprocess. Caller is responsible for `exit(0)` once
/// this returns `Ok` so the helper sees the parent close.
#[allow(clippy::too_many_arguments)]
fn apply_prepared_payload_with_ops(
    ops: &mut impl UpdateApplyOps,
    latest: &str,
    payload: gwt_core::update::PreparedPayload,
    current_exe: &Path,
    restart_args: Vec<String>,
    old_pid: u32,
    use_helper_copy: bool,
    allow_elevation: bool,
) -> Result<(), String> {
    let args_file = (match &payload {
        gwt_core::update::PreparedPayload::PortableBinary { path }
        | gwt_core::update::PreparedPayload::Installer { path, .. } => {
            path.parent().map(|dir| dir.join("restart-args.json"))
        }
    })
    .ok_or_else(|| "Failed to determine update restart args path.".to_string())?;
    ops.write_restart_args_file(&args_file, restart_args, allow_elevation)
        .map_err(|err| format!("Failed to write update restart args: {err}"))?;
    let helper_exe = if use_helper_copy {
        ops.make_helper_copy(current_exe, latest)
            .map_err(|err| format!("Failed to prepare update helper: {err}"))?
    } else {
        current_exe.to_path_buf()
    };
    match payload {
        gwt_core::update::PreparedPayload::PortableBinary { path } => ops
            .spawn_internal_apply_update(&helper_exe, old_pid, current_exe, &path, &args_file)
            .map_err(|err| format!("Failed to start update helper: {err}")),
        gwt_core::update::PreparedPayload::Installer { path, kind } => ops
            .spawn_internal_run_installer(
                &helper_exe,
                old_pid,
                current_exe,
                &path,
                kind,
                &args_file,
            )
            .map_err(|err| format!("Failed to start update installer: {err}")),
    }
}

/// SPEC-2041 Phase 19 (FR-059..062): explicit no-op named after the SPEC's
/// `commit_update_later_pending` so the post-click flow has the named seam
/// FR-064 prescribes even though persistence happens earlier (in
/// `UserEvent::ApplyUpdateStart`'s worker thread). Runs a sanity check that
/// the manifest the bootstrap path will rely on actually exists, returning
/// an error so callers can surface it via `update_apply_error`.
pub fn commit_update_later_pending() -> Result<(), String> {
    gwt_core::update::mark_pending_update_manual_later()
}

/// SPEC-2041 Phase 19 (FR-058/062) + Issue #4038 (AC-1): commit an
/// already-persisted manifest by spawning the helper subprocess and clearing
/// the manifest so a future launch does not re-apply the same payload. Never
/// exits: the graceful GUI route quits through `UserEvent::QuitApp` afterwards,
/// and only the bootstrap route ([`apply_pending_manifest_and_exit`]) exits.
fn commit_pending_manifest_with_ops(
    ops: &mut impl UpdateApplyOps,
    manifest: gwt_core::update::PendingUpdateManifest,
    current_exe: &Path,
    restart_args: Vec<String>,
    old_pid: u32,
    use_helper_copy: bool,
) -> Result<String, String> {
    let latest = manifest.version.clone();
    let automatic = manifest.origin == gwt_core::update::PendingUpdateOrigin::Automatic;
    let expected = gwt_core::update::load_pending_update_manifest()
        .filter(|current| {
            current.version == manifest.version && current.payload == manifest.payload
        })
        .unwrap_or_else(|| manifest.clone());
    apply_prepared_payload_with_ops(
        ops,
        &latest,
        manifest.payload,
        current_exe,
        restart_args,
        old_pid,
        use_helper_copy,
        !automatic,
    )?;
    // Keep a newer stage or defer published while this helper starts. The
    // helper has already been spawned so cleanup failures are not fatal.
    // An automatic helper cannot ask for elevation if permissions change
    // after this preflight. Retain its payload on failure; a successful
    // restart clears it through the ordinary stale-version bootstrap cleanup.
    if !automatic {
        let _ = gwt_core::update::clear_pending_update_manifest_if_unchanged_in(
            &gwt_core::update::pending_update_dir(),
            &expected,
        );
    }
    Ok(latest)
}

/// Issue #4038 (AC-1): the graceful apply commit. Order matters and is what
/// AC-7 asserts: (a) the resume marker is on disk before anything
/// irreversible happens, (b) the helper spawns exactly once, (c) the pending
/// manifest is cleared. A failed helper spawn rolls the marker back so the
/// next launch is not mistaken for the tail of an apply. The caller then
/// sends `UserEvent::QuitApp { reason: ApplyUpdate }`.
// Keep the helper-copy and defer-guard choices explicit at this test seam.
#[allow(clippy::too_many_arguments)]
fn stage_graceful_update_apply_with_ops<T>(
    ops: &mut impl UpdateApplyOps,
    manifest: gwt_core::update::PendingUpdateManifest,
    marker: &gwt_core::update::UpdateResumeMarker,
    current_exe: &Path,
    restart_args: Vec<String>,
    old_pid: u32,
    use_helper_copy: bool,
    respect_defer: bool,
    retire_daemons: impl FnOnce() -> Result<T, String>,
) -> Result<String, String> {
    {
        // Defer and apply-start publish under the same lock. Whichever wins
        // makes the other observe either the deferred flag or resume marker.
        let _lock = gwt_core::update::pending_update_manifest_lock(
            &gwt_core::update::pending_update_dir(),
        )?;
        if gwt_core::update::update_awaits_restart(UtcTimestamp::now()) {
            return Err(gwt_core::update::update_awaiting_os_restart().map_or_else(
                || "An update is already awaiting restart.".to_string(),
                |waiting| gwt_core::update::os_restart_notice(&waiting.to_version),
            ));
        }
        if respect_defer {
            let current = gwt_core::update::load_pending_update_manifest().ok_or_else(|| {
                "Pending update with a valid payload is no longer staged.".to_string()
            })?;
            if current.version != manifest.version || current.payload != manifest.payload {
                return Err(format!(
                    "Staged update changed before v{} could be applied.",
                    manifest.version
                ));
            }
            if current.auto_apply_deferred {
                return Err(format!(
                    "Automatic apply of v{} is deferred.",
                    manifest.version
                ));
            }
        }
        gwt_core::update::persist_update_resume_marker(marker)
            .map_err(|err| format!("Failed to write update resume marker: {err}"))?;
    }
    // This attempt is still staged until every old owner has exited. Keep
    // any acquired authority locks alive across the helper spawn.
    let _authority_leases = match retire_daemons() {
        Ok(leases) => leases,
        Err(error) => {
            return match gwt_core::update::clear_update_resume_marker() {
                Ok(()) => Err(error),
                Err(cleanup) => Err(format!(
                    "{error}; could not clear update resume marker: {cleanup}"
                )),
            };
        }
    };
    // Cleanup below acquires the manifest lock itself. The marker now rejects
    // a defer request, so the lock can be released before the helper starts.
    match commit_pending_manifest_with_ops(
        ops,
        manifest,
        current_exe,
        restart_args,
        old_pid,
        use_helper_copy,
    ) {
        Ok(version) => Ok(version),
        Err(err) => {
            // Permission/defer refusals return before this commit boundary.
            // A helper failure is an actual failed attempt, never a ready retry.
            let result = gwt_core::update::UpdateApplyResult {
                outcome: gwt_core::update::UpdateApplyOutcome::Failure,
                from_version: marker.from_version.clone(),
                to_version: marker.to_version.clone(),
                observed_version: marker.from_version.clone(),
                attempt: marker.attempt,
                recorded_at: UtcTimestamp::now().to_rfc3339(),
                message: Some(err.clone()),
                notify_on_gui_startup: false,
                target_exe: marker.target_exe.clone(),
            };
            if let Err(error) = gwt_core::update::persist_update_apply_result(&result) {
                gwt_core::update::log_update_event(
                    "fail",
                    &[("stage", "record_apply_result"), ("reason", &error)],
                );
            }
            if let Err(error) = gwt_core::update::discard_failed_pending_update(&marker.to_version)
            {
                gwt_core::update::log_update_event(
                    "fail",
                    &[("stage", "discard_failed_pending"), ("reason", &error)],
                );
            }
            let _ = gwt_core::update::clear_update_resume_marker();
            Err(err)
        }
    }
}

/// Issue #4038 (AC-1 / AC-2): production entry for the graceful apply commit.
/// Runs on the apply worker and returns the committed version so the GUI can quit with
/// `GuiShutdownReason::ApplyUpdate { version }`.
/// Scheduled drains respect operator defer, including manually requested
/// drains; only an explicit Restart now bypasses that guard.
pub fn stage_graceful_update_apply<T>(
    mut manifest: gwt_core::update::PendingUpdateManifest,
    marker: &gwt_core::update::UpdateResumeMarker,
    respect_defer: bool,
    retire_daemons: impl FnOnce() -> Result<T, String>,
) -> Result<String, String> {
    let current_exe = std::env::current_exe()
        .map_err(|err| format!("Failed to resolve current executable: {err}"))?;
    if !respect_defer {
        // Explicit Restart now authorizes the existing interactive installer.
        manifest.origin = gwt_core::update::PendingUpdateOrigin::ManualLater;
    } else if manifest.origin == gwt_core::update::PendingUpdateOrigin::Automatic {
        if let Some(reason) = gwt_core::update::prepared_payload_automatic_apply_refusal(
            &manifest.payload,
            &current_exe,
        ) {
            return Err(format!("{reason}; update stays staged for manual apply."));
        }
    }
    let mut ops = RealUpdateApplyOps::default();
    stage_graceful_update_apply_with_ops(
        &mut ops,
        manifest,
        marker,
        &current_exe,
        marker.restart_args.clone(),
        std::process::id(),
        cfg!(windows),
        respect_defer,
        retire_daemons,
    )
}

/// Issue #4038: the argv this process was started with (without `argv[0]`),
/// recorded in the resume marker and handed to the helper as restart args.
pub fn current_restart_args() -> Vec<String> {
    std::env::args().skip(1).collect()
}

/// SPEC-2041 Phase 19 (FR-058/062): bootstrap-only commit of a persisted
/// manifest followed by `exit(0)`. This is the single exit-bearing route left
/// after Issue #4038; the running GUI never calls it.
fn apply_pending_manifest_and_exit(
    manifest: gwt_core::update::PendingUpdateManifest,
    startup_dir: &Path,
) -> Result<(), String> {
    let session = gwt::persistence::load_session_state(&gwt_core::paths::gwt_session_state_path())
        .map_err(|error| format!("Could not read projects before applying update: {error}"))?;
    let mut roots: Vec<_> = session
        .tabs
        .into_iter()
        .filter(|tab| tab.kind == gwt::ProjectKind::Git)
        .map(|tab| tab.project_root)
        .collect();
    match gwt_git::detect_repo_type(startup_dir) {
        gwt_git::RepoType::Normal { path, .. } => roots.push(path),
        gwt_git::RepoType::Bare {
            develop_worktree: Some(path),
        } => roots.push(path),
        _ => {}
    }
    let retirement = gwt::daemon_supervisor::UpdateDaemonRetirement::capture(&roots, None)?;
    let marker = gwt_core::update::UpdateResumeMarker {
        from_version: env!("CARGO_PKG_VERSION").to_string(),
        to_version: manifest.version.clone(),
        started_at: UtcTimestamp::now().to_rfc3339(),
        restart_args: current_restart_args(),
        projects: Vec::new(),
        attempt: 1,
        helper_pid: None,
        target_exe: gwt_core::update::update_resume_target(),
        os_restart_required: false,
    };
    stage_graceful_update_apply(manifest, &marker, true, || {
        retirement.retire(|| {}, || false)
    })?;
    std::process::exit(0);
}

/// SPEC-2041 Phase 19 (T-133): bootstrap-time swap. Returns `true` when a
/// pending manifest was found, applied, and the parent process is about to
/// `exit(0)` (caller should not return). Returns `false` when there is no
/// applicable pending update so the caller continues normal startup.
///
/// Intentionally `pub` so `crates/gwt/src/main.rs` can call this before
/// any window setup. Stale manifests (older than the running binary, or
/// pointing at a missing payload) are quietly cleared so they don't keep
/// rewinding launches.
pub fn try_apply_pending_update_at_bootstrap(startup_dir: &Path) -> bool {
    let manifest = match gwt_core::update::load_pending_update_manifest() {
        Some(m) => m,
        None => return false,
    };
    // Issue #8213 (FR-RC3): the payload belongs to the executable that staged
    // it. Launching another executable (a checkout or measurement build)
    // starts that executable as it is and leaves the payload for its owner.
    let target = std::env::current_exe()
        .map_or(gwt_core::update::PendingUpdateTarget::Unrecorded, |exe| {
            manifest.target_for(&exe)
        });
    if target == gwt_core::update::PendingUpdateTarget::AnotherExecutable {
        gwt_core::update::log_update_event(
            "pending_for_another_executable",
            &[("level", "info"), ("version", &manifest.version)],
        );
        return false;
    }
    // Issue #3807 (AC-1): compare against the installed bundle, not only the
    // compiled version of this process.
    let current_version = gwt_core::update::effective_current_version();
    if !should_apply_pending_at_bootstrap(&manifest.version, &current_version) {
        // The pending payload is for our current (or older) version. Drop it
        // unless the operator explicitly deferred it. Preserve that existing
        // hold even for a stale version, and preserve concurrent replacements.
        if !manifest.auto_apply_deferred
            && matches!(
                gwt_core::update::clear_pending_update_manifest_if_unchanged_in(
                    &gwt_core::update::pending_update_dir(),
                    &manifest,
                ),
                Ok(true)
            )
        {
            // Issue #3807 (AC-4): a stale discard is expected, not a failure.
            gwt_core::update::log_update_event(
                "stale_pending_discarded",
                &[
                    ("level", "info"),
                    ("version", &manifest.version),
                    ("current_version", &current_version),
                ],
            );
        }
        return false;
    }
    if target != gwt_core::update::PendingUpdateTarget::ThisExecutable {
        // No recorded target: keep it staged for an explicit apply.
        return false;
    }
    let requires_elevation = std::env::current_exe().map_or(true, |exe| {
        gwt_core::update::prepared_payload_requires_elevation(&manifest.payload, &exe)
    });
    if !permits_pending_manifest_at_bootstrap(
        &manifest,
        automatic_updates_enabled_at_bootstrap(),
        requires_elevation,
    ) {
        return false;
    }
    match apply_pending_manifest_and_exit(manifest, startup_dir) {
        Ok(()) => true, // unreachable: apply_pending_manifest_and_exit calls exit(0)
        Err(err) => {
            // The commit boundary may have rejected a newly deferred or
            // replaced manifest. Preserve the staged payload for a later
            // explicit apply rather than clearing another operation's state.
            // Issue #1764: `main()` installs the tracing subscriber before this
            // runs, so the failure reaches the project log as well — stderr
            // alone is discarded on the console-less Windows tray route.
            tracing::error!(
                target: "gwt::startup",
                error = %err,
                "bootstrap pending-update apply failed"
            );
            eprintln!("gwt bootstrap pending-update apply failed: {err}");
            false
        }
    }
}

fn permits_pending_manifest_at_bootstrap(
    manifest: &gwt_core::update::PendingUpdateManifest,
    automatic_enabled: bool,
    requires_elevation: bool,
) -> bool {
    if gwt_core::update::load_update_resume_marker()
        .is_some_and(|marker| marker.to_version == manifest.version)
        && gwt_core::update::update_awaits_restart(UtcTimestamp::now())
    {
        // Both manual and automatic attempts must settle before another apply.
        return false;
    }
    let attempted = gwt_core::update::load_own_update_apply_result().is_some_and(|result| {
        result.to_version == manifest.version
            && result.outcome == gwt_core::update::UpdateApplyOutcome::Failure
    });
    manifest.permits_startup_apply(automatic_enabled && !attempted, requires_elevation)
}

/// Only tabs restored on this launch count as open projects. A historical
/// project preference or recent-project entry cannot authorize an update.
fn automatic_updates_enabled_at_bootstrap() -> bool {
    gwt::update_settings::enabled()
        && gwt::update_settings::hours().allow_at(UtcTimestamp::now())
        && gwt::persistence::load_session_state(&gwt_core::paths::gwt_session_state_path())
            .is_ok_and(|session| {
                session.tabs.iter().any(|tab| {
                    gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(
                        &tab.project_root,
                    ))
                    .is_ok_and(|prefs| prefs.autonomous_mode)
                })
            })
}

/// SPEC-2041 Phase 19 (T-127 / FR-062): pure decision predicate the bootstrap
/// path uses to decide whether to swap. Lifted out of
/// [`try_apply_pending_update_at_bootstrap`] so unit tests can exercise it
/// without touching `~/.gwt/pending-update/` or invoking `exit(0)`.
fn should_apply_pending_at_bootstrap(pending_version: &str, current_version: &str) -> bool {
    gwt_core::update::pending_version_is_newer(pending_version, current_version)
}

#[cfg(test)]
mod poll_state_tests {
    use super::AutomaticDownloadRetry;
    use super::{commit_pending_manifest_with_ops, PollState, UpdateApplyOps, UtcTimestamp};
    use gwt_core::update::{InstallerKind, PendingUpdateManifest, PreparedPayload};
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    const FIVE_MIN: Duration = Duration::from_secs(5 * 60);
    const TEN_MIN: Duration = Duration::from_secs(10 * 60);
    const TWENTY_MIN: Duration = Duration::from_secs(20 * 60);
    const SIXTY_MIN: Duration = Duration::from_secs(60 * 60);

    #[test]
    fn default_state_uses_5min_interval_and_no_last_seen() {
        let state = PollState::default();
        assert_eq!(state.current_interval(), FIVE_MIN);
        assert_eq!(state.last_seen(), None);
    }

    #[test]
    fn issue_6001_server_deadline_bypasses_startup_fast_retry() {
        let outcome = serde_json::from_value(serde_json::json!({
            "state": "failed", "message": "rate limited",
            "failed_at": "2026-10-22T00:00:00Z",
            "retry_at": "2099-01-01T00:00:00Z"
        }))
        .unwrap();
        assert_ne!(
            super::classify_startup_update_state(&outcome),
            super::StartupUpdateAction::Retry
        );
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let (proxy, events) = crate::AppEventProxy::stub();
        let mut poll = PollState::default();
        super::handle_poll_outcome(&mut poll, outcome, &proxy);
        let deadline =
            gwt_core::timestamp::UtcTimestamp::parse_rfc3339("2099-01-01T00:00:00Z").unwrap();
        assert_eq!(
            poll.interval_at(deadline - time::Duration::seconds(120)),
            Duration::from_secs(120)
        );
        assert_eq!(poll.interval_at(deadline), Duration::ZERO);
        assert!(events.lock().unwrap().is_empty());
        assert_eq!(poll.on_success_uptodate(), FIVE_MIN);
        assert_eq!(poll.on_failure(), TEN_MIN);
    }

    #[test]
    fn first_available_detection_broadcasts_and_records_latest() {
        let mut state = PollState::default();
        let (should, next) = state.on_success_available("9.19.0");
        assert!(should, "first detection must broadcast");
        assert_eq!(next, FIVE_MIN);
        assert_eq!(state.last_seen(), Some("9.19.0"));
    }

    #[test]
    fn duplicate_available_detection_skips_broadcast() {
        let mut state = PollState::default();
        let _ = state.on_success_available("9.19.0");
        let (should, next) = state.on_success_available("9.19.0");
        assert!(!should, "duplicate latest must not re-broadcast (FR-036)");
        assert_eq!(next, FIVE_MIN);
    }

    #[test]
    fn new_version_after_previous_detection_broadcasts_again() {
        let mut state = PollState::default();
        let _ = state.on_success_available("9.19.0");
        let (should, _) = state.on_success_available("9.20.0");
        assert!(
            should,
            "newer latest must broadcast even after a prior detection"
        );
        assert_eq!(state.last_seen(), Some("9.20.0"));
    }

    #[test]
    fn failure_ladder_advances_5_10_20_60_and_caps() {
        let mut state = PollState::default();
        assert_eq!(state.on_failure(), TEN_MIN); //  1 failure
        assert_eq!(state.on_failure(), TWENTY_MIN); // 2 failures
        assert_eq!(state.on_failure(), SIXTY_MIN); //  3 failures (cap)
        assert_eq!(state.on_failure(), SIXTY_MIN); //  4 failures (still cap)
        assert_eq!(state.on_failure(), SIXTY_MIN); //  5 failures (still cap)
    }

    #[test]
    fn success_uptodate_resets_backoff_after_failures() {
        let mut state = PollState::default();
        let _ = state.on_failure();
        let _ = state.on_failure();
        assert_eq!(state.current_interval(), TWENTY_MIN);
        assert_eq!(state.on_success_uptodate(), FIVE_MIN);
    }

    #[test]
    fn success_available_resets_backoff_after_failures() {
        let mut state = PollState::default();
        let _ = state.on_failure();
        let _ = state.on_failure();
        assert_eq!(state.current_interval(), TWENTY_MIN);
        let (should, next) = state.on_success_available("9.19.0");
        assert!(should);
        assert_eq!(next, FIVE_MIN);
    }

    #[test]
    fn automatic_download_retry_backs_off_per_version() {
        let mut retry = AutomaticDownloadRetry::after_failure(None, "9.133.0");
        let mut waits = vec![retry.wait().as_secs() / 60];
        for _ in 0..4 {
            retry = AutomaticDownloadRetry::after_failure(Some(&retry), "9.133.0");
            waits.push(retry.wait().as_secs() / 60);
        }
        assert_eq!(waits, [5, 10, 20, 60, 60]);
        let newer = AutomaticDownloadRetry::after_failure(Some(&retry), "9.134.0");
        assert_eq!(newer.version(), "9.134.0");
        assert_eq!(newer.wait().as_secs() / 60, 5);
    }

    #[test]
    fn polling_records_detection_suppression_and_retry_schedule() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let (proxy, events) = crate::AppEventProxy::stub();
        let mut poll = PollState::default();
        let available = gwt_core::update::UpdateState::Available {
            current: "9.132.0".into(),
            latest: "9.133.0".into(),
            release_url: "https://example.invalid/release".into(),
            asset_url: Some("https://example.invalid/gwt.tar.gz".into()),
            checked_at: UtcTimestamp::now(),
        };
        assert_eq!(
            super::handle_poll_outcome(&mut poll, available.clone(), &proxy),
            FIVE_MIN
        );
        assert_eq!(
            super::handle_poll_outcome(&mut poll, available, &proxy),
            FIVE_MIN
        );
        assert_eq!(
            events.lock().unwrap().len(),
            1,
            "discovery remains deduplicated"
        );
        assert_eq!(
            super::handle_poll_outcome(
                &mut poll,
                gwt_core::update::UpdateState::Failed {
                    message: "fixture network failure".into(),
                    failed_at: UtcTimestamp::now(),
                    retry_at: None,
                },
                &proxy
            ),
            TEN_MIN
        );
        let log = std::fs::read_to_string(gwt_core::update::update_log_path())
            .expect("each check outcome must leave diagnostic evidence");
        let entries: Vec<serde_json::Value> = log
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0]["result"], "available");
        assert_eq!(entries[0]["version"], "9.133.0");
        assert_eq!(entries[0]["decision"], "published");
        assert_eq!(entries[1]["decision"], "duplicate");
        assert_eq!(entries[2]["result"], "failed");
        assert_eq!(entries[2]["error"], "fixture network failure");
        assert_eq!(entries[2]["next_check_in_secs"], "600");
        for entry in entries {
            assert_eq!(entry["stage"], "check_completed");
            let next = gwt_core::timestamp::UtcTimestamp::parse_rfc3339(
                entry["next_check_at"].as_str().unwrap(),
            )
            .unwrap();
            let observed =
                gwt_core::timestamp::UtcTimestamp::parse_rfc3339(entry["ts"].as_str().unwrap())
                    .unwrap();
            assert!(next > observed);
        }
    }

    #[derive(Debug)]
    struct FakeUpdateApplyOps {
        payload: PathBuf,
        restart_args_result: Result<(), String>,
        helper_copy_result: Result<PathBuf, String>,
        portable_spawn_result: Result<(), String>,
        installer_spawn_result: Result<(), String>,
        wrote_restart_args: bool,
        allow_elevation: Option<bool>,
        spawned_portable: bool,
        spawned_installer: bool,
        portable_spawn_count: usize,
        staged_replacement: Option<(PathBuf, PendingUpdateManifest)>,
    }

    impl FakeUpdateApplyOps {
        fn portable(payload: PathBuf) -> Self {
            Self {
                payload,
                restart_args_result: Ok(()),
                helper_copy_result: Ok(PathBuf::from("/tmp/gwt-helper")),
                portable_spawn_result: Ok(()),
                installer_spawn_result: Ok(()),
                wrote_restart_args: false,
                allow_elevation: None,
                spawned_portable: false,
                spawned_installer: false,
                portable_spawn_count: 0,
                staged_replacement: None,
            }
        }
    }

    impl FakeUpdateApplyOps {
        /// A persisted-manifest shape pointing at this fake's payload path.
        fn manifest(&self) -> PendingUpdateManifest {
            PendingUpdateManifest {
                version: "9.20.4".to_string(),
                asset_url: "https://example.invalid/gwt-macos-arm64.dmg".to_string(),
                payload: PreparedPayload::PortableBinary {
                    path: self.payload.clone(),
                },
                downloaded_at: "2026-05-10T12:00:00Z".to_string(),
                origin: gwt_core::update::PendingUpdateOrigin::ManualLater,
                auto_apply_deferred: false,
                target_exe: None,
            }
        }
    }

    impl UpdateApplyOps for FakeUpdateApplyOps {
        fn write_restart_args_file(
            &mut self,
            _path: &Path,
            _args: Vec<String>,
            allow_elevation: bool,
        ) -> Result<(), String> {
            self.wrote_restart_args = true;
            self.allow_elevation = Some(allow_elevation);
            self.restart_args_result.clone()
        }

        fn make_helper_copy(
            &mut self,
            _current_exe: &Path,
            _latest: &str,
        ) -> Result<PathBuf, String> {
            self.helper_copy_result.clone()
        }

        fn spawn_internal_apply_update(
            &mut self,
            _helper_exe: &Path,
            _old_pid: u32,
            _current_exe: &Path,
            _payload: &Path,
            _args_file: &Path,
        ) -> Result<(), String> {
            self.spawned_portable = true;
            self.portable_spawn_count += 1;
            if let Some((dir, replacement)) = self.staged_replacement.take() {
                gwt_core::update::persist_pending_update_manifest_in(&dir, &replacement)?;
                gwt_core::update::defer_pending_update_in(&dir, &replacement.version)?;
            }
            self.portable_spawn_result.clone()
        }

        fn spawn_internal_run_installer(
            &mut self,
            _helper_exe: &Path,
            _old_pid: u32,
            _current_exe: &Path,
            _installer: &Path,
            _kind: InstallerKind,
            _args_file: &Path,
        ) -> Result<(), String> {
            self.spawned_installer = true;
            self.installer_spawn_result.clone()
        }
    }

    #[test]
    fn commit_pending_manifest_reports_restart_args_failure() {
        let mut ops = FakeUpdateApplyOps::portable(PathBuf::from("/tmp/gwt-update"));
        ops.restart_args_result = Err("restart args write failed".to_string());

        let manifest = ops.manifest();
        let err = commit_pending_manifest_with_ops(
            &mut ops,
            manifest,
            Path::new("/Applications/GWT.app/Contents/MacOS/gwt"),
            vec!["--project".to_string(), "/repo".to_string()],
            42,
            false,
        )
        .expect_err("restart args failure should be returned to the caller");

        assert!(err.contains("restart args write failed"));
        assert!(ops.wrote_restart_args);
        assert!(!ops.spawned_portable);
        assert!(!ops.spawned_installer);
    }

    #[test]
    fn commit_pending_manifest_reports_spawn_failure() {
        let mut ops = FakeUpdateApplyOps::portable(PathBuf::from("/tmp/gwt-update"));
        ops.portable_spawn_result = Err("helper spawn failed".to_string());

        let manifest = ops.manifest();
        let err = commit_pending_manifest_with_ops(
            &mut ops,
            manifest,
            Path::new("/Applications/GWT.app/Contents/MacOS/gwt"),
            Vec::new(),
            42,
            false,
        )
        .expect_err("spawn failure should be returned to the caller");

        assert!(err.contains("helper spawn failed"));
        assert!(ops.wrote_restart_args);
        assert!(ops.spawned_portable);
        assert!(!ops.spawned_installer);
    }

    #[test]
    fn commit_pending_manifest_returns_the_committed_version() {
        let mut ops = FakeUpdateApplyOps::portable(PathBuf::from("/tmp/gwt-update"));
        let manifest = ops.manifest();
        let version = commit_pending_manifest_with_ops(
            &mut ops,
            manifest,
            Path::new("/Applications/GWT.app/Contents/MacOS/gwt"),
            Vec::new(),
            42,
            false,
        )
        .expect("commit succeeds");
        assert_eq!(version, "9.20.4");
        assert_eq!(ops.portable_spawn_count, 1);
    }

    // SPEC-2041 Phase 19 (T-127): bootstrap pending-update decision tests.
    //
    // The full bootstrap path ends in `exit(0)` so it cannot be unit-tested
    // directly. We instead exercise the pure decision predicate
    // (`should_apply_pending_at_bootstrap`) and the manifest cleanup helper
    // contract that the bootstrap path relies on.

    #[test]
    fn bootstrap_decision_swaps_only_when_pending_is_newer() {
        use super::should_apply_pending_at_bootstrap;
        assert!(should_apply_pending_at_bootstrap("9.26.0", "9.25.0"));
        assert!(should_apply_pending_at_bootstrap("v9.26.0", "v9.25.0"));
        assert!(!should_apply_pending_at_bootstrap("9.25.0", "9.25.0"));
        assert!(!should_apply_pending_at_bootstrap("9.24.0", "9.25.0"));
    }

    #[test]
    fn issue_5062_bootstrap_deferred_manifest_preserves_the_staged_payload() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let payload_path = home.path().join("prepared-binary");
        std::fs::write(&payload_path, "prepared payload").unwrap();
        // The installed version makes the pre-fix route take its safe cleanup
        // branch rather than spawn a real helper or exit the test process.
        let manifest = serde_json::json!({
            "version": env!("CARGO_PKG_VERSION"),
            "asset_url": "https://example.invalid/update",
            "payload": {"PortableBinary": {"path": payload_path}},
            "downloaded_at": "2026-10-01T00:00:00Z",
            "auto_apply_deferred": true,
        });
        std::fs::create_dir_all(gwt_core::update::pending_update_dir()).unwrap();
        let bytes = serde_json::to_vec(&manifest).unwrap();
        std::fs::write(gwt_core::update::pending_update_manifest_path(), &bytes).unwrap();
        assert!(!super::try_apply_pending_update_at_bootstrap(home.path()));
        assert_eq!(
            std::fs::read(gwt_core::update::pending_update_manifest_path()).unwrap(),
            bytes
        );
        assert_eq!(
            std::fs::read_to_string(payload_path).unwrap(),
            "prepared payload"
        );
    }

    /// Issue #8213 AC-5 (FR-RC3 / AC-120): a launch of an executable other
    /// than the one the payload was staged for starts as it is. It neither
    /// applies nor discards the payload. The staged version equals the
    /// running one so a regression takes the discard branch instead of
    /// spawning a helper and exiting the test process.
    #[test]
    fn issue_8213_bootstrap_leaves_a_payload_staged_for_another_executable() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let payload = home.path().join("prepared-binary");
        std::fs::write(&payload, "prepared payload").unwrap();
        let installed = home.path().join("installed").join("gwt");
        std::fs::create_dir_all(installed.parent().unwrap()).unwrap();
        std::fs::write(&installed, "installed gwt").unwrap();
        let manifest = gwt_core::update::PendingUpdateManifest {
            version: env!("CARGO_PKG_VERSION").to_string(),
            asset_url: "https://example.invalid/update".to_string(),
            payload: gwt_core::update::PreparedPayload::PortableBinary {
                path: payload.clone(),
            },
            downloaded_at: "2026-12-10T00:00:00Z".to_string(),
            origin: gwt_core::update::PendingUpdateOrigin::ManualLater,
            auto_apply_deferred: false,
            target_exe: Some(installed),
        };
        gwt_core::update::persist_pending_update_manifest(&manifest).unwrap();
        let before = std::fs::read(gwt_core::update::pending_update_manifest_path()).unwrap();

        assert!(!super::try_apply_pending_update_at_bootstrap(home.path()));

        assert_eq!(
            std::fs::read(gwt_core::update::pending_update_manifest_path()).unwrap(),
            before
        );
        assert_eq!(
            std::fs::read_to_string(payload).unwrap(),
            "prepared payload"
        );
    }

    #[test]
    fn bootstrap_clears_stale_manifest_in_tempdir() {
        // Stage a stale manifest pointing at a real on-disk payload so
        // load_pending_update_manifest_in returns Some, then verify the
        // cleanup helper wipes it. This exercises the same cleanup contract
        // the bootstrap path uses for "pending version <= current".
        let tempdir = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(tempdir.path());
        let payload = tempdir.path().join("v9.20.0").join("gwt");
        std::fs::create_dir_all(payload.parent().unwrap()).unwrap();
        std::fs::write(&payload, b"#!/bin/sh\nexit 0\n").unwrap();

        let manifest = gwt_core::update::PendingUpdateManifest {
            version: "9.20.0".to_string(),
            asset_url: "https://example.invalid/v9.20.0.tar.gz".to_string(),
            payload: gwt_core::update::PreparedPayload::PortableBinary { path: payload },
            downloaded_at: "2026-05-10T12:00:00Z".to_string(),
            origin: gwt_core::update::PendingUpdateOrigin::ManualLater,
            auto_apply_deferred: false,
            target_exe: None,
        };
        gwt_core::update::persist_pending_update_manifest_in(tempdir.path(), &manifest)
            .expect("persist");
        assert!(
            gwt_core::update::load_pending_update_manifest_in(tempdir.path()).is_some(),
            "manifest must be discoverable before cleanup",
        );

        // Bootstrap would call clear_pending_update_manifest_in when the
        // pending version is not newer than current.
        gwt_core::update::clear_pending_update_manifest_in(tempdir.path()).expect("clear succeeds");
        assert!(
            gwt_core::update::load_pending_update_manifest_in(tempdir.path()).is_none(),
            "manifest must be gone after cleanup",
        );
    }

    // Issue #4038 (AC-1 / AC-7): the graceful apply commit writes the resume
    // marker first, spawns the helper exactly once, then clears the pending
    // manifest. It never calls `exit(0)`; the caller sends `QuitApp`.
    fn staged_manifest_in(home: &Path) -> gwt_core::update::PendingUpdateManifest {
        let payload = home.join("v9.31.0").join("gwt");
        std::fs::create_dir_all(payload.parent().unwrap()).unwrap();
        std::fs::write(&payload, b"#!/bin/sh\nexit 0\n").unwrap();
        let manifest = gwt_core::update::PendingUpdateManifest {
            version: "9.31.0".to_string(),
            asset_url: "https://example.invalid/v9.31.0.tar.gz".to_string(),
            payload: gwt_core::update::PreparedPayload::PortableBinary { path: payload },
            downloaded_at: "2026-09-07T00:00:00Z".to_string(),
            origin: gwt_core::update::PendingUpdateOrigin::ManualLater,
            auto_apply_deferred: false,
            target_exe: None,
        };
        gwt_core::update::persist_pending_update_manifest(&manifest).expect("persist manifest");
        manifest
    }

    fn sample_resume_marker() -> gwt_core::update::UpdateResumeMarker {
        gwt_core::update::UpdateResumeMarker {
            from_version: "9.30.0".to_string(),
            to_version: "9.31.0".to_string(),
            started_at: "2026-09-07T00:00:00Z".to_string(),
            restart_args: vec!["--no-tray".to_string()],
            projects: vec![gwt_core::update::UpdateResumeProject {
                hash: "99a8660247f5bc49".to_string(),
                update_drain: false,
            }],
            attempt: 1,
            helper_pid: None,
            target_exe: None,
            os_restart_required: false,
        }
    }

    #[test]
    fn issue_5343_restart_reloads_origin_and_current_policy() {
        use gwt_core::update::PendingUpdateOrigin::{Automatic, ManualLater};
        if let Ok(home) = std::env::var("GWT_TEST_PENDING_RESTART_HOME") {
            let _home = gwt_core::test_support::ScopedGwtHome::set(Path::new(&home));
            let restored = gwt_core::update::load_pending_update_manifest().unwrap();
            let expected = std::env::var("GWT_TEST_PENDING_RESTART_EXPECTED").unwrap() == "true";
            assert_eq!(
                restored.permits_startup_apply(gwt::update_settings::enabled(), false),
                expected
            );
            return;
        }
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let mut manifest = staged_manifest_in(home.path());
        for (origin, enabled, expected) in [
            (ManualLater, false, true),
            (ManualLater, true, true),
            (Automatic, false, false),
            (Automatic, true, true),
        ] {
            gwt_core::update::clear_pending_update_manifest().unwrap();
            manifest.origin = origin;
            gwt_core::update::persist_pending_update_manifest(&manifest).unwrap();
            gwt::update_settings::set(Some(enabled)).unwrap();
            // Read in an actual second process, without sharing stage memory.
            let child = gwt_core::process::resolved_command(
                gwt_core::process::ProcessPlanRequest::new(std::env::current_exe().unwrap()),
            ).unwrap()
                .args(["--exact", "update_front_door::poll_state_tests::issue_5343_restart_reloads_origin_and_current_policy"])
                .env("GWT_TEST_PENDING_RESTART_HOME", home.path())
                .env("GWT_TEST_PENDING_RESTART_EXPECTED", expected.to_string())
                .output().unwrap();
            assert!(
                child.status.success(),
                "{}",
                String::from_utf8_lossy(&child.stderr)
            );
            assert!(String::from_utf8_lossy(&child.stdout).contains("1 passed"));
            let restored = gwt_core::update::load_pending_update_manifest().unwrap();
            assert_eq!(restored.origin, origin);
            assert_eq!(
                restored.permits_startup_apply(gwt::update_settings::enabled(), false),
                expected
            );
        }
        manifest.auto_apply_deferred = true;
        assert!(!manifest.permits_startup_apply(true, false));
        manifest.origin = ManualLater;
        assert!(!manifest.permits_startup_apply(false, false));
        manifest.origin = Automatic;
        manifest.auto_apply_deferred = false;
        assert!(!manifest.permits_startup_apply(true, true));
        gwt_core::update::persist_pending_update_manifest(&manifest).unwrap();
        super::commit_update_later_pending().unwrap();
        assert_eq!(
            gwt_core::update::load_pending_update_manifest()
                .unwrap()
                .origin,
            ManualLater
        );
    }

    #[test]
    fn issue_5343_bootstrap_keeps_an_attempted_automatic_update_for_manual_retry() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let mut manifest = staged_manifest_in(home.path());
        manifest.origin = gwt_core::update::PendingUpdateOrigin::Automatic;
        gwt_core::update::persist_update_resume_marker(&sample_resume_marker()).unwrap();
        assert!(
            !super::permits_pending_manifest_at_bootstrap(&manifest, true, false),
            "an earlier helper attempt must reach startup settlement instead of being retried"
        );
        manifest.origin = gwt_core::update::PendingUpdateOrigin::ManualLater;
        assert!(
            !super::permits_pending_manifest_at_bootstrap(&manifest, true, false),
            "a manual attempt must reach mismatch settlement before any bootstrap replay"
        );
        manifest.origin = gwt_core::update::PendingUpdateOrigin::Automatic;
        gwt_core::update::settle_update_resume_marker("9.30.0", UtcTimestamp::now()).unwrap();
        assert!(
            !super::permits_pending_manifest_at_bootstrap(&manifest, true, false),
            "the recorded failed version remains a manual retry"
        );
        manifest.version = "9.32.0".into();
        assert!(
            super::permits_pending_manifest_at_bootstrap(&manifest, true, false),
            "a failed older release does not block a new update"
        );
        manifest.version = "9.31.0".into();
        manifest.origin = gwt_core::update::PendingUpdateOrigin::ManualLater;
        assert!(
            super::permits_pending_manifest_at_bootstrap(&manifest, false, true),
            "an explicit manual Later preserves its bootstrap behavior"
        );
    }

    #[test]
    fn issue_5343_automatic_commit_forbids_helper_elevation_and_retains_retry_payload() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let mut manifest = staged_manifest_in(home.path());
        manifest.origin = gwt_core::update::PendingUpdateOrigin::Automatic;
        gwt_core::update::clear_pending_update_manifest().unwrap();
        gwt_core::update::persist_pending_update_manifest(&manifest).unwrap();
        let mut ops = FakeUpdateApplyOps::portable(home.path().join("prepared-binary"));
        super::stage_graceful_update_apply_with_ops(
            &mut ops,
            manifest.clone(),
            &sample_resume_marker(),
            &home.path().join("gwt"),
            Vec::new(),
            42,
            false,
            true,
            || Ok(()),
        )
        .unwrap();
        assert_eq!(ops.allow_elevation, Some(false));
        assert_eq!(
            gwt_core::update::load_pending_update_manifest(),
            Some(manifest)
        );
    }

    #[test]
    fn issue_5343_bootstrap_only_counts_open_autonomous_projects() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let project = home.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        gwt::update_settings::set(Some(true)).unwrap();
        let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&project);
        gwt::save_scheduler_prefs(
            &prefs_path,
            &gwt::SchedulerPrefs {
                autonomous_mode: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(
            !super::automatic_updates_enabled_at_bootstrap(),
            "saved prefs alone are not an open project"
        );
        let session_path = gwt_core::paths::gwt_session_state_path();
        std::fs::write(
            &session_path,
            serde_json::json!({
                "tabs": [{"id":"one", "title":"Project", "project_root": project, "kind":"git"}]
            })
            .to_string(),
        )
        .unwrap();
        assert!(super::automatic_updates_enabled_at_bootstrap());
        gwt::update_settings::set(Some(false)).unwrap();
        assert!(!super::automatic_updates_enabled_at_bootstrap());
        gwt::update_settings::set(Some(true)).unwrap();
        gwt::save_scheduler_prefs(&prefs_path, &gwt::SchedulerPrefs::default()).unwrap();
        assert!(!super::automatic_updates_enabled_at_bootstrap());
        std::fs::write(&session_path, "{invalid").unwrap();
        assert!(!super::automatic_updates_enabled_at_bootstrap());
    }

    #[test]
    fn issue_5062_automatic_commit_refuses_defer_or_a_concurrent_manifest_writer() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let mut manifest = staged_manifest_in(home.path());
        let queued = manifest.clone();
        let mut ops = FakeUpdateApplyOps::portable(home.path().join("prepared-binary"));
        let commit = |ops: &mut FakeUpdateApplyOps| {
            super::stage_graceful_update_apply_with_ops(
                ops,
                queued.clone(),
                &sample_resume_marker(),
                Path::new("/Applications/GWT.app/Contents/MacOS/gwt"),
                Vec::new(),
                42,
                false,
                true,
                || Ok(()),
            )
        };
        let before = std::fs::read(gwt_core::update::pending_update_manifest_path()).unwrap();
        let lock =
            gwt_core::update::pending_update_manifest_lock(&gwt_core::update::pending_update_dir())
                .unwrap();
        commit(&mut ops).expect_err("apply must not race a manifest writer");
        assert_eq!(ops.portable_spawn_count, 0);
        assert!(gwt_core::update::load_update_resume_marker().is_none());
        assert_eq!(
            std::fs::read(gwt_core::update::pending_update_manifest_path()).unwrap(),
            before
        );
        drop(lock);

        manifest.auto_apply_deferred = true;
        gwt_core::update::persist_pending_update_manifest(&manifest).unwrap();
        commit(&mut ops).expect_err("a defer committed after the event snapshot wins");
        assert_eq!(ops.portable_spawn_count, 0);
        assert!(gwt_core::update::load_update_resume_marker().is_none());
        assert_eq!(
            gwt_core::update::load_pending_update_manifest(),
            Some(manifest)
        );
        super::stage_graceful_update_apply_with_ops(
            &mut ops,
            queued,
            &sample_resume_marker(),
            Path::new("/Applications/GWT.app/Contents/MacOS/gwt"),
            Vec::new(),
            42,
            false,
            false,
            || Ok(()),
        )
        .expect("explicit manual apply still uses the deferred payload");
        assert_eq!(ops.portable_spawn_count, 1);
        assert!(gwt_core::update::load_pending_update_manifest().is_none());
    }

    #[test]
    fn issue_5062_committed_update_cleanup_preserves_a_newly_deferred_version() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let manifest = staged_manifest_in(home.path());
        let replacement_payload = home.path().join("replacement-binary");
        std::fs::write(&replacement_payload, "replacement payload").unwrap();
        let mut replacement = manifest.clone();
        replacement.version = "9.32.0".into();
        replacement.payload = PreparedPayload::PortableBinary {
            path: replacement_payload.clone(),
        };
        let mut ops = FakeUpdateApplyOps::portable(home.path().join("prepared-binary"));
        ops.staged_replacement =
            Some((home.path().join(".gwt/pending-update"), replacement.clone()));
        let version = super::stage_graceful_update_apply_with_ops(
            &mut ops,
            manifest,
            &sample_resume_marker(),
            Path::new("/Applications/GWT.app/Contents/MacOS/gwt"),
            Vec::new(),
            42,
            false,
            true,
            || Ok(()),
        )
        .expect("the original helper commits while the replacement is deferred");
        assert_eq!(version, "9.31.0");
        assert_eq!(ops.portable_spawn_count, 1);
        replacement.auto_apply_deferred = true;
        assert_eq!(
            gwt_core::update::load_pending_update_manifest(),
            Some(replacement)
        );
        assert_eq!(
            std::fs::read_to_string(replacement_payload).unwrap(),
            "replacement payload"
        );
    }

    #[test]
    fn graceful_apply_writes_marker_spawns_helper_once_and_clears_manifest() {
        let tempdir = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(tempdir.path());
        let manifest = staged_manifest_in(tempdir.path());
        let payload = manifest.payload.clone();
        let mut ops = FakeUpdateApplyOps::portable(match payload {
            PreparedPayload::PortableBinary { path } | PreparedPayload::Installer { path, .. } => {
                path
            }
        });
        let marker = sample_resume_marker();

        let version = super::stage_graceful_update_apply_with_ops(
            &mut ops,
            manifest,
            &marker,
            Path::new("/Applications/GWT.app/Contents/MacOS/gwt"),
            Vec::new(),
            42,
            false,
            true,
            || {
                assert_eq!(
                    gwt_core::update::load_update_resume_marker(),
                    Some(marker.clone())
                );
                Ok(())
            },
        )
        .expect("graceful apply commits");

        assert_eq!(version, "9.31.0");
        assert_eq!(
            gwt_core::update::load_update_resume_marker(),
            Some(marker),
            "the resume marker must be on disk before the process quits"
        );
        assert_eq!(ops.portable_spawn_count, 1, "helper spawns exactly once");
        assert!(ops.wrote_restart_args);
        assert!(
            gwt_core::update::load_pending_update_manifest().is_none(),
            "the pending manifest is consumed after the helper is spawned"
        );
    }

    #[test]
    fn issue_3807_stale_pending_manifest_is_discarded_with_an_info_record() {
        let home = tempfile::tempdir().unwrap();
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let mut manifest = staged_manifest_in(home.path());
        manifest.version = "0.0.1".to_string();
        gwt_core::update::persist_pending_update_manifest(&manifest).unwrap();

        assert!(!super::try_apply_pending_update_at_bootstrap(home.path()));

        assert!(gwt_core::update::load_pending_update_manifest().is_none());
        let log = std::fs::read_to_string(gwt_core::update::update_log_path()).unwrap();
        let entry: serde_json::Value = log
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .find(|entry| entry["stage"] == "stale_pending_discarded")
            .expect("stale pending discard is recorded");
        assert_eq!(entry["level"], "info");
        assert_eq!(entry["version"], "0.0.1");
    }

    #[test]
    fn graceful_installer_apply_settles_against_the_restarted_version() {
        use gwt_core::update::UpdateApplyOutcome;

        for (observed_version, expected_outcome) in [
            ("9.31.0", UpdateApplyOutcome::Success),
            ("9.30.0", UpdateApplyOutcome::Failure),
        ] {
            let home = tempfile::tempdir().unwrap();
            let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(home.path());
            let mut manifest = staged_manifest_in(home.path());
            let path = home.path().join("gwt.dmg");
            std::fs::write(&path, b"installer fixture").unwrap();
            manifest.payload = PreparedPayload::Installer {
                path: path.clone(),
                kind: InstallerKind::MacDmg,
            };
            gwt_core::update::persist_pending_update_manifest(&manifest).unwrap();
            let mut ops = FakeUpdateApplyOps::portable(path);
            let marker = sample_resume_marker();
            super::stage_graceful_update_apply_with_ops(
                &mut ops,
                manifest,
                &marker,
                Path::new("/Applications/GWT.app/Contents/MacOS/gwt"),
                Vec::new(),
                42,
                false,
                true,
                || Ok(()),
            )
            .unwrap();
            assert!(ops.spawned_installer);
            assert!(!ops.spawned_portable);
            let settlement = gwt_core::update::settle_update_resume_marker(
                observed_version,
                UtcTimestamp::now(),
            )
            .expect("installer apply marker");
            assert_eq!(settlement.marker, marker);
            assert_eq!(settlement.result.outcome, expected_outcome);
            assert_eq!(settlement.result.observed_version, observed_version);
            assert_eq!(
                settlement.result,
                gwt_core::update::load_update_apply_result().unwrap()
            );
        }
    }

    #[test]
    fn graceful_apply_retirement_failure_keeps_staged_update_retryable() {
        let tempdir = tempfile::tempdir().unwrap();
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(tempdir.path());
        let manifest = staged_manifest_in(tempdir.path());
        let marker = sample_resume_marker();
        let mut ops = FakeUpdateApplyOps::portable(tempdir.path().join("prepared-binary"));

        let error = super::stage_graceful_update_apply_with_ops(
            &mut ops,
            manifest.clone(),
            &marker,
            Path::new("/Applications/GWT.app/Contents/MacOS/gwt"),
            Vec::new(),
            42,
            false,
            true,
            || {
                assert_eq!(
                    gwt_core::update::load_update_resume_marker(),
                    Some(marker.clone())
                );
                Err::<(), _>("the old owner still holds the authority lease".into())
            },
        )
        .unwrap_err();

        assert!(error.contains("authority lease"));
        assert!(!ops.wrote_restart_args);
        assert_eq!(ops.portable_spawn_count, 0);
        assert_eq!(
            gwt_core::update::load_pending_update_manifest(),
            Some(manifest)
        );
        assert!(gwt_core::update::load_update_resume_marker().is_none());
        assert!(gwt_core::update::load_update_apply_result().is_none());
    }

    #[test]
    fn bootstrap_keeps_a_staged_update_when_an_open_project_holds_its_lease() {
        let home = tempfile::tempdir().unwrap();
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let mut manifest = staged_manifest_in(home.path());
        manifest.version = "999.0.1".into();
        // A regression can reach helper preparation, but can never start it.
        std::fs::create_dir(home.path().join("v9.31.0/restart-args.json")).unwrap();
        gwt_core::update::persist_pending_update_manifest(&manifest).unwrap();
        let project = home.path().join("project");
        std::fs::create_dir(&project).unwrap();
        std::fs::write(
            gwt_core::paths::gwt_session_state_path(),
            serde_json::json!({
                "tabs": [{"id":"one", "title":"Project", "project_root": project, "kind":"git"}]
            })
            .to_string(),
        )
        .unwrap();
        let prefs = gwt::scheduler_prefs_path_for_repo_path(&project);
        std::fs::create_dir_all(prefs.parent().unwrap()).unwrap();
        let holder = std::fs::File::create_new(prefs.with_extension("authority.lock")).unwrap();
        fs2::FileExt::try_lock_exclusive(&holder).unwrap();

        assert!(!super::try_apply_pending_update_at_bootstrap(home.path()));
        assert_eq!(
            gwt_core::update::load_pending_update_manifest(),
            Some(manifest)
        );
        assert!(gwt_core::update::load_update_resume_marker().is_none());
    }

    #[test]
    fn graceful_apply_rolls_back_marker_when_helper_spawn_fails() {
        let tempdir = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(tempdir.path());
        let manifest = staged_manifest_in(tempdir.path());
        let mut ops = FakeUpdateApplyOps::portable(PathBuf::from("/tmp/gwt-update"));
        ops.portable_spawn_result = Err("helper spawn failed".to_string());

        let err = super::stage_graceful_update_apply_with_ops(
            &mut ops,
            manifest,
            &sample_resume_marker(),
            Path::new("/Applications/GWT.app/Contents/MacOS/gwt"),
            Vec::new(),
            42,
            false,
            false,
            || Ok(()),
        )
        .expect_err("spawn failure surfaces");

        assert!(err.contains("helper spawn failed"));
        assert!(
            gwt_core::update::load_update_resume_marker().is_none(),
            "a failed commit must not leave a marker that resumes nothing"
        );
        assert!(
            gwt_core::update::load_pending_update_manifest().is_none(),
            "a failed apply must not reappear as ready"
        );
        let result = gwt_core::update::load_update_apply_result().expect("failure recorded");
        assert_eq!(
            result.outcome,
            gwt_core::update::UpdateApplyOutcome::Failure
        );
        assert_eq!(result.to_version, "9.31.0");
        assert_eq!(result.message.as_deref(), Some(err.as_str()));
    }

    // Issue #4038 (AC-1): the worker-thread `exit(0)` path is gone. Only the
    // bootstrap route keeps the exit-bearing variant.
    #[test]
    fn worker_thread_exit_paths_are_removed_from_update_front_door() {
        let source = include_str!("update_front_door.rs").replace("\r\n", "\n");
        let production = source
            .split("#[cfg(test)]\nmod poll_state_tests")
            .next()
            .unwrap_or_default();
        assert!(
            !production.contains("pub fn apply_update_state_and_exit("),
            "apply_update_state_and_exit must not survive as a production entry point"
        );
        assert_eq!(
            production.matches("std::process::exit(0)").count(),
            1,
            "exactly one exit(0) remains, owned by the bootstrap swap route"
        );
    }
}

#[cfg(test)]
mod apply_admission_tests {
    use super::UpdateApplyAdmission;

    #[test]
    fn update_apply_admission_coalesces_requests_and_commits_once() {
        let mut admission = UpdateApplyAdmission::default();
        assert!(admission.accepts_discovery());
        assert!(admission.begin_resolution());
        assert!(admission.accepts_discovery());
        // Restart now, legacy toast, and automatic drain share this admission.
        assert!(!admission.begin_resolution());
        assert!(admission.begin_commit());
        assert!(!admission.accepts_discovery());
        assert!(!admission.begin_commit());
        assert!(!admission.begin_resolution());
    }

    #[test]
    fn update_apply_admission_retries_after_resolution_or_commit_failure() {
        let mut admission = UpdateApplyAdmission::default();
        assert!(admission.begin_resolution());
        admission.failed();
        assert!(admission.begin_resolution());
        assert!(admission.begin_commit());
        admission.failed();
        assert!(admission.begin_resolution());
        assert!(admission.begin_commit());
    }
}
