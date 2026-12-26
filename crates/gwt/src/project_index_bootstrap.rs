use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    thread,
    time::{Duration, Instant},
};

use gwt_core::index::broker::RefreshBroker;

use crate::{app_runtime::AppEventProxy, UserEvent};

pub use gwt::IndexRebuildScope;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectIndexBootstrapRequest {
    Spawned,
    AlreadyRunning,
    SpawnFailed,
    /// SPEC-2359 W-17 (FR-400): a bootstrap for this project completed within
    /// the cooldown window — the cached status was replayed instead of
    /// re-running the bootstrap + status sweep (reconnect-storm guard).
    SkippedFresh,
    /// SPEC-3170 FR-073: automatic bootstrap is disabled by the emergency
    /// environment opt-out. Explicit search/refresh/rebuild paths are
    /// unaffected.
    SkippedDisabled,
}

const FULL_STATUS_RETRY_DELAY: Duration = Duration::from_millis(100);
const FULL_STATUS_COOLDOWN: Duration = Duration::from_secs(10);
/// SPEC-2359 W-17 (FR-400): how long a completed startup bootstrap satisfies
/// repeat `frontend_ready` requests (reconnect storms replay it on every
/// re-established socket) before a real re-run is allowed again.
const BOOTSTRAP_STATUS_COOLDOWN: Duration = Duration::from_secs(120);
const AUTO_REPAIR_BACKOFF: Duration = Duration::from_secs(30);
const AUTO_REPAIR_MAX_UNCHANGED: u32 = 3;

type BootstrapFn = dyn Fn(&Path) -> Result<(), String> + Send + Sync + 'static;
type StatusProbeFn = dyn Fn(&Path) -> gwt::ProjectIndexStatusView + Send + Sync + 'static;

/// Identifies a unit of background work tracked by
/// [`ProjectIndexBootstrapService::in_flight`].
///
/// `Bootstrap` covers startup bootstrap + current-worktree status probe.
/// `FullStatus` covers Settings.Index full-table refreshes; duplicate full
/// refresh requests collapse into the in-flight refresh instead of queuing a
/// second all-worktree probe. `FullStatusRetry` covers a queued Settings.Index
/// full-table refresh that should run after an already in-flight bootstrap
/// releases. `Rebuild` covers per-cell rebuilds keyed by `(project_root, scope, worktree_hash?)`
/// so different
/// scopes/worktrees can run in parallel while same-key duplicates are
/// coalesced.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum IndexInFlightKey {
    Bootstrap {
        project_root: PathBuf,
    },
    StatusProjection {
        project_root: PathBuf,
    },
    FullStatus {
        project_root: PathBuf,
    },
    FullStatusRetry {
        project_root: PathBuf,
    },
    Rebuild {
        project_root: PathBuf,
        scope: IndexRebuildScope,
        worktree_hash: Option<String>,
    },
}

#[derive(Clone)]
pub struct ProjectIndexBootstrapService {
    in_flight: Arc<Mutex<HashSet<IndexInFlightKey>>>,
    last_full_status: Arc<Mutex<HashMap<PathBuf, FullStatusCacheEntry>>>,
    full_status_cooldown: Duration,
    last_bootstrap_status: Arc<Mutex<HashMap<PathBuf, FullStatusCacheEntry>>>,
    bootstrap_status_cooldown: Duration,
    auto_repair: Arc<Mutex<HashMap<PathBuf, AutoRepairState>>>,
}

#[derive(Default)]
struct AutoRepairState {
    running: bool,
    unchanged: u32,
    retry_at: Option<Instant>,
}

impl AutoRepairState {
    fn reason(&self, now: Instant) -> Option<String> {
        if self.unchanged >= AUTO_REPAIR_MAX_UNCHANGED {
            return Some(format!(
                "Auto-repair stopped after {} unchanged rebuilds; use manual rebuild to retry",
                self.unchanged
            ));
        }
        self.retry_at
            .filter(|retry_at| *retry_at > now)
            .map(|retry_at| {
                format!(
                    "Auto-repair backoff: retry in {}s after {} unchanged rebuild(s)",
                    retry_at.duration_since(now).as_secs(),
                    self.unchanged
                )
            })
    }
}

#[derive(Clone)]
struct FullStatusCacheEntry {
    refreshed_at: Instant,
    status: gwt::ProjectIndexStatusView,
}

impl Default for ProjectIndexBootstrapService {
    fn default() -> Self {
        Self {
            in_flight: Arc::default(),
            last_full_status: Arc::default(),
            full_status_cooldown: FULL_STATUS_COOLDOWN,
            last_bootstrap_status: Arc::default(),
            bootstrap_status_cooldown: BOOTSTRAP_STATUS_COOLDOWN,
            auto_repair: Arc::default(),
        }
    }
}

