use std::{
    collections::HashSet,
    ffi::OsString,
    path::{Path, PathBuf},
    sync::{Condvar, Mutex, OnceLock},
    thread,
    time::{Duration, Instant},
};

use gwt_core::index_coordinator::{
    HeavyWaitCause, IndexCoordinator, TargetKey, INTERACTIVE_SEARCH_ADMISSION_DEADLINE,
};
use serde_json::Value;

use crate::{
    protocol::{IndexSearchMatchMode, IndexSearchResult, IndexSearchScope, IndexSearchTarget},
    worktree_inventory,
};

const INDEX_SEARCH_LIMIT: usize = 50;
const SEARCH_ATTEMPT_HARD_LIMIT_MS: u64 = 30_000;
const RUNNER_DIAGNOSTIC_MAX_BYTES: usize = 512;
pub(crate) const SEARCH_UNAVAILABLE_START_DECISION: &str = "known_approved_owner_only";
/// Reasons caused by contention for the host-wide heavy lease rather than by
/// a runner that failed to start or finish (Issue #4840 AC-h).
const SEARCH_LEASE_CONTENTION_REASONS: [&str; 3] = [
    "search heavy lease unavailable",
    "search admission deadline expired",
    "search coordinator unavailable",
];
/// Issue #7493: the attempt ended while the resident worker was still loading
/// its model. The token is the one `index.status` reports for the same cause.
const SEARCH_WORKER_WARMING_REASON: &str = "query_worker_warming";
const SEARCH_UNAVAILABLE_WARMING_RECOVERY: &str = "The query worker is still loading its embedding model and keeps loading after this attempt (index.status reports query_worker_warming until it is ready); retry after the indicated delay instead of running index.repair.";
const SEARCH_UNAVAILABLE_LEASE_RECOVERY: &str = "Another index job holds the host-wide heavy lease (see holder and index.status); a background holder yields at its next checkpoint, so retry after the indicated delay instead of starting index.rebuild.";
const SEARCH_UNAVAILABLE_RUNNER_RECOVERY: &str = "The index runner failed to start or finish; check index.status for runtime health and run index.repair when a scope reports repair_required, then retry after the indicated delay.";
const SEARCH_UNAVAILABLE_COMMON_RECOVERY: &str = "For a known, approved owner, code investigation and approved implementation may proceed while retrying. Before choosing or routing an owner or creating an Issue/SPEC, recover semantic search or use the index-independent GitHub search as the duplicate preflight: gh search issues --repo <owner>/<repo> '<query>'.";

pub(crate) const PYTHON_REQUIRED_RECOVERY: &str = "Tell the person what is missing and how to install it. Do not install it yourself. Until then use the index-independent GitHub search as the duplicate preflight: gh search issues --repo <owner>/<repo> '<query>'.";

/// Exit code for retryable "index not ready" search failures (Phase 70
/// FR-388): missing / corrupt scopes that did not repair within the wait
/// window must never degrade into a silent empty success.
pub const INDEX_NOT_READY_EXIT_CODE: i32 = 75;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProjectIndexSearchOutcome {
    pub results: Vec<IndexSearchResult>,
    pub suggestions: Vec<IndexSearchResult>,
    /// Scopes whose results came from a healthy but stale generation
    /// (FR-387 stale-while-revalidate).
    pub stale_scopes: Vec<String>,
    /// True when a single-flight refresh was queued for the stale scopes.
    pub refresh_queued: bool,
    /// Unusable scopes excluded from a partial search, with their health reason.
    pub unavailable_scopes: Vec<IndexSearchUnavailableScope>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct IndexSearchUnavailableScope {
    pub scope: String,
    pub reason: String,
}

/// Typed retry information for FR-388 `INDEX_NOT_READY` failures.
#[derive(Debug, Clone, PartialEq)]
pub struct IndexSearchNotReady {
    pub reason: String,
    pub affected_scopes: Vec<String>,
    pub waited_ms: u64,
    pub retry_after_ms: u64,
    /// Issue #4455: a rebuild for `rebuilding_scopes` is running in the
    /// background. The caller is being told to come back, not to keep waiting.
    pub rebuild_in_progress: bool,
    pub rebuilding_scopes: Vec<String>,
}

/// Non-retryable query failure against a scope whose canonical health check
/// still reports a usable store (Phase 70a FR-400).
#[derive(Debug, Clone, PartialEq)]
pub struct IndexSearchFailed {
    pub reason: String,
    pub affected_scopes: Vec<String>,
}

/// Retryable infrastructure failure of an internal search attempt (Phase 70d
/// FR-097/FR-103). This is intentionally crate-private: the public error enum
/// predates this classification and downstream exhaustive matches must remain
/// source compatible.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct IndexSearchUnavailable {
    pub(crate) reason: String,
    pub(crate) retry_after_ms: u64,
    pub(crate) holder: Option<Box<crate::index_resources::IndexRunnerHolder>>,
}

impl IndexSearchUnavailable {
    /// Caller action for this reason, plus the shared start/fallback guidance.
    pub(crate) fn recovery(&self) -> String {
        let specific = if self.reason == SEARCH_WORKER_WARMING_REASON {
            SEARCH_UNAVAILABLE_WARMING_RECOVERY
        } else if SEARCH_LEASE_CONTENTION_REASONS.contains(&self.reason.as_str()) {
            SEARCH_UNAVAILABLE_LEASE_RECOVERY
        } else {
            SEARCH_UNAVAILABLE_RUNNER_RECOVERY
        };
        format!("{specific} {SEARCH_UNAVAILABLE_COMMON_RECOVERY}")
    }
}

/// Non-retryable stop state that only an explicit `index.repair` clears
/// (Issue #3866 AC-3). Crate-private for the same source-compatibility reason
/// as [`IndexSearchUnavailable`]; public callers see `SearchFailed`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct IndexSearchRepairRequired {
    pub(crate) reason: String,
    pub(crate) affected_scopes: Vec<String>,
    pub(crate) recovery: String,
}

/// Search error surface (Phase 70 FR-388). `NotReady` is retryable and maps
/// to exit code 75 / `error_code=INDEX_NOT_READY` on the CLI surface.
#[derive(Debug, Clone, PartialEq)]
pub enum IndexSearchError {
    NotReady(IndexSearchNotReady),
    SearchFailed(IndexSearchFailed),
    Other(String),
}

impl IndexSearchError {
    pub fn exit_code(&self) -> i32 {
        match self {
            IndexSearchError::NotReady(_) => INDEX_NOT_READY_EXIT_CODE,
            IndexSearchError::SearchFailed(_) | IndexSearchError::Other(_) => 1,
        }
    }

    pub fn error_code(&self) -> Option<&'static str> {
        match self {
            IndexSearchError::NotReady(_) => Some("INDEX_NOT_READY"),
            IndexSearchError::SearchFailed(_) => Some("SEARCH_FAILED"),
            IndexSearchError::Other(_) => None,
        }
    }

    pub fn retryable(&self) -> bool {
        matches!(self, IndexSearchError::NotReady(_))
    }

    /// Retry delay hint carried by the retryable variants (FR-098 metadata).
    pub fn retry_after_ms(&self) -> Option<u64> {
        match self {
            IndexSearchError::NotReady(not_ready) => Some(not_ready.retry_after_ms),
            IndexSearchError::SearchFailed(_) | IndexSearchError::Other(_) => None,
        }
    }
}

impl std::fmt::Display for IndexSearchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IndexSearchError::NotReady(not_ready) => write!(
                f,
                "index not ready for scopes [{}] after {} ms: {} (retry in {} ms)",
                not_ready.affected_scopes.join(", "),
                not_ready.waited_ms,
                not_ready.reason,
                not_ready.retry_after_ms,
            ),
            IndexSearchError::SearchFailed(failed) => f.write_str(&failed.reason),
            IndexSearchError::Other(message) => f.write_str(message),
        }
    }
}

impl From<String> for IndexSearchError {
    fn from(message: String) -> Self {
        IndexSearchError::Other(message)
    }
}

/// Crate-internal attempt taxonomy. CLI and Knowledge Bridge consume this
/// typed path so retry metadata never depends on parsing display strings.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum IndexSearchAttemptError {
    Public(IndexSearchError),
    Unavailable(IndexSearchUnavailable),
    RepairRequired(IndexSearchRepairRequired),
    /// This machine has no Python the search can use. Trying again changes
    /// nothing until the person has installed one; the text says how.
    PythonRequired(String),
}

impl IndexSearchAttemptError {
    pub(crate) fn exit_code(&self) -> i32 {
        match self {
            Self::Public(error) => error.exit_code(),
            Self::Unavailable(_) | Self::RepairRequired(_) | Self::PythonRequired(_) => 1,
        }
    }

    pub(crate) fn error_code(&self) -> Option<&'static str> {
        match self {
            Self::Public(error) => error.error_code(),
            Self::Unavailable(_) => Some("SEARCH_UNAVAILABLE"),
            Self::RepairRequired(_) => Some("INDEX_REPAIR_REQUIRED"),
            Self::PythonRequired(_) => Some("PYTHON_REQUIRED"),
        }
    }

    pub(crate) fn retryable(&self) -> bool {
        match self {
            Self::Public(error) => error.retryable(),
            Self::Unavailable(_) => true,
            Self::RepairRequired(_) | Self::PythonRequired(_) => false,
        }
    }

    pub(crate) fn retry_after_ms(&self) -> Option<u64> {
        match self {
            Self::Public(error) => error.retry_after_ms(),
            Self::Unavailable(unavailable) => Some(unavailable.retry_after_ms),
            Self::RepairRequired(_) | Self::PythonRequired(_) => None,
        }
    }

    fn into_public(self) -> IndexSearchError {
        match self {
            Self::Public(error) => error,
            Self::Unavailable(_) => IndexSearchError::Other(
                "project index search is temporarily unavailable".to_string(),
            ),
            Self::RepairRequired(required) => IndexSearchError::SearchFailed(IndexSearchFailed {
                reason: format!("{}; {}", required.reason, required.recovery),
                affected_scopes: required.affected_scopes,
            }),
            Self::PythonRequired(guidance) => IndexSearchError::SearchFailed(IndexSearchFailed {
                reason: guidance,
                affected_scopes: Vec::new(),
            }),
        }
    }
}

impl std::fmt::Display for IndexSearchAttemptError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Public(error) => error.fmt(f),
            Self::Unavailable(unavailable) => {
                write!(
                    f,
                    "search unavailable: {} (retry in {} ms)",
                    unavailable.reason, unavailable.retry_after_ms
                )?;
                if let Some(holder) = &unavailable.holder {
                    write!(f, "; holder: {holder}")?;
                }
                write!(f, "; {}", unavailable.recovery())
            }
            Self::RepairRequired(required) => write!(
                f,
                "index repair required: {}; {}",
                required.reason, required.recovery,
            ),
            Self::PythonRequired(guidance) => f.write_str(guidance),
        }
    }
}

impl From<IndexSearchError> for IndexSearchAttemptError {
    fn from(error: IndexSearchError) -> Self {
        Self::Public(error)
    }
}

impl From<String> for IndexSearchAttemptError {
    fn from(message: String) -> Self {
        Self::Public(IndexSearchError::Other(message))
    }
}

/// `auto_build`: `false` for GUI interactive search (the watcher owns index
/// builds; never block on inline rebuilds), `true` for JSON / agent search
/// (`search`, SPEC-1942 FR-107) where no watcher exists and the runner
/// must self-heal missing or stale indexes inline.
pub fn search_project_index(
    project_root: &Path,
    query: &str,
    scopes: &[IndexSearchScope],
    selected_worktree_hash: Option<&str>,
    match_mode: IndexSearchMatchMode,
    auto_build: bool,
) -> Result<ProjectIndexSearchOutcome, IndexSearchError> {
    search_project_index_attempt(
        project_root,
        query,
        scopes,
        selected_worktree_hash,
        match_mode,
        auto_build,
        RepairHost::ThisProcess,
    )
    .map_err(IndexSearchAttemptError::into_public)
}

/// Where a search runs the rebuild of a missing or damaged scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RepairHost {
    /// On a thread of a process that stays.
    ThisProcess,
    /// In a detached worker: `search` exits once it has answered, and a
    /// rebuild on its own thread would end with it.
    DetachedWorker,
}