impl ProjectIndexBootstrapService {
    #[cfg(test)]
    pub(crate) fn new_for_test() -> Self {
        // Legacy tests re-spawn bootstraps freely; the reconnect-storm
        // cooldown is exercised explicitly via
        // `new_for_test_with_bootstrap_cooldown`.
        Self {
            bootstrap_status_cooldown: Duration::ZERO,
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub(crate) fn new_for_test_with_bootstrap_cooldown(
        bootstrap_status_cooldown: Duration,
    ) -> Self {
        Self {
            bootstrap_status_cooldown,
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub(crate) fn new_for_test_with_full_status_cooldown(full_status_cooldown: Duration) -> Self {
        Self {
            full_status_cooldown,
            bootstrap_status_cooldown: Duration::ZERO,
            ..Self::default()
        }
    }

    pub(crate) fn spawn(
        &self,
        proxy: AppEventProxy,
        project_root: PathBuf,
    ) -> ProjectIndexBootstrapRequest {
        self.spawn_background(proxy, project_root, current_worktree_status_probe)
    }

    /// A completed broker claim changes health, not the desired source epoch.
    /// Keep this observer separate from bootstrap and automatic repair, both
    /// of which admit work and would turn each completion into another claim.
    pub(crate) fn refresh_after_completion(
        &self,
        proxy: AppEventProxy,
        project_root: PathBuf,
    ) -> ProjectIndexBootstrapRequest {
        self.refresh_after_completion_with(proxy, project_root, current_worktree_status_probe)
    }

    fn refresh_after_completion_with<S>(
        &self,
        proxy: AppEventProxy,
        project_root: PathBuf,
        status_probe: S,
    ) -> ProjectIndexBootstrapRequest
    where
        S: FnOnce(&Path) -> gwt::ProjectIndexStatusView + Send + 'static,
    {
        let project_key = normalize_project_root(&project_root);
        let key = IndexInFlightKey::StatusProjection {
            project_root: project_key.clone(),
        };
        if !self.try_reserve(key.clone()) {
            return ProjectIndexBootstrapRequest::AlreadyRunning;
        }
        if let Ok(mut last) = self.last_full_status.lock() {
            last.remove(&project_key);
        }
        let service = self.clone();
        let key_for_thread = key.clone();
        let log_span = tracing::Span::current();
        let spawned = thread::Builder::new()
            .name("gwt-index-status-projection".into())
            .spawn(move || {
                let _log_scope = log_span.enter();
                let _guard = InFlightGuard {
                    in_flight: service.in_flight.clone(),
                    key: key_for_thread,
                };
                let status = status_probe(&project_key);
                service.record_bootstrap_status(&project_key, &status);
                proxy.send(UserEvent::ProjectIndexStatus {
                    project_root: project_key.display().to_string(),
                    status: Box::new(status),
                });
            });
        match spawned {
            Ok(_) => ProjectIndexBootstrapRequest::Spawned,
            Err(error) => {
                self.release(&key);
                tracing::warn!(target: "gwt::index", %error, "failed to spawn index status projection");
                ProjectIndexBootstrapRequest::SpawnFailed
            }
        }
    }

    /// Issue #4398 AC-3: the startup probe reuses the worktree inventory the
    /// startup path already listed instead of running `git worktree list`
    /// again to select one current-worktree status.
    pub(crate) fn spawn_with_startup_inventory(
        &self,
        proxy: AppEventProxy,
        project_root: PathBuf,
        inventory: Arc<Vec<gwt::worktree_inventory::WorktreeEntry>>,
    ) -> ProjectIndexBootstrapRequest {
        self.spawn_background(proxy, project_root, move |root: &Path| {
            gwt::aggregate_current_worktree_index_status_with_inventory(root, &inventory)
        })
    }

    fn spawn_background<S>(
        &self,
        proxy: AppEventProxy,
        project_root: PathBuf,
        status_probe: S,
    ) -> ProjectIndexBootstrapRequest
    where
        S: FnOnce(&Path) -> gwt::ProjectIndexStatusView + Send + 'static,
    {
        let disabled = gwt::index_worker::automatic_background_index_disabled();
        self.spawn_automatic_with(
            proxy,
            project_root,
            disabled,
            gwt::index_worker::bootstrap_project_index_for_path,
            status_probe,
        )
    }

    pub(crate) fn spawn_full_status_refresh(
        &self,
        proxy: AppEventProxy,
        project_root: PathBuf,
    ) -> ProjectIndexBootstrapRequest {
        self.spawn_full_status_refresh_with_retry(
            proxy,
            project_root,
            Arc::new(gwt::index_worker::bootstrap_project_index_for_path),
            Arc::new(cached_aggregate_status_probe),
            FULL_STATUS_RETRY_DELAY,
        )
    }

    fn spawn_full_status_refresh_with_retry(
        &self,
        proxy: AppEventProxy,
        project_root: PathBuf,
        bootstrap: Arc<BootstrapFn>,
        status_probe: Arc<StatusProbeFn>,
        retry_delay: Duration,
    ) -> ProjectIndexBootstrapRequest {
        let project_key = normalize_project_root(&project_root);
        let bootstrap_key = IndexInFlightKey::Bootstrap {
            project_root: project_key.clone(),
        };
        let bootstrap_was_running = self.is_reserved(&bootstrap_key);
        let full_status_key = IndexInFlightKey::FullStatus {
            project_root: project_key,
        };
        let request = self.spawn_full_status_refresh_once_with(
            proxy.clone(),
            project_root.clone(),
            bootstrap.clone(),
            status_probe.clone(),
        );
        if request != ProjectIndexBootstrapRequest::AlreadyRunning {
            return request;
        }
        let bootstrap_is_running = self.is_reserved(&bootstrap_key);
        let full_status_is_running = self.is_reserved(&full_status_key);
        if !bootstrap_was_running && (!bootstrap_is_running || full_status_is_running) {
            return ProjectIndexBootstrapRequest::AlreadyRunning;
        }
        self.queue_full_status_refresh_retry(
            proxy,
            project_root,
            bootstrap,
            status_probe,
            retry_delay,
        )
    }

    fn spawn_full_status_refresh_once_with(
        &self,
        proxy: AppEventProxy,
        project_root: PathBuf,
        bootstrap: Arc<BootstrapFn>,
        status_probe: Arc<StatusProbeFn>,
    ) -> ProjectIndexBootstrapRequest {
        let project_key = normalize_project_root(&project_root);
        let project_root_label = project_key.display().to_string();
        let bootstrap_key = IndexInFlightKey::Bootstrap {
            project_root: project_key.clone(),
        };
        if self.is_reserved(&bootstrap_key) {
            tracing::debug!(
                target: "gwt::index",
                worktree = %project_root_label,
                "project index full status refresh waiting for startup bootstrap"
            );
            return ProjectIndexBootstrapRequest::AlreadyRunning;
        }
        if let Some(status) = self.fresh_full_status(&project_key, &project_root_label) {
            proxy.send(UserEvent::ProjectIndexStatus {
                project_root: project_root_label,
                status: Box::new(status),
            });
            return ProjectIndexBootstrapRequest::AlreadyRunning;
        }
        let key = IndexInFlightKey::FullStatus {
            project_root: project_key.clone(),
        };
        if !self.try_reserve(key.clone()) {
            tracing::debug!(
                target: "gwt::index",
                worktree = %project_root_label,
                "project index full status refresh already running"
            );
            return ProjectIndexBootstrapRequest::AlreadyRunning;
        }

        let in_flight = self.in_flight.clone();
        let key_for_thread = key.clone();
        let service_for_thread = self.clone();
        let log_span = tracing::Span::current();
        let spawn_result = thread::Builder::new()
            .name("gwt-index-full-status-refresh".to_string())
            .spawn(move || {
                let _log_scope = log_span.enter();
                let _guard = InFlightGuard {
                    in_flight,
                    key: key_for_thread,
                };
                let bootstrap_started = Instant::now();
                match bootstrap(&project_key) {
                    Ok(()) => {
                        let bootstrap_elapsed_ms = bootstrap_started.elapsed().as_millis() as u64;
                        tracing::info!(
                            target: "gwt::index",
                            worktree = %project_root_label,
                            elapsed_ms = bootstrap_elapsed_ms,
                            "project index full status refresh bootstrap completed"
                        );

                        let status_started = Instant::now();
                        let status = status_probe(&project_key);
                        tracing::info!(
                            target: "gwt::index",
                            worktree = %project_root_label,
                            elapsed_ms = status_started.elapsed().as_millis() as u64,
                            state = %status.state,
                            "project index full status refreshed"
                        );
                        service_for_thread.emit_full_status_if_changed(
                            &proxy,
                            &project_key,
                            &project_root_label,
                            status.clone(),
                        );
                        trigger_auto_repair_for_project(
                            service_for_thread,
                            proxy.clone(),
                            project_key.clone(),
                            &status,
                        );
                    }
                    Err(error) => {
                        let elapsed_ms = bootstrap_started.elapsed().as_millis() as u64;
                        tracing::warn!(
                            target: "gwt::index",
                            worktree = %project_root_label,
                            elapsed_ms,
                            error = %error,
                            "project index full status refresh bootstrap failed"
                        );
                        let status = gwt::ProjectIndexStatusView::new(
                            gwt::ProjectIndexStatusState::Error,
                            format!(
                                "Project index full status refresh failed after {elapsed_ms} ms: {error}"
                            ),
                        );
                        service_for_thread.emit_full_status_if_changed(
                            &proxy,
                            &project_key,
                            &project_root_label,
                            status,
                        );
                    }
                }
            });

        match spawn_result {
            Ok(_) => ProjectIndexBootstrapRequest::Spawned,
            Err(error) => {
                self.release(&key);
                tracing::warn!(
                    target: "gwt::index",
                    error = %error,
                    "failed to spawn project index full status refresh background task"
                );
                ProjectIndexBootstrapRequest::SpawnFailed
            }
        }
    }

    fn queue_full_status_refresh_retry(
        &self,
        proxy: AppEventProxy,
        project_root: PathBuf,
        bootstrap: Arc<BootstrapFn>,
        status_probe: Arc<StatusProbeFn>,
        retry_delay: Duration,
    ) -> ProjectIndexBootstrapRequest {
        let project_key = normalize_project_root(&project_root);
        let project_root_label = project_key.display().to_string();
        let retry_key = IndexInFlightKey::FullStatusRetry {
            project_root: project_key.clone(),
        };
        if !self.try_reserve(retry_key.clone()) {
            tracing::debug!(
                target: "gwt::index",
                worktree = %project_root_label,
                "project index full status refresh retry already queued"
            );
            return ProjectIndexBootstrapRequest::AlreadyRunning;
        }

        let in_flight = self.in_flight.clone();
        let retry_key_for_thread = retry_key.clone();
        let service_for_thread = self.clone();
        let log_span = tracing::Span::current();
        let spawn_result = thread::Builder::new()
            .name("gwt-index-full-status-retry".to_string())
            .spawn(move || {
                let _log_scope = log_span.enter();
                let _guard = InFlightGuard {
                    in_flight,
                    key: retry_key_for_thread,
                };
                let started = Instant::now();
                loop {
                    thread::sleep(retry_delay);
                    match service_for_thread.spawn_full_status_refresh_once_with(
                        proxy.clone(),
                        project_key.clone(),
                        bootstrap.clone(),
                        status_probe.clone(),
                    ) {
                        ProjectIndexBootstrapRequest::Spawned => {
                            tracing::info!(
                                target: "gwt::index",
                                worktree = %project_root_label,
                                elapsed_ms = started.elapsed().as_millis() as u64,
                                "queued project index full status refresh spawned after bootstrap"
                            );
                            return;
                        }
                        ProjectIndexBootstrapRequest::SpawnFailed
                        | ProjectIndexBootstrapRequest::SkippedFresh
                        | ProjectIndexBootstrapRequest::SkippedDisabled => return,
                        ProjectIndexBootstrapRequest::AlreadyRunning => {}
                    }
                }
            });

        match spawn_result {
            Ok(_) => ProjectIndexBootstrapRequest::AlreadyRunning,
            Err(error) => {
                self.release(&retry_key);
                tracing::warn!(
                    target: "gwt::index",
                    error = %error,
                    "failed to queue project index full status refresh retry"
                );
                ProjectIndexBootstrapRequest::SpawnFailed
            }
        }
    }

    fn emit_full_status_if_changed(
        &self,
        proxy: &AppEventProxy,
        project_key: &Path,
        project_root_label: &str,
        status: gwt::ProjectIndexStatusView,
    ) -> bool {
        let key = normalize_project_root(project_key);
        let mut changed = true;
        if let Ok(mut last) = self.last_full_status.lock() {
            if last.get(&key).map(|entry| &entry.status) == Some(&status) {
                tracing::debug!(
                    target: "gwt::index",
                    worktree = %project_root_label,
                    state = %status.state,
                    "skipping unchanged project index full status broadcast"
                );
                changed = false;
            }
            last.insert(
                key,
                FullStatusCacheEntry {
                    refreshed_at: Instant::now(),
                    status: status.clone(),
                },
            );
        }
        if !changed {
            return false;
        }
        proxy.send(UserEvent::ProjectIndexStatus {
            project_root: project_root_label.to_string(),
            status: Box::new(status),
        });
        true
    }

    fn fresh_full_status(
        &self,
        project_key: &Path,
        project_root_label: &str,
    ) -> Option<gwt::ProjectIndexStatusView> {
        if self.full_status_cooldown.is_zero() {
            return None;
        }
        let key = normalize_project_root(project_key);
        let Ok(last) = self.last_full_status.lock() else {
            return None;
        };
        let entry = last.get(&key)?;
        let elapsed = entry.refreshed_at.elapsed();
        if elapsed >= self.full_status_cooldown {
            return None;
        }
        tracing::debug!(
            target: "gwt::index",
            worktree = %project_root_label,
            elapsed_ms = elapsed.as_millis() as u64,
            cooldown_ms = self.full_status_cooldown.as_millis() as u64,
            "replaying fresh project index full status"
        );
        let mut status = entry.status.clone();
        drop(last);
        self.decorate_auto_repair_status(&key, &mut status);
        Some(status)
    }

    pub(crate) fn invalidate_full_status(&self, project_root: &Path) {
        let key = normalize_project_root(project_root);
        if let Ok(mut last) = self.last_full_status.lock() {
            last.remove(&key);
        }
        // Rebuilds change index health — the next frontend_ready must probe
        // for real instead of replaying a pre-rebuild bootstrap status.
        if let Ok(mut last) = self.last_bootstrap_status.lock() {
            last.remove(&key);
        }
    }

    /// SPEC-2359 W-17 (FR-400): cached status of a bootstrap that completed
    /// within `bootstrap_status_cooldown`, or `None` when a real run is due.
    fn bootstrap_completed_recently(
        &self,
        project_key: &Path,
        project_root_label: &str,
    ) -> Option<gwt::ProjectIndexStatusView> {
        if self.bootstrap_status_cooldown.is_zero() {
            return None;
        }
        let key = normalize_project_root(project_key);
        let last = self.last_bootstrap_status.lock().ok()?;
        let entry = last.get(&key)?;
        let elapsed = entry.refreshed_at.elapsed();
        if elapsed >= self.bootstrap_status_cooldown {
            return None;
        }
        tracing::debug!(
            target: "gwt::index",
            worktree = %project_root_label,
            elapsed_ms = elapsed.as_millis() as u64,
            cooldown_ms = self.bootstrap_status_cooldown.as_millis() as u64,
            "skipping fresh project index bootstrap; replaying cached status"
        );
        let mut status = entry.status.clone();
        drop(last);
        self.decorate_auto_repair_status(&key, &mut status);
        Some(status)
    }

    fn record_bootstrap_status(&self, project_root: &Path, status: &gwt::ProjectIndexStatusView) {
        let key = normalize_project_root(project_root);
        if let Ok(mut last) = self.last_bootstrap_status.lock() {
            last.insert(
                key,
                FullStatusCacheEntry {
                    refreshed_at: Instant::now(),
                    status: status.clone(),
                },
            );
        }
    }

    #[cfg(test)]
    fn invalidate_full_status_for_test(&self, project_root: &Path) {
        self.invalidate_full_status(project_root);
    }

    #[cfg(test)]
    fn full_status_is_idle_for_test(&self, project_root: &Path) -> bool {
        let project_key = normalize_project_root(project_root);
        let full_status_key = IndexInFlightKey::FullStatus {
            project_root: project_key.clone(),
        };
        let retry_key = IndexInFlightKey::FullStatusRetry {
            project_root: project_key,
        };
        !self.is_reserved(&full_status_key) && !self.is_reserved(&retry_key)
    }

    pub(crate) fn spawn_with<B, S>(
        &self,
        proxy: AppEventProxy,
        project_root: PathBuf,
        bootstrap: B,
        status_probe: S,
    ) -> ProjectIndexBootstrapRequest
    where
        B: FnOnce(&Path) -> Result<(), String> + Send + 'static,
        S: FnOnce(&Path) -> gwt::ProjectIndexStatusView + Send + 'static,
    {
        let project_key = normalize_project_root(&project_root);
        let project_root_label = project_key.display().to_string();
        // SPEC-2359 W-17 (FR-400): reconnect storms replay frontend_ready on
        // every re-established socket. A bootstrap that completed within the
        // cooldown satisfies the request from cache instead of re-running the
        // sweep — the cached status is replayed so the new page still
        // populates its status cell.
        if let Some(status) = self.bootstrap_completed_recently(&project_key, &project_root_label) {
            proxy.send(UserEvent::ProjectIndexStatus {
                project_root: project_root_label,
                status: Box::new(status),
            });
            return ProjectIndexBootstrapRequest::SkippedFresh;
        }
        let key = IndexInFlightKey::Bootstrap {
            project_root: project_key.clone(),
        };
        if !self.try_reserve(key.clone()) {
            tracing::debug!(
                target: "gwt::index",
                worktree = %project_root_label,
                "project index bootstrap already running for worktree"
            );
            return ProjectIndexBootstrapRequest::AlreadyRunning;
        }

        let in_flight = self.in_flight.clone();
        let key_for_thread = key.clone();
        let service_for_thread = self.clone();
        let log_span = tracing::Span::current();
        let spawn_result = thread::Builder::new()
            .name("gwt-index-bootstrap".to_string())
            .spawn(move || {
                let _log_scope = log_span.enter();
                let _guard = InFlightGuard {
                    in_flight,
                    key: key_for_thread,
                };
                let bootstrap_started = Instant::now();
                match bootstrap(&project_key) {
                    Ok(()) => {
                        let bootstrap_elapsed_ms = bootstrap_started.elapsed().as_millis() as u64;
                        tracing::info!(
                            target: "gwt::index",
                            worktree = %project_root_label,
                            elapsed_ms = bootstrap_elapsed_ms,
                            "project index bootstrap completed in background"
                        );

                        let status_started = Instant::now();
                        let status = status_probe(&project_key);
                        tracing::info!(
                            target: "gwt::index",
                            worktree = %project_root_label,
                            elapsed_ms = status_started.elapsed().as_millis() as u64,
                            state = %status.state,
                            "project index status refreshed after background bootstrap"
                        );
                        service_for_thread.record_bootstrap_status(&project_key, &status);
                        proxy.send(UserEvent::ProjectIndexStatus {
                            project_root: project_root_label.clone(),
                            status: Box::new(status.clone()),
                        });
                        trigger_auto_repair_for_project(
                            service_for_thread,
                            proxy.clone(),
                            project_key.clone(),
                            &status,
                        );
                    }
                    Err(error) => {
                        let elapsed_ms = bootstrap_started.elapsed().as_millis() as u64;
                        tracing::warn!(
                            target: "gwt::index",
                            worktree = %project_root_label,
                            elapsed_ms,
                            error = %error,
                            "project index bootstrap failed in background"
                        );
                        proxy.send(UserEvent::ProjectIndexStatus {
                            project_root: project_root_label,
                            status: Box::new(gwt::ProjectIndexStatusView::new(
                                gwt::ProjectIndexStatusState::Error,
                                format!(
                                    "Project index bootstrap failed after {elapsed_ms} ms: {error}"
                                ),
                            )),
                        });
                    }
                }
            });

        match spawn_result {
            Ok(_) => ProjectIndexBootstrapRequest::Spawned,
            Err(error) => {
                self.release(&key);
                tracing::warn!(
                    target: "gwt::index",
                    error = %error,
                    "failed to spawn project index bootstrap background task"
                );
                ProjectIndexBootstrapRequest::SpawnFailed
            }
        }
    }

    fn spawn_automatic_with<B, S>(
        &self,
        proxy: AppEventProxy,
        project_root: PathBuf,
        disabled: bool,
        bootstrap: B,
        status_probe: S,
    ) -> ProjectIndexBootstrapRequest
    where
        B: FnOnce(&Path) -> Result<(), String> + Send + 'static,
        S: FnOnce(&Path) -> gwt::ProjectIndexStatusView + Send + 'static,
    {
        if disabled {
            tracing::info!(
                target: "gwt::index",
                worktree = %project_root.display(),
                "automatic project index bootstrap disabled by environment"
            );
            return ProjectIndexBootstrapRequest::SkippedDisabled;
        }
        self.spawn_with(proxy, project_root, bootstrap, status_probe)
    }

    /// Spawn a background task that performs a single per-cell rebuild for
    /// `(project_root, scope, worktree_hash?)`. The closure runs on the spawned
    /// thread and is responsible for emitting any per-cell `ProjectIndexStatus`
    /// events the caller needs (the service itself only handles deduplication).
    ///
    /// Returns `AlreadyRunning` if another rebuild for the same key is already
    /// in flight; bootstrap and rebuild tasks for the same project but
    /// different keys proceed in parallel.
    pub(crate) fn spawn_rebuild_with<R>(
        &self,
        project_root: PathBuf,
        scope: IndexRebuildScope,
        worktree_hash: Option<String>,
        rebuild: R,
    ) -> ProjectIndexBootstrapRequest
    where
        R: FnOnce() + Send + 'static,
    {
        let project_key = normalize_project_root(&project_root);
        let project_root_label = project_key.display().to_string();
        let key = IndexInFlightKey::Rebuild {
            project_root: project_key.clone(),
            scope,
            worktree_hash: worktree_hash.clone(),
        };
        if !self.try_reserve(key.clone()) {
            tracing::debug!(
                target: "gwt::index",
                worktree = %project_root_label,
                scope = scope.label(),
                worktree_hash = ?worktree_hash,
                "project index rebuild already running for cell"
            );
            return ProjectIndexBootstrapRequest::AlreadyRunning;
        }
        self.invalidate_full_status(&project_key);
        // This is the explicit user rebuild path, not the auto-repair spawner.
        self.reset_auto_repair(&project_key);

        let in_flight = self.in_flight.clone();
        let key_for_thread = key.clone();
        let service_for_thread = self.clone();
        let project_key_for_thread = project_key.clone();
        let log_span = tracing::Span::current();
        let spawn_result = thread::Builder::new()
            .name("gwt-index-rebuild".to_string())
            .spawn(move || {
                let _log_scope = log_span.enter();
                let _guard = InFlightGuard {
                    in_flight,
                    key: key_for_thread,
                };
                rebuild();
                service_for_thread.invalidate_full_status(&project_key_for_thread);
            });

        match spawn_result {
            Ok(_) => ProjectIndexBootstrapRequest::Spawned,
            Err(error) => {
                self.release(&key);
                tracing::warn!(
                    target: "gwt::index",
                    error = %error,
                    "failed to spawn project index rebuild background task"
                );
                ProjectIndexBootstrapRequest::SpawnFailed
            }
        }
    }

    /// Synchronously acquire the rebuild key for `(project_root, scope,
    /// worktree_hash?)`, run `body`, then release. Returns `body`'s result,
    /// or an error string if the key is already held by another task. Used
    /// by [`ServiceBackedRebuildSpawner`] so orchestrator + per-cell IPC
    /// share the same dedup primitive.
    pub(crate) fn run_rebuild_with_lock<F>(
        &self,
        project_root: &Path,
        scope: IndexRebuildScope,
        worktree_hash: Option<&str>,
        body: F,
    ) -> Result<(), String>
    where
        F: FnOnce() -> Result<(), String>,
    {
        let key = IndexInFlightKey::Rebuild {
            project_root: normalize_project_root(project_root),
            scope,
            worktree_hash: worktree_hash.map(String::from),
        };
        if !self.try_reserve(key.clone()) {
            return Err(format!(
                "rebuild for scope={} worktree_hash={:?} is already in progress",
                scope.label(),
                worktree_hash
            ));
        }
        let result = body();
        self.invalidate_full_status(project_root);
        self.release(&key);
        result
    }

    fn decorate_auto_repair_status(
        &self,
        project_root: &Path,
        status: &mut gwt::ProjectIndexStatusView,
    ) {
        if status.state != gwt::ProjectIndexStatusState::RepairRequired {
            return;
        }
        if let Some(reason) = self
            .auto_repair
            .lock()
            .expect("auto-repair state")
            .get(project_root)
            .and_then(|state| state.reason(Instant::now()))
        {
            status.detail = format!("{reason}: {}", status.detail);
        }
    }

    fn reset_auto_repair(&self, project_root: &Path) {
        let mut states = self.auto_repair.lock().expect("auto-repair state");
        if let Some(state) = states.get_mut(project_root) {
            state.unchanged = 0;
            state.retry_at = None;
        }
    }

    fn begin_auto_repair(&self, project_root: &Path, now: Instant) -> Result<bool, String> {
        let mut states = self.auto_repair.lock().expect("auto-repair state");
        let state = states.entry(project_root.to_path_buf()).or_default();
        if state.running {
            return Ok(false);
        }
        if let Some(reason) = state.reason(now) {
            return Err(reason);
        }
        state.running = true;
        Ok(true)
    }

    fn finish_auto_repair(
        &self,
        project_root: &Path,
        initial_target_count: usize,
        view: &mut gwt::ProjectIndexStatusView,
        now: Instant,
    ) {
        let remaining =
            gwt::collect_unhealthy_rebuild_targets_for_project_root(&view.scopes, project_root)
                .len();
        let improved = view.state == gwt::ProjectIndexStatusState::Ready
            || (view.state == gwt::ProjectIndexStatusState::RepairRequired
                && remaining < initial_target_count);
        let mut states = self.auto_repair.lock().expect("auto-repair state");
        let state = states.get_mut(project_root).expect("admitted auto-repair");
        state.running = false;
        if improved {
            state.unchanged = 0;
            state.retry_at = None;
        } else {
            state.unchanged += 1;
            state.retry_at = Some(now + AUTO_REPAIR_BACKOFF * (1 << (state.unchanged - 1)));
            if let Some(reason) = state.reason(now) {
                view.detail = format!("{reason}: {}", view.detail);
                tracing::warn!(target: "gwt::index", worktree = %project_root.display(),
                    unchanged_attempts = state.unchanged, reason = %view.detail,
                    "project index auto-repair did not improve status");
            }
        }
    }

    fn try_reserve(&self, key: IndexInFlightKey) -> bool {
        let mut in_flight = self.in_flight.lock().expect("project index in-flight set");
        in_flight.insert(key)
    }

    fn is_reserved(&self, key: &IndexInFlightKey) -> bool {
        self.in_flight
            .lock()
            .expect("project index in-flight set")
            .contains(key)
    }

    fn release(&self, key: &IndexInFlightKey) {
        if let Ok(mut in_flight) = self.in_flight.lock() {
            in_flight.remove(key);
        }
    }
}

/// Wraps [`ProjectIndexBootstrapService`] and a rebuild runner so the
/// orchestrator and per-cell IPC share the same dedup + invocation path.
pub(crate) struct ServiceBackedRebuildSpawner {
    service: ProjectIndexBootstrapService,
    rebuild_runner: Arc<gwt::IndexRebuildRunnerFn>,
}

impl ServiceBackedRebuildSpawner {
    pub(crate) fn new(
        service: ProjectIndexBootstrapService,
        runner: Arc<gwt::IndexRebuildRunnerFn>,
    ) -> Self {
        Self {
            service,
            rebuild_runner: runner,
        }
    }

    pub(crate) fn with_default_runner(service: ProjectIndexBootstrapService) -> Self {
        Self::new(
            service,
            Arc::new(|project_root: &Path, scope, worktree_hash: Option<&str>| {
                ensure_project_index_runtime_for_rebuild()?;
                gwt::default_rebuild_runner(project_root, scope, worktree_hash)
            }),
        )
    }
}

impl gwt::IndexRebuildSpawner for ServiceBackedRebuildSpawner {
    fn rebuild(
        &self,
        project_root: &Path,
        scope: IndexRebuildScope,
        worktree_hash: Option<&str>,
    ) -> Result<(), String> {
        self.service
            .run_rebuild_with_lock(project_root, scope, worktree_hash, || {
                (self.rebuild_runner)(project_root, scope, worktree_hash)
            })
    }
}

/// Spawn a per-cell rebuild for `(project_root, scope, worktree_hash?)` in
/// the background. The cell is keyed in the in-flight set so concurrent
/// requests for the same cell are coalesced; bootstrap and other cells
/// proceed in parallel. SPEC-1939 US-5 / T-IDX-102.
pub(crate) fn spawn_per_cell_rebuild(
    service: ProjectIndexBootstrapService,
    proxy: AppEventProxy,
    project_root: PathBuf,
    scope: IndexRebuildScope,
    worktree_hash: Option<String>,
) -> ProjectIndexBootstrapRequest {
    spawn_per_cell_rebuild_with(
        service,
        proxy,
        project_root,
        scope,
        worktree_hash,
        // Per-cell rebuilds are user-initiated: manual priority so they
        // preempt background repair for the heavy lease (FR-383).
        Arc::new(|project_root: &Path, scope, worktree_hash: Option<&str>| {
            ensure_project_index_runtime_for_rebuild()?;
            gwt::manual_rebuild_runner(project_root, scope, worktree_hash)
        }),
        Arc::new(|path: &Path| -> gwt::ProjectIndexStatusView {
            gwt::global_aggregated_status_cache().invalidate(path);
            gwt::aggregate_project_index_status_for_path(path)
        }),
    )
}

/// Test-friendly variant of [`spawn_per_cell_rebuild`] that injects a custom
/// rebuild runner and final-status provider so unit tests can drive the IPC
/// path without invoking real Python.
pub(crate) fn spawn_per_cell_rebuild_with(
    service: ProjectIndexBootstrapService,
    proxy: AppEventProxy,
    project_root: PathBuf,
    scope: IndexRebuildScope,
    worktree_hash: Option<String>,
    rebuild_runner: Arc<gwt::IndexRebuildRunnerFn>,
    final_status_provider: Arc<
        dyn Fn(&Path) -> gwt::ProjectIndexStatusView + Send + Sync + 'static,
    >,
) -> ProjectIndexBootstrapRequest {
    // Canonicalise so the proxy events share the same project_root key the
    // bootstrap path uses (`spawn_with` -> `normalize_project_root`).
    // Without this, the frontend `indexStatusByProjectRoot` would keep two
    // separate entries for the same project (raw vs canonical path),
    // breaking Settings.Index real-time updates after a per-cell rebuild.
    let canonical_project_root = normalize_project_root(&project_root);
    let project_root_label = canonical_project_root.display().to_string();
    let project_root_for_closure = canonical_project_root.clone();
    let worktree_hash_for_closure = worktree_hash.clone();
    let proxy_for_closure = proxy.clone();
    let rebuild_runner_for_closure = rebuild_runner.clone();
    let final_status_for_closure = final_status_provider.clone();

    service.spawn_rebuild_with(canonical_project_root, scope, worktree_hash, move || {
        let started_at = gwt_core::timestamp::UtcTimestamp::now();
        let cell = |state| {
            Some(gwt::ProjectIndexRebuildCell {
                scope,
                worktree_hash: worktree_hash_for_closure.clone(),
                state,
            })
        };
        // Optimistic transition: switch the badge to `repairing(0/1)`
        // immediately so observers see auto-rebuild start before the
        // rebuild actually completes.
        proxy_for_closure.send(UserEvent::ProjectIndexStatus {
            project_root: project_root_label.clone(),
            status: Box::new(gwt::ProjectIndexStatusView {
                state: gwt::ProjectIndexStatusState::Repairing,
                detail: format!(
                    "Rebuilding {} (worktree={:?})",
                    scope.label(),
                    worktree_hash_for_closure
                ),
                repair_started_at: Some(started_at),
                progress: Some(gwt::RebuildProgress {
                    scopes_done: 0,
                    scopes_total: 1,
                }),
                scopes: gwt::ProjectIndexScopes::default(),
                worktrees: std::collections::BTreeMap::new(),
                coverage: None,
                rebuild: cell(gwt::ProjectIndexRebuildState::Running),
            }),
        });

        let result = rebuild_runner_for_closure(
            &project_root_for_closure,
            scope,
            worktree_hash_for_closure.as_deref(),
        );

        let mut final_view = match &result {
            Ok(()) => final_status_for_closure(&project_root_for_closure),
            Err(error) => gwt::ProjectIndexStatusView::new(
                gwt::ProjectIndexStatusState::Error,
                format!("Rebuild {} failed: {error}", scope.label()),
            ),
        };
        final_view.rebuild = cell(match result {
            Ok(()) => gwt::ProjectIndexRebuildState::Done,
            Err(_) => gwt::ProjectIndexRebuildState::Failed,
        });
        proxy_for_closure.send(UserEvent::ProjectIndexStatus {
            project_root: project_root_label.clone(),
            status: Box::new(final_view),
        });
    })
}

/// Trigger the auto-rebuild orchestrator for `project_root` if the freshly
/// emitted status reports `RepairRequired`. The orchestrator runs in its own
/// background thread and re-emits `ProjectIndexStatus` events through the
/// proxy; the global aggregator cache is invalidated before re-aggregating
/// the final status so observers see the post-rebuild health.
pub(crate) fn trigger_auto_repair_for_project(
    service: ProjectIndexBootstrapService,
    proxy: AppEventProxy,
    project_root: PathBuf,
    initial_status: &gwt::ProjectIndexStatusView,
) -> Option<thread::JoinHandle<()>> {
    let spawner = ServiceBackedRebuildSpawner::with_default_runner(service.clone());
    trigger_auto_repair_for_project_with(
        service,
        proxy,
        project_root,
        initial_status,
        spawner,
        |path| {
            gwt::global_aggregated_status_cache().invalidate(path);
            gwt::aggregate_current_worktree_index_status_for_path(path)
        },
        Instant::now,
    )
}

fn trigger_auto_repair_for_project_with<S, P, C>(
    service: ProjectIndexBootstrapService,
    proxy: AppEventProxy,
    project_root: PathBuf,
    initial_status: &gwt::ProjectIndexStatusView,
    spawner: S,
    final_status_provider: P,
    clock: C,
) -> Option<thread::JoinHandle<()>>
where
    S: gwt::IndexRebuildSpawner,
    P: FnOnce(&Path) -> gwt::ProjectIndexStatusView + Send + 'static,
    C: Fn() -> Instant + Send + 'static,
{
    let project_root = normalize_project_root(&project_root);
    if initial_status.state != gwt::ProjectIndexStatusState::RepairRequired {
        if initial_status.state == gwt::ProjectIndexStatusState::Ready {
            service.reset_auto_repair(&project_root);
        }
        return None;
    }
    let project_root_label = project_root.display().to_string();
    let project_root_for_sink = project_root.clone();
    let targets = gwt::collect_unhealthy_rebuild_targets_for_project_root(
        &initial_status.scopes,
        &project_root,
    );
    if targets.is_empty() {
        // An all-worktree view may still be degraded after this worktree recovers.
        service.reset_auto_repair(&project_root);
        tracing::info!(
            target: "gwt::index",
            worktree = %project_root_label,
            "skipping startup auto-rebuild because only inactive worktree scopes require repair"
        );
        return None;
    }
    match service.begin_auto_repair(&project_root, clock()) {
        Ok(true) => {}
        Ok(false) => return None,
        Err(reason) => {
            let mut view = initial_status.clone();
            view.detail = format!("{reason}: {}", view.detail);
            proxy.send(UserEvent::ProjectIndexStatus {
                project_root: project_root_label,
                status: Box::new(view),
            });
            return None;
        }
    }
    let target_count = targets.len();
    let service_for_sink = service.clone();
    let event_sink = move |mut view: gwt::ProjectIndexStatusView| {
        if view.state != gwt::ProjectIndexStatusState::Repairing {
            service_for_sink.finish_auto_repair(
                &project_root_for_sink,
                target_count,
                &mut view,
                clock(),
            );
        }
        proxy.send(UserEvent::ProjectIndexStatus {
            project_root: project_root_for_sink.display().to_string(),
            status: Box::new(view),
        });
    };
    tracing::info!(
        target: "gwt::index",
        worktree = %project_root_label,
        target_count = targets.len(),
        "kicking auto-rebuild orchestrator after repair_required status"
    );
    let handle = gwt::auto_repair_unhealthy_targets(
        project_root.clone(),
        initial_status,
        targets,
        spawner,
        final_status_provider,
        event_sink,
    );
    if handle.is_none() {
        if let Some(state) = service
            .auto_repair
            .lock()
            .expect("auto-repair state")
            .get_mut(&project_root)
        {
            state.running = false;
        }
    }
    handle
}

struct InFlightGuard {
    in_flight: Arc<Mutex<HashSet<IndexInFlightKey>>>,
    key: IndexInFlightKey,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        if let Ok(mut in_flight) = self.in_flight.lock() {
            in_flight.remove(&self.key);
        }
    }
}

fn normalize_project_root(project_root: &Path) -> PathBuf {
    dunce::canonicalize(project_root).unwrap_or_else(|_| project_root.to_path_buf())
}

/// SPEC #1939 Phase 71 AS-32: status is read-only, so runtime provisioning
/// moved to the owners that actually spawn a runner. Every GUI-driven rebuild
/// ensures the versioned runtime right before its coordinated build.
fn ensure_project_index_runtime_for_rebuild() -> Result<(), String> {
    gwt_core::runtime::ensure_project_index_runtime()
        .map(|_| ())
        .map_err(|error| gwt_core::runtime::project_index_runtime_error_text(&error))
}

/// Poll interval for the host-wide Refresh Broker drain (SPEC #1939 FR-415).
/// Background targets become claimable 30 s after their last dirty event, so
/// a few-second poll keeps admission latency small without busy-waiting.
const REFRESH_BROKER_POLL_INTERVAL: Duration = Duration::from_secs(5);

/// How long after the start of one look for changed index sources the next one
/// starts. Looking lists and stats every file of every open project, so a host
/// with more files looks less often and the share of a core it costs stays
/// below 0.3% (Issue #8121). After a look that failed the wait stays at the
/// quiet period.
fn source_poll_wait(last_poll: Option<Duration>) -> Duration {
    let quiet = gwt_core::index::broker::DEFAULT_REFRESH_QUIET_PERIOD;
    last_poll.map_or(quiet, |last_poll| {
        (last_poll * 400).clamp(quiet, Duration::from_secs(300))
    })
}

/// When the sources were looked at.
struct SourceLooks {
    /// The last look at all of them, and how long it took if it succeeded.
    all: (Instant, Option<Duration>),
    /// The last look of either kind.
    any: Instant,
}

impl SourceLooks {
    /// The look that is due at `now`. While an index waits for its sources to
    /// stay quiet, those alone are looked at each quiet period: working seats
    /// change some of them all the time, and the files of every other project
    /// need not be listed for that.
    fn due(&self, now: Instant, settling: bool) -> Option<gwt::index_worker::SourceLook> {
        use gwt::index_worker::SourceLook;
        let (looked_at, took) = self.all;
        if now.duration_since(looked_at) >= source_poll_wait(took) {
            return Some(SourceLook::All);
        }
        (settling && now.duration_since(self.any) >= source_poll_wait(None))
            .then_some(SourceLook::Settling)
    }
}

/// Request a fresh snapshot without carrying state from a completed worker.
pub(crate) fn request_project_index_refresh(proxy: &AppEventProxy, project_root: PathBuf) {
    let project_key = gwt_core::paths::resolve_project_scope(&project_root).hash;
    proxy.send(UserEvent::ProjectIndexRefreshRequested {
        project_key,
        project_root,
    });
}

/// Start the single process-wide drain for registered Refresh Broker targets.
pub(crate) fn ensure_refresh_broker_drain(proxy: AppEventProxy) {
    static DRAIN: OnceLock<()> = OnceLock::new();
    DRAIN.get_or_init(|| {
        let spawned = thread::Builder::new()
            .name("gwt-index-refresh-drain".to_string())
            .spawn(move || refresh_broker_drain_loop(proxy));
        if let Err(error) = spawned {
            tracing::warn!(
                target: "gwt::index",
                error = %error,
                "failed to spawn project index refresh broker drain"
            );
        }
    });
}

fn refresh_broker_drain_loop(proxy: AppEventProxy) {
    let broker = match RefreshBroker::open_default() {
        Ok(broker) => broker,
        Err(error) => {
            tracing::warn!(
                target: "gwt::index",
                error = %error,
                "refresh broker unavailable; project index refresh drain stopped"
            );
            return;
        }
    };
    let started = Instant::now();
    let mut looks = SourceLooks {
        all: (started, None),
        any: started,
    };
    loop {
        thread::sleep(REFRESH_BROKER_POLL_INTERVAL);
        let settling = gwt::index_worker::registered_project_index_is_settling(&broker);
        let now = Instant::now();
        if let Some(look) = looks.due(now, settling) {
            let took = match gwt::index_worker::poll_registered_project_index_sources(&broker, look)
            {
                Ok(()) => Some(now.elapsed()),
                Err(error) => {
                    tracing::warn!(target: "gwt::index", %error, "project index source poll failed");
                    None
                }
            };
            looks.any = now;
            if look == gwt::index_worker::SourceLook::All {
                looks.all = (now, took);
            }
        }
        let claim = match gwt::index_worker::claim_registered_project_index_refresh(&broker) {
            Ok(Some(claim)) => claim,
            Ok(None) => continue,
            Err(error) => {
                tracing::warn!(
                    target: "gwt::index",
                    error = %error,
                    "project index refresh claim failed"
                );
                continue;
            }
        };
        let claimed_root = gwt::index_worker::claimed_refresh_project_root(&claim);
        match gwt::index_worker::execute_claimed_project_index_refresh(claim) {
            Ok(project_root) => {
                gwt::global_aggregated_status_cache().invalidate(&project_root);
                request_project_index_refresh(&proxy, project_root);
            }
            Err(error) => {
                tracing::warn!(
                    target: "gwt::index",
                    error = %error,
                    "project index refresh claim execution failed"
                );
                // The screens say why the search tools could not be installed.
                if let Some(root) =
                    claimed_root.filter(|_| gwt_core::runtime::missing_search_tools().is_some())
                {
                    request_project_index_refresh(&proxy, root);
                }
            }
        }
    }
}

fn cached_aggregate_status_probe(project_root: &Path) -> gwt::ProjectIndexStatusView {
    gwt::global_aggregated_status_cache()
        .get_or_compute(project_root, gwt::aggregate_project_index_status_for_path)
}

fn current_worktree_status_probe(project_root: &Path) -> gwt::ProjectIndexStatusView {
    gwt::aggregate_current_worktree_index_status_for_path(project_root)
}

#[cfg(test)]
mod tests {
    use std::{
        path::Path,
        sync::{
            atomic::{AtomicUsize, Ordering},
            mpsc, Arc, Mutex,
        },
        time::Duration,
    };

    use tempfile::tempdir;

    use crate::{app_runtime::AppEventProxy, UserEvent};

    use super::IndexRebuildScope;

    /// How often a fixture re-reads a condition that has no notification. The
    /// loop around it is bounded by the hang guard; no verdict depends on this
    /// value.
    // test-hygiene: allow-short-duration Polling interval inside hang-guard loops; the observed condition decides.
    const POLL: Duration = Duration::from_millis(10);

    /// Retry delay handed to the service under test. It only sets how soon the
    /// service looks again; the released in-flight slot decides the outcome.
    // test-hygiene: allow-short-duration Retry delay the service under test consumes; the released slot decides.
    const RETRY_DELAY: Duration = Duration::from_millis(5);

    /// Settle window for negative assertions: nothing is emitted to wait for,
    /// and load can only delay a wrongly scheduled action, so a correct
    /// service never fails on it.
    // test-hygiene: allow-short-duration Settle window for a negative assertion; load cannot turn it into a failure.
    const SETTLE: Duration = Duration::from_millis(50);

    /// Wait for `observe` to yield a value. A value that never arrives is a
    /// hang, not a slow run, so the only bound is the hang guard.
    fn wait_for<T>(what: &str, mut observe: impl FnMut() -> Option<T>) -> T {
        let started = std::time::Instant::now();
        loop {
            if let Some(value) = observe() {
                return value;
            }
            assert!(
                // test-hygiene: allow-wall-clock-deadline Hang guard only; the observed condition decides the verdict.
                started.elapsed() < gwt_core::deadline_budget::HANG_GUARD,
                "timed out waiting for {what}"
            );
            std::thread::sleep(POLL);
        }
    }

    #[test]
    fn a_slow_source_poll_waits_longer_before_the_next_one() {
        let wait = |millis| super::source_poll_wait(Some(Duration::from_millis(millis))).as_secs();
        assert_eq!(wait(0), 30);
        assert_eq!(wait(75), 30);
        assert_eq!(wait(250), 100);
        assert_eq!(wait(5_000), 300);
        assert_eq!(super::source_poll_wait(None).as_secs(), 30);
    }

    /// Issue #8121: while seats work, some index always waits for its sources
    /// to stay quiet. Only those are looked at before its deadline.
    #[test]
    fn a_settling_index_does_not_hasten_the_look_at_all_sources() {
        use gwt::index_worker::SourceLook;
        let start = std::time::Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let looks = |took, any| super::SourceLooks {
            all: (start, took),
            any: at(any),
        };
        let slow = Some(Duration::from_secs(5));
        assert_eq!(looks(slow, 0).due(at(29), true), None);
        assert_eq!(looks(slow, 0).due(at(30), true), Some(SourceLook::Settling));
        assert_eq!(looks(slow, 0).due(at(299), false), None);
        assert_eq!(looks(slow, 280).due(at(299), true), None);
        assert_eq!(looks(slow, 280).due(at(300), true), Some(SourceLook::All));
        assert_eq!(looks(None, 0).due(at(30), false), Some(SourceLook::All));
    }

    #[test]
    fn auto_repair_backs_off_and_stops_three_unchanged_results() {
        let service = super::ProjectIndexBootstrapService::new_for_test_with_bootstrap_cooldown(
            Duration::from_secs(3600),
        );
        let temp = tempdir().unwrap();
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let root = temp.path().to_path_buf();
        let (proxy, events) = AppEventProxy::stub();
        let calls = Arc::new(AtomicUsize::new(0));
        let runner_calls = calls.clone();
        let runner: Arc<gwt::IndexRebuildRunnerFn> = Arc::new(move |_, _, _| {
            runner_calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        });
        let mut status = gwt::ProjectIndexStatusView::new(
            gwt::ProjectIndexStatusState::RepairRequired,
            "one unhealthy scope",
        );
        status.scopes.memory = Some(gwt::ScopeHealthView::unhealthy("manifest_missing"));
        let clock = Arc::new(Mutex::new(std::time::Instant::now()));
        let attempt = |root: &std::path::Path, status: &gwt::ProjectIndexStatusView| {
            let final_status = status.clone();
            let clock = clock.clone();
            super::trigger_auto_repair_for_project_with(
                service.clone(),
                proxy.clone(),
                root.to_path_buf(),
                status,
                super::ServiceBackedRebuildSpawner::new(service.clone(), runner.clone()),
                move |_| final_status,
                move || *clock.lock().unwrap(),
            )
        };

        for delay in [30, 60] {
            attempt(&root, &status).unwrap().join().unwrap();
            assert!(
                attempt(&root, &status).is_none(),
                "retry before backoff must not rebuild"
            );
            let latest = events
                .lock()
                .unwrap()
                .iter()
                .rev()
                .find_map(|event| match event {
                    UserEvent::ProjectIndexStatus { status, .. } => Some(status.detail.clone()),
                    _ => None,
                })
                .unwrap();
            assert!(latest.contains(&format!("{delay}s")), "{latest}");
            *clock.lock().unwrap() += Duration::from_secs(delay);
        }
        attempt(&root, &status).unwrap().join().unwrap();
        *clock.lock().unwrap() += Duration::from_secs(3600);
        for _ in 0..100 {
            assert!(attempt(&root, &status).is_none());
        }
        assert_eq!(
            calls.load(Ordering::SeqCst),
            3,
            "unchanged successful rebuilds must stop"
        );
        let latest = events
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find_map(|event| match event {
                UserEvent::ProjectIndexStatus { status, .. } => Some(status.detail.clone()),
                _ => None,
            })
            .unwrap();
        assert!(latest.contains("stopped after 3"), "{latest}");
        assert!(latest.contains("manual rebuild"), "{latest}");

        // A reconnect or cached full refresh must retain the diagnostic.
        let canonical_root = super::normalize_project_root(&root);
        let label = canonical_root.display().to_string();
        service.record_bootstrap_status(&root, &status);
        service.emit_full_status_if_changed(&proxy, &root, &label, status.clone());
        for cached in [
            service.bootstrap_completed_recently(&root, &label).unwrap(),
            service.fresh_full_status(&root, &label).unwrap(),
        ] {
            assert!(
                cached.detail.contains("stopped after 3"),
                "{}",
                cached.detail
            );
        }

        // Another worktree has its own budget; manual rebuild is an explicit retry.
        attempt(&temp.path().join("other"), &status)
            .unwrap()
            .join()
            .unwrap();
        let mut inactive_only = status.clone();
        inactive_only.scopes.memory = Some(gwt::ScopeHealthView::ready(1));
        inactive_only.scopes.files.insert(
            "inactive-worktree".into(),
            gwt::ScopeHealthView::unhealthy("manifest_missing"),
        );
        assert!(attempt(&root, &inactive_only).is_none());
        attempt(&root, &status).unwrap().join().unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 5);
        assert_eq!(
            service.spawn_rebuild_with(root.clone(), IndexRebuildScope::Files, None, || {}),
            super::ProjectIndexBootstrapRequest::Spawned,
        );
        attempt(&root, &status).unwrap().join().unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 6);

        // A genuinely healthy status also clears old failure history.
        let ready = gwt::ProjectIndexStatusView::new(gwt::ProjectIndexStatusState::Ready, "ready");
        assert!(attempt(&root, &ready).is_none());
        attempt(&root, &status).unwrap().join().unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 7);
    }