pub(crate) fn search_project_index_attempt(
    project_root: &Path,
    query: &str,
    scopes: &[IndexSearchScope],
    selected_worktree_hash: Option<&str>,
    match_mode: IndexSearchMatchMode,
    auto_build: bool,
    repair_host: RepairHost,
) -> Result<ProjectIndexSearchOutcome, IndexSearchAttemptError> {
    let query = query.trim();
    if query.is_empty() {
        return Ok(ProjectIndexSearchOutcome::default());
    }
    // Issue #4145 AC-1: both the GUI blocking-pool caller and the `search`
    // JSON operation funnel through here, so one guard measures the search
    // route end to end, early returns included.
    let _perf_route = crate::perf::RouteTimer::start(crate::perf::PerfRoute::Search);
    let mut phases = crate::perf::RoutePhaseClock::start(crate::perf::PerfRoute::Search);
    let route_started = Instant::now();
    // One absolute attempt budget covers runtime ensure/provisioning, its
    // cross-process lock, every health probe, repair polling, and the final
    // runner. Nested callers retain an earlier ambient deadline.
    let _attempt_deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
        Instant::now() + Duration::from_millis(search_attempt_deadline_ms()),
    );
    let git_context = crate::index_worker::project_index_git_context_for_search(project_root)
        .map_err(|_| search_unavailable_error("project index git context unavailable"))?
        .ok_or_else(|| "project index search requires a git origin remote".to_string())?;
    let index_repo_root = git_context.repo_root.clone();
    let repo_hash = crate::index_worker::detect_repo_hash(&index_repo_root)
        .ok_or_else(|| "project index search requires a git origin remote".to_string())?;
    let repo_search_root =
        crate::index_worker::default_project_index_worktree_root_for_search(&git_context)
            .map_err(|_| search_unavailable_error("project index git context unavailable"))?;
    phases.mark("git_context");
    gwt_core::runtime::ensure_project_index_runtime()
        .map_err(|error| runtime_unavailable(&error))?;
    phases.mark("runtime");

    let effective_scopes = if scopes.is_empty() {
        default_index_search_scopes()
    } else {
        scopes.to_vec()
    };
    let board_scope = crate::board_audience::gui_default_board_scope(project_root)
        .unwrap_or(gwt_core::coordination::BoardAudienceScope::All);
    let file_worktree = if effective_scopes.iter().any(|scope| is_file_scope(*scope)) {
        Some(resolve_file_search_worktree(
            &index_repo_root,
            &repo_search_root,
            selected_worktree_hash,
        )?)
    } else {
        None
    };
    phases.mark("scope_context");

    // Phase 70 FR-384 / AS-2: every scope — repo-shared and worktree file
    // scopes alike — goes through ONE versioned `search-multi` request: one
    // runner tree, one model load, one query encode.
    let per_scope_limit = per_scope_limit(effective_scopes.len());
    let worktree_hash_arg = file_worktree.as_ref().map(|worktree| worktree.hash.clone());
    // Issue #4698: every one-shot runner reloads the model; the sum of what
    // they report is the cold part of this search. A runner that reports
    // nothing leaves the warm remainder unknown rather than fabricated.
    let model_load = std::cell::Cell::new(Some(Duration::ZERO));
    let run_batch = || -> Result<Value, IndexSearchAttemptError> {
        let payload = run_batch_scope_search(
            &repo_search_root,
            repo_hash.as_str(),
            &effective_scopes,
            worktree_hash_arg.as_deref(),
            query,
            per_scope_limit,
            match_mode,
        )?;
        if let Some(timings) = payload.get("timings_ms") {
            for phase in [
                "index_read",
                "model_load",
                "query_encode",
                "query",
                "assemble",
                // Issue #8112 AC-1: contained in index_read + query.
                "verify_members",
            ] {
                if let Some(elapsed) = timings
                    .get(phase)
                    .and_then(Value::as_f64)
                    .and_then(|ms| Duration::try_from_secs_f64(ms / 1_000.0).ok())
                {
                    crate::perf::record_route_phase_part(
                        crate::perf::PerfRoute::Search,
                        "runner",
                        phase,
                        elapsed,
                    );
                }
            }
        }
        model_load.set(
            model_load
                .get()
                .zip(reported_model_load(&payload))
                .map(|(sum, load)| sum + load),
        );
        Ok(payload)
    };

    // Issue #4455 AC-3: the join window only covers a rebuild small enough to
    // serve within this search. A full collection rebuild now runs on its own
    // budget, so holding an interactive preflight for it buys nothing — the
    // caller is told the rebuild is in flight instead.
    let repair_deadline = Duration::from_millis(search_repair_wait_ms()).min(REPAIR_JOIN_WINDOW);
    let started = std::time::Instant::now();
    let mut payload = None;
    let mut broken = match run_batch() {
        Ok(initial) => {
            if let Some(required) = operator_repair_required(&initial) {
                return Err(IndexSearchAttemptError::RepairRequired(required));
            }
            let broken = broken_scopes(&initial);
            payload = Some(initial);
            broken
        }
        Err(IndexSearchAttemptError::Public(IndexSearchError::NotReady(not_ready))) => not_ready
            .affected_scopes
            .into_iter()
            .map(|scope| (scope, "not-ready".to_string()))
            .collect(),
        Err(error) => return Err(error),
    };
    if !broken.is_empty() {
        // FR-388: missing / corrupt scopes never degrade into a silent
        // empty success. FR-097 (T-IDX-417): every caller queues the
        // coordinated repair first — the host-wide coordinator coalesces
        // concurrent admissions into one job. With auto_build the caller
        // then joins that repair and waits up to the deadline; without it
        // (GUI, watcher owns builds) the typed retryable error returns
        // promptly while the repair proceeds in the background.
        let mut rebuilding = queue_scope_rebuilds(
            project_root,
            &broken,
            worktree_hash_arg.as_deref(),
            repair_host,
        );
        if !auto_build {
            return Err(not_ready_error(&broken, 0, &rebuilding).into());
        }
        loop {
            let elapsed = started.elapsed();
            if elapsed >= repair_deadline {
                return Err(
                    not_ready_error(&broken, elapsed.as_millis() as u64, &rebuilding).into(),
                );
            }
            let remaining = repair_deadline - elapsed;
            if sleep_with_attempt_deadline(remaining.min(Duration::from_secs(1))).is_err() {
                return Err(not_ready_error(
                    &broken,
                    started.elapsed().as_millis() as u64,
                    &rebuilding,
                )
                .into());
            }
            // PR #3301 review: poll repair progress through the model-free
            // status action; the full batch search (one model load) runs
            // only after the broken scopes report healthy again.
            let still_unhealthy = match broken_scopes_still_unhealthy(
                &repo_search_root,
                repo_hash.as_str(),
                &broken,
                worktree_hash_arg.as_deref(),
            ) {
                Ok(value) => value,
                Err(_error)
                    if gwt_core::operation_deadline::current()
                        .is_some_and(|deadline| deadline <= Instant::now()) =>
                {
                    return Err(not_ready_error(
                        &broken,
                        started.elapsed().as_millis() as u64,
                        &rebuilding,
                    )
                    .into());
                }
                Err(error) => return Err(error),
            };
            if still_unhealthy {
                continue;
            }
            match run_batch() {
                Ok(next) => {
                    if let Some(required) = operator_repair_required(&next) {
                        return Err(IndexSearchAttemptError::RepairRequired(required));
                    }
                    broken = broken_scopes(&next);
                    payload = Some(next);
                    if broken.is_empty() {
                        break;
                    }
                }
                Err(IndexSearchAttemptError::Public(IndexSearchError::NotReady(not_ready))) => {
                    broken = not_ready
                        .affected_scopes
                        .into_iter()
                        .map(|scope| (scope, "not-ready".to_string()))
                        .collect();
                }
                Err(error) => return Err(error),
            }
            rebuilding = queue_scope_rebuilds(
                project_root,
                &broken,
                worktree_hash_arg.as_deref(),
                repair_host,
            );
        }
    }
    let payload = payload.ok_or_else(|| {
        search_unavailable_error("project index search completed without a payload")
    })?;
    phases.mark("search_and_repair");

    // Issue #5430: serve usable scopes immediately and repair only the
    // excluded scopes that are not held by an explicit operator stop.
    let unavailable_scopes = unavailable_search_scopes(&payload);
    let repairable: Vec<(String, String)> = unavailable_scopes
        .iter()
        .filter(|scope| !OPERATOR_REPAIR_REASONS.contains(&scope.reason.as_str()))
        .map(|scope| (scope.scope.clone(), scope.reason.clone()))
        .collect();
    if !repairable.is_empty() {
        let _ = queue_scope_rebuilds(
            project_root,
            &repairable,
            worktree_hash_arg.as_deref(),
            repair_host,
        );
    }

    // FR-387 stale-while-revalidate: verified results return immediately;
    // one refresh is queued per stale scope (the coordinator coalesces
    // concurrent refreshes host-wide into a single flight).
    let stale_scopes: Vec<String> = payload
        .get("stale_scopes")
        .and_then(Value::as_array)
        .map(|scopes| {
            scopes
                .iter()
                .filter_map(Value::as_str)
                .filter(|scope| !unavailable_scopes.iter().any(|entry| entry.scope == *scope))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let refresh_queued = if stale_scopes.is_empty() {
        false
    } else {
        let stale_pairs: Vec<(String, String)> = stale_scopes
            .iter()
            .map(|scope| (scope.clone(), "stale".to_string()))
            .collect();
        // Every Issue write makes `issues` stale, so a stale scope starts no
        // worker of its own; the running gwt polls the same sources.
        let _ = queue_scope_rebuilds(
            project_root,
            &stale_pairs,
            worktree_hash_arg.as_deref(),
            RepairHost::ThisProcess,
        );
        true
    };

    let mut results = Vec::new();
    let mut suggestions = Vec::new();
    for scope in &effective_scopes {
        if unavailable_scopes
            .iter()
            .any(|entry| entry.scope == scope.as_str())
        {
            continue;
        }
        let sub_payload = scope_subpayload(&payload, *scope);
        append_scope_results(&mut results, *scope, sub_payload, &board_scope);
        append_scope_suggestions(&mut suggestions, *scope, sub_payload, &board_scope);
    }

    rank_results(&mut results, INDEX_SEARCH_LIMIT);
    rank_results(&mut suggestions, INDEX_SEARCH_LIMIT);
    phases.mark("assemble");
    if let Some(model_load) = model_load.get() {
        crate::perf::record_route(
            crate::perf::PerfRoute::SearchWarm,
            route_started.elapsed().saturating_sub(model_load),
        );
    }
    Ok(ProjectIndexSearchOutcome {
        results,
        suggestions,
        stale_scopes,
        refresh_queued,
        unavailable_scopes,
    })
}

/// Model import and construction time a successful `search-multi` runner
/// reported (Issue #4698). `None` when the runner did not report it.
fn reported_model_load(payload: &Value) -> Option<Duration> {
    payload
        .get("model_load_ms")
        .and_then(Value::as_u64)
        .map(Duration::from_millis)
}

/// Upper bound on how long an interactive search joins a queued repair before
/// answering `INDEX_NOT_READY` with `rebuild_in_progress` (Issue #4455 AC-3).
/// A scope small enough to rebuild inside this window is still served in one
/// round trip; a full collection rebuild is reported, not waited out.
const REPAIR_JOIN_WINDOW: Duration = Duration::from_secs(3);

/// Default (and env-shortenable) wait for missing / corrupt scope repair
/// before returning `INDEX_NOT_READY` (FR-388: 30 seconds).
fn search_repair_wait_ms() -> u64 {
    gwt_core::env::var("GWT_INDEX_SEARCH_REPAIR_WAIT_MS")
        .ok()
        .and_then(|raw| raw.parse().ok())
        .unwrap_or(30_000)
}

/// Budget for a repair a search queued (Issue #4455). It is sized for a full
/// collection rebuild — the host-wide coordinator can also make the job wait
/// behind another build — and deliberately independent of the interactive
/// search deadline. It stays finite so a wedged runner cannot hold its
/// single-flight admission forever (Issue #3866).
const SEARCH_REPAIR_BUDGET_MS: u64 = 30 * 60 * 1_000;

fn search_repair_budget_ms() -> u64 {
    gwt_core::env::var("GWT_INDEX_SEARCH_REPAIR_BUDGET_MS")
        .ok()
        .and_then(|raw| raw.parse().ok())
        .unwrap_or(SEARCH_REPAIR_BUDGET_MS)
}

/// Hard attempt budget. Fault-injection tests may shorten it, but environment
/// input can never extend the production 30-second ceiling.
fn search_attempt_deadline_ms() -> u64 {
    gwt_core::env::var("GWT_INDEX_SEARCH_RUNNER_DEADLINE_MS")
        .ok()
        .and_then(|raw| raw.parse::<u64>().ok())
        .unwrap_or(SEARCH_ATTEMPT_HARD_LIMIT_MS)
        .min(SEARCH_ATTEMPT_HARD_LIMIT_MS)
}

fn sleep_with_attempt_deadline(duration: Duration) -> Result<(), IndexSearchAttemptError> {
    let sleep_for = match gwt_core::operation_deadline::current() {
        Some(deadline) => {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(search_unavailable_error("project index search timed out"));
            }
            duration.min(remaining)
        }
        None => duration,
    };
    thread::sleep(sleep_for);
    gwt_core::operation_deadline::ensure_remaining("project index repair wait")
        .map_err(|_| search_unavailable_error("project index search timed out"))?;
    Ok(())
}

const SEARCH_RETRY_AFTER_MS: u64 = 5_000;

/// Missing / corrupt scopes require a repair wait only when no requested
/// scope can be served. Otherwise they are reported as partial exclusions.
fn broken_scopes(payload: &Value) -> Vec<(String, String)> {
    if has_searchable_scope(payload) {
        return Vec::new();
    }
    payload
        .get("scopes")
        .and_then(Value::as_object)
        .map(|scopes| {
            scopes
                .iter()
                .filter_map(|(scope, status)| {
                    let state = status.get("state").and_then(Value::as_str)?;
                    matches!(state, "missing" | "corrupt")
                        .then(|| (scope.clone(), state.to_string()))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Scope stop states the runner holds until an explicit `index.repair`
/// (Issue #4205). It refuses every queued repair while they hold, so waiting
/// for one only burns the attempt deadline (Issue #3866).
const OPERATOR_REPAIR_REASONS: &[&str] = &["cancelled", "repair_stopped"];

const OPERATOR_REPAIR_RECOVERY: &str = "run the `index.repair` JSON operation to clear the \
     stop state and rebuild; `index.status` shows each scope's reason";

fn has_searchable_scope(payload: &Value) -> bool {
    payload
        .get("scopes")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .any(|(_, status)| {
            matches!(
                status.get("state").and_then(Value::as_str),
                Some("fresh" | "stale")
            ) && !status
                .get("reason")
                .and_then(Value::as_str)
                .is_some_and(|reason| OPERATOR_REPAIR_REASONS.contains(&reason))
        })
}

fn unavailable_search_scopes(payload: &Value) -> Vec<IndexSearchUnavailableScope> {
    payload
        .get("scopes")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(scope, status)| {
            let state = status.get("state").and_then(Value::as_str)?;
            let reason = status
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or(state);
            (matches!(state, "missing" | "corrupt") || OPERATOR_REPAIR_REASONS.contains(&reason))
                .then(|| IndexSearchUnavailableScope {
                    scope: scope.clone(),
                    reason: reason.to_string(),
                })
        })
        .collect()
}

/// Extract the scopes in an operator stop state from the batch payload.
fn operator_repair_required(payload: &Value) -> Option<IndexSearchRepairRequired> {
    if has_searchable_scope(payload) {
        return None;
    }
    let unavailable = unavailable_search_scopes(payload);
    if !unavailable
        .iter()
        .any(|scope| OPERATOR_REPAIR_REASONS.contains(&scope.reason.as_str()))
    {
        return None;
    }
    Some(IndexSearchRepairRequired {
        reason: unavailable
            .iter()
            .map(|scope| format!("{} index is {}", scope.scope, scope.reason))
            .collect::<Vec<_>>()
            .join("; "),
        affected_scopes: unavailable
            .iter()
            .map(|scope| scope.scope.clone())
            .collect(),
        recovery: OPERATOR_REPAIR_RECOVERY.to_string(),
    })
}

/// Light repair-progress probe (PR #3301 review): checks the broken scopes
/// through the model-free `status` action so the repair wait does not pay a
/// model load per poll. Fails closed: any probe error keeps waiting.
fn broken_scopes_still_unhealthy(
    project_root: &Path,
    repo_hash: &str,
    broken: &[(String, String)],
    worktree_hash: Option<&str>,
) -> Result<bool, IndexSearchAttemptError> {
    let args = repair_status_probe_args(repo_hash, broken, worktree_hash);
    let output = match gwt_core::process_console::spawn_logged_blocking(
        &gwt_core::process_console::ProcessConsoleHub::new(),
        gwt_core::process_console::ProcessKind::IndexRunner,
        crate::index_worker::project_index_python_path(),
        &args,
        gwt_core::process_console::SpawnOptions::new("project index status")
            .current_dir(project_root)
            .forward_output(false),
    ) {
        Ok(output) if output.success() => output,
        Ok(_) => {
            return Err(search_unavailable_error(
                "project index status probe unavailable",
            ));
        }
        // Issue #4033: a probe the attempt deadline cut short has not proven
        // the scope healthy, so report it as still broken and let the caller's
        // own deadline check return the typed `INDEX_NOT_READY`. Surfacing it
        // as a distinct failure made the error *type* depend on whether the
        // reaper happened to return a few microseconds before or after the
        // deadline instant — on a loaded runner that flipped a passing search
        // contract into an unrelated failure.
        Err(error) if error.kind() == std::io::ErrorKind::TimedOut => return Ok(true),
        Err(_) => {
            return Err(search_unavailable_error(
                "project index status probe unavailable",
            ));
        }
    };
    let Ok(payload) = serde_json::from_str::<Value>(&output.stdout) else {
        return Ok(true);
    };
    let status = payload.get("status").cloned().unwrap_or(Value::Null);
    Ok(broken
        .iter()
        .any(|(scope, _)| !scope_probe_reports_ready(status.get(scope.as_str()))))
}

/// Decide whether one `status` entry proves the scope can be searched again.
///
/// Issue #4132: `healthy` alone is too strict. The issues scope reports
/// `healthy: false` as soon as the Issue cache moves ahead of the built index,
/// which every `issue.create` / `issue.comment` on the host does — including
/// ones that land while this repair is running. Such a store is internally
/// consistent and search classifies it `stale` (serve it, queue a refresh), so
/// waiting for `healthy` again would burn the whole repair deadline and return
/// `INDEX_NOT_READY` for an index that answers queries.
fn scope_probe_reports_ready(entry: Option<&Value>) -> bool {
    let Some(entry) = entry else {
        return false;
    };
    let flag = |name: &str| entry.get(name).and_then(Value::as_bool).unwrap_or(false);
    flag("healthy") || flag("source_drift")
}

fn repair_status_probe_args(
    repo_hash: &str,
    broken: &[(String, String)],
    worktree_hash: Option<&str>,
) -> Vec<OsString> {
    let mut args = vec![
        gwt_core::runtime::project_index_runner_path().into_os_string(),
        OsString::from("--action"),
        OsString::from("status"),
        OsString::from("--repo-hash"),
        OsString::from(repo_hash),
    ];
    if let Some(hash) = worktree_hash {
        args.extend([OsString::from("--worktree-hash"), OsString::from(hash)]);
    }
    if broken
        .iter()
        .any(|(scope, _)| matches!(scope.as_str(), "files" | "files-docs"))
    {
        args.extend([
            OsString::from("--file-index-protocol"),
            OsString::from("v2"),
        ]);
    }
    args
}

/// Issue #4455 AC-3: `rebuilding` names the scopes whose rebuild this search
/// queued and which are still running, so the caller learns a rebuild is in
/// flight instead of being held or handed a bare "missing".
fn not_ready_error(
    broken: &[(String, String)],
    waited_ms: u64,
    rebuilding: &[String],
) -> IndexSearchError {
    let mut reason = broken
        .iter()
        .map(|(scope, state)| format!("{scope} index is {state}"))
        .collect::<Vec<_>>()
        .join("; ");
    if !rebuilding.is_empty() {
        reason.push_str(&format!("; rebuild in progress: {}", rebuilding.join(", ")));
    }
    IndexSearchError::NotReady(IndexSearchNotReady {
        reason,
        affected_scopes: broken.iter().map(|(scope, _)| scope.clone()).collect(),
        waited_ms,
        retry_after_ms: SEARCH_RETRY_AFTER_MS,
        rebuild_in_progress: !rebuilding.is_empty(),
        rebuilding_scopes: rebuilding.to_vec(),
    })
}

fn rebuild_scope_for_name(name: &str) -> Option<crate::index_worker::IndexRebuildScope> {
    use crate::index_worker::IndexRebuildScope;
    Some(match name {
        "issues" => IndexRebuildScope::Issues,
        "specs" => IndexRebuildScope::Specs,
        "memory" => IndexRebuildScope::Memory,
        "discussions" => IndexRebuildScope::Discussions,
        "board" => IndexRebuildScope::Board,
        "works" => IndexRebuildScope::Works,
        "reports" => IndexRebuildScope::Reports,
        "files" => IndexRebuildScope::Files,
        "files-docs" => IndexRebuildScope::FilesDocs,
        _ => return None,
    })
}

/// Queue one coordinated background rebuild per scope. The host-wide
/// coordinator coalesces concurrent requests for the same target, which is
/// what makes the stale refresh single-flight (FR-387) and the repair join
/// shared (FR-382).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct RepairKey {
    repo_root: PathBuf,
    scope: String,
    worktree_hash: Option<String>,
}

#[derive(Default)]
struct RepairTracker {
    active: Mutex<HashSet<RepairKey>>,
    settled: Condvar,
}

static REPAIR_TRACKER: OnceLock<RepairTracker> = OnceLock::new();

fn repair_tracker() -> &'static RepairTracker {
    REPAIR_TRACKER.get_or_init(RepairTracker::default)
}

struct RepairLease {
    key: Option<RepairKey>,
}

impl RepairLease {
    fn admit(key: RepairKey) -> Option<Self> {
        let tracker = repair_tracker();
        let mut active = tracker
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !active.insert(key.clone()) {
            return None;
        }
        Some(Self { key: Some(key) })
    }
}

impl Drop for RepairLease {
    fn drop(&mut self) {
        let Some(key) = self.key.take() else {
            return;
        };
        let tracker = repair_tracker();
        let mut active = tracker
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        active.remove(&key);
        tracker.settled.notify_all();
    }
}

type RepairTask = Box<dyn FnOnce() + Send + 'static>;

fn spawn_tracked_repair_with(
    key: RepairKey,
    job: impl FnOnce() + Send + 'static,
    spawn: impl FnOnce(RepairTask) -> std::io::Result<()>,
) -> bool {
    let Some(lease) = RepairLease::admit(key) else {
        return false;
    };
    // Issue #4455: a repair rebuilds a whole collection, so it runs on its own
    // budget rather than on the interactive deadline of the search that
    // queued it. Inheriting that deadline killed every rebuild at 30 seconds
    // and left `specs` and `board` at `documents=0`; only `issues`, exempted
    // further downstream, ever recovered. The budget stays finite so a wedged
    // runner still releases its admission (Issue #3866). Thread-local
    // deadlines do not cross `std::thread::spawn`, so the absolute expiry is
    // captured here rather than inside the worker. The same holds for the
    // caller's environment overrides (SPEC #4072), which the worker installs
    // so it resolves the same home and runner settings as the search.
    let deadline = Instant::now() + Duration::from_millis(search_repair_budget_ms());
    let env_overrides = gwt_core::env::overrides();
    let task: RepairTask = Box::new(move || {
        let _env_overrides = env_overrides.install();
        let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(deadline);
        let _lease = lease;
        job();
    });
    // If spawning fails, `spawn` drops `task`; the captured lease rolls the
    // admission back and wakes bounded fixture waits.
    spawn(task).is_ok()
}

/// Wait until all search-triggered repair tasks have released their tracked
/// leases. Test fixtures use this before restoring scoped environment values.
#[cfg(test)]
pub(crate) fn wait_for_index_search_repairs(timeout: Duration) -> bool {
    let tracker = repair_tracker();
    let active = tracker
        .active
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if active.is_empty() {
        return true;
    }
    let (active, _) = tracker
        .settled
        .wait_timeout_while(active, timeout, |active| !active.is_empty())
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    active.is_empty()
}

/// Returns the rebuild targets that are in flight after this call — the ones
/// queued here plus the ones a concurrent caller already owns (Issue #4455
/// AC-3).
fn repair_in_flight(key: &RepairKey) -> bool {
    repair_tracker()
        .active
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains(key)
}

fn queue_scope_rebuilds(
    project_root: &Path,
    scopes: &[(String, String)],
    worktree_hash: Option<&str>,
    host: RepairHost,
) -> Vec<String> {
    let mut rebuilding = Vec::new();
    let repair_repo_root = crate::index_worker::resolve_project_index_repo_root(project_root)
        .unwrap_or_else(|| project_root.to_path_buf());
    let repair_repo_root = dunce::canonicalize(&repair_repo_root).unwrap_or(repair_repo_root);
    let mut scheduled = HashSet::new();
    for (scope_name, _) in scopes {
        let Some(mut rebuild_scope) = rebuild_scope_for_name(scope_name) else {
            continue;
        };
        let scope_label = if matches!(scope_name.as_str(), "files" | "files-docs") {
            rebuild_scope = crate::index_worker::IndexRebuildScope::Files;
            "files".to_string()
        } else {
            scope_name.clone()
        };
        let project_root = project_root.to_path_buf();
        let worktree = rebuild_scope
            .requires_worktree_hash()
            .then(|| worktree_hash.map(str::to_string))
            .flatten();
        if !scheduled.insert((scope_label.clone(), worktree.clone())) {
            continue;
        }
        let key = RepairKey {
            repo_root: repair_repo_root.clone(),
            scope: scope_label.clone(),
            worktree_hash: worktree.clone(),
        };
        if host == RepairHost::DetachedWorker
            && hand_over_repair(&project_root, &key, rebuild_scope)
        {
            rebuilding.push(scope_label);
            continue;
        }
        let job_label = scope_label.clone();
        let spawned = spawn_tracked_repair_with(
            key.clone(),
            move || {
                if let Err(error) = crate::index_worker::default_rebuild_runner(
                    &project_root,
                    rebuild_scope,
                    worktree.as_deref(),
                ) {
                    tracing::debug!(
                        target: "gwt::index",
                        scope = %job_label,
                        error = %error,
                        "search-triggered index repair failed"
                    );
                }
            },
            |task| {
                std::thread::Builder::new()
                    .name("gwt-index-search-repair".to_string())
                    .spawn(task)
                    .map(|_| ())
            },
        );
        // A refused admission means a concurrent caller already owns the same
        // rebuild, which is still an in-flight rebuild for this caller.
        if spawned || repair_in_flight(&key) {
            rebuilding.push(scope_label);
        }
    }
    rebuilding
}

static HANDED_OVER_REPAIRS: OnceLock<Mutex<HashSet<RepairKey>>> = OnceLock::new();

/// Leave one rebuild to a detached worker. A rebuild that is already running
/// anywhere on the host is not started twice, so repeated searches cannot pile
/// up workers. `false` when no worker could be started.
fn hand_over_repair(
    project_root: &Path,
    key: &RepairKey,
    scope: crate::index_worker::IndexRebuildScope,
) -> bool {
    let mut handed_over = HANDED_OVER_REPAIRS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let worktree_hash = key.worktree_hash.as_deref();
    if handed_over.contains(key)
        || crate::index_worker::detect_repo_hash(&key.repo_root).is_some_and(|repo_hash| {
            crate::index_worker::rebuild_job_is_live(repo_hash.as_str(), scope, worktree_hash)
        })
    {
        return true;
    }
    match crate::cli::index::submit_detached_rebuild(project_root, &key.scope, worktree_hash) {
        Ok(()) => {
            handed_over.insert(key.clone());
            true
        }
        Err(error) => {
            tracing::warn!(target: "gwt::index", scope = %key.scope, %error,
                "search repair worker could not start; repairing in this process");
            false
        }
    }
}

/// The worker side of [`hand_over_repair`]: `<scope>` or `<scope>@<worktree hash>`.
pub(crate) fn run_handed_over_repair(project_root: &Path, target: &str) -> Result<(), String> {
    let (name, worktree_hash) = match target.split_once('@') {
        Some((name, hash)) => (name, Some(hash)),
        None => (target, None),
    };
    let scope = rebuild_scope_for_name(name).ok_or_else(|| format!("unknown scope {name}"))?;
    let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
        Instant::now() + Duration::from_millis(search_repair_budget_ms()),
    );
    crate::index_worker::default_rebuild_runner(project_root, scope, worktree_hash)
}

/// Per-scope sub-payload of a batch response; falls back to the merged
/// legacy top-level keys for older runner payloads (FR-398 compatibility).
fn scope_subpayload(payload: &Value, scope: IndexSearchScope) -> &Value {
    payload
        .get("scope_results")
        .and_then(|scopes| scopes.get(scope.as_str()))
        .unwrap_or(payload)
}

fn is_file_scope(scope: IndexSearchScope) -> bool {
    matches!(scope, IndexSearchScope::Files | IndexSearchScope::FilesDocs)
}

/// Curated scopes consulted by the Start Work duplicate-work advisory
/// (SPEC-2359 US-80): past Work (`works`) plus the durable owners a prior
/// effort would have been anchored to.
const WORK_ADVISORY_SCOPES: &[IndexSearchScope] = &[
    IndexSearchScope::Works,
    IndexSearchScope::Issues,
    IndexSearchScope::Specs,
    IndexSearchScope::Board,
];

/// Maximum semantic distance for an advisory hit to count as a "strong match".
/// Beyond this, hits are dropped so Start Work stays quiet instead of always
/// claiming "related work" (alarm-fatigue guard, SPEC-2359 FR-414).
pub const WORK_ADVISORY_DISTANCE_THRESHOLD: f64 = 0.25;

/// Maximum advisory hits surfaced at Start Work.
const WORK_ADVISORY_LIMIT: usize = 5;

/// Keep only strong-match advisory hits: a present distance within `threshold`.
/// Returns them nearest-first, capped at `limit`. An empty result means
/// "no strong match" — the advisory panel stays empty (SPEC-2359 AS-2).
pub fn filter_strong_advisory_matches(
    mut results: Vec<IndexSearchResult>,
    threshold: f64,
    limit: usize,
) -> Vec<IndexSearchResult> {
    results.retain(|item| item.distance.is_some_and(|distance| distance <= threshold));
    results.sort_by(|left, right| distance_key(left).total_cmp(&distance_key(right)));
    results.truncate(limit);
    results
}

/// Run the Start Work duplicate-work advisory (SPEC-2359 US-80): semantic search
/// across past Work and the durable owners, keeping only strong matches. Never
/// blocks Start Work; an error or empty corpus yields an empty advisory.
///
/// Uses `auto_build = true` so the advisory self-heals the `works` index on
/// first use: unlike the long-lived `issues` / `specs` / `board` scopes, the
/// `works` scope is not (yet) maintained by the index watcher, so in a freshly
/// upgraded project it would not exist and the advisory would always come back
/// empty until the user manually ran a works search. Self-healing backfills past
/// Work from `work_items.json` on first advisory. This runs on a background
/// task with a visible loading indicator, so a one-time inline build is
/// acceptable here even though the interactive search window uses `false`.
pub fn work_advisory(project_root: &Path, query: &str) -> Result<Vec<IndexSearchResult>, String> {
    // Try the full curated set first. With auto_build the per-scope actions
    // hard-fail on an empty corpus (e.g. an issue cache that was never synced
    // for this repo), and a single peripheral failure would otherwise blank the
    // whole advisory. Fall back to past Work alone — the scope that actually
    // matters for duplicate-work detection — so a broken issues/specs/board
    // source never hides similar prior Work.
    let outcome = match search_project_index(
        project_root,
        query,
        WORK_ADVISORY_SCOPES,
        None,
        IndexSearchMatchMode::Semantic,
        true,
    ) {
        Ok(outcome) => outcome,
        Err(_) => search_project_index(
            project_root,
            query,
            &[IndexSearchScope::Works],
            None,
            IndexSearchMatchMode::Semantic,
            true,
        )
        .map_err(|error| error.to_string())?,
    };
    Ok(filter_strong_advisory_matches(
        outcome.results,
        WORK_ADVISORY_DISTANCE_THRESHOLD,
        WORK_ADVISORY_LIMIT,
    ))
}

fn per_scope_limit(scope_count: usize) -> usize {
    if scope_count <= 1 {
        INDEX_SEARCH_LIMIT
    } else {
        INDEX_SEARCH_LIMIT.div_ceil(scope_count).max(12)
    }
}

fn default_index_search_scopes() -> Vec<IndexSearchScope> {
    vec![
        IndexSearchScope::Issues,
        IndexSearchScope::Specs,
        IndexSearchScope::Memory,
        IndexSearchScope::Discussions,
        IndexSearchScope::Board,
        IndexSearchScope::Works,
        IndexSearchScope::Reports,
        IndexSearchScope::Files,
        IndexSearchScope::FilesDocs,
    ]
}

struct FileSearchWorktree {
    hash: String,
}

fn resolve_file_search_worktree(
    index_repo_root: &Path,
    default_worktree_root: &Path,
    selected_worktree_hash: Option<&str>,
) -> Result<FileSearchWorktree, String> {
    if let Some(hash) = selected_worktree_hash
        .map(str::trim)
        .filter(|hash| !hash.is_empty())
    {
        let entries =
            worktree_inventory::enumerate_worktrees(index_repo_root, Some(default_worktree_root))
                .map_err(|error| error.to_string())?;
        let entry = entries
            .into_iter()
            .find(|entry| entry.id == hash)
            .ok_or_else(|| format!("worktree with hash {hash} not found"))?;
        if matches!(entry.kind, worktree_inventory::WorktreeEntryKind::BareMain) {
            return Err("file search requires a non-bare worktree".to_string());
        }
        return Ok(FileSearchWorktree {
            hash: hash.to_string(),
        });
    }
    let worktree_root = default_worktree_root;
    if worktree_root == index_repo_root {
        let entries = worktree_inventory::enumerate_worktrees(index_repo_root, None)
            .map_err(|error| error.to_string())?;
        if let Some(entry) = entries
            .into_iter()
            .find(|entry| matches!(entry.kind, worktree_inventory::WorktreeEntryKind::Workspace))
        {
            let hash = gwt_core::worktree_hash::compute_worktree_hash(&entry.path)
                .map_err(|error| error.to_string())?
                .to_string();
            return Ok(FileSearchWorktree { hash });
        }
    }
    let hash = gwt_core::worktree_hash::compute_worktree_hash(worktree_root)
        .map_err(|error| error.to_string())?
        .to_string();
    Ok(FileSearchWorktree { hash })
}

fn search_unavailable_error(reason: impl Into<String>) -> IndexSearchAttemptError {
    IndexSearchAttemptError::Unavailable(IndexSearchUnavailable {
        reason: sanitize_runner_diagnostic(&reason.into()),
        retry_after_ms: SEARCH_RETRY_AFTER_MS,
        holder: None,
    })
}

/// Only a missing Python has words for the person. Other failures of the
/// runtime can clear on their own, and their detail holds paths of this machine.
fn runtime_unavailable(error: &gwt_core::GwtError) -> IndexSearchAttemptError {
    use gwt_core::runtime::{
        project_index_runtime_error_kind, project_index_runtime_error_text,
        ProjectIndexRuntimeErrorKind,
    };
    match project_index_runtime_error_kind(&error.to_string()) {
        Some(ProjectIndexRuntimeErrorKind::PythonInstallRequired) => {
            IndexSearchAttemptError::PythonRequired(sanitize_runner_diagnostic(
                &project_index_runtime_error_text(error),
            ))
        }
        _ => search_unavailable_error("project index runtime unavailable"),
    }
}

/// A transport that ended without an answer. While the resident worker is
/// still loading its model the cause is that load, not a broken runner, and
/// `index.status` names it the same way (Issue #7493).
fn search_transport_unavailable(worker_dir: &Path, fallback: &str) -> IndexSearchAttemptError {
    let warming =
        crate::index_resources::query_worker_status_at(worker_dir).model_state == "warming";
    search_unavailable_error(if warming {
        SEARCH_WORKER_WARMING_REASON
    } else {
        fallback
    })
}

/// Claim the host-wide heavy lease for one query encode (FR-417).
///
/// Admission shares the search attempt's absolute deadline. If the slot is
/// unavailable, return the existing retryable error without starting model
/// work alongside the current holder.
///
/// The second value is the holder this search waited behind (Issue #8112
/// AC-1): `None` when the lease was free or was never requested.
fn acquire_search_heavy_lease(
    project_root: &Path,
    repo_hash: &str,
    worktree_hash: Option<&str>,
) -> (
    Result<gwt_core::index_coordinator::HeavyLease, IndexSearchAttemptError>,
    Option<HeavyWaitCause>,
) {
    let deadline = match gwt_core::operation_deadline::ensure_remaining("search heavy admission") {
        Ok(deadline) => deadline,
        Err(_) => {
            return (
                Err(search_unavailable_error(
                    "search admission deadline expired",
                )),
                None,
            )
        }
    };
    let timeout = deadline.map_or(INTERACTIVE_SEARCH_ADMISSION_DEADLINE, |deadline| {
        INTERACTIVE_SEARCH_ADMISSION_DEADLINE
            .min(deadline.saturating_duration_since(Instant::now()))
    });
    let coordinator = match IndexCoordinator::open_default() {
        Ok(coordinator) => coordinator,
        Err(_) => {
            return (
                Err(search_unavailable_error("search coordinator unavailable")),
                None,
            )
        }
    };
    let key = TargetKey::search(repo_hash, worktree_hash);
    match coordinator.acquire_interactive_search_heavy(&key, timeout) {
        Ok(mut heavy) => {
            heavy.record_runner_context(project_root, "search-multi", "interactive");
            let waited_behind = heavy.waited_behind();
            (Ok(heavy), waited_behind)
        }
        Err(error) => {
            tracing::debug!(
                target: "gwt::index",
                %error,
                "search heavy admission failed"
            );
            let status = coordinator.heavy_lease_status().ok();
            let waited_behind = status
                .as_ref()
                .and_then(|status| status.wait_cause())
                .or(Some(HeavyWaitCause::Other));
            (
                Err(IndexSearchAttemptError::Unavailable(
                    IndexSearchUnavailable {
                        reason: "search heavy lease unavailable".to_string(),
                        retry_after_ms: SEARCH_RETRY_AFTER_MS,
                        holder: status
                            .and_then(|status| crate::index_resources::index_runner_holder(&status))
                            .map(Box::new),
                    },
                )),
                waited_behind,
            )
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_batch_scope_search(
    project_root: &Path,
    repo_hash: &str,
    scopes: &[IndexSearchScope],
    worktree_hash: Option<&str>,
    query: &str,
    limit: usize,
    match_mode: IndexSearchMatchMode,
) -> Result<Value, IndexSearchAttemptError> {
    let args = batch_scope_search_command_args(
        project_root,
        repo_hash,
        scopes,
        worktree_hash,
        query,
        limit,
        match_mode,
    );
    // FR-417 (T-IDX-437 / AS-30): `search-multi` encodes the query with the
    // same model a build loads, so it is an ordinary claimant of the
    // host-wide heavy lease — not an exception to it. Registering as a
    // pending interactive claimant is also what makes a running background
    // build hand the lease back at its next document checkpoint.
    let admission_started = Instant::now();
    let (heavy, waited_behind) = acquire_search_heavy_lease(project_root, repo_hash, worktree_hash);
    let admission = admission_started.elapsed();
    crate::perf::record_route_phase(crate::perf::PerfRoute::Search, "admission", admission);
    // Issue #8112 AC-1: the same wait again under the holder that caused it,
    // only for a search that actually waited.
    if let Some(cause) = waited_behind {
        crate::perf::record_route_phase_part(
            crate::perf::PerfRoute::Search,
            "admission",
            cause.as_str(),
            admission,
        );
    }
    let _heavy = heavy?;
    let worker_dir = search_worker_dir();
    let deadline = gwt_core::operation_deadline::current()
        .unwrap_or_else(|| Instant::now() + Duration::from_millis(SEARCH_ATTEMPT_HARD_LIMIT_MS));
    let request = serde_json::json!({
        "action": "search-multi", "repo_hash": repo_hash,
        "project_root": project_root, "worktree_hash": worktree_hash,
        "query": query, "n_results": limit, "match_mode": match_mode.as_str(),
        "scopes": scopes.iter().map(|scope| scope.as_str()).collect::<Vec<_>>().join(","),
        "file_index_protocol": if scopes.iter().any(|scope| is_file_scope(*scope)) { "v2" } else { "legacy" },
    });
    let resident_started = Instant::now();
    if let Some(result) = resident_search_request(&worker_dir, &request, deadline) {
        crate::perf::record_route_phase(
            crate::perf::PerfRoute::Search,
            "runner_transport",
            resident_started.elapsed(),
        );
        return result;
    }
    // FR-103 (T-IDX-419): the interactive semantic attempt runs through the
    // shared process lifecycle boundary — captured output without terminal
    // forwarding, one hard deadline, and full process-tree termination and
    // reaping on expiry. Spawn failure and deadline expiry are retryable
    // SEARCH_UNAVAILABLE, never a raw error string.
    let runner_started = Instant::now();
    let output = gwt_core::process_console::spawn_logged_blocking(
        &gwt_core::process_console::ProcessConsoleHub::new(),
        gwt_core::process_console::ProcessKind::IndexRunner,
        crate::index_worker::project_index_python_path(),
        &args,
        gwt_core::process_console::SpawnOptions::new("project index search-multi")
            .current_dir(project_root)
            .forward_output(false)
            // Issue #7493: the cold worker this starts must finish loading
            // its model after the attempt deadline, or no retry ever finds
            // it warm.
            .allow_resident_descendant(true),
    );
    crate::perf::record_route_phase(
        crate::perf::PerfRoute::Search,
        "runner_transport",
        runner_started.elapsed(),
    );
    let output = output.map_err(|_| {
        search_transport_unavailable(&worker_dir, "project index runner unavailable")
    })?;
    if !output.success() {
        return Err(classify_failed_runner_output(&output));
    }
    classify_successful_runner_output(&output)
}

fn classify_successful_runner_output(
    output: &gwt_core::process_console::SpawnOutput,
) -> Result<Value, IndexSearchAttemptError> {
    let payload = parse_runner_payload(output.stdout.as_bytes()).map_err(|_| {
        IndexSearchAttemptError::Public(IndexSearchError::Other(
            "malformed project index search response".to_string(),
        ))
    })?;
    classify_search_payload(payload)
}

fn classify_search_payload(payload: Value) -> Result<Value, IndexSearchAttemptError> {
    if !payload.get("ok").and_then(Value::as_bool).unwrap_or(false) {
        return Err(runner_payload_error(&payload));
    }
    const ERROR_ONLY_FIELDS: &[&str] = &[
        "error",
        "error_code",
        "reason",
        "retryable",
        "affected_scopes",
        "waited_ms",
        "retry_after_ms",
    ];
    if ERROR_ONLY_FIELDS
        .iter()
        .any(|field| payload.get(*field).is_some())
    {
        return Err(IndexSearchError::Other(
            "contradictory project index search response".to_string(),
        )
        .into());
    }
    Ok(payload)
}

/// Keep the existing model worker; avoid launching a Python transport process
/// for every warm query. The home-specific paths also isolate browser checks
/// whose runtime directory is a junction to the installed assets.
pub(crate) fn search_worker_dir() -> PathBuf {
    use sha2::{Digest, Sha256};
    let identity = serde_json::json!([
        gwt_core::runtime::project_index_runner_path(),
        crate::index_worker::project_index_python_path(),
        std::env::var("GWT_INDEX_FAKE_EMBEDDING").unwrap_or_default(),
        "interactive",
    ]);
    let digest = hex::encode(Sha256::digest(identity.to_string().as_bytes()));
    gwt_core::paths::gwt_runtime_dir()
        .join("search-workers")
        .join(digest)
}

/// Missing/dead endpoint: cold startup may use the existing logged runner.
/// Once connected, never replay a request: dropping the socket on any error
/// lets the worker's disconnect watchdog cancel in-flight model work.
fn resident_search_request(
    worker_dir: &Path,
    arguments: &Value,
    deadline: Instant,
) -> Option<Result<Value, IndexSearchAttemptError>> {
    use std::io::{Read, Write};
    let endpoint: Value =
        serde_json::from_slice(&std::fs::read(worker_dir.join("endpoint.json")).ok()?).ok()?;
    let port = u16::try_from(endpoint.get("port")?.as_u64()?).ok()?;
    let token = endpoint.get("token")?.as_str()?;
    let address = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let timeout = deadline
        .checked_duration_since(Instant::now())?
        .min(Duration::from_secs(1));
    let mut stream = std::net::TcpStream::connect_timeout(&address, timeout).ok()?;
    let remaining = || {
        deadline
            .checked_duration_since(Instant::now())
            .filter(|duration| !duration.is_zero())
            .ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::TimedOut, "search deadline expired")
            })
    };
    let response = (|| -> std::io::Result<Vec<u8>> {
        let mut request =
            serde_json::to_vec(&serde_json::json!({"token": token, "args": arguments}))?;
        request.push(b'\n');
        let mut unsent = request.as_slice();
        while !unsent.is_empty() {
            stream.set_write_timeout(Some(remaining()?))?;
            let size = stream.write(unsent)?;
            if size == 0 {
                return Err(std::io::ErrorKind::WriteZero.into());
            }
            unsent = &unsent[size..];
        }
        let mut frame = Vec::new();
        let mut chunk = [0u8; 65_536];
        loop {
            stream.set_read_timeout(Some(remaining()?))?;
            let size = stream.read(&mut chunk)?;
            if size == 0 || frame.len() + size > 16 * 1024 * 1024 {
                return Err(std::io::Error::other("invalid search worker response"));
            }
            frame.extend_from_slice(&chunk[..size]);
            if chunk[..size].contains(&b'\n') {
                return Ok(frame);
            }
        }
    })();
    Some(match response {
        Ok(frame) => serde_json::from_slice(&frame)
            .map_err(|_| search_unavailable_error("search worker transport failed"))
            .and_then(classify_search_payload),
        Err(_) => Err(search_transport_unavailable(
            worker_dir,
            "search worker transport failed",
        )),
    })
}

/// Classify a non-zero runner exit (T-IDX-419): a structured stdout
/// diagnostic wins over stderr progress noise; an unstructured termination
/// is a retryable `SEARCH_UNAVAILABLE`.
fn classify_failed_runner_output(
    output: &gwt_core::process_console::SpawnOutput,
) -> IndexSearchAttemptError {
    if let Ok(payload) = parse_runner_payload(output.stdout.as_bytes()) {
        if payload.get("ok").is_some()
            || payload.get("error").is_some()
            || payload.get("error_code").is_some()
        {
            return runner_payload_error(&payload);
        }
    }
    let stderr = output.stderr.trim();
    let detail = if stderr.is_empty() {
        output.stdout.trim()
    } else {
        stderr
    };
    let exit = output
        .exit_code
        .map(|code| code.to_string())
        .unwrap_or_else(|| "?".to_string());
    let detail = sanitize_runner_diagnostic(detail);
    search_unavailable_error(if detail.is_empty() {
        format!("project index runner exited with {exit}")
    } else {
        format!("project index runner exited with {exit}: {detail}")
    })
}

/// One versioned `search-multi` request covering every scope (FR-384):
/// interactive QoS thread caps, worktree hash for file scopes, no inline
/// auto-build (the Rust caller owns repair through the coordinator).
fn batch_scope_search_command_args(
    project_root: &Path,
    repo_hash: &str,
    scopes: &[IndexSearchScope],
    worktree_hash: Option<&str>,
    query: &str,
    limit: usize,
    match_mode: IndexSearchMatchMode,
) -> Vec<OsString> {
    let mut args = vec![
        gwt_core::runtime::project_index_runner_path().into_os_string(),
        OsString::from("--action"),
        OsString::from("search-multi"),
        OsString::from("--worker-dir"),
        search_worker_dir().into_os_string(),
        OsString::from("--repo-hash"),
        OsString::from(repo_hash),
        OsString::from("--project-root"),
        project_root.as_os_str().to_os_string(),
        OsString::from("--query"),
        OsString::from(query),
        OsString::from("--n-results"),
        OsString::from(limit.to_string()),
        OsString::from("--match-mode"),
        OsString::from(match_mode.as_str()),
        OsString::from("--qos"),
        OsString::from("interactive"),
        OsString::from("--scopes"),
        OsString::from(
            scopes
                .iter()
                .map(|scope| scope.as_str())
                .collect::<Vec<_>>()
                .join(","),
        ),
    ];
    if let Some(hash) = worktree_hash {
        args.push(OsString::from("--worktree-hash"));
        args.push(OsString::from(hash));
    }
    if scopes.iter().any(|scope| is_file_scope(*scope)) {
        args.push(OsString::from("--file-index-protocol"));
        args.push(OsString::from("v2"));
    }
    args
}

fn append_scope_results(
    out: &mut Vec<IndexSearchResult>,
    scope: IndexSearchScope,
    payload: &Value,
    board_scope: &gwt_core::coordination::BoardAudienceScope,
) {
    let key = match scope {
        IndexSearchScope::Issues => "issueResults",
        IndexSearchScope::Specs => "specResults",
        IndexSearchScope::Memory => "memoryResults",
        IndexSearchScope::Discussions => "discussionResults",
        IndexSearchScope::Board => "boardResults",
        IndexSearchScope::Works => "workResults",
        IndexSearchScope::Reports => "reportResults",
        IndexSearchScope::Files | IndexSearchScope::FilesDocs => "results",
    };
    let Some(items) = payload.get(key).and_then(Value::as_array) else {
        return;
    };
    for item in items {
        let result = match scope {
            IndexSearchScope::Issues => issue_result(item),
            IndexSearchScope::Specs => spec_result(item),
            IndexSearchScope::Memory => memory_result(item),
            IndexSearchScope::Discussions => discussion_result(item),
            IndexSearchScope::Board => board_result(item, board_scope),
            IndexSearchScope::Works => work_result(item),
            IndexSearchScope::Reports => report_result(item),
            IndexSearchScope::Files | IndexSearchScope::FilesDocs => file_result(scope, item),
        };
        if let Some(result) = result {
            out.push(result);
        }
    }
}

fn append_scope_suggestions(
    out: &mut Vec<IndexSearchResult>,
    scope: IndexSearchScope,
    payload: &Value,
    board_scope: &gwt_core::coordination::BoardAudienceScope,
) {
    let Some(suggestions) = payload.get("suggestions") else {
        return;
    };
    let items = suggestions
        .get(scope.as_str())
        .or_else(|| suggestions.as_array().map(|_| suggestions))
        .and_then(Value::as_array);
    let Some(items) = items else {
        return;
    };
    for item in items {
        let result = match scope {
            IndexSearchScope::Issues => issue_result(item),
            IndexSearchScope::Specs => spec_result(item),
            IndexSearchScope::Memory => memory_result(item),
            IndexSearchScope::Discussions => discussion_result(item),
            IndexSearchScope::Board => board_result(item, board_scope),
            IndexSearchScope::Works => work_result(item),
            IndexSearchScope::Reports => report_result(item),
            IndexSearchScope::Files | IndexSearchScope::FilesDocs => file_result(scope, item),
        };
        if let Some(result) = result {
            out.push(result);
        }
    }
}

fn issue_result(item: &Value) -> Option<IndexSearchResult> {
    let number = value_u64(item.get("number")?)?;
    let title = value_str(item.get("title")).unwrap_or_default();
    Some(IndexSearchResult {
        scope: IndexSearchScope::Issues,
        title: format!("#{number} {title}"),
        subtitle: value_str(item.get("state")).unwrap_or_else(|| "issue".to_string()),
        preview: labels_preview(item),
        distance: item.get("distance").and_then(Value::as_f64),
        match_mode: item_match_mode(item),
        matched_terms: value_string_array(item.get("matched_terms")),
        missing_terms: value_string_array(item.get("missing_terms")),
        excerpt: value_str(item.get("excerpt")).filter(|text| !text.is_empty()),
        target: IndexSearchTarget::Issue { number },
    })
}

fn spec_result(item: &Value) -> Option<IndexSearchResult> {
    let title = value_str(item.get("title")).unwrap_or_default();
    // A result that names its Issues is a file; the others are SPEC Issues.
    let (title, subtitle, target) = if let Some(numbers) = item.get("issue_numbers") {
        let path = value_str(item.get("dir_name"))?;
        let target = IndexSearchTarget::SpecFile {
            id: value_str(item.get("spec_id"))?,
            path: path.clone(),
            issue_numbers: numbers.as_array()?.iter().filter_map(value_u64).collect(),
        };
        (title, path, target)
    } else {
        let spec_id = value_u64(item.get("spec_id")?)?;
        let phase = value_str(item.get("phase"))
            .filter(|phase| !phase.is_empty())
            .unwrap_or_else(|| "spec".to_string());
        let title = format!("SPEC #{spec_id} {title}");
        (title, phase, IndexSearchTarget::Spec { spec_id })
    };
    Some(IndexSearchResult {
        scope: IndexSearchScope::Specs,
        title,
        subtitle,
        preview: value_str(item.get("matched_section")).unwrap_or_default(),
        distance: item.get("distance").and_then(Value::as_f64),
        match_mode: item_match_mode(item),
        matched_terms: value_string_array(item.get("matched_terms")),
        missing_terms: value_string_array(item.get("missing_terms")),
        excerpt: value_str(item.get("excerpt")).filter(|text| !text.is_empty()),
        target,
    })
}

fn memory_result(item: &Value) -> Option<IndexSearchResult> {
    let heading = value_str(item.get("heading"))?;
    let title = value_str(item.get("title")).unwrap_or_else(|| heading.clone());
    let date = value_str(item.get("date")).unwrap_or_default();
    let user_instruction = if item.get("source").and_then(Value::as_str) == Some("user_instruction")
    {
        let mut record = item.clone();
        record["id"] = item.get("instruction_id")?.clone();
        Some(Box::new(serde_json::from_value(record).ok()?))
    } else {
        None
    };
    Some(IndexSearchResult {
        scope: IndexSearchScope::Memory,
        title,
        subtitle: if date.is_empty() {
            "memory".to_string()
        } else {
            format!("memory · {date}")
        },
        preview: heading.clone(),
        distance: item.get("distance").and_then(Value::as_f64),
        match_mode: item_match_mode(item),
        matched_terms: value_string_array(item.get("matched_terms")),
        missing_terms: value_string_array(item.get("missing_terms")),
        excerpt: value_str(item.get("excerpt")).filter(|text| !text.is_empty()),
        target: IndexSearchTarget::Memory {
            heading,
            date,
            user_instruction,
        },
    })
}

fn report_result(item: &Value) -> Option<IndexSearchResult> {
    let report_id = value_str(item.get("report_id"))?;
    let created_at = value_str(item.get("created_at")).unwrap_or_default();
    let source_kind = value_str(item.get("kind")).unwrap_or_default();
    let report_type = value_str(item.get("report_type")).unwrap_or_default();
    let question = value_str(item.get("question")).unwrap_or_default();
    let body = value_str(item.get("body")).unwrap_or_default();
    let issue_numbers: Vec<u64> = item
        .get("issue_numbers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_u64)
        .collect();
    let issues = issue_numbers
        .iter()
        .map(|number| format!("Issue #{number}"))
        .collect::<Vec<_>>()
        .join(", ");
    Some(IndexSearchResult {
        scope: IndexSearchScope::Reports,
        title: value_str(item.get("title"))
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| {
                if question.is_empty() {
                    body.lines().next().unwrap_or("Report").to_string()
                } else {
                    question.clone()
                }
            }),
        subtitle: [
            report_type.clone(),
            if source_kind == report_type {
                String::new()
            } else {
                source_kind.clone()
            },
            created_at.clone(),
            issues,
        ]
        .into_iter()
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>()
        .join(" · "),
        preview: if question.is_empty() {
            body.clone()
        } else {
            format!("Q: {question}\n\nA:\n{body}")
        },
        distance: item.get("distance").and_then(Value::as_f64),
        match_mode: item_match_mode(item),
        matched_terms: value_string_array(item.get("matched_terms")),
        missing_terms: value_string_array(item.get("missing_terms")),
        excerpt: value_str(item.get("excerpt")).filter(|text| !text.is_empty()),
        target: IndexSearchTarget::Report {
            board_entry_id: (item.get("source").and_then(Value::as_str) == Some("pm_report"))
                .then(|| crate::pm_report_board::board_entry_id_for(&report_id)),
            report_id,
            created_at,
            report_type,
            source_kind,
            question,
            body,
            issue_numbers,
        },
    })
}

fn work_result(item: &Value) -> Option<IndexSearchResult> {
    let work_id = value_str(item.get("work_id"))?;
    let title = value_str(item.get("title")).unwrap_or_else(|| work_id.clone());
    let status = value_str(item.get("status")).unwrap_or_default();
    Some(IndexSearchResult {
        scope: IndexSearchScope::Works,
        title,
        subtitle: if status.is_empty() {
            "work".to_string()
        } else {
            format!("work · {status}")
        },
        preview: value_str(item.get("intent")).unwrap_or_default(),
        distance: item.get("distance").and_then(Value::as_f64),
        match_mode: item_match_mode(item),
        matched_terms: value_string_array(item.get("matched_terms")),
        missing_terms: value_string_array(item.get("missing_terms")),
        excerpt: value_str(item.get("excerpt")).filter(|text| !text.is_empty()),
        target: IndexSearchTarget::Work {
            work_id,
            issue_number: crate::cli::workspace::owner_issue_number(
                value_str(item.get("owner")).as_deref(),
            ),
        },
    })
}

fn discussion_result(item: &Value) -> Option<IndexSearchResult> {
    let heading = value_str(item.get("heading"))?;
    let title = value_str(item.get("title")).unwrap_or_else(|| heading.clone());
    let date = value_str(item.get("date")).unwrap_or_default();
    let status = value_str(item.get("status")).unwrap_or_else(|| "discussion".to_string());
    Some(IndexSearchResult {
        scope: IndexSearchScope::Discussions,
        title,
        subtitle: if date.is_empty() {
            status
        } else {
            format!("{status} · {date}")
        },
        preview: heading.clone(),
        distance: item.get("distance").and_then(Value::as_f64),
        match_mode: item_match_mode(item),
        matched_terms: value_string_array(item.get("matched_terms")),
        missing_terms: value_string_array(item.get("missing_terms")),
        excerpt: value_str(item.get("excerpt")).filter(|text| !text.is_empty()),
        target: IndexSearchTarget::Discussion { heading, date },
    })
}

fn board_result(
    item: &Value,
    scope: &gwt_core::coordination::BoardAudienceScope,
) -> Option<IndexSearchResult> {
    if !board_item_visible_for_scope(item, scope) {
        return None;
    }
    let entry_id = value_str(item.get("entry_id"))?;
    let title = ["title", "title_summary"]
        .into_iter()
        .find_map(|field| value_str(item.get(field)).filter(|value| !value.is_empty()))
        .or_else(|| value_str(item.get("body_preview")))
        .unwrap_or_else(|| "Board entry".to_string());
    let kind = value_str(item.get("kind")).unwrap_or_else(|| "board".to_string());
    let author = value_str(item.get("author")).unwrap_or_default();
    Some(IndexSearchResult {
        scope: IndexSearchScope::Board,
        title,
        subtitle: if author.is_empty() {
            kind
        } else {
            format!("{kind} · {author}")
        },
        preview: value_str(item.get("body_preview")).unwrap_or_default(),
        distance: item.get("distance").and_then(Value::as_f64),
        match_mode: item_match_mode(item),
        matched_terms: value_string_array(item.get("matched_terms")),
        missing_terms: value_string_array(item.get("missing_terms")),
        excerpt: value_str(item.get("excerpt")).filter(|text| !text.is_empty()),
        target: IndexSearchTarget::Board { entry_id },
    })
}

fn file_result(scope: IndexSearchScope, item: &Value) -> Option<IndexSearchResult> {
    let path = value_str(item.get("path"))?;
    let description = value_str(item.get("description")).unwrap_or_default();
    let file_type = value_str(item.get("fileType")).unwrap_or_default();
    Some(IndexSearchResult {
        scope,
        title: path.clone(),
        subtitle: if file_type.is_empty() {
            scope.as_str().to_string()
        } else {
            file_type
        },
        preview: description,
        distance: item.get("distance").and_then(Value::as_f64),
        match_mode: item_match_mode(item),
        matched_terms: value_string_array(item.get("matched_terms")),
        missing_terms: value_string_array(item.get("missing_terms")),
        excerpt: value_str(item.get("excerpt")).filter(|text| !text.is_empty()),
        target: IndexSearchTarget::File { path },
    })
}

fn item_match_mode(item: &Value) -> Option<IndexSearchMatchMode> {
    match item.get("match_mode").and_then(Value::as_str) {
        Some("all_terms") => Some(IndexSearchMatchMode::AllTerms),
        Some("semantic") => Some(IndexSearchMatchMode::Semantic),
        _ => None,
    }
}

fn value_string_array(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(|value| value_str(Some(value)))
                .collect()
        })
        .unwrap_or_default()
}