    #[test]
    fn disabled_automatic_bootstrap_starts_no_background_work() {
        let service = super::ProjectIndexBootstrapService::new_for_test();
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (proxy, events) = AppEventProxy::stub();
        let bootstrap_calls = Arc::new(AtomicUsize::new(0));
        let status_calls = Arc::new(AtomicUsize::new(0));
        let bootstrap_calls_for_request = bootstrap_calls.clone();
        let status_calls_for_request = status_calls.clone();

        let request = service.spawn_automatic_with(
            proxy,
            temp.path().to_path_buf(),
            true,
            move |_project_root: &Path| {
                bootstrap_calls_for_request.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
            move |_project_root| {
                status_calls_for_request.fetch_add(1, Ordering::SeqCst);
                gwt::ProjectIndexStatusView::new(gwt::ProjectIndexStatusState::Ready, "ready")
            },
        );

        assert_eq!(
            request,
            super::ProjectIndexBootstrapRequest::SkippedDisabled
        );
        assert_eq!(bootstrap_calls.load(Ordering::SeqCst), 0);
        assert_eq!(status_calls.load(Ordering::SeqCst), 0);
        assert!(events.lock().expect("events").is_empty());
    }

    fn wait_for_project_status(
        events: &Arc<Mutex<Vec<UserEvent>>>,
        expected_project_root: &str,
        expected_state: gwt::ProjectIndexStatusState,
    ) -> gwt::ProjectIndexStatusView {
        wait_for("project index status", || {
            let recorded = events.lock().expect("events");
            recorded.iter().find_map(|event| match event {
                UserEvent::ProjectIndexStatus {
                    project_root,
                    status,
                } if project_root == expected_project_root && status.state == expected_state => {
                    Some((**status).clone())
                }
                _ => None,
            })
        })
    }

    fn wait_for_project_status_detail(
        events: &Arc<Mutex<Vec<UserEvent>>>,
        expected_project_root: &str,
        expected_detail: &str,
    ) -> gwt::ProjectIndexStatusView {
        wait_for(
            &format!("project index status detail {expected_detail}"),
            || {
                let recorded = events.lock().expect("events");
                recorded.iter().find_map(|event| match event {
                    UserEvent::ProjectIndexStatus {
                        project_root,
                        status,
                    } if project_root == expected_project_root
                        && status.detail == expected_detail =>
                    {
                        Some((**status).clone())
                    }
                    _ => None,
                })
            },
        )
    }

    #[test]
    fn duplicate_background_bootstrap_requests_for_same_project_are_coalesced() {
        use tracing_subscriber::{layer::SubscriberExt, Layer};
        #[derive(Clone)]
        struct ScopeCapture(Arc<Mutex<Vec<String>>>, std::thread::ThreadId);
        impl<S> Layer<S> for ScopeCapture
        where
            S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
        {
            fn on_enter(
                &self,
                id: &tracing::span::Id,
                ctx: tracing_subscriber::layer::Context<'_, S>,
            ) {
                if std::thread::current().id() != self.1 {
                    if let Some(span) = ctx.span(id) {
                        *self.0.lock().unwrap() = span
                            .scope()
                            .map(|span| span.metadata().name().to_owned())
                            .collect();
                    }
                }
            }
        }

        let captured = Arc::new(Mutex::new(Vec::new()));
        let dispatch = tracing::Dispatch::new(
            tracing_subscriber::registry()
                .with(ScopeCapture(captured.clone(), std::thread::current().id())),
        );
        let _subscriber = tracing::dispatcher::set_default(&dispatch);
        let parent = tracing::info_span!("project_a");
        assert!(!parent.is_disabled(), "test parent span must be enabled");
        let service = super::ProjectIndexBootstrapService::new_for_test();
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let expected_project_root = dunce::canonicalize(temp.path())
            .unwrap_or_else(|_| temp.path().to_path_buf())
            .display()
            .to_string();
        let (proxy, events) = AppEventProxy::stub();
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let call_count = Arc::new(AtomicUsize::new(0));
        let first_call_count = call_count.clone();

        let first = parent.in_scope(|| {
            service.spawn_with(
                proxy.clone(),
                temp.path().to_path_buf(),
                move |_project_root: &Path| {
                    first_call_count.fetch_add(1, Ordering::SeqCst);
                    started_tx.send(()).expect("signal bootstrap start");
                    gwt_core::test_support::recv_event(&release_rx, "bootstrap release");
                    Ok(())
                },
                |_project_root| {
                    gwt::ProjectIndexStatusView::new(gwt::ProjectIndexStatusState::Ready, "ready")
                },
            )
        });
        gwt_core::test_support::recv_event(&started_rx, "background bootstrap start");

        let second = service.spawn_with(
            proxy,
            temp.path().to_path_buf(),
            |_project_root| unreachable!("duplicate bootstrap should not run"),
            |_project_root| unreachable!("duplicate status probe should not run"),
        );

        assert_eq!(first, super::ProjectIndexBootstrapRequest::Spawned);
        assert_eq!(second, super::ProjectIndexBootstrapRequest::AlreadyRunning);
        assert_eq!(call_count.load(Ordering::SeqCst), 1);

        release_tx.send(()).expect("release bootstrap");
        let status = wait_for_project_status(
            &events,
            &expected_project_root,
            gwt::ProjectIndexStatusState::Ready,
        );
        assert_eq!(status.detail, "ready");
        assert!(
            captured
                .lock()
                .unwrap()
                .iter()
                .any(|name| name == "project_a"),
            "index worker must retain the requesting project span: {:?}",
            captured.lock().unwrap()
        );
    }

    // SPEC-2359 W-17 (FR-400): a reconnect storm replays frontend_ready on
    // every re-established WebSocket; each one used to restart the whole
    // bootstrap + status probe. Within the cooldown after a completed
    // bootstrap, repeat requests must reuse the cached status instead.
    #[test]
    fn completed_bootstrap_is_not_restarted_within_cooldown() {
        let service = super::ProjectIndexBootstrapService::new_for_test_with_bootstrap_cooldown(
            Duration::from_secs(60),
        );
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let expected_project_root = dunce::canonicalize(temp.path())
            .unwrap_or_else(|_| temp.path().to_path_buf())
            .display()
            .to_string();
        let (proxy, events) = AppEventProxy::stub();
        let call_count = Arc::new(AtomicUsize::new(0));
        let first_call_count = call_count.clone();

        let first = service.spawn_with(
            proxy.clone(),
            temp.path().to_path_buf(),
            move |_project_root: &Path| {
                first_call_count.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
            |_project_root| {
                gwt::ProjectIndexStatusView::new(gwt::ProjectIndexStatusState::Ready, "ready")
            },
        );
        assert_eq!(first, super::ProjectIndexBootstrapRequest::Spawned);
        let status = wait_for_project_status(
            &events,
            &expected_project_root,
            gwt::ProjectIndexStatusState::Ready,
        );
        assert_eq!(status.detail, "ready");

        // Reconnect-storm replay: another frontend_ready right after the
        // bootstrap completed.
        let second = service.spawn_with(
            proxy,
            temp.path().to_path_buf(),
            |_project_root| -> Result<(), String> {
                unreachable!("bootstrap must not restart within the cooldown")
            },
            |_project_root| -> gwt::ProjectIndexStatusView {
                unreachable!("status probe must not restart within the cooldown")
            },
        );

        assert_eq!(
            second,
            super::ProjectIndexBootstrapRequest::SkippedFresh,
            "repeat request within the cooldown is skipped"
        );
        assert_eq!(call_count.load(Ordering::SeqCst), 1);

        // The cached status is re-emitted so a freshly-loaded page still
        // populates its status cell without a new sweep.
        let ready_count = events
            .lock()
            .expect("events")
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    UserEvent::ProjectIndexStatus { project_root, status }
                        if project_root == &expected_project_root && status.detail == "ready"
                )
            })
            .count();
        assert_eq!(ready_count, 2, "cached status replayed to the new client");
    }

    #[test]
    fn refresh_completion_updates_status_without_registering_another_bootstrap() {
        let service = super::ProjectIndexBootstrapService::default();
        let temp = tempdir().expect("tempdir");
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let root = dunce::canonicalize(temp.path()).expect("canonical root");
        let (proxy, events) = AppEventProxy::stub();
        let calls = Arc::new(AtomicUsize::new(0));
        let initial_calls = calls.clone();
        service.spawn_with(
            proxy.clone(),
            root.clone(),
            move |_| {
                initial_calls.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
            |_| gwt::ProjectIndexStatusView::new(gwt::ProjectIndexStatusState::Ready, "before"),
        );
        wait_for_project_status_detail(&events, &root.display().to_string(), "before");

        // A completed refresh changes health, but observing it must neither
        // submit a new epoch nor start automatic repair for this status.
        service.refresh_after_completion_with(proxy.clone(), root.clone(), |_| {
            gwt::ProjectIndexStatusView::new(gwt::ProjectIndexStatusState::RepairRequired, "after")
        });
        wait_for_project_status_detail(&events, &root.display().to_string(), "after");

        let replay_calls = calls.clone();
        assert_eq!(
            service.spawn_with(
                proxy,
                root,
                move |_| {
                    replay_calls.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                },
                |_| unreachable!("completion status must be cached for reconnect"),
            ),
            super::ProjectIndexBootstrapRequest::SkippedFresh
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(events.lock().expect("events").iter().all(|event| {
            matches!(event, UserEvent::ProjectIndexStatus { status, .. } if status.detail == "before" || status.detail == "after")
        }));
    }

    #[test]
    fn full_status_refresh_retries_after_startup_bootstrap_coalesces() {
        let service = super::ProjectIndexBootstrapService::new_for_test();
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let expected_project_root = dunce::canonicalize(temp.path())
            .unwrap_or_else(|_| temp.path().to_path_buf())
            .display()
            .to_string();
        let (proxy, events) = AppEventProxy::stub();
        let (startup_started_tx, startup_started_rx) = mpsc::channel();
        let (release_startup_tx, release_startup_rx) = mpsc::channel();
        let (full_probe_tx, full_probe_rx) = mpsc::channel();
        let full_probe_calls = Arc::new(AtomicUsize::new(0));
        let full_probe_calls_for_closure = full_probe_calls.clone();

        let startup = service.spawn_with(
            proxy.clone(),
            temp.path().to_path_buf(),
            move |_project_root: &Path| {
                startup_started_tx
                    .send(())
                    .expect("signal startup bootstrap start");
                gwt_core::test_support::recv_event(
                    &release_startup_rx,
                    "startup bootstrap release",
                );
                Ok(())
            },
            |_project_root| {
                gwt::ProjectIndexStatusView::new(
                    gwt::ProjectIndexStatusState::Ready,
                    "startup current",
                )
            },
        );
        assert_eq!(startup, super::ProjectIndexBootstrapRequest::Spawned);
        gwt_core::test_support::recv_event(
            &startup_started_rx,
            "startup bootstrap holding the in-flight key",
        );

        let full = service.spawn_full_status_refresh_with_retry(
            proxy.clone(),
            temp.path().to_path_buf(),
            Arc::new(|_project_root: &Path| Ok(())),
            Arc::new(move |_project_root: &Path| {
                full_probe_calls_for_closure.fetch_add(1, Ordering::SeqCst);
                full_probe_tx.send(()).expect("signal full probe");
                gwt::ProjectIndexStatusView::new(gwt::ProjectIndexStatusState::Ready, "full table")
            }),
            RETRY_DELAY,
        );
        assert_eq!(full, super::ProjectIndexBootstrapRequest::AlreadyRunning);
        assert!(
            full_probe_rx
                // test-hygiene: allow-wall-clock-deadline Settle window for a negative assertion; load cannot turn it into a failure.
                .recv_timeout(SETTLE)
                .is_err(),
            "full status probe must not run until the startup bootstrap releases"
        );

        release_startup_tx
            .send(())
            .expect("release startup bootstrap");
        let startup_status =
            wait_for_project_status_detail(&events, &expected_project_root, "startup current");
        assert_eq!(startup_status.state, gwt::ProjectIndexStatusState::Ready);
        gwt_core::test_support::recv_event(
            &full_probe_rx,
            "queued full status probe after startup",
        );
        let full_status =
            wait_for_project_status_detail(&events, &expected_project_root, "full table");
        assert_eq!(full_status.state, gwt::ProjectIndexStatusState::Ready);
        assert_eq!(full_probe_calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn duplicate_full_status_refresh_requests_collapse_without_queued_second_probe() {
        let service = super::ProjectIndexBootstrapService::new_for_test();
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let expected_project_root = dunce::canonicalize(temp.path())
            .unwrap_or_else(|_| temp.path().to_path_buf())
            .display()
            .to_string();
        let (proxy, events) = AppEventProxy::stub();
        let (full_started_tx, full_started_rx) = mpsc::channel();
        let (release_full_tx, release_full_rx) = mpsc::channel();
        let release_full_rx = Arc::new(Mutex::new(release_full_rx));
        let full_probe_calls = Arc::new(AtomicUsize::new(0));
        let first_probe_calls = full_probe_calls.clone();
        let release_full_rx_for_closure = release_full_rx.clone();

        let first = service.spawn_full_status_refresh_with_retry(
            proxy.clone(),
            temp.path().to_path_buf(),
            Arc::new(move |_project_root: &Path| {
                full_started_tx.send(()).expect("signal full refresh start");
                gwt_core::test_support::recv_event(
                    &release_full_rx_for_closure
                        .lock()
                        .expect("release receiver"),
                    "full refresh release",
                );
                Ok(())
            }),
            Arc::new(move |_project_root: &Path| {
                first_probe_calls.fetch_add(1, Ordering::SeqCst);
                gwt::ProjectIndexStatusView::new(gwt::ProjectIndexStatusState::Ready, "full table")
            }),
            RETRY_DELAY,
        );
        assert_eq!(first, super::ProjectIndexBootstrapRequest::Spawned);
        gwt_core::test_support::recv_event(
            &full_started_rx,
            "first full refresh holding the in-flight slot",
        );

        let duplicate_probe_calls = full_probe_calls.clone();
        let duplicate = service.spawn_full_status_refresh_with_retry(
            proxy.clone(),
            temp.path().to_path_buf(),
            Arc::new(|_project_root: &Path| Ok(())),
            Arc::new(move |_project_root: &Path| {
                duplicate_probe_calls.fetch_add(1, Ordering::SeqCst);
                gwt::ProjectIndexStatusView::new(
                    gwt::ProjectIndexStatusState::Ready,
                    "duplicate full table",
                )
            }),
            RETRY_DELAY,
        );
        assert_eq!(
            duplicate,
            super::ProjectIndexBootstrapRequest::AlreadyRunning
        );

        release_full_tx.send(()).expect("release full refresh");
        let full_status =
            wait_for_project_status_detail(&events, &expected_project_root, "full table");
        assert_eq!(full_status.state, gwt::ProjectIndexStatusState::Ready);
        // A collapsed duplicate emits nothing to wait for. Load can only delay
        // a wrongly queued second probe, so this window never fails a correct
        // service.
        std::thread::sleep(SETTLE);
        assert_eq!(
            full_probe_calls.load(Ordering::SeqCst),
            1,
            "duplicate Settings.Index refresh requests must collapse into the in-flight full refresh"
        );
    }

    #[test]
    fn repeated_full_status_refresh_inside_cooldown_replays_cached_status_without_reprobing() {
        let service = super::ProjectIndexBootstrapService::new_for_test_with_full_status_cooldown(
            Duration::from_secs(60),
        );
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let expected_project_root = dunce::canonicalize(temp.path())
            .unwrap_or_else(|_| temp.path().to_path_buf())
            .display()
            .to_string();
        let (proxy, events) = AppEventProxy::stub();
        let status_probe_calls = Arc::new(AtomicUsize::new(0));

        for _ in 0..2 {
            let expected_request = if status_probe_calls.load(Ordering::SeqCst) == 0 {
                super::ProjectIndexBootstrapRequest::Spawned
            } else {
                super::ProjectIndexBootstrapRequest::AlreadyRunning
            };
            let status_probe_calls_for_closure = status_probe_calls.clone();
            let request = service.spawn_full_status_refresh_with_retry(
                proxy.clone(),
                temp.path().to_path_buf(),
                Arc::new(|_project_root: &Path| Ok(())),
                Arc::new(move |_project_root: &Path| {
                    status_probe_calls_for_closure.fetch_add(1, Ordering::SeqCst);
                    gwt::ProjectIndexStatusView::new(
                        gwt::ProjectIndexStatusState::Ready,
                        "unchanged full table",
                    )
                }),
                RETRY_DELAY,
            );
            assert_eq!(request, expected_request);
            wait_for_project_status_detail(&events, &expected_project_root, "unchanged full table");
            wait_for("full status refresh to go idle", || {
                service
                    .full_status_is_idle_for_test(temp.path())
                    .then_some(())
            });
        }

        assert_eq!(
            status_probe_calls.load(Ordering::SeqCst),
            1,
            "a repeated full-status refresh inside the cooldown must not start another aggregate status probe"
        );
        let recorded = events.lock().expect("events");
        let full_status_events = recorded
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    UserEvent::ProjectIndexStatus { project_root, status }
                        if project_root == &expected_project_root
                            && status.detail == "unchanged full table"
                )
            })
            .count();
        assert_eq!(
            full_status_events, 2,
            "explicit Settings.Index refreshes inside cooldown should replay the cached full status"
        );
    }

    #[test]
    fn invalidating_full_status_cache_allows_next_refresh_after_rebuild() {
        let service = super::ProjectIndexBootstrapService::new_for_test_with_full_status_cooldown(
            Duration::from_secs(60),
        );
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let expected_project_root = dunce::canonicalize(temp.path())
            .unwrap_or_else(|_| temp.path().to_path_buf())
            .display()
            .to_string();
        let (proxy, events) = AppEventProxy::stub();
        let status_probe_calls = Arc::new(AtomicUsize::new(0));

        for detail in ["first full table", "second full table"] {
            let calls = status_probe_calls.clone();
            let detail = detail.to_string();
            let detail_for_probe = detail.clone();
            let request = service.spawn_full_status_refresh_with_retry(
                proxy.clone(),
                temp.path().to_path_buf(),
                Arc::new(|_project_root: &Path| Ok(())),
                Arc::new(move |_project_root: &Path| {
                    calls.fetch_add(1, Ordering::SeqCst);
                    gwt::ProjectIndexStatusView::new(
                        gwt::ProjectIndexStatusState::Ready,
                        &detail_for_probe,
                    )
                }),
                RETRY_DELAY,
            );
            assert_eq!(request, super::ProjectIndexBootstrapRequest::Spawned);
            wait_for_project_status_detail(&events, &expected_project_root, &detail);
            wait_for("full status refresh to go idle", || {
                service
                    .full_status_is_idle_for_test(temp.path())
                    .then_some(())
            });
            service.invalidate_full_status_for_test(temp.path());
        }

        assert_eq!(
            status_probe_calls.load(Ordering::SeqCst),
            2,
            "rebuild/repair invalidation must let the next full-status refresh probe again"
        );
    }

    #[test]
    fn failed_background_bootstrap_reports_error_and_releases_in_flight_slot() {
        let service = super::ProjectIndexBootstrapService::new_for_test();
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let expected_project_root = dunce::canonicalize(temp.path())
            .unwrap_or_else(|_| temp.path().to_path_buf())
            .display()
            .to_string();
        let (proxy, events) = AppEventProxy::stub();

        let first = service.spawn_with(
            proxy.clone(),
            temp.path().to_path_buf(),
            |_project_root: &Path| Err("synthetic bootstrap failure".to_string()),
            |_project_root| unreachable!("status probe should not run after bootstrap failure"),
        );

        assert_eq!(first, super::ProjectIndexBootstrapRequest::Spawned);
        let status = wait_for_project_status(
            &events,
            &expected_project_root,
            gwt::ProjectIndexStatusState::Error,
        );
        assert!(status.detail.contains("synthetic bootstrap failure"));

        wait_for("the failed bootstrap to release its in-flight slot", || {
            let retry = service.spawn_with(
                proxy.clone(),
                temp.path().to_path_buf(),
                |_project_root: &Path| Ok(()),
                |_project_root| {
                    gwt::ProjectIndexStatusView::new(
                        gwt::ProjectIndexStatusState::Ready,
                        "retry ready",
                    )
                },
            );
            (retry == super::ProjectIndexBootstrapRequest::Spawned).then_some(())
        });
        let status = wait_for_project_status(
            &events,
            &expected_project_root,
            gwt::ProjectIndexStatusState::Ready,
        );
        assert_eq!(status.detail, "retry ready");
    }

    #[test]
    fn spawn_per_cell_rebuild_emits_repairing_then_final_status_via_proxy() {
        // SPEC-1939 T-IDX-109 (subset): exercise the per-cell IPC path
        // end-to-end by injecting a fake runner + final-status provider so
        // the test does not invoke real Python. The recorded proxy events
        // must follow `Repairing(0/1)` -> final, mirroring what the
        // frontend `setIndexStatus` consumes from WebSocket.
        let service = super::ProjectIndexBootstrapService::new_for_test();
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let project_root = temp.path().to_path_buf();
        // spawn_per_cell_rebuild_with canonicalises the project root so
        // proxy events share a key with the bootstrap path.
        let project_root_label = dunce::canonicalize(&project_root)
            .unwrap_or_else(|_| project_root.clone())
            .display()
            .to_string();
        let (proxy, events) = AppEventProxy::stub();

        let runner_calls = Arc::new(AtomicUsize::new(0));
        let runner_calls_handle = runner_calls.clone();
        let rebuild_runner: Arc<gwt::IndexRebuildRunnerFn> =
            Arc::new(move |_root, scope, worktree_hash| {
                assert_eq!(scope, IndexRebuildScope::Files);
                assert_eq!(worktree_hash, Some("wtAhash"));
                runner_calls_handle.fetch_add(1, Ordering::SeqCst);
                Ok(())
            });
        let final_status_provider: Arc<
            dyn Fn(&Path) -> gwt::ProjectIndexStatusView + Send + Sync + 'static,
        > = Arc::new(|_path| {
            gwt::ProjectIndexStatusView::new(
                gwt::ProjectIndexStatusState::Ready,
                "ready after IPC rebuild",
            )
        });

        let request = super::spawn_per_cell_rebuild_with(
            service,
            proxy,
            project_root.clone(),
            IndexRebuildScope::Files,
            Some("wtAhash".to_string()),
            rebuild_runner,
            final_status_provider,
        );
        assert_eq!(request, super::ProjectIndexBootstrapRequest::Spawned);

        let final_view = wait_for_project_status(
            &events,
            &project_root_label,
            gwt::ProjectIndexStatusState::Ready,
        );
        assert_eq!(final_view.detail, "ready after IPC rebuild");
        assert_eq!(
            final_view.rebuild.expect("rebuilt cell").state,
            gwt::ProjectIndexRebuildState::Done
        );
        assert_eq!(runner_calls.load(Ordering::SeqCst), 1);

        // The transient Repairing event must have been emitted before the
        // Ready event.
        let recorded = events.lock().expect("events");
        let mut saw_repairing_before_ready = false;
        for event in recorded.iter() {
            if let UserEvent::ProjectIndexStatus {
                project_root,
                status,
            } = event
            {
                if project_root != &project_root_label {
                    continue;
                }
                if status.state == gwt::ProjectIndexStatusState::Repairing {
                    saw_repairing_before_ready = true;
                    let progress = status.progress.expect("progress on repairing");
                    assert_eq!(progress.scopes_total, 1);
                    assert_eq!(
                        status.rebuild,
                        Some(gwt::ProjectIndexRebuildCell {
                            scope: IndexRebuildScope::Files,
                            worktree_hash: Some("wtAhash".to_string()),
                            state: gwt::ProjectIndexRebuildState::Running,
                        })
                    );
                }
                if status.state == gwt::ProjectIndexStatusState::Ready {
                    assert!(
                        saw_repairing_before_ready,
                        "Ready must follow at least one Repairing event"
                    );
                    break;
                }
            }
        }
    }

    #[test]
    fn spawn_per_cell_rebuild_emits_error_state_when_runner_fails() {
        // SPEC-1939 T-IDX-110 (subset): runner failure surfaces as `error`
        // with the rebuild reason, mirroring what the badge / Settings.Index
        // shows on auto-rebuild failure.
        let service = super::ProjectIndexBootstrapService::new_for_test();
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let project_root = temp.path().to_path_buf();
        // spawn_per_cell_rebuild_with canonicalises the project root so
        // proxy events share a key with the bootstrap path.
        let project_root_label = dunce::canonicalize(&project_root)
            .unwrap_or_else(|_| project_root.clone())
            .display()
            .to_string();
        let (proxy, events) = AppEventProxy::stub();

        let rebuild_runner: Arc<gwt::IndexRebuildRunnerFn> =
            Arc::new(|_root, _scope, _worktree_hash| Err("synthetic IPC failure".to_string()));
        let final_status_provider: Arc<
            dyn Fn(&Path) -> gwt::ProjectIndexStatusView + Send + Sync + 'static,
        > = Arc::new(|_path| {
            gwt::ProjectIndexStatusView::new(
                gwt::ProjectIndexStatusState::Ready,
                "should not be used",
            )
        });

        let request = super::spawn_per_cell_rebuild_with(
            service,
            proxy,
            project_root.clone(),
            IndexRebuildScope::Specs,
            None,
            rebuild_runner,
            final_status_provider,
        );
        assert_eq!(request, super::ProjectIndexBootstrapRequest::Spawned);

        let final_view = wait_for_project_status(
            &events,
            &project_root_label,
            gwt::ProjectIndexStatusState::Error,
        );
        assert!(
            final_view.detail.contains("synthetic IPC failure"),
            "detail should carry the failure reason: {}",
            final_view.detail
        );
        let cell = final_view.rebuild.expect("failed cell");
        assert_eq!(cell.scope, IndexRebuildScope::Specs);
        assert_eq!(cell.state, gwt::ProjectIndexRebuildState::Failed);
    }

    #[test]
    fn rebuild_for_same_cell_is_coalesced_while_other_keys_run_in_parallel() {
        // Every wait below is for an event that must happen; the only bound
        // is the shared hang guard. Real failures surface as in-flight
        // semantics regressions, not timing flakes.
        let service = super::ProjectIndexBootstrapService::new_for_test();
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let project_root = temp.path().to_path_buf();
        let (block_files_tx, block_files_rx) = mpsc::channel();
        let (block_specs_tx, block_specs_rx) = mpsc::channel();
        let (block_bootstrap_tx, block_bootstrap_rx) = mpsc::channel();
        // Per-thread "exited" signals let the test wait for InFlightGuard
        // drop deterministically instead of polling on the in-flight set.
        let (files_exited_tx, files_exited_rx) = mpsc::channel();
        let (specs_exited_tx, specs_exited_rx) = mpsc::channel();
        let (bootstrap_exited_tx, bootstrap_exited_rx) = mpsc::channel();
        let files_calls = Arc::new(AtomicUsize::new(0));
        let specs_calls = Arc::new(AtomicUsize::new(0));
        let bootstrap_calls = Arc::new(AtomicUsize::new(0));

        let files_calls_handle = files_calls.clone();
        let first_files = service.spawn_rebuild_with(
            project_root.clone(),
            IndexRebuildScope::Files,
            Some("wtA".to_string()),
            move || {
                files_calls_handle.fetch_add(1, Ordering::SeqCst);
                gwt_core::test_support::recv_event(&block_files_rx, "files release");
                let _ = files_exited_tx.send(());
            },
        );

        // Same key: should coalesce while the first task is still running.
        let duplicate_files = service.spawn_rebuild_with(
            project_root.clone(),
            IndexRebuildScope::Files,
            Some("wtA".to_string()),
            || unreachable!("duplicate cell rebuild should not run"),
        );

        // Different worktree on the same scope: must proceed in parallel.
        let other_worktree_calls = Arc::new(AtomicUsize::new(0));
        let other_worktree_calls_handle = other_worktree_calls.clone();
        let (other_worktree_done_tx, other_worktree_done_rx) = mpsc::channel();
        let other_worktree = service.spawn_rebuild_with(
            project_root.clone(),
            IndexRebuildScope::Files,
            Some("wtB".to_string()),
            move || {
                other_worktree_calls_handle.fetch_add(1, Ordering::SeqCst);
                other_worktree_done_tx.send(()).expect("signal wtB done");
            },
        );

        // Different scope: must proceed in parallel.
        let specs_calls_handle = specs_calls.clone();
        let specs = service.spawn_rebuild_with(
            project_root.clone(),
            IndexRebuildScope::Specs,
            None,
            move || {
                specs_calls_handle.fetch_add(1, Ordering::SeqCst);
                gwt_core::test_support::recv_event(&block_specs_rx, "specs release");
                let _ = specs_exited_tx.send(());
            },
        );

        // Bootstrap for the same project must also proceed in parallel.
        let bootstrap_calls_handle = bootstrap_calls.clone();
        let (proxy, _events) = AppEventProxy::stub();
        let bootstrap = service.spawn_with(
            proxy,
            project_root.clone(),
            move |_project_root: &Path| {
                bootstrap_calls_handle.fetch_add(1, Ordering::SeqCst);
                gwt_core::test_support::recv_event(&block_bootstrap_rx, "bootstrap release");
                let _ = bootstrap_exited_tx.send(());
                Ok(())
            },
            |_project_root| {
                gwt::ProjectIndexStatusView::new(gwt::ProjectIndexStatusState::Ready, "ready")
            },
        );

        assert_eq!(first_files, super::ProjectIndexBootstrapRequest::Spawned);
        assert_eq!(
            duplicate_files,
            super::ProjectIndexBootstrapRequest::AlreadyRunning
        );
        assert_eq!(other_worktree, super::ProjectIndexBootstrapRequest::Spawned);
        assert_eq!(specs, super::ProjectIndexBootstrapRequest::Spawned);
        assert_eq!(bootstrap, super::ProjectIndexBootstrapRequest::Spawned);

        // The wtB task is unblocked and should complete on its own.
        gwt_core::test_support::recv_event(
            &other_worktree_done_rx,
            "wtB rebuild running in parallel",
        );
        assert_eq!(other_worktree_calls.load(Ordering::SeqCst), 1);

        // Release the blocked tasks so threads exit cleanly. We then wait
        // for the explicit "exited" signal from each closure: by the time
        // those signals fire, the closures have returned and the
        // InFlightGuard drops are scheduled. Polling for the slot to be
        // released afterwards is typically immediate.
        block_files_tx.send(()).expect("release files");
        block_specs_tx.send(()).expect("release specs");
        block_bootstrap_tx.send(()).expect("release bootstrap");
        gwt_core::test_support::recv_event(&files_exited_rx, "files closure exit");
        gwt_core::test_support::recv_event(&specs_exited_rx, "specs closure exit");
        gwt_core::test_support::recv_event(&bootstrap_exited_rx, "bootstrap closure exit");

        // After the first files rebuild completes, a new one can be queued.
        // The retry loop absorbs any residual gap between closure return and
        // InFlightGuard drop.
        wait_for("the released wtA files slot to accept a rebuild", || {
            (service.spawn_rebuild_with(
                project_root.clone(),
                IndexRebuildScope::Files,
                Some("wtA".to_string()),
                || {},
            ) == super::ProjectIndexBootstrapRequest::Spawned)
                .then_some(())
        });
        assert_eq!(files_calls.load(Ordering::SeqCst), 1);
        assert_eq!(specs_calls.load(Ordering::SeqCst), 1);
        assert_eq!(bootstrap_calls.load(Ordering::SeqCst), 1);
    }
}