fn board_item_visible_for_scope(
    item: &Value,
    scope: &gwt_core::coordination::BoardAudienceScope,
) -> bool {
    let audience: Vec<String> = item
        .get("audience")
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(|value| value_str(Some(value)))
                .collect()
        })
        .unwrap_or_default();
    match scope {
        gwt_core::coordination::BoardAudienceScope::All => true,
        gwt_core::coordination::BoardAudienceScope::Broadcast => audience.is_empty(),
        gwt_core::coordination::BoardAudienceScope::Workspace(workspace_id) => {
            audience.is_empty() || audience.iter().any(|value| value == workspace_id)
        }
    }
}

fn labels_preview(item: &Value) -> String {
    item.get("labels")
        .and_then(Value::as_array)
        .map(|labels| {
            labels
                .iter()
                .filter_map(|value| value_str(Some(value)))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default()
}

fn value_str(value: Option<&Value>) -> Option<String> {
    value.and_then(|value| match value {
        Value::String(raw) => Some(raw.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    })
}

fn value_u64(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_str().and_then(|raw| raw.parse().ok()))
}

fn distance_key(result: &IndexSearchResult) -> f64 {
    result.distance.unwrap_or(f64::INFINITY)
}

/// Nearest first, cut to `limit`. A result found by its words alone has no
/// distance and sorts last, so a third of the page stays open for those:
/// other scopes must not push out a specification that holds every word.
fn rank_results(results: &mut Vec<IndexSearchResult>, limit: usize) {
    results.sort_by(|left, right| distance_key(left).total_cmp(&distance_key(right)));
    let ranked = results.partition_point(|result| result.distance.is_some());
    let kept_unranked = (results.len() - ranked).min((limit / 3).max(limit.saturating_sub(ranked)));
    if ranked + kept_unranked > limit {
        results.drain(limit - kept_unranked..ranked);
    }
    results.truncate(limit);
}

fn payload_error(payload: &Value) -> String {
    sanitize_runner_diagnostic(
        payload
            .get("error")
            .and_then(Value::as_str)
            .or_else(|| payload.get("reason").and_then(Value::as_str))
            .unwrap_or("project index search failed"),
    )
}

fn runner_payload_error(payload: &Value) -> IndexSearchAttemptError {
    let malformed = || IndexSearchError::Other(payload_error(payload)).into();
    if payload.get("ok").and_then(Value::as_bool) != Some(false) {
        return malformed();
    }
    match payload.get("error_code").and_then(Value::as_str) {
        Some("INDEX_NOT_READY") => {
            let Some(reason) = typed_payload_reason(payload) else {
                return malformed();
            };
            let Some(affected_scopes) = typed_affected_scopes(payload) else {
                return malformed();
            };
            let Some(waited_ms) = payload.get("waited_ms").and_then(Value::as_u64) else {
                return malformed();
            };
            let Some(retry_after_ms) = typed_positive_retry_after(payload) else {
                return malformed();
            };
            if payload.get("retryable").and_then(Value::as_bool) != Some(true) {
                return malformed();
            }
            IndexSearchError::NotReady(IndexSearchNotReady {
                reason,
                affected_scopes,
                waited_ms,
                retry_after_ms,
                // The runner reports scope health, not this host's rebuild
                // admissions; `queue_scope_rebuilds` fills these in.
                rebuild_in_progress: false,
                rebuilding_scopes: Vec::new(),
            })
            .into()
        }
        Some("SEARCH_FAILED") => {
            let Some(reason) = typed_payload_reason(payload) else {
                return malformed();
            };
            let Some(affected_scopes) = typed_affected_scopes(payload) else {
                return malformed();
            };
            if payload.get("retryable").and_then(Value::as_bool) != Some(false) {
                return malformed();
            }
            IndexSearchError::SearchFailed(IndexSearchFailed {
                reason,
                affected_scopes,
            })
            .into()
        }
        Some("SEARCH_UNAVAILABLE") => {
            let Some(reason) = typed_payload_reason(payload) else {
                return malformed();
            };
            let Some(retry_after_ms) = typed_positive_retry_after(payload) else {
                return malformed();
            };
            if payload.get("retryable").and_then(Value::as_bool) != Some(true)
                || (payload.get("affected_scopes").is_some()
                    && typed_affected_scopes(payload).is_none())
            {
                return malformed();
            }
            IndexSearchAttemptError::Unavailable(IndexSearchUnavailable {
                reason,
                retry_after_ms,
                holder: None,
            })
        }
        // Unknown, absent, malformed, and legacy structured diagnostics are
        // intentionally non-retryable. Only the exact three codes above
        // participate in the typed retry protocol.
        _ => IndexSearchError::Other(payload_error(payload)).into(),
    }
}

fn typed_payload_reason(payload: &Value) -> Option<String> {
    let raw = match (payload.get("reason"), payload.get("error")) {
        (Some(Value::String(reason)), None) | (None, Some(Value::String(reason))) => reason,
        _ => return None,
    };
    let raw = raw.trim();
    if raw.is_empty() || raw.len() > RUNNER_DIAGNOSTIC_MAX_BYTES {
        return None;
    }
    let sanitized = sanitize_runner_diagnostic(raw);
    (!sanitized.trim().is_empty()).then_some(sanitized)
}

fn typed_affected_scopes(payload: &Value) -> Option<Vec<String>> {
    let values = payload.get("affected_scopes")?.as_array()?;
    if values.is_empty() {
        return None;
    }
    let mut scopes = Vec::with_capacity(values.len());
    for value in values {
        let scope = value.as_str()?.trim();
        if scope.is_empty()
            || scope.len() > 64
            || rebuild_scope_for_name(scope).is_none()
            || scopes.iter().any(|existing| existing == scope)
        {
            return None;
        }
        scopes.push(scope.to_string());
    }
    Some(scopes)
}

fn typed_positive_retry_after(payload: &Value) -> Option<u64> {
    payload
        .get("retry_after_ms")
        .and_then(Value::as_u64)
        .filter(|retry_after_ms| *retry_after_ms > 0)
}

fn sanitize_runner_diagnostic(raw: &str) -> String {
    let stripped = gwt_core::process_console::strip_ansi(raw);
    let redacted = gwt_core::process_console::redact_line(&stripped);
    let mut end = redacted.len().min(RUNNER_DIAGNOSTIC_MAX_BYTES);
    while !redacted.is_char_boundary(end) {
        end -= 1;
    }
    redacted[..end].to_string()
}

fn parse_runner_payload(stdout: &[u8]) -> Result<Value, String> {
    match serde_json::from_slice(stdout) {
        Ok(payload) => Ok(payload),
        Err(full_error) => {
            let text = String::from_utf8_lossy(stdout);
            for line in text.lines().rev() {
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                let Ok(payload) = serde_json::from_str::<Value>(line) else {
                    continue;
                };
                if payload.get("ok").is_some()
                    || payload.get("error").is_some()
                    || payload.get("error_code").is_some()
                {
                    return Ok(payload);
                }
            }
            Err(format!("parse project index search result: {full_error}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_core::coordination::BoardAudienceScope;
    use serde_json::json;
    use std::path::PathBuf;

    fn run_git_at(path: &Path, args: &[&str]) {
        let output = gwt_core::process::hidden_command("git")
            .args(args)
            .current_dir(path)
            .output()
            .unwrap_or_else(|err| panic!("git {args:?}: {err}"));
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn make_bare_workspace_with_worktree(home: &Path) -> PathBuf {
        let bare = home.join("gwt.git");
        let bootstrap = home.join(".bootstrap");
        let develop = home.join("develop");
        std::fs::create_dir_all(home).expect("workspace home");
        run_git_at(home, &["init", "--bare", bare.to_str().unwrap()]);
        run_git_at(
            &bare,
            &[
                "remote",
                "add",
                "origin",
                "https://github.com/example/gwt.git",
            ],
        );
        run_git_at(home, &["clone", bare.to_str().unwrap(), ".bootstrap"]);
        run_git_at(&bootstrap, &["config", "user.email", "test@example.com"]);
        run_git_at(&bootstrap, &["config", "user.name", "Test User"]);
        run_git_at(&bootstrap, &["checkout", "-b", "develop"]);
        run_git_at(&bootstrap, &["commit", "--allow-empty", "-m", "init"]);
        run_git_at(&bootstrap, &["push", "origin", "develop"]);
        run_git_at(
            &bare,
            &["worktree", "add", develop.to_str().unwrap(), "develop"],
        );
        std::fs::remove_dir_all(&bootstrap).expect("remove bootstrap");
        develop
    }

    fn canonical(path: &Path) -> PathBuf {
        dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
    }

    #[test]
    fn empty_index_search_query_returns_no_results_without_runtime() {
        let outcome = search_project_index(
            Path::new("/definitely/not/a/repo"),
            "   ",
            &[],
            None,
            IndexSearchMatchMode::Semantic,
            false,
        )
        .expect("empty query should short-circuit");

        assert!(outcome.results.is_empty());
        assert!(outcome.suggestions.is_empty());
    }

    /// Issue #4698 AC-2: the warm remainder is the search total minus the model
    /// load the one-shot runner reported. A runner that does not report it
    /// (an older runner) yields no warm sample instead of a fabricated one.
    #[test]
    fn warm_search_time_uses_only_a_reported_model_load() {
        assert_eq!(
            reported_model_load(&json!({"ok": true, "model_load_ms": 13_263})),
            Some(Duration::from_millis(13_263))
        );
        assert_eq!(reported_model_load(&json!({"ok": true})), None);
        assert_eq!(
            reported_model_load(&json!({"ok": true, "model_load_ms": "slow"})),
            None
        );
    }

    #[test]
    fn resident_transport_preserves_the_request_and_typed_failure_without_replay() {
        use std::io::{BufRead, BufReader, Write};
        let directory = tempfile::tempdir().unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        std::fs::write(
            directory.path().join("endpoint.json"),
            json!({"port": listener.local_addr().unwrap().port(), "token": "private"}).to_string(),
        )
        .unwrap();
        let worker = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(&mut stream).read_line(&mut line).unwrap();
            let request: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(request["token"], "private");
            assert_eq!(request["args"]["query"], "検索");
            stream.write_all(b"{\"ok\":false,\"error_code\":\"SEARCH_UNAVAILABLE\",\"retryable\":true,\"reason\":\"busy\",\"retry_after_ms\":5000}\n").unwrap();
        });
        let result = resident_search_request(
            directory.path(),
            &json!({"query": "検索"}),
            gwt_core::test_support::hang_deadline(),
        );
        assert!(matches!(
            result,
            Some(Err(IndexSearchAttemptError::Unavailable(_)))
        ));
        worker.join().unwrap();
        assert!(resident_search_request(
            directory.path(),
            &json!({}),
            gwt_core::test_support::hang_deadline()
        )
        .is_none());
    }

    #[test]
    fn unanswered_transport_names_a_warming_worker_like_index_status() {
        let directory = tempfile::tempdir().unwrap();
        let reason_and_recovery = |state: &str| {
            std::fs::write(
                directory.path().join("endpoint.json"),
                json!({"pid": std::process::id(), "model_state": state}).to_string(),
            )
            .unwrap();
            match search_transport_unavailable(directory.path(), "project index runner unavailable")
            {
                IndexSearchAttemptError::Unavailable(unavailable) => {
                    (unavailable.reason.clone(), unavailable.recovery())
                }
                other => panic!("unexpected error: {other:?}"),
            }
        };

        let (reason, recovery) = reason_and_recovery("warming");
        assert_eq!(reason, "query_worker_warming");
        assert!(recovery.contains("index.status"), "{recovery}");
        assert!(
            recovery.contains("instead of running index.repair"),
            "{recovery}"
        );

        let (reason, _) = reason_and_recovery("cold");
        assert_eq!(reason, "project index runner unavailable");
    }

    #[test]
    fn resident_transport_deadline_closes_the_inflight_connection() {
        use std::io::{BufRead, BufReader, Read};
        let directory = tempfile::tempdir().unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        std::fs::write(
            directory.path().join("endpoint.json"),
            json!({"port": listener.local_addr().unwrap().port(), "token": "private"}).to_string(),
        )
        .unwrap();
        let worker = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            let mut reader = BufReader::new(&mut stream);
            let mut request = String::new();
            reader.read_line(&mut request).unwrap();
            assert_eq!(
                reader.read(&mut [0u8; 1]).unwrap(),
                0,
                "deadline must disconnect the worker so it cancels model work"
            );
        });
        let result = resident_search_request(
            directory.path(),
            &json!({}),
            // test-hygiene: allow-wall-clock-deadline Real expiry: the fixture never answers, so it always ends here.
            Instant::now() + Duration::from_millis(500),
        );
        assert!(matches!(
            result,
            Some(Err(IndexSearchAttemptError::Unavailable(_)))
        ));
        worker.join().unwrap();
    }

    #[test]
    fn default_index_search_scopes_cover_all_user_visible_sources() {
        assert_eq!(
            default_index_search_scopes(),
            vec![
                IndexSearchScope::Issues,
                IndexSearchScope::Specs,
                IndexSearchScope::Memory,
                IndexSearchScope::Discussions,
                IndexSearchScope::Board,
                IndexSearchScope::Works,
                IndexSearchScope::Reports,
                IndexSearchScope::Files,
                IndexSearchScope::FilesDocs,
            ]
        );
    }

    fn advisory_item(
        scope: IndexSearchScope,
        title: &str,
        distance: Option<f64>,
    ) -> IndexSearchResult {
        IndexSearchResult {
            scope,
            title: title.to_string(),
            subtitle: String::new(),
            preview: String::new(),
            distance,
            match_mode: None,
            matched_terms: Vec::new(),
            missing_terms: Vec::new(),
            excerpt: None,
            target: IndexSearchTarget::Work {
                work_id: title.to_string(),
                issue_number: None,
            },
        }
    }

    #[test]
    fn advisory_keeps_only_strong_matches_sorted_nearest_first() {
        // SPEC-2359 FR-414 / AS-1: strong matches survive, weak ones drop, and
        // hits arrive nearest-first.
        let input = vec![
            advisory_item(IndexSearchScope::Works, "far", Some(0.40)),
            advisory_item(IndexSearchScope::Works, "near", Some(0.05)),
            advisory_item(IndexSearchScope::Issues, "mid", Some(0.20)),
            advisory_item(IndexSearchScope::Works, "no-distance", None),
        ];
        let out = filter_strong_advisory_matches(input, 0.25, 5);
        let titles: Vec<_> = out.iter().map(|item| item.title.as_str()).collect();
        assert_eq!(titles, vec!["near", "mid"]);
    }

    #[test]
    fn advisory_is_empty_when_no_strong_match() {
        // SPEC-2359 AS-2: nothing within threshold => quiet (empty) advisory.
        let input = vec![
            advisory_item(IndexSearchScope::Issues, "weak-a", Some(0.6)),
            advisory_item(IndexSearchScope::Specs, "weak-b", Some(0.9)),
        ];
        assert!(filter_strong_advisory_matches(input, 0.25, 5).is_empty());
    }

    #[test]
    fn advisory_caps_at_limit() {
        let input: Vec<_> = (1..=10)
            .map(|i| {
                advisory_item(
                    IndexSearchScope::Works,
                    &i.to_string(),
                    Some(0.01 * f64::from(i)),
                )
            })
            .collect();
        assert_eq!(filter_strong_advisory_matches(input, 1.0, 3).len(), 3);
    }

    #[test]
    fn append_scope_results_formats_work_target() {
        // SPEC-2359 US-80: a `works` scope result must locate a prior Work by
        // work_id and surface its title/intent/status for the advisory panel.
        let mut results = Vec::new();
        let board_scope = BoardAudienceScope::All;
        append_scope_results(
            &mut results,
            IndexSearchScope::Works,
            &json!({
                "workResults": [{
                    "work_id": "work-feature-auth-abc123",
                    "title": "ログイン認証のバグ修正",
                    "intent": "login auth bug",
                    "status": "done",
                    "owner": "SPEC-2359",
                    "distance": 0.07,
                }]
            }),
            &board_scope,
        );
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].scope, IndexSearchScope::Works);
        assert_eq!(results[0].title, "ログイン認証のバグ修正");
        assert_eq!(results[0].subtitle, "work · done");
        assert_eq!(results[0].preview, "login auth bug");
        assert!(matches!(
            results[0].target,
            IndexSearchTarget::Work { ref work_id, issue_number: Some(2359) }
                if work_id == "work-feature-auth-abc123"
        ));
    }

    #[test]
    fn reports_search_preserves_post_metadata() {
        let scope = serde_json::from_value(json!("reports")).expect("Reports scope");
        let mut results = Vec::new();
        append_scope_results(
            &mut results,
            scope,
            &json!({"reportResults": [{
                "report_id": "qa-1", "source": "user_instruction", "kind": "qa", "report_type": "qa",
                "created_at": "2026-10-16T00:00:00Z", "question": "検索は正常？",
                "body": "Issue #5429 で検索を修正します。", "issue_numbers": [5429],
                "distance": 0.07
            }]}),
            &BoardAudienceScope::All,
        );
        assert_eq!(results.len(), 1);
        assert!(results[0].subtitle.contains("2026-10-16T00:00:00Z"));
        assert!(results[0].subtitle.contains("Issue #5429"));
        let target = serde_json::to_value(&results[0].target).unwrap();
        assert_eq!(target["kind"], "report");
        assert_eq!(target["report_id"], "qa-1");
        assert!(
            target.get("board_entry_id").is_none(),
            "only a PM report has a Board post"
        );
        assert_eq!(target["issue_numbers"], json!([5429]));
        assert_eq!(target["body"], "Issue #5429 で検索を修正します。");

        let mut report = Vec::new();
        append_scope_results(
            &mut report,
            IndexSearchScope::Reports,
            &json!({"reportResults": [{
                "report_id": "r-1", "source": "pm_report", "kind": "progress", "body": "Done."
            }]}),
            &BoardAudienceScope::All,
        );
        let target = serde_json::to_value(&report[0].target).unwrap();
        assert_eq!(target["board_entry_id"], "pm-report-r-1");
    }

    #[test]
    fn work_result_without_work_id_is_dropped() {
        let mut results = Vec::new();
        let board_scope = BoardAudienceScope::All;
        append_scope_results(
            &mut results,
            IndexSearchScope::Works,
            &json!({ "workResults": [{ "title": "no id" }] }),
            &board_scope,
        );
        assert!(results.is_empty());
    }

    #[test]
    fn results_found_by_their_words_alone_keep_a_place_on_a_full_page() {
        let page = |ranked: usize, unranked: usize| {
            let mut results: Vec<_> = (0..ranked)
                .map(|at| advisory_item(IndexSearchScope::Issues, "near", Some(at as f64 / 100.0)))
                .chain((0..unranked).map(|_| advisory_item(IndexSearchScope::Specs, "word", None)))
                .collect();
            results.reverse();
            rank_results(&mut results, 9);
            let near = results.iter().filter(|result| result.distance.is_some());
            assert!(near.clone().map(distance_key).is_sorted());
            (near.count(), results.len())
        };
        assert_eq!(page(20, 5), (6, 9));
        assert_eq!(page(20, 0), (9, 9));
        assert_eq!(page(4, 20), (4, 9));
        assert_eq!(page(2, 3), (2, 5));
    }

    #[test]
    fn a_spec_result_that_names_its_issues_is_a_file_of_the_repository() {
        let mut results = Vec::new();
        append_scope_results(
            &mut results,
            IndexSearchScope::Specs,
            &json!({"specResults": [
                {"spec_id": "logs-window", "title": "Logs", "dir_name": "specs/gui/logs-window.md",
                 "matched_section": "## Filters", "issue_numbers": [2019, 2011], "distance": 0.2},
                {"spec_id": "new-window", "title": "New", "dir_name": "specs/gui/new-window.md",
                 "issue_numbers": [], "distance": null},
            ]}),
            &BoardAudienceScope::All,
        );
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].title, "Logs");
        assert_eq!(results[0].subtitle, "specs/gui/logs-window.md");
        assert_eq!(results[0].preview, "## Filters");
        assert_eq!(
            serde_json::to_value(&results[0].target).unwrap(),
            json!({"kind": "spec_file", "id": "logs-window", "path": "specs/gui/logs-window.md",
                   "issue_numbers": [2019, 2011]})
        );
        assert_eq!(results[1].distance, None);
        assert_eq!(
            serde_json::to_value(&results[1].target).unwrap(),
            json!({"kind": "spec_file", "id": "new-window", "path": "specs/gui/new-window.md"})
        );
    }

    #[test]
    fn append_scope_results_formats_issue_spec_memory_discussion_and_file_targets() {
        let mut results = Vec::new();
        let board_scope = BoardAudienceScope::All;

        append_scope_results(
            &mut results,
            IndexSearchScope::Issues,
            &json!({
                "issueResults": [{
                    "number": "42",
                    "title": "Search index",
                    "state": "open",
                    "labels": ["enhancement", "index"],
                    "excerpt": "Search the index.",
                    "distance": 0.4
                }]
            }),
            &board_scope,
        );
        append_scope_results(
            &mut results,
            IndexSearchScope::Specs,
            &json!({
                "specResults": [{
                    "spec_id": 1939,
                    "title": "Semantic search",
                    "phase": "Phase 15",
                    "matched_section": "Dedicated Index window",
                    "distance": 0.2
                }]
            }),
            &board_scope,
        );
        append_scope_results(
            &mut results,
            IndexSearchScope::Memory,
            &json!({
                "memoryResults": [{
                    "heading": "Always verify index routes",
                    "title": "Index verification",
                    "date": "2026-05-20",
                    "distance": 0.3
                }]
            }),
            &board_scope,
        );
        append_scope_results(
            &mut results,
            IndexSearchScope::Discussions,
            &json!({
                "discussionResults": [{
                    "heading": "## 2026-05-22 — Workspace terminology",
                    "title": "Workspace terminology",
                    "date": "2026-05-22",
                    "status": "active",
                    "distance": 0.25
                }]
            }),
            &board_scope,
        );
        append_scope_results(
            &mut results,
            IndexSearchScope::FilesDocs,
            &json!({
                "results": [{
                    "path": "README.md",
                    "description": "Index usage docs",
                    "fileType": "Markdown",
                    "distance": 0.1
                }]
            }),
            &board_scope,
        );

        assert_eq!(results.len(), 5);
        assert_eq!(results[0].title, "#42 Search index");
        assert_eq!(results[0].preview, "enhancement, index");
        assert_eq!(results[0].excerpt.as_deref(), Some("Search the index."));
        assert_eq!(results[1].excerpt, None);
        assert!(matches!(
            results[0].target,
            IndexSearchTarget::Issue { number: 42 }
        ));
        assert_eq!(results[1].title, "SPEC #1939 Semantic search");
        assert_eq!(results[1].preview, "Dedicated Index window");
        assert!(matches!(
            results[1].target,
            IndexSearchTarget::Spec { spec_id: 1939 }
        ));
        assert_eq!(results[2].subtitle, "memory · 2026-05-20");
        assert!(matches!(
            results[2].target,
            IndexSearchTarget::Memory { .. }
        ));
        assert_eq!(results[3].subtitle, "active · 2026-05-22");
        assert!(matches!(
            results[3].target,
            IndexSearchTarget::Discussion { .. }
        ));
        assert_eq!(results[4].title, "README.md");
        assert_eq!(results[4].subtitle, "Markdown");
        assert!(matches!(results[4].target, IndexSearchTarget::File { .. }));
    }

    #[test]
    fn append_scope_results_filters_board_entries_to_workspace_audience() {
        let mut results = Vec::new();
        let board_scope = BoardAudienceScope::Workspace("workspace-a".to_string());

        append_scope_results(
            &mut results,
            IndexSearchScope::Board,
            &json!({
                "boardResults": [
                    {
                        "entry_id": "broadcast",
                        "kind": "status",
                        "author": "Codex",
                        "title_summary": "Broadcast entry",
                        "body_preview": "Visible to everyone",
                        "audience": [],
                        "distance": 0.2
                    },
                    {
                        "entry_id": "workspace-a",
                        "kind": "decision",
                        "author": "Claude Code",
                        "title_summary": "",
                        "body_preview": "Visible to workspace A",
                        "audience": ["workspace-a"],
                        "distance": 0.1
                    },
                    {
                        "entry_id": "workspace-b",
                        "kind": "status",
                        "author": "Codex",
                        "title_summary": "Hidden entry",
                        "body_preview": "Visible to workspace B",
                        "audience": ["workspace-b"],
                        "distance": 0.3
                    }
                ]
            }),
            &board_scope,
        );

        assert_eq!(results.len(), 2);
        assert_eq!(results[0].title, "Broadcast entry");
        assert_eq!(results[0].subtitle, "status · Codex");
        assert!(matches!(
            results[0].target,
            IndexSearchTarget::Board { ref entry_id } if entry_id == "broadcast"
        ));
        assert_eq!(results[1].title, "Visible to workspace A");
        assert_eq!(results[1].subtitle, "decision · Claude Code");
    }

    #[test]
    fn append_scope_suggestions_preserves_match_evidence() {
        let mut suggestions = Vec::new();
        let board_scope = BoardAudienceScope::All;

        append_scope_suggestions(
            &mut suggestions,
            IndexSearchScope::Issues,
            &json!({
                "suggestions": {
                    "issues": [{
                        "number": 77,
                        "title": "Workspace only",
                        "state": "open",
                        "labels": ["index"],
                        "distance": 0.35,
                        "match_mode": "all_terms",
                        "matched_terms": ["Workspace"],
                        "missing_terms": ["置き換え"]
                    }]
                }
            }),
            &board_scope,
        );

        assert_eq!(suggestions.len(), 1);
        assert_eq!(suggestions[0].title, "#77 Workspace only");
        assert_eq!(
            suggestions[0].match_mode,
            Some(IndexSearchMatchMode::AllTerms)
        );
        assert_eq!(suggestions[0].matched_terms, vec!["Workspace"]);
        assert_eq!(suggestions[0].missing_terms, vec!["置き換え"]);
    }

    #[test]
    fn board_visibility_supports_all_broadcast_and_workspace_modes() {
        let broadcast = json!({ "audience": [] });
        let workspace = json!({ "audience": ["workspace-a"] });

        assert!(board_item_visible_for_scope(
            &workspace,
            &BoardAudienceScope::All
        ));
        assert!(board_item_visible_for_scope(
            &broadcast,
            &BoardAudienceScope::Broadcast
        ));
        assert!(!board_item_visible_for_scope(
            &workspace,
            &BoardAudienceScope::Broadcast
        ));
        assert!(board_item_visible_for_scope(
            &broadcast,
            &BoardAudienceScope::Workspace("workspace-a".to_string())
        ));
        assert!(board_item_visible_for_scope(
            &workspace,
            &BoardAudienceScope::Workspace("workspace-a".to_string())
        ));
        assert!(!board_item_visible_for_scope(
            &workspace,
            &BoardAudienceScope::Workspace("workspace-b".to_string())
        ));
    }

    #[test]
    fn file_search_default_worktree_uses_workspace_entry_for_workspace_home() {
        let temp = tempfile::tempdir().expect("tempdir");
        let develop = make_bare_workspace_with_worktree(temp.path());
        let index_repo_root = crate::index_worker::resolve_project_index_repo_root(temp.path())
            .expect("index repo root");
        let default_worktree_root =
            crate::index_worker::default_project_index_worktree_root(temp.path())
                .expect("default worktree root");

        let resolved = resolve_file_search_worktree(&index_repo_root, &default_worktree_root, None)
            .expect("file search worktree");

        // The batch search identifies the worktree store purely by hash;
        // resolving to the develop workspace hash proves the right worktree
        // was selected (canonical() keeps Windows paths comparable).
        assert_eq!(
            resolved.hash,
            gwt_core::worktree_hash::compute_worktree_hash(&canonical(&develop))
                .expect("worktree hash")
                .to_string()
        );
    }

    #[test]
    fn parse_runner_payload_accepts_jsonl_progress_before_final_result() {
        let payload = parse_runner_payload(
            br#"{"phase":"indexing","scope":"board","done":0,"total":0}
{"phase":"complete","scope":"board","total":0}
{"ok":true,"boardResults":[{"entry_id":"entry-1"}]}"#,
        )
        .expect("final ok payload");

        assert_eq!(payload.get("ok").and_then(Value::as_bool), Some(true));
        assert_eq!(
            payload
                .get("boardResults")
                .and_then(Value::as_array)
                .map(Vec::len),
            Some(1)
        );
    }

    #[test]
    fn batch_scope_search_command_args_cover_all_scopes_in_one_request() {
        // Phase 70 FR-384 / AS-2: one search-multi request, interactive QoS,
        // worktree hash for file scopes, no inline auto-build.
        let args = batch_scope_search_command_args(
            Path::new("/repo"),
            "repo-hash",
            &[
                IndexSearchScope::Issues,
                IndexSearchScope::Specs,
                IndexSearchScope::Board,
                IndexSearchScope::Files,
                IndexSearchScope::FilesDocs,
            ],
            Some("wt-hash"),
            "Git",
            12,
            crate::protocol::IndexSearchMatchMode::AllTerms,
        );

        assert!(args.iter().any(|arg| arg == "search-multi"));
        assert!(
            args.windows(2)
                .any(|pair| pair[0] == "--scopes"
                    && pair[1] == "issues,specs,board,files,files-docs"),
            "every requested scope must share the single batch request"
        );
        assert!(
            args.windows(2)
                .any(|pair| pair[0] == "--worktree-hash" && pair[1] == "wt-hash"),
            "file scopes carry the worktree hash"
        );
        assert!(
            args.windows(2)
                .any(|pair| pair[0] == "--qos" && pair[1] == "interactive"),
            "search runs at interactive QoS (FR-385)"
        );
        assert!(
            args.windows(2)
                .any(|pair| pair[0] == "--match-mode" && pair[1] == "all_terms"),
            "batch search forwards the requested match mode"
        );
        assert!(
            !args.iter().any(|arg| arg == "--no-auto-build"),
            "search-multi never auto-builds; the Rust caller owns repair"
        );
    }

    #[test]
    fn mixed_scope_search_does_not_wait_for_missing_or_corrupt_scopes() {
        let payload = json!({
            "ok": true,
            "scopes": {
                "issues": {"state": "fresh"},
                "specs": {"state": "stale"},
                "files": {"state": "missing"},
                "files-docs": {"state": "corrupt"},
            },
        });
        assert!(
            broken_scopes(&payload).is_empty(),
            "usable scopes must be served without waiting for unrelated repairs"
        );
    }

    #[test]
    fn mixed_scope_search_does_not_fail_for_operator_stop_states() {
        for reason in ["cancelled", "repair_stopped"] {
            let payload = json!({
                "ok": true,
                "scopes": {
                    "issues": {"state": "corrupt", "reason": reason},
                    "specs": {"state": "fresh"},
                },
            });
            assert!(
                operator_repair_required(&payload).is_none(),
                "{reason} must only exclude issues while specs remains searchable"
            );
            assert!(broken_scopes(&payload).is_empty());
        }
    }

    #[test]
    fn unavailable_scope_metadata_preserves_every_excluded_reason() {
        let payload = json!({
            "scopes": {
                "issues": {"state": "corrupt", "reason": "repair_stopped"},
                "specs": {"state": "fresh"},
                "memory": {"state": "missing"},
                "discussions": {"state": "corrupt", "reason": "bad_manifest"},
            },
        });
        assert_eq!(
            unavailable_search_scopes(&payload),
            vec![
                IndexSearchUnavailableScope {
                    scope: "discussions".into(),
                    reason: "bad_manifest".into()
                },
                IndexSearchUnavailableScope {
                    scope: "issues".into(),
                    reason: "repair_stopped".into()
                },
                IndexSearchUnavailableScope {
                    scope: "memory".into(),
                    reason: "missing".into()
                },
            ]
        );
    }

    #[test]
    fn repaired_scope_is_ready_even_when_the_source_cache_already_moved_on() {
        // Issue #4132: the repair wait polls `status`, whose `healthy` flag
        // goes false the moment the Issue cache outgrows the rebuilt index —
        // which a concurrent `issue.create` does within seconds on a busy
        // host. The scope is searchable again (search classifies it `stale`),
        // so the wait must end instead of burning the deadline and returning
        // INDEX_NOT_READY for a store that answers queries.
        assert!(
            scope_probe_reports_ready(Some(&json!({
                "healthy": false,
                "repair_required": true,
                "source_drift": true,
                "reason": "count_mismatch",
            }))),
            "a rebuilt index that merely trails its source is ready to search"
        );
        assert!(
            !scope_probe_reports_ready(Some(&json!({
                "healthy": false,
                "repair_required": true,
                "source_drift": false,
                "reason": "count_mismatch",
            }))),
            "a store that contradicts its own manifest is still unrepaired"
        );
        assert!(
            scope_probe_reports_ready(Some(&json!({"healthy": true}))),
            "a healthy scope is ready"
        );
        assert!(
            !scope_probe_reports_ready(None),
            "a scope the probe did not report has not been proven repaired"
        );
    }

    #[test]
    fn repair_status_probe_args_request_v2_for_file_scopes() {
        // T-IDX-431 RED: the repair recheck must use the same explicit v2
        // selector as the search that admitted Files / FilesDocs repair.
        let cases = [
            vec![("files".to_string(), "missing".to_string())],
            vec![("files-docs".to_string(), "corrupt".to_string())],
            vec![
                ("issues".to_string(), "missing".to_string()),
                ("files".to_string(), "corrupt".to_string()),
                ("files-docs".to_string(), "missing".to_string()),
            ],
        ];

        for broken in cases {
            let args = repair_status_probe_args("repo-hash", &broken, Some("wt-hash"));

            assert_eq!(
                args.windows(2)
                    .filter(|pair| pair[0] == "--file-index-protocol" && pair[1] == "v2")
                    .count(),
                1,
                "file-scope repair status argv must contain one v2 pair: {args:?}"
            );
            assert_eq!(
                args.iter()
                    .filter(|arg| {
                        arg.as_os_str() == std::ffi::OsStr::new("--file-index-protocol")
                    })
                    .count(),
                1,
                "protocol flag must appear exactly once: {args:?}"
            );
            assert!(
                args.windows(2)
                    .any(|pair| pair[0] == "--action" && pair[1] == "status"),
                "repair recheck must remain a status action: {args:?}"
            );
            assert!(
                args.windows(2)
                    .any(|pair| pair[0] == "--repo-hash" && pair[1] == "repo-hash"),
                "repair recheck must retain the repository hash: {args:?}"
            );
            assert!(
                args.windows(2)
                    .any(|pair| pair[0] == "--worktree-hash" && pair[1] == "wt-hash"),
                "repair recheck must retain the worktree hash: {args:?}"
            );
        }
    }

    #[test]
    fn repair_status_probe_args_keep_non_file_only_rechecks_legacy() {
        // The flag must be gated by the broken scope set. Adding it to every
        // status action would silently change the legacy/default Python API.
        let broken = vec![
            ("issues".to_string(), "missing".to_string()),
            ("specs".to_string(), "corrupt".to_string()),
        ];
        let args = repair_status_probe_args("repo-hash", &broken, Some("wt-hash"));

        assert!(
            !args.iter().any(|arg| arg == "--file-index-protocol"),
            "issues/specs-only repair status must retain legacy/default argv: {args:?}"
        );
        assert!(
            args.windows(2)
                .any(|pair| pair[0] == "--action" && pair[1] == "status"),
            "repair recheck must remain a status action: {args:?}"
        );
        assert!(
            args.windows(2)
                .any(|pair| pair[0] == "--repo-hash" && pair[1] == "repo-hash"),
            "repair recheck must retain the repository hash: {args:?}"
        );
        assert!(
            args.windows(2)
                .any(|pair| pair[0] == "--worktree-hash" && pair[1] == "wt-hash"),
            "repair recheck must retain the worktree hash: {args:?}"
        );
    }

    #[test]
    fn all_broken_scopes_extract_missing_issue_and_corrupt_spec_states() {
        // T-IDX-416 (SPEC #1939 Phase 70d, bundled-required by SPEC #3170
        // FR-097): when no scope is usable, missing / corrupt still block
        // searching and preserve the typed repair-wait contract.
        let payload = json!({
            "ok": true,
            "scopes": {
                "issues": {"state": "missing"},
                "specs": {"state": "corrupt"},
            },
        });
        let mut broken = broken_scopes(&payload);
        broken.sort();
        assert_eq!(
            broken,
            vec![
                ("issues".to_string(), "missing".to_string()),
                ("specs".to_string(), "corrupt".to_string()),
            ]
        );
    }

    #[test]
    fn issue_and_spec_not_ready_errors_carry_prompt_retry_contract() {
        // T-IDX-416: the non-blocking (GUI) path reports waited_ms = 0 — a
        // prompt typed failure — while keeping the mandatory retry delay.
        let error = not_ready_error(
            &[
                ("issues".to_string(), "missing".to_string()),
                ("specs".to_string(), "corrupt".to_string()),
            ],
            0,
            &[],
        );
        assert_eq!(error.exit_code(), INDEX_NOT_READY_EXIT_CODE);
        assert_eq!(error.error_code(), Some("INDEX_NOT_READY"));
        assert!(error.retryable());
        match error {
            IndexSearchError::NotReady(not_ready) => {
                assert_eq!(
                    not_ready.affected_scopes,
                    vec!["issues".to_string(), "specs".to_string()]
                );
                assert_eq!(not_ready.waited_ms, 0);
                assert!(not_ready.retry_after_ms > 0);
                assert!(not_ready.reason.contains("issues index is missing"));
                assert!(not_ready.reason.contains("specs index is corrupt"));
            }
            other => panic!("expected NotReady, got {other:?}"),
        }
    }

    #[test]
    fn scope_subpayload_prefers_per_scope_results_over_legacy_merge() {
        let payload = json!({
            "ok": true,
            "results": [{"path": "legacy.rs"}],
            "scope_results": {
                "files": {"results": [{"path": "scoped.rs"}]},
            },
        });
        let sub = scope_subpayload(&payload, IndexSearchScope::Files);
        assert_eq!(
            sub.get("results")
                .and_then(Value::as_array)
                .and_then(|items| items.first())
                .and_then(|item| item.get("path"))
                .and_then(Value::as_str),
            Some("scoped.rs")
        );
        // Legacy payloads without scope_results keep working (FR-398).
        let legacy = json!({"ok": true, "results": [{"path": "legacy.rs"}]});
        let sub = scope_subpayload(&legacy, IndexSearchScope::Files);
        assert!(sub.get("results").is_some());
    }

    #[test]
    fn not_ready_error_reports_retry_contract() {
        let error = not_ready_error(&[("files".to_string(), "missing".to_string())], 30_100, &[]);
        assert_eq!(error.exit_code(), 75);
        assert_eq!(error.error_code(), Some("INDEX_NOT_READY"));
        assert!(error.retryable());
        match error {
            IndexSearchError::NotReady(not_ready) => {
                assert_eq!(not_ready.affected_scopes, vec!["files".to_string()]);
                assert_eq!(not_ready.waited_ms, 30_100);
                assert!(not_ready.retry_after_ms > 0);
                assert!(not_ready.reason.contains("files"));
            }
            other => panic!("expected NotReady, got {other:?}"),
        }
    }

    fn runner_output(
        exit_code: i32,
        stdout: &str,
        stderr: &str,
    ) -> gwt_core::process_console::SpawnOutput {
        gwt_core::process_console::SpawnOutput {
            exit_code: Some(exit_code),
            stdout: stdout.to_string(),
            stderr: stderr.to_string(),
            stdout_lines: stdout.lines().count() as u64,
            stderr_lines: stderr.lines().count() as u64,
        }
    }

    #[test]
    fn structured_runner_errors_restore_only_the_three_known_codes() {
        let not_ready = runner_payload_error(&json!({
            "ok": false,
            "error_code": "INDEX_NOT_READY",
            "retryable": true,
            "reason": "issues missing",
            "affected_scopes": ["issues"],
            "waited_ms": 7,
            "retry_after_ms": 11,
        }));
        assert!(matches!(
            not_ready,
            IndexSearchAttemptError::Public(IndexSearchError::NotReady(_))
        ));

        let failed = runner_payload_error(&json!({
            "ok": false,
            "error_code": "SEARCH_FAILED",
            "retryable": false,
            "error": "bad query",
            "affected_scopes": ["issues"],
        }));
        assert!(matches!(
            failed,
            IndexSearchAttemptError::Public(IndexSearchError::SearchFailed(_))
        ));

        let unavailable = runner_payload_error(&json!({
            "ok": false,
            "error_code": "SEARCH_UNAVAILABLE",
            "retryable": true,
            "reason": "runner busy",
            "retry_after_ms": 123,
        }));
        assert!(matches!(
            unavailable,
            IndexSearchAttemptError::Unavailable(_)
        ));

        for payload in [
            json!({"ok": false, "error_code": "UNKNOWN", "error": "legacy"}),
            json!({"ok": false, "error": "untyped"}),
        ] {
            assert!(matches!(
                runner_payload_error(&payload),
                IndexSearchAttemptError::Public(IndexSearchError::Other(_))
            ));
        }
    }

    #[test]
    fn malformed_known_code_payload_matrix_is_never_retryable() {
        let oversized_reason = "x".repeat(RUNNER_DIAGNOSTIC_MAX_BYTES + 1);
        let rows = vec![
            (
                "not-ready missing ok",
                json!({
                    "error_code": "INDEX_NOT_READY", "retryable": true,
                    "reason": "missing", "affected_scopes": ["issues"],
                    "waited_ms": 0, "retry_after_ms": 5_000,
                }),
            ),
            (
                "not-ready successful payload",
                json!({
                    "ok": true, "error_code": "INDEX_NOT_READY", "retryable": true,
                    "reason": "missing", "affected_scopes": ["issues"],
                    "waited_ms": 0, "retry_after_ms": 5_000,
                }),
            ),
            (
                "not-ready retryable false",
                json!({
                    "ok": false, "error_code": "INDEX_NOT_READY", "retryable": false,
                    "reason": "missing", "affected_scopes": ["issues"],
                    "waited_ms": 0, "retry_after_ms": 5_000,
                }),
            ),
            (
                "not-ready zero retry delay",
                json!({
                    "ok": false, "error_code": "INDEX_NOT_READY", "retryable": true,
                    "reason": "missing", "affected_scopes": ["issues"],
                    "waited_ms": 0, "retry_after_ms": 0,
                }),
            ),
            (
                "not-ready non-string reason",
                json!({
                    "ok": false, "error_code": "INDEX_NOT_READY", "retryable": true,
                    "reason": 7, "affected_scopes": ["issues"],
                    "waited_ms": 0, "retry_after_ms": 5_000,
                }),
            ),
            (
                "not-ready ambiguous reason fields",
                json!({
                    "ok": false, "error_code": "INDEX_NOT_READY", "retryable": true,
                    "reason": "missing", "error": "other", "affected_scopes": ["issues"],
                    "waited_ms": 0, "retry_after_ms": 5_000,
                }),
            ),
            (
                "not-ready non-array scopes",
                json!({
                    "ok": false, "error_code": "INDEX_NOT_READY", "retryable": true,
                    "reason": "missing", "affected_scopes": "issues",
                    "waited_ms": 0, "retry_after_ms": 5_000,
                }),
            ),
            (
                "not-ready empty scopes",
                json!({
                    "ok": false, "error_code": "INDEX_NOT_READY", "retryable": true,
                    "reason": "missing", "affected_scopes": [],
                    "waited_ms": 0, "retry_after_ms": 5_000,
                }),
            ),
            (
                "not-ready unknown scope",
                json!({
                    "ok": false, "error_code": "INDEX_NOT_READY", "retryable": true,
                    "reason": "missing", "affected_scopes": ["future-scope"],
                    "waited_ms": 0, "retry_after_ms": 5_000,
                }),
            ),
            (
                "not-ready missing waited duration",
                json!({
                    "ok": false, "error_code": "INDEX_NOT_READY", "retryable": true,
                    "reason": "missing", "affected_scopes": ["issues"],
                    "retry_after_ms": 5_000,
                }),
            ),
            (
                "not-ready oversized reason",
                json!({
                    "ok": false, "error_code": "INDEX_NOT_READY", "retryable": true,
                    "reason": oversized_reason, "affected_scopes": ["issues"],
                    "waited_ms": 0, "retry_after_ms": 5_000,
                }),
            ),
            (
                "unavailable successful payload",
                json!({
                    "ok": true, "error_code": "SEARCH_UNAVAILABLE", "retryable": true,
                    "reason": "busy", "retry_after_ms": 5_000,
                }),
            ),
            (
                "unavailable missing retryable flag",
                json!({
                    "ok": false, "error_code": "SEARCH_UNAVAILABLE",
                    "reason": "busy", "retry_after_ms": 5_000,
                }),
            ),
            (
                "unavailable retryable false",
                json!({
                    "ok": false, "error_code": "SEARCH_UNAVAILABLE", "retryable": false,
                    "reason": "busy", "retry_after_ms": 5_000,
                }),
            ),
            (
                "unavailable zero retry delay",
                json!({
                    "ok": false, "error_code": "SEARCH_UNAVAILABLE", "retryable": true,
                    "reason": "busy", "retry_after_ms": 0,
                }),
            ),
            (
                "unavailable non-string reason",
                json!({
                    "ok": false, "error_code": "SEARCH_UNAVAILABLE", "retryable": true,
                    "reason": ["busy"], "retry_after_ms": 5_000,
                }),
            ),
            (
                "unavailable ansi-only reason",
                json!({
                    "ok": false, "error_code": "SEARCH_UNAVAILABLE", "retryable": true,
                    "reason": "\u{1b}[31m\u{1b}[0m", "retry_after_ms": 5_000,
                }),
            ),
            (
                "unavailable missing retry delay",
                json!({
                    "ok": false, "error_code": "SEARCH_UNAVAILABLE", "retryable": true,
                    "reason": "busy",
                }),
            ),
            (
                "unavailable malformed optional scopes",
                json!({
                    "ok": false, "error_code": "SEARCH_UNAVAILABLE", "retryable": true,
                    "reason": "busy", "retry_after_ms": 5_000,
                    "affected_scopes": [7],
                }),
            ),
            (
                "search-failed retryable true",
                json!({
                    "ok": false, "error_code": "SEARCH_FAILED", "retryable": true,
                    "error": "bad query", "affected_scopes": ["issues"],
                }),
            ),
            (
                "search-failed missing scopes",
                json!({
                    "ok": false, "error_code": "SEARCH_FAILED", "retryable": false,
                    "error": "bad query",
                }),
            ),
            (
                "search-failed non-string scope",
                json!({
                    "ok": false, "error_code": "SEARCH_FAILED", "retryable": false,
                    "error": "bad query", "affected_scopes": [7],
                }),
            ),
            (
                "search-failed missing reason",
                json!({
                    "ok": false, "error_code": "SEARCH_FAILED", "retryable": false,
                    "affected_scopes": ["issues"],
                }),
            ),
        ];

        for (case, payload) in rows {
            let error = runner_payload_error(&payload);
            assert!(
                matches!(
                    error,
                    IndexSearchAttemptError::Public(IndexSearchError::Other(_))
                ),
                "{case} unexpectedly restored a typed error: {error:?}"
            );
            assert!(!error.retryable(), "{case} unexpectedly became retryable");
            assert_eq!(error.error_code(), None, "{case}");
        }
    }

    #[test]
    fn exit_zero_malformed_and_unknown_payloads_are_not_retryable() {
        let malformed = classify_successful_runner_output(&runner_output(0, "not json", ""))
            .expect_err("malformed success payload must fail");
        assert!(matches!(
            malformed,
            IndexSearchAttemptError::Public(IndexSearchError::Other(_))
        ));
        assert!(!malformed.retryable());

        let unknown = classify_successful_runner_output(&runner_output(
            0,
            r#"{"ok":false,"error_code":"FUTURE_CODE","error":"future"}"#,
            "",
        ))
        .expect_err("unknown typed payload must fail closed");
        assert!(matches!(
            unknown,
            IndexSearchAttemptError::Public(IndexSearchError::Other(_))
        ));
        assert!(!unknown.retryable());
    }

    #[test]
    fn exit_zero_payload_cannot_mix_success_with_retryable_error_fields() {
        let cases = [
            ("error", serde_json::json!({"error": "failed"})),
            (
                "error_code",
                serde_json::json!({"error_code": "INDEX_NOT_READY"}),
            ),
            ("reason", serde_json::json!({"reason": "not ready"})),
            ("retryable", serde_json::json!({"retryable": true})),
            (
                "affected_scopes",
                serde_json::json!({"affected_scopes": ["issues"]}),
            ),
            ("waited_ms", serde_json::json!({"waited_ms": 0})),
            (
                "retry_after_ms",
                serde_json::json!({"retry_after_ms": 5_000}),
            ),
        ];
        for (field, extra) in cases {
            let mut payload = serde_json::json!({"ok": true});
            payload
                .as_object_mut()
                .expect("success payload object")
                .extend(extra.as_object().expect("extra fields").clone());
            let output = runner_output(0, &payload.to_string(), "");

            let error = classify_successful_runner_output(&output)
                .expect_err("contradictory success payload must fail closed");

            assert!(
                matches!(
                    error,
                    IndexSearchAttemptError::Public(IndexSearchError::Other(_))
                ),
                "{field}"
            );
            assert!(!error.retryable(), "{field}");
        }
    }

    #[test]
    fn nonzero_unstructured_output_is_search_unavailable() {
        let error = classify_failed_runner_output(&runner_output(
            9,
            "progress only",
            "temporary transport failure",
        ));
        assert!(matches!(error, IndexSearchAttemptError::Unavailable(_)));
        assert!(error.retryable());
        assert_eq!(error.error_code(), Some("SEARCH_UNAVAILABLE"));
    }

    #[test]
    fn search_admission_failure_reports_the_foreign_holder_and_start_guidance() {
        use gwt_core::{
            index_coordinator::{JobAdmission, JobPriority},
            test_support::ScopedGwtHome,
        };

        let temp = tempfile::tempdir().expect("isolated home");
        let _home = ScopedGwtHome::set(temp.path());
        let coordinator = IndexCoordinator::open_default().unwrap();
        let JobAdmission::Owner(job) = coordinator
            .request_job(
                &TargetKey::repo_shared("foreign-repo", "issues"),
                JobPriority::Background,
                Duration::from_secs(1),
            )
            .unwrap()
        else {
            panic!("new target must be owned")
        };
        let mut heavy = job.acquire_heavy(Duration::from_secs(1)).unwrap();
        let foreign_root = temp.path().join("foreign-project");
        heavy.record_runner_context(&foreign_root, "index-issues", "background");
        let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
            // test-hygiene: allow-wall-clock-deadline Real expiry: the foreign holder never leaves, so it always ends here.
            Instant::now() + Duration::from_millis(100),
        );

        let (admission, waited_behind) =
            acquire_search_heavy_lease(&temp.path().join("request-project"), "request-repo", None);
        let error = match admission {
            Ok(_) => panic!("foreign holder must block admission"),
            Err(error) => error,
        };
        // Issue #8112 AC-1: the refused wait is attributed to its holder.
        assert_eq!(
            waited_behind,
            Some(gwt_core::index_coordinator::HeavyWaitCause::BackgroundIssueIndex)
        );
        assert_eq!(error.error_code(), Some("SEARCH_UNAVAILABLE"));
        let diagnostic = error.to_string();
        assert!(
            diagnostic.contains("repo_hash=foreign-repo"),
            "{diagnostic}"
        );
        assert!(
            diagnostic.contains("action=index-issues qos=background"),
            "{diagnostic}"
        );
        assert!(
            diagnostic.contains("approved implementation"),
            "{diagnostic}"
        );
        let IndexSearchAttemptError::Unavailable(unavailable) = error else {
            panic!("admission must be retryable unavailable");
        };
        assert_eq!(unavailable.holder.unwrap().project_root, Some(foreign_root));
    }

    #[test]
    fn public_mapping_hides_internal_unavailable_diagnostics() {
        let raw = format!(
            "\u{1b}[31msecret runner path ghp_abcdef0123456789ABCDEF\u{1b}[0m {}",
            "x".repeat(RUNNER_DIAGNOSTIC_MAX_BYTES * 4)
        );
        let public_error = IndexSearchAttemptError::Unavailable(IndexSearchUnavailable {
            reason: raw.clone(),
            retry_after_ms: SEARCH_RETRY_AFTER_MS,
            holder: None,
        })
        .into_public();

        let IndexSearchError::Other(message) = public_error else {
            panic!("internal unavailability must map to the legacy public Other variant");
        };
        assert_eq!(message, "project index search is temporarily unavailable");
        assert!(!message.contains(&raw));
        assert!(!message.contains('\u{1b}'));
        assert!(!message.contains("ghp_"));
        assert!(message.len() < RUNNER_DIAGNOSTIC_MAX_BYTES);
    }

    /// setup-prerequisites-discoverability AC-005, AC-007.
    #[test]
    fn a_missing_python_is_said_with_what_to_do_and_not_tried_again() {
        let guidance = "Search needs Python 3.10 to 3.14. Install it.";
        let missing = runtime_unavailable(&gwt_core::GwtError::Other(format!(
            "[gwt-project-index-python-install] {guidance}"
        )));
        assert_eq!(missing.error_code(), Some("PYTHON_REQUIRED"));
        assert!(!missing.retryable());
        assert_eq!(missing.retry_after_ms(), None);
        assert_eq!(missing.exit_code(), 1);
        assert_eq!(missing.to_string(), guidance);
        assert_eq!(missing.into_public().to_string(), guidance);

        let broken = runtime_unavailable(&gwt_core::GwtError::Other(
            "[gwt-project-index-runtime] pip failed in /Users/someone".into(),
        ));
        assert_eq!(broken.error_code(), Some("SEARCH_UNAVAILABLE"));
        assert!(broken.retryable());
        assert!(!broken.to_string().contains("someone"));
    }

    /// Issue #3866 AC-3: `cancelled` and `repair_stopped` hold until an
    /// explicit `index.repair` (Issue #4205), so a search must not treat them
    /// as a retryable wait.
    #[test]
    fn operator_stop_states_require_explicit_repair_instead_of_a_retry_wait() {
        for reason in ["cancelled", "repair_stopped"] {
            let payload = serde_json::json!({
                "ok": true,
                "scopes": {
                    "issues": {"state": "corrupt", "reason": reason},
                    "specs": {"state": "missing", "reason": "empty_collection"},
                },
            });
            let required = operator_repair_required(&payload)
                .expect("an operator stop state must not enter the repair wait");
            assert_eq!(required.affected_scopes, ["issues", "specs"]);
            assert!(required.reason.contains(reason), "{required:?}");
            assert!(required.reason.contains("specs index is empty_collection"));
            assert!(required.recovery.contains("index.repair"), "{required:?}");

            let attempt = IndexSearchAttemptError::RepairRequired(required);
            assert!(!attempt.retryable());
            assert_eq!(attempt.retry_after_ms(), None);
            assert_eq!(attempt.error_code(), Some("INDEX_REPAIR_REQUIRED"));
            let public = attempt.into_public();
            assert!(!public.retryable());
            let IndexSearchError::SearchFailed(failed) = public else {
                panic!("public callers must see the non-retryable failure");
            };
            assert!(failed.reason.contains("index.repair"), "{failed:?}");
        }

        let repairable = serde_json::json!({
            "ok": true,
            "scopes": {"issues": {"state": "corrupt", "reason": "count_mismatch"}},
        });
        assert!(operator_repair_required(&repairable).is_none());
    }

    #[test]
    fn runner_diagnostic_is_ansi_free_redacted_and_unicode_safely_bounded() {
        let token = "ghp_abcdef0123456789ABCDEF";
        let raw = format!("\u{1b}[31m{token}\u{1b}[0m {}", "界".repeat(800));
        let sanitized = sanitize_runner_diagnostic(&raw);

        assert!(!sanitized.contains('\u{1b}'));
        assert!(!sanitized.contains(token));
        assert!(sanitized.contains(gwt_core::process_console::REDACTED));
        assert!(sanitized.len() <= RUNNER_DIAGNOSTIC_MAX_BYTES);
        assert!(sanitized.len() > RUNNER_DIAGNOSTIC_MAX_BYTES - 4);
        assert!(std::str::from_utf8(sanitized.as_bytes()).is_ok());
    }

    #[test]
    fn search_attempt_environment_can_only_shorten_the_hard_limit() {
        use gwt_core::test_support::ScopedEnvOverride;
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _long = ScopedEnvOverride::set("GWT_INDEX_SEARCH_RUNNER_DEADLINE_MS", "60000");
        assert_eq!(search_attempt_deadline_ms(), SEARCH_ATTEMPT_HARD_LIMIT_MS);
        drop(_long);
        let _short = ScopedEnvOverride::set("GWT_INDEX_SEARCH_RUNNER_DEADLINE_MS", "125");
        assert_eq!(search_attempt_deadline_ms(), 125);
    }

    #[test]
    fn hanging_git_context_probe_is_bounded_and_maps_to_search_unavailable() {
        use gwt_core::test_support::ScopedEnvOverride;
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().expect("tempdir");
        let _hang = ScopedEnvOverride::set("GWT_INDEX_TEST_GIT_HANG", "1");
        let _pre_spawn = ScopedEnvOverride::set("GWT_INDEX_TEST_GIT_PRESPAWN_MS", "100");
        let _deadline = ScopedEnvOverride::set("GWT_INDEX_SEARCH_RUNNER_DEADLINE_MS", "150");

        // The probe never ends by itself, so the search returns only at its deadline.
        let error = search_project_index_attempt(
            temp.path(),
            "deadline git context",
            &[IndexSearchScope::Issues],
            None,
            IndexSearchMatchMode::Semantic,
            false,
            RepairHost::ThisProcess,
        )
        .expect_err("a hanging git context probe must not escape the attempt deadline");

        assert!(
            matches!(error, IndexSearchAttemptError::Unavailable(_)),
            "{error:?}"
        );
        assert!(error.retryable());
    }

    #[test]
    fn git_context_spawn_failure_maps_to_search_unavailable() {
        use gwt_core::test_support::ScopedEnvOverride;
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().expect("tempdir");
        let _spawn_failure = ScopedEnvOverride::set("GWT_INDEX_TEST_GIT_SPAWN_FAILURE", "1");

        let error = search_project_index_attempt(
            temp.path(),
            "unavailable git context",
            &[IndexSearchScope::Issues],
            None,
            IndexSearchMatchMode::Semantic,
            false,
            RepairHost::ThisProcess,
        )
        .expect_err("git spawn failure must be retryable infrastructure failure");

        assert!(
            matches!(error, IndexSearchAttemptError::Unavailable(_)),
            "{error:?}"
        );
        assert!(error.retryable());
    }

    #[test]
    fn queued_repair_failure_log_preserves_the_runner_error() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        const CHILD: &str = "GWT_TEST_REPAIR_LOG_CHILD";
        if std::env::var_os(CHILD).is_none() {
            // Keep the global subscriber confined to this test's process.
            let output =
                gwt_core::process::hidden_command(std::env::current_exe().expect("test binary"))
                    .args([
                        "--exact",
                        "index_search::tests::queued_repair_failure_log_preserves_the_runner_error",
                        "--nocapture",
                    ])
                    .env(CHILD, "1")
                    .output()
                    .expect("repair log fixture");
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        let temp = tempfile::tempdir().expect("tempdir");
        // Reject the missing root before Git probes: this fixture covers the
        // worker's failure log, even when a real context probe would be slow.
        let project_root = temp.path().join("missing-project");
        let _git_hang =
            gwt_core::test_support::ScopedEnvOverride::set("GWT_INDEX_TEST_GIT_HANG", "1");
        let output = tempfile::NamedTempFile::new().expect("repair log");
        // Repairs run on another thread, so a thread-local subscriber cannot
        // observe this event. Other log-capture tests use scoped subscribers.
        let subscriber = tracing_subscriber::fmt()
            .json()
            .with_max_level(tracing::Level::DEBUG)
            .with_writer(output.reopen().expect("repair log writer"))
            .finish();
        tracing::subscriber::set_global_default(subscriber).expect("repair log subscriber");

        queue_scope_rebuilds(
            &project_root,
            &[("specs".to_string(), "missing".to_string())],
            None,
            RepairHost::ThisProcess,
        );
        assert!(wait_for_index_search_repairs(Duration::from_secs(10)));
        let log = std::fs::read_to_string(output.path()).expect("read repair log");
        let event = log
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .find(|event| event["fields"]["message"] == "search-triggered index repair failed")
            .expect("repair failure event");
        assert_eq!(event["fields"]["scope"], "specs");
        assert!(
            event["fields"]["error"]
                .as_str()
                .is_some_and(|error| error
                    .contains("could not resolve project index repo hash from git origin")),
            "repair failure lost its cause: {event}"
        );
    }

    #[test]
    fn repair_spawn_failure_rolls_back_admission_and_notifies_waiters() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let key = RepairKey {
            repo_root: PathBuf::from("spawn-failure-test"),
            scope: "issues".to_string(),
            worktree_hash: None,
        };
        let spawned = spawn_tracked_repair_with(
            key.clone(),
            || panic!("failed spawner must never run the repair"),
            |task| {
                drop(task);
                Err(std::io::Error::other("injected spawn failure"))
            },
        );

        assert!(!spawned);
        // The rollback is synchronous, so nothing is left to settle; the bound
        // only cuts a hang.
        assert!(wait_for_index_search_repairs(
            gwt_core::deadline_budget::HANG_GUARD
        ));
        let lease = RepairLease::admit(key).expect("spawn failure released the repair key");
        drop(lease);
    }

    #[test]
    fn repair_admission_is_single_flight_per_repo_scope_and_worktree() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let key = RepairKey {
            repo_root: PathBuf::from("single-flight-test"),
            scope: "files".to_string(),
            worktree_hash: Some("worktree-a".to_string()),
        };
        let first = RepairLease::admit(key.clone()).expect("first admission");
        assert!(RepairLease::admit(key.clone()).is_none());
        assert!(RepairLease::admit(RepairKey {
            worktree_hash: Some("worktree-b".to_string()),
            ..key.clone()
        })
        .is_some());
        drop(first);
        assert!(RepairLease::admit(key).is_some());
    }

    /// Issue #4455 AC-2: the repair a search queues rebuilds a whole
    /// collection; it must run on its own budget instead of the interactive
    /// search deadline that queued it. Inheriting that deadline is what left
    /// `specs` and `board` at `documents=0` while `issues` — exempted
    /// downstream — recovered.
    #[test]
    fn search_queued_repair_runs_on_its_own_budget_not_the_search_deadline() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let key = RepairKey {
            repo_root: PathBuf::from("repair-budget-test"),
            scope: "specs".to_string(),
            worktree_hash: None,
        };
        let (budget_tx, budget_rx) = std::sync::mpsc::channel();
        // test-hygiene: allow-wall-clock-deadline Compared with the budget the worker reports, not waited for.
        let search_expiry = Instant::now() + Duration::from_millis(150);
        let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(search_expiry);

        let spawned = spawn_tracked_repair_with(
            key.clone(),
            move || {
                let _ = budget_tx.send(gwt_core::operation_deadline::current());
            },
            |task| {
                std::thread::Builder::new()
                    .name("repair-budget-fixture".to_string())
                    .spawn(task)
                    .map(|_| ())
            },
        );

        assert!(spawned);
        let budget = gwt_core::test_support::recv_event(
            &budget_rx,
            "the repair worker observes a deadline decision",
        );
        let budget = budget.expect("the repair budget must stay finite (Issue #3866)");
        assert!(
            budget >= search_expiry + Duration::from_secs(60),
            "the queued repair inherited the interactive search deadline"
        );
        assert!(wait_for_index_search_repairs(Duration::from_secs(5)));
        let lease = RepairLease::admit(key).expect("settled repair key must be re-admitted");
        drop(lease);
    }

    #[test]
    fn repair_budget_expiry_releases_the_lease_and_allows_re_admission() {
        use gwt_core::test_support::ScopedEnvOverride;
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let key = RepairKey {
            repo_root: PathBuf::from("deadline-repair-test"),
            scope: "issues".to_string(),
            worktree_hash: None,
        };
        let (result_tx, result_rx) = std::sync::mpsc::channel();
        // The search deadline is far shorter than the repair budget: only the
        // budget may end the repair process.
        let _budget = ScopedEnvOverride::set("GWT_INDEX_SEARCH_REPAIR_BUDGET_MS", "600");
        // test-hygiene: allow-wall-clock-deadline Real expiry, which the repair must outlive.
        let expires_at = Instant::now() + Duration::from_millis(150);
        let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(expires_at);

        let spawned = spawn_tracked_repair_with(
            key.clone(),
            move || {
                #[cfg(windows)]
                let (program, args) = (
                    OsString::from("powershell.exe"),
                    vec![
                        OsString::from("-NoProfile"),
                        OsString::from("-Command"),
                        OsString::from("Start-Sleep -Seconds 4"),
                    ],
                );
                #[cfg(not(windows))]
                let (program, args) = (
                    OsString::from("sh"),
                    vec![OsString::from("-c"), OsString::from("sleep 4")],
                );
                let result = gwt_core::process_console::spawn_logged_blocking(
                    &gwt_core::process_console::ProcessConsoleHub::new(),
                    gwt_core::process_console::ProcessKind::IndexRunner,
                    program,
                    &args,
                    gwt_core::process_console::SpawnOptions::new("deadline repair fixture")
                        .forward_output(false),
                )
                .map_err(|error| error.kind());
                let _ = result_tx.send(result);
            },
            |task| {
                std::thread::Builder::new()
                    .name("deadline-repair-fixture".to_string())
                    .spawn(task)
                    .map(|_| ())
            },
        );

        assert!(spawned);
        let started = Instant::now();
        // The child ends by itself long after the budget, with a success.
        let process_result =
            gwt_core::test_support::recv_event(&result_rx, "the repair process settles");
        assert!(
            matches!(process_result, Err(std::io::ErrorKind::TimedOut)),
            "repair process must be killed by the repair budget: {process_result:?}"
        );
        assert!(
            // test-hygiene: allow-wall-clock-deadline A lower bound on the real budget; load only lengthens it.
            started.elapsed() >= Duration::from_millis(400),
            "the repair process died at the interactive search deadline instead of its budget"
        );
        assert!(wait_for_index_search_repairs(Duration::from_millis(100)));
        let lease = RepairLease::admit(key).expect("settled repair key must be re-admitted");
        drop(lease);
    }

    /// Issue #4455 AC-1/AC-2: a repo-shared scope other than `issues` — the
    /// two that stayed at `documents=0` — must reach the production rebuild
    /// runner even when the search that queued it is about to expire, and it
    /// must still settle on its own finite budget (Issue #3866).
    #[test]
    fn queued_rebuild_runner_hang_settles_on_the_repair_budget_not_the_search_deadline() {
        use gwt_core::test_support::ScopedEnvOverride;
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().expect("tempdir");
        // Give this fixture its own coordinator, even within one suite. The
        // repair worker thread installs this thread's overrides.
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let expected_coordinator = temp.path().join(".gwt/runtime/index-coordinator");
        assert_eq!(
            gwt_core::index_coordinator::coordinator_root(),
            expected_coordinator
        );
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo directory");
        run_git_at(&repo, &["init", "-q", "-b", "develop"]);
        // Repo-shared jobs are keyed by the origin-derived repo hash.
        let remote_suffix = temp
            .path()
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .expect("tempdir name");
        let remote = format!("https://example.com/deadline-repair-{remote_suffix}.git");
        run_git_at(&repo, &["remote", "add", "origin", remote.as_str()]);
        let marker = temp.path().join("rebuild-started.marker");
        let _hang = ScopedEnvOverride::set("GWT_INDEX_TEST_REBUILD_HANG", "1");
        let _marker = ScopedEnvOverride::set("GWT_INDEX_TEST_REBUILD_MARKER", marker.as_os_str());
        // Coverage instrumentation makes startup of the child test binary
        // materially slower than an idle production runner, so the budget has
        // to cover a cold start. The search deadline stays far below it: the
        // budget alone may end the rebuild.
        let _budget = ScopedEnvOverride::set("GWT_INDEX_SEARCH_REPAIR_BUDGET_MS", "8000");
        // test-hygiene: allow-wall-clock-deadline Real expiry, which the rebuild must outlive.
        let search_expiry = Instant::now() + Duration::from_secs(1);
        let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(search_expiry);

        let started = Instant::now();
        queue_scope_rebuilds(
            &repo,
            &[("specs".to_string(), "missing".to_string())],
            None,
            RepairHost::ThisProcess,
        );

        // The child never exits by itself, so only the budget settles this.
        let settled = wait_for_index_search_repairs(gwt_core::deadline_budget::HANG_GUARD);
        let settled_after = started.elapsed();

        assert!(
            marker.exists(),
            "the production rebuild runner path was not reached for a non-issues scope"
        );
        assert!(settled, "queued rebuild outlived its own repair budget");
        assert!(
            // test-hygiene: allow-wall-clock-deadline A lower bound on the real budget; load only lengthens it.
            settled_after >= Duration::from_secs(3),
            "the queued rebuild was cut short by the interactive search deadline \
             (settled after {settled_after:?})"
        );
        let key = RepairKey {
            repo_root: dunce::canonicalize(&repo).unwrap_or(repo),
            scope: "specs".to_string(),
            worktree_hash: None,
        };
        let lease = RepairLease::admit(key).expect("settled queued repair must be re-admitted");
        drop(lease);
    }

    #[test]
    fn instruction_search_preserves_original_and_supersession_in_canonical_response() {
        let item = json!({
            "source": "user_instruction", "instruction_id": "old",
            "created_at": "2026-10-13T01:02:03Z", "date": "2026-10-13",
            "heading": "## Response language", "title": "Response language",
            "original": "報告は日本語で。\n理由も書いてください。",
            "summary": "Response language", "answer": "日本語で報告します。",
            "actions": ["Use Japanese"], "issue_numbers": [5342],
            "kind": "standing", "superseded_by": "new", "status": "superseded"
        });
        let result = serde_json::to_value(memory_result(&item).unwrap()).unwrap();
        let record = &result["target"]["user_instruction"];
        assert_eq!(record["id"], "old");
        for field in [
            "original",
            "created_at",
            "summary",
            "answer",
            "actions",
            "issue_numbers",
            "kind",
            "superseded_by",
        ] {
            assert_eq!(
                record[field], item[field],
                "{field} lost by canonical search adapter"
            );
        }
    }

    /// Issue #4455 AC-4: every scope a search can report as broken must have
    /// at least one production rebuild path — no scope may be missing one.
    #[test]
    fn every_search_scope_has_a_production_rebuild_path() {
        use crate::cli::index::{runtime::rebuild_actions, IndexScope};

        const ALL_SEARCH_SCOPES: &[IndexSearchScope] = &[
            IndexSearchScope::Issues,
            IndexSearchScope::Specs,
            IndexSearchScope::Memory,
            IndexSearchScope::Discussions,
            IndexSearchScope::Board,
            IndexSearchScope::Works,
            IndexSearchScope::Files,
            IndexSearchScope::FilesDocs,
        ];

        let manual_labels: Vec<&str> = rebuild_actions(IndexScope::All)
            .into_iter()
            .map(|action| action.label)
            .collect();

        for scope in ALL_SEARCH_SCOPES {
            let name = scope.as_str();
            let rebuild_scope = rebuild_scope_for_name(name)
                .unwrap_or_else(|| panic!("scope {name} has no search-queued rebuild target"));
            assert_eq!(rebuild_scope.label(), name);
            let writer_label = match scope {
                IndexSearchScope::Specs => "issues",
                _ => name,
            };
            assert!(
                crate::index_worker::rebuild_action_for_scope(rebuild_scope).label == writer_label,
                "scope {name} has no production rebuild action"
            );
            assert!(
                manual_labels.contains(&writer_label),
                "scope {name} is missing from the manual `index.rebuild` path"
            );
        }
    }
}
