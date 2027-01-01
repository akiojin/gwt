use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    ffi::{OsStr, OsString},
    fmt, io,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

use gwt_core::{
    index::{
        broker::{
            RefreshBroker, RefreshClaim, RefreshIntent, RefreshReason, RefreshResourceClass,
            RefreshScope, RefreshTarget, RefreshTargetKind, DEFAULT_REFRESH_CLAIM_TIMEOUT,
            REFRESH_INTENT_PROTOCOL_VERSION,
        },
        paths::gwt_index_root,
        runtime::{reconcile_repo, PythonRunnerSpawner, ReconcileOptions, RunnerSpawner},
    },
    index_coordinator::{
        HeavyHolderContext, HeavyWaitCause, IndexCoordinator, JobAdmission, JobOutcome,
        JobPriority, TargetKey, INDEX_HEAVY_LEASE_TTL,
    },
    repo_hash::RepoHash,
    worktree_hash::compute_worktree_hash,
};
use serde::Serialize;

use crate::index_status_projection;

const DISABLE_BACKGROUND_INDEX_ENV: &str = "GWT_DISABLE_BACKGROUND_INDEX";
const REFRESH_CHECKPOINT_RESERVE: Duration = Duration::from_secs(5);
const REFRESH_QUANTUM_EXHAUSTED: &str = "background refresh quantum exhausted";
/// A background refresh waited out its quantum behind another index build. That
/// says nothing about its own input, so the refresh stays pending.
const REFRESH_WAITED_FOR_ANOTHER_BUILD: &str =
    "background refresh waited for another index build on this computer";

/// A background build that waited this long for its turn starts only with
/// [`REFRESH_BUILD_ROOM`] left. With less, it would be stopped while it loads
/// the model, which took 43 seconds on a Windows PC in daily use.
const REFRESH_LONG_WAIT: Duration = Duration::from_secs(5);
const REFRESH_BUILD_ROOM: Duration = Duration::from_secs(50);

fn waited_too_long_to_build(priority: JobPriority, waited: Duration) -> bool {
    priority == JobPriority::Background
        && waited >= REFRESH_LONG_WAIT
        && gwt_core::operation_deadline::current().is_some_and(|deadline| {
            deadline.saturating_duration_since(gwt_core::operation_deadline::now())
                < REFRESH_BUILD_ROOM
        })
}

fn index_wait_error(
    what: &str,
    priority: JobPriority,
    error: gwt_core::index_coordinator::CoordinatorError,
) -> String {
    if priority == JobPriority::Background
        && gwt_core::operation_deadline::current().is_some()
        && matches!(
            error,
            gwt_core::index_coordinator::CoordinatorError::Timeout { .. }
        )
    {
        return REFRESH_WAITED_FOR_ANOTHER_BUILD.to_string();
    }
    format!("{what} failed: {error}")
}

/// SPEC-3170 FR-073/FR-074: emergency opt-out shared by every automatic
/// project-index bootstrap entry. Explicit search, status refresh, and manual
/// rebuild paths do not consult this policy.
pub fn automatic_background_index_disabled() -> bool {
    automatic_background_index_disabled_value(
        std::env::var_os(DISABLE_BACKGROUND_INDEX_ENV).as_deref(),
    )
}

fn automatic_background_index_disabled_value(value: Option<&OsStr>) -> bool {
    value == Some(OsStr::new("1"))
}

/// Determine `RepoHash` for the given repository root by shelling out to
/// `git remote get-url origin`. Returns `None` if no origin is configured.
pub fn detect_repo_hash(repo_root: &Path) -> Option<RepoHash> {
    gwt_core::repo_hash::detect_repo_hash(repo_root)
        // Issue #6096: an unambiguous Nested Bare + Worktree layout root
        // resolves from its bare child's config without spawning Git, which
        // costs seconds per call on a loaded Windows host.
        .or_else(|| {
            gwt_core::repo_hash::detect_repo_identity(repo_root).map(|identity| identity.hash)
        })
        .or_else(|| {
            let index_root = resolve_project_index_repo_root(repo_root)?;
            gwt_core::repo_hash::detect_repo_hash(&index_root)
        })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectIndexGitContext {
    pub repo_root: PathBuf,
    pub current_worktree_root: Option<PathBuf>,
}

pub fn project_index_git_context(project_root: &Path) -> Option<ProjectIndexGitContext> {
    if gwt_core::operation_deadline::current().is_some() {
        return project_index_git_context_result(project_root)
            .ok()
            .flatten();
    }
    if !project_root.exists() {
        return None;
    }
    let current_worktree_root = resolve_current_git_worktree_root(project_root);
    let repo_root = gwt_git::worktree::main_worktree_root(project_root)
        .ok()
        .map(canonicalize_path)
        .or_else(|| current_worktree_root.clone())?;
    Some(ProjectIndexGitContext {
        repo_root,
        current_worktree_root,
    })
}

pub(crate) fn project_index_git_context_for_search(
    project_root: &Path,
) -> io::Result<Option<ProjectIndexGitContext>> {
    project_index_git_context_result(project_root)
}

fn project_index_git_context_result(
    project_root: &Path,
) -> io::Result<Option<ProjectIndexGitContext>> {
    if !project_root.exists() {
        return Ok(None);
    }
    gwt_core::operation_deadline::ensure_remaining("project index git context")?;
    // Known checkout roots already carry the same gitdir/commondir identity
    // used by the shared root resolvers. Avoid two Git launches per search.
    // Explicit Git path overrides and unresolved layouts retain bounded probes.
    if ["GIT_DIR", "GIT_WORK_TREE", "GIT_COMMON_DIR"]
        .iter()
        .all(|name| std::env::var_os(name).is_none())
        && project_root.join(".git").exists()
    {
        if let Some(common_dir) = gwt_core::repo_hash::repository_common_dir(project_root)
            .filter(|dir| dir.join("HEAD").is_file() && dir.join("objects").is_dir())
        {
            let repo_root = if common_dir.file_name().is_some_and(|name| name == ".git") {
                common_dir.parent().unwrap_or(&common_dir)
            } else {
                &common_dir
            };
            let context = ProjectIndexGitContext {
                repo_root: normalize_git_root(repo_root.to_path_buf()),
                current_worktree_root: Some(normalize_git_root(project_root.to_path_buf())),
            };
            gwt_core::operation_deadline::ensure_remaining("project index git context")?;
            return Ok(Some(context));
        }
    }
    let current_worktree_root = resolve_current_git_worktree_root_result(project_root)?;
    let Some(repo_root) = resolve_main_git_worktree_root_result(project_root)?
        .or_else(|| current_worktree_root.clone())
    else {
        return Ok(None);
    };
    Ok(Some(ProjectIndexGitContext {
        repo_root,
        current_worktree_root,
    }))
}

pub fn resolve_project_index_repo_root(project_root: &Path) -> Option<PathBuf> {
    project_index_git_context(project_root).map(|context| context.repo_root)
}

pub fn default_project_index_worktree_root(project_root: &Path) -> Option<PathBuf> {
    if gwt_core::operation_deadline::current().is_some() {
        let context = project_index_git_context_result(project_root).ok()??;
        return default_project_index_worktree_root_from_context(&context).ok();
    }
    let context = project_index_git_context(project_root)?;
    if context.current_worktree_root.is_some() {
        return context.current_worktree_root;
    }
    process_cwd_worktree_root_for_repo(&context.repo_root)
        .or_else(|| first_active_worktree_path(&context.repo_root))
        .or(Some(context.repo_root))
}

pub(crate) fn default_project_index_worktree_root_for_search(
    context: &ProjectIndexGitContext,
) -> io::Result<PathBuf> {
    default_project_index_worktree_root_from_context(context)
}

fn default_project_index_worktree_root_from_context(
    context: &ProjectIndexGitContext,
) -> io::Result<PathBuf> {
    if let Some(current_worktree_root) = &context.current_worktree_root {
        return Ok(current_worktree_root.clone());
    }
    if let Some(cwd_worktree) = process_cwd_worktree_root_for_repo_result(&context.repo_root)? {
        return Ok(cwd_worktree);
    }
    if let Some(active_worktree) = first_active_worktree_path_result(&context.repo_root)? {
        return Ok(active_worktree);
    }
    Ok(context.repo_root.clone())
}

/// Startup / FrontendReady / Agent launch admission (SPEC #1939 Phase 71
/// FR-416 / AS-32). Registration only: one canonical repo base intent is
/// submitted to the host-wide Refresh Broker. Nothing here ensures the Python
/// runtime, spawns a runner, or mutates index metadata; the broker owner does
/// that work later through [`execute_claimed_project_index_refresh`].
pub fn bootstrap_project_index_for_path(project_root: &Path) -> Result<(), String> {
    if test_fixture_status_path().is_some() {
        tracing::info!(
            target: "gwt::index",
            project_root = %project_root.display(),
            "GWT_INDEX_TEST_FIXTURE applied: skipping project index bootstrap"
        );
        return Ok(());
    }
    let broker =
        RefreshBroker::open_default().map_err(|err| format!("open refresh broker: {err}"))?;
    let spawner = PythonRunnerSpawner {
        python_executable: project_index_python_path(),
        runner_script: gwt_core::runtime::project_index_runner_path(),
    };
    bootstrap_project_index_for_path_with_broker(project_root, &gwt_index_root(), &broker, &spawner)
}

/// Per-cell index rebuild scope used by the orchestrator, in-flight set, and
/// per-cell IPC. SPEC-1939 US-5#6.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IndexRebuildScope {
    Issues,
    Specs,
    Memory,
    Discussions,
    Board,
    Works,
    Reports,
    Files,
    #[serde(rename = "files-docs")]
    FilesDocs,
}

impl IndexRebuildScope {
    pub fn label(self) -> &'static str {
        match self {
            Self::Issues => "issues",
            Self::Specs => "specs",
            Self::Memory => "memory",
            Self::Discussions => "discussions",
            Self::Board => "board",
            Self::Works => "works",
            Self::Reports => "reports",
            Self::Files => "files",
            Self::FilesDocs => "files-docs",
        }
    }

    pub fn requires_worktree_hash(self) -> bool {
        matches!(self, Self::Files | Self::FilesDocs)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectIndexStatusState {
    Ready,
    Skipped,
    Error,
    RepairRequired,
    Repairing,
}

impl ProjectIndexStatusState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Skipped => "skipped",
            Self::Error => "error",
            Self::RepairRequired => "repair_required",
            Self::Repairing => "repairing",
        }
    }
}

impl fmt::Display for ProjectIndexStatusState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct RebuildProgress {
    pub scopes_done: u32,
    pub scopes_total: u32,
}

/// Per-scope health detail for `(scope, worktree?)` pairs surfaced via
/// `ProjectIndexStatus` events (SPEC-1939 FR-038 / FR-053).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct ScopeHealthView {
    pub healthy: bool,
    pub repair_required: bool,
    pub document_count: u64,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub legacy_residue_detected: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_repair_at: Option<gwt_core::timestamp::UtcTimestamp>,
}

impl ScopeHealthView {
    pub fn ready(document_count: u64) -> Self {
        Self {
            healthy: true,
            repair_required: false,
            document_count,
            reason: "ready".to_string(),
            fallback_source: None,
            view_id: None,
            legacy_residue_detected: None,
            last_repair_at: None,
        }
    }

    pub fn unhealthy(reason: impl Into<String>) -> Self {
        Self {
            healthy: false,
            repair_required: true,
            document_count: 0,
            reason: reason.into(),
            fallback_source: None,
            view_id: None,
            legacy_residue_detected: None,
            last_repair_at: None,
        }
    }
}

/// Aggregated scope health: `issues` and `specs` are repo-shared and emitted
/// once per project, while `files` and `files_docs` are per-worktree, keyed
/// by `worktree_hash` (SPEC-1939 FR-053).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct ProjectIndexScopes {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issues: Option<ScopeHealthView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub specs: Option<ScopeHealthView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory: Option<ScopeHealthView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub discussions: Option<ScopeHealthView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub board: Option<ScopeHealthView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub works: Option<ScopeHealthView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reports: Option<ScopeHealthView>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty", default)]
    pub files: BTreeMap<String, ScopeHealthView>,
    #[serde(
        rename = "files-docs",
        skip_serializing_if = "BTreeMap::is_empty",
        default
    )]
    pub files_docs: BTreeMap<String, ScopeHealthView>,
}

impl ProjectIndexScopes {
    pub fn is_empty(&self) -> bool {
        self.issues.is_none()
            && self.specs.is_none()
            && self.memory.is_none()
            && self.discussions.is_none()
            && self.board.is_none()
            && self.works.is_none()
            && self.reports.is_none()
            && self.files.is_empty()
            && self.files_docs.is_empty()
    }
}

/// Worktree metadata indexed by worktree hash for the per-worktree health
/// table (SPEC-1939 FR-053).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct WorktreeMeta {
    pub branch: String,
    pub path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectIndexStatusCoverageScope {
    CurrentWorktree,
    AllWorktrees,
    PartialAllWorktrees,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct ProjectIndexStatusCoverage {
    pub scope: ProjectIndexStatusCoverageScope,
    pub probed_worktrees: usize,
    pub total_worktrees: usize,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct ProjectIndexStatusView {
    pub state: ProjectIndexStatusState,
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repair_started_at: Option<gwt_core::timestamp::UtcTimestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress: Option<RebuildProgress>,
    #[serde(skip_serializing_if = "ProjectIndexScopes::is_empty", default)]
    pub scopes: ProjectIndexScopes,
    #[serde(skip_serializing_if = "BTreeMap::is_empty", default)]
    pub worktrees: BTreeMap<String, WorktreeMeta>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coverage: Option<ProjectIndexStatusCoverage>,
    /// Set on the events of a rebuild someone asked for, so a client changes
    /// only that cell and keeps the rest of the table.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rebuild: Option<ProjectIndexRebuildCell>,
}

/// One requested rebuild and where it stands (search-window FR-013).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct ProjectIndexRebuildCell {
    pub scope: IndexRebuildScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_hash: Option<String>,
    pub state: ProjectIndexRebuildState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectIndexRebuildState {
    Running,
    Done,
    Failed,
}

impl ProjectIndexStatusView {
    pub fn new(state: ProjectIndexStatusState, detail: impl Into<String>) -> Self {
        Self {
            state,
            detail: detail.into(),
            repair_started_at: None,
            progress: None,
            scopes: ProjectIndexScopes::default(),
            worktrees: BTreeMap::new(),
            coverage: None,
            rebuild: None,
        }
    }

    fn with_coverage(mut self, coverage: ProjectIndexStatusCoverage) -> Self {
        self.coverage = Some(coverage);
        self
    }
}

pub fn project_index_status_for_path(project_root: &Path) -> ProjectIndexStatusView {
    if let Some(fixture) = load_test_fixture_status() {
        return fixture;
    }
    match project_index_status_for_path_inner(project_root) {
        Ok(status) => status,
        Err(error) => ProjectIndexStatusView::new(ProjectIndexStatusState::Error, error),
    }
}

/// Per-worktree probe input used by the aggregator. Each entry corresponds to
/// one row in `git worktree list --porcelain`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeProbeInput {
    pub worktree_hash: String,
    pub branch: String,
    pub path: PathBuf,
}

/// Per-worktree probe outcome consumed by the aggregator. The `status_payload`
/// is the parsed runner output for that worktree, or an error string if the
/// runner failed for the specific worktree.
#[derive(Debug, Clone)]
pub struct WorktreeProbeOutcome {
    pub input: WorktreeProbeInput,
    pub status_payload: Result<serde_json::Value, String>,
}

/// Translate a single scope sub-payload from the runner status JSON into a
/// [`ScopeHealthView`]. Returns `None` if the payload is not an object.
pub fn parse_scope_health(payload: &serde_json::Value) -> Option<ScopeHealthView> {
    let obj = payload.as_object()?;
    let healthy = obj
        .get("healthy")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let repair_required = obj
        .get("repair_required")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(!healthy);
    let document_count = obj
        .get("document_count")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let reason = obj
        .get("reason")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unknown")
        .to_string();
    let fallback_source = obj
        .get("fallback_source")
        .and_then(serde_json::Value::as_str)
        .map(ToOwned::to_owned);
    let view_id = obj
        .get("view_id")
        .and_then(serde_json::Value::as_str)
        .map(ToOwned::to_owned);
    let legacy_residue_detected = obj
        .get("legacy_residue_detected")
        .and_then(serde_json::Value::as_bool);
    let last_repair_at = obj
        .get("last_repair_at")
        .and_then(serde_json::Value::as_str)
        .and_then(|raw| gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(raw).ok());
    Some(ScopeHealthView {
        healthy,
        repair_required,
        document_count,
        reason,
        fallback_source,
        view_id,
        legacy_residue_detected,
        last_repair_at,
    })
}

/// Build the aggregated [`ProjectIndexStatusView`] from per-worktree probes.
///
/// `issues` and `specs` are repo-shared and are taken from the first probe
/// that supplies them. `files` and `files-docs` are per-worktree and indexed
/// by `worktree_hash`. The summary `state` is `Error` when any probe failed,
/// `RepairRequired` when any scope is unhealthy, and `Ready` otherwise.
pub fn build_aggregated_status_view(
    runner_asset_hash: &str,
    probes: &[WorktreeProbeOutcome],
) -> ProjectIndexStatusView {
    let mut scopes = ProjectIndexScopes::default();
    let mut worktrees: BTreeMap<String, WorktreeMeta> = BTreeMap::new();
    let mut probe_error: Option<String> = None;

    for probe in probes {
        worktrees.insert(
            probe.input.worktree_hash.clone(),
            WorktreeMeta {
                branch: probe.input.branch.clone(),
                path: probe.input.path.display().to_string(),
            },
        );

        let payload = match &probe.status_payload {
            Ok(value) => value,
            Err(error) => {
                if probe_error.is_none() {
                    probe_error = Some(error.clone());
                }
                continue;
            }
        };

        let Some(status_obj) = payload.get("status").and_then(serde_json::Value::as_object) else {
            continue;
        };

        if scopes.issues.is_none() {
            if let Some(view) = status_obj.get("issues").and_then(parse_scope_health) {
                scopes.issues = Some(view);
            }
        }
        if scopes.specs.is_none() {
            if let Some(view) = status_obj.get("specs").and_then(parse_scope_health) {
                scopes.specs = Some(view);
            }
        }
        if scopes.memory.is_none() {
            if let Some(view) = status_obj.get("memory").and_then(parse_scope_health) {
                scopes.memory = Some(view);
            }
        }
        if scopes.discussions.is_none() {
            if let Some(view) = status_obj.get("discussions").and_then(parse_scope_health) {
                scopes.discussions = Some(view);
            }
        }
        if scopes.board.is_none() {
            if let Some(view) = status_obj.get("board").and_then(parse_scope_health) {
                scopes.board = Some(view);
            }
        }
        if scopes.works.is_none() {
            scopes.works = status_obj.get("works").and_then(parse_scope_health);
        }
        if scopes.reports.is_none() {
            scopes.reports = status_obj.get("reports").and_then(parse_scope_health);
        }
        if let Some(view) = status_obj.get("files").and_then(parse_scope_health) {
            scopes.files.insert(probe.input.worktree_hash.clone(), view);
        }
        if let Some(view) = status_obj.get("files-docs").and_then(parse_scope_health) {
            scopes
                .files_docs
                .insert(probe.input.worktree_hash.clone(), view);
        }
    }

    let unhealthy_count = count_unhealthy_scopes(&scopes);
    let state = if probe_error.is_some() {
        ProjectIndexStatusState::Error
    } else if unhealthy_count > 0 {
        ProjectIndexStatusState::RepairRequired
    } else {
        ProjectIndexStatusState::Ready
    };

    let detail = match (&state, &probe_error) {
        (ProjectIndexStatusState::Error, Some(reason)) => format!("Status probe failed: {reason}"),
        (ProjectIndexStatusState::RepairRequired, _) => {
            format!("{unhealthy_count} index scope(s) require repair")
        }
        (ProjectIndexStatusState::Ready, _) => {
            format!("Runtime ready; asset {runner_asset_hash}")
        }
        _ => String::new(),
    };

    ProjectIndexStatusView {
        state,
        detail,
        repair_started_at: None,
        progress: None,
        scopes,
        worktrees,
        coverage: None,
        rebuild: None,
    }
}

fn scope_requires_repair(view: &ScopeHealthView) -> bool {
    !view.healthy || view.repair_required
}

fn scope_requires_immediate_repair(view: &ScopeHealthView) -> bool {
    scope_requires_repair(view)
        && !(view.healthy && view.fallback_source.as_deref() == Some("legacy"))
}

fn count_unhealthy_scopes(scopes: &ProjectIndexScopes) -> usize {
    let mut count = 0;
    if matches!(&scopes.issues, Some(view) if scope_requires_repair(view)) {
        count += 1;
    }
    if matches!(&scopes.specs, Some(view) if scope_requires_repair(view)) {
        count += 1;
    }
    if matches!(&scopes.memory, Some(view) if scope_requires_repair(view)) {
        count += 1;
    }
    if matches!(&scopes.discussions, Some(view) if scope_requires_repair(view)) {
        count += 1;
    }
    if matches!(&scopes.board, Some(view) if scope_requires_repair(view)) {
        count += 1;
    }
    if matches!(&scopes.works, Some(view) if scope_requires_repair(view)) {
        count += 1;
    }
    if matches!(&scopes.reports, Some(view) if scope_requires_repair(view)) {
        count += 1;
    }
    count += scopes
        .files
        .values()
        .filter(|view| scope_requires_repair(view))
        .count();
    count += scopes
        .files_docs
        .values()
        .filter(|view| scope_requires_repair(view))
        .count();
    count
}

/// Environment variable used by Playwright e2e and integration tests to
/// inject a fake `ProjectIndexStatusView` instead of running the real
/// Python runner. The value is a path to a JSON file that deserializes into
/// a `ProjectIndexStatusView`. SPEC-1939 T-IDX-109/110 follow-up scaffolding.
pub const GWT_INDEX_TEST_FIXTURE_ENV: &str = "GWT_INDEX_TEST_FIXTURE";

/// Try to load an aggregated status fixture from `GWT_INDEX_TEST_FIXTURE`.
/// Returns `None` when the env var is absent. Errors during read / parse
/// surface as a synthetic `Error` status so the GUI / orchestrator path
/// behaves the same as a real runner failure.
fn test_fixture_status_path() -> Option<String> {
    let path = gwt_core::env::var(GWT_INDEX_TEST_FIXTURE_ENV).ok()?;
    if path.trim().is_empty() {
        return None;
    }
    Some(path)
}

fn load_test_fixture_status() -> Option<ProjectIndexStatusView> {
    let path = test_fixture_status_path()?;
    match std::fs::read_to_string(&path) {
        Ok(payload) => match serde_json::from_str::<ProjectIndexStatusView>(&payload) {
            Ok(view) => {
                tracing::info!(
                    target: "gwt::index",
                    fixture = %path,
                    state = %view.state,
                    "GWT_INDEX_TEST_FIXTURE applied — bypassing real runner"
                );
                Some(view)
            }
            Err(error) => Some(ProjectIndexStatusView::new(
                ProjectIndexStatusState::Error,
                format!("GWT_INDEX_TEST_FIXTURE parse error: {error}"),
            )),
        },
        Err(error) => Some(ProjectIndexStatusView::new(
            ProjectIndexStatusState::Error,
            format!("GWT_INDEX_TEST_FIXTURE read error ({path}): {error}"),
        )),
    }
}

/// Aggregate per-worktree status for a project root by listing every active
/// worktree from `git worktree list --porcelain`, probing each via the
/// runner, and combining the results with [`build_aggregated_status_view`].
///
/// When `GWT_INDEX_TEST_FIXTURE` is set, the fixture JSON is loaded instead
/// — this is the seam used by Playwright e2e (SPEC-1939 T-IDX-109/110).
pub fn aggregate_project_index_status_for_path(project_root: &Path) -> ProjectIndexStatusView {
    if let Some(fixture) = load_test_fixture_status() {
        return fixture;
    }
    match aggregate_project_index_status_for_path_inner(
        project_root,
        StatusProbeScope::AllWorktrees,
        None,
    ) {
        Ok(status) => status,
        Err(error) => ProjectIndexStatusView::new(ProjectIndexStatusState::Error, error),
    }
}

/// Probe only the current worktree. This is the startup path: it gives the
/// project tab and auto-repair orchestrator enough health data without
/// spawning one Python status process for every inactive worktree.
pub fn aggregate_current_worktree_index_status_for_path(
    project_root: &Path,
) -> ProjectIndexStatusView {
    if let Some(fixture) = load_test_fixture_status() {
        return fixture;
    }
    match aggregate_project_index_status_for_path_inner(
        project_root,
        StatusProbeScope::CurrentWorktree,
        None,
    ) {
        Ok(status) => status,
        Err(error) => ProjectIndexStatusView::new(ProjectIndexStatusState::Error, error),
    }
}

/// Issue #4398 AC-3: [`aggregate_current_worktree_index_status_for_path`] over
/// a worktree inventory the caller already listed, so the probe runs no
/// `git worktree list` of its own.
pub fn aggregate_current_worktree_index_status_with_inventory(
    project_root: &Path,
    inventory: &[crate::worktree_inventory::WorktreeEntry],
) -> ProjectIndexStatusView {
    if let Some(fixture) = load_test_fixture_status() {
        return fixture;
    }
    match aggregate_project_index_status_for_path_inner(
        project_root,
        StatusProbeScope::CurrentWorktree,
        Some(inventory),
    ) {
        Ok(status) => status,
        Err(error) => ProjectIndexStatusView::new(ProjectIndexStatusState::Error, error),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StatusProbeScope {
    AllWorktrees,
    CurrentWorktree,
}

#[derive(Debug, Clone)]
struct ProbeInputSelection {
    inputs: Vec<WorktreeProbeInput>,
    coverage: ProjectIndexStatusCoverage,
}

const DEFAULT_ALL_WORKTREE_STATUS_BATCH_LIMIT: usize = 32;

fn all_worktree_status_batch_limit() -> usize {
    gwt_core::env::var("GWT_INDEX_STATUS_WORKTREE_BATCH_LIMIT")
        .ok()
        .and_then(|raw| raw.parse::<usize>().ok())
        .filter(|limit| *limit > 0)
        .unwrap_or(DEFAULT_ALL_WORKTREE_STATUS_BATCH_LIMIT)
}

fn select_probe_inputs_for_scope(
    inputs: Vec<WorktreeProbeInput>,
    probe_scope: StatusProbeScope,
    current_worktree_root: Option<&Path>,
    all_worktree_limit: usize,
) -> ProbeInputSelection {
    let total_worktrees = inputs.len();
    match probe_scope {
        StatusProbeScope::CurrentWorktree => {
            let selected = current_worktree_root
                .map(|root| collect_current_worktree_probe_inputs(inputs, root))
                .unwrap_or_default();
            ProbeInputSelection {
                coverage: ProjectIndexStatusCoverage {
                    scope: ProjectIndexStatusCoverageScope::CurrentWorktree,
                    probed_worktrees: selected.len(),
                    total_worktrees,
                    truncated: false,
                },
                inputs: selected,
            }
        }
        StatusProbeScope::AllWorktrees => {
            let limit = all_worktree_limit.max(1);
            let truncated = total_worktrees > limit;
            let selected: Vec<WorktreeProbeInput> = inputs.into_iter().take(limit).collect();
            ProbeInputSelection {
                coverage: ProjectIndexStatusCoverage {
                    scope: if truncated {
                        ProjectIndexStatusCoverageScope::PartialAllWorktrees
                    } else {
                        ProjectIndexStatusCoverageScope::AllWorktrees
                    },
                    probed_worktrees: selected.len(),
                    total_worktrees,
                    truncated,
                },
                inputs: selected,
            }
        }
    }
}

fn aggregate_project_index_status_for_path_inner(
    project_root: &Path,
    probe_scope: StatusProbeScope,
    inventory: Option<&[crate::worktree_inventory::WorktreeEntry]>,
) -> Result<ProjectIndexStatusView, String> {
    let Some(context) = project_index_git_context(project_root) else {
        return Ok(ProjectIndexStatusView::new(
            ProjectIndexStatusState::Skipped,
            "No git worktree detected",
        ));
    };
    let repo_root = context.repo_root;
    let Some(repo_hash) = detect_repo_hash(&repo_root) else {
        return Ok(ProjectIndexStatusView::new(
            ProjectIndexStatusState::Skipped,
            "No origin remote configured",
        ));
    };
    let inputs = match inventory {
        Some(entries) => probe_inputs_from_inventory(entries)?,
        None => list_worktree_probe_inputs(&repo_root)?,
    };
    let selection = select_probe_inputs_for_scope(
        inputs,
        probe_scope,
        context.current_worktree_root.as_deref(),
        all_worktree_status_batch_limit(),
    );
    if selection.inputs.is_empty() {
        let detail = match probe_scope {
            StatusProbeScope::CurrentWorktree => {
                "No matching current worktree for project index status"
            }
            StatusProbeScope::AllWorktrees => "No active worktrees for project index status",
        };
        return Ok(
            ProjectIndexStatusView::new(ProjectIndexStatusState::Skipped, detail)
                .with_coverage(selection.coverage),
        );
    }

    let coverage = selection.coverage;
    let mut view = project_disk_status_view(&repo_hash, selection.inputs);
    if coverage.truncated {
        view.detail = format!(
            "Partial status: probed {}/{} worktrees; {}",
            coverage.probed_worktrees, coverage.total_worktrees, view.detail
        );
    }
    view.coverage = Some(coverage);
    Ok(view)
}

/// Model-free status projection (SPEC #1939 AS-32 / FR-416): every selected
/// worktree is projected from on-disk metadata through
/// [`crate::index_status_projection`]; no runtime ensure and no runner
/// process. The payload keeps the runner `status` shape so
/// [`build_aggregated_status_view`] and the GUI contract stay unchanged.
fn project_disk_status_view(
    repo_hash: &RepoHash,
    inputs: Vec<WorktreeProbeInput>,
) -> ProjectIndexStatusView {
    let started = Instant::now();
    let index_root = gwt_index_root();
    let cache_root = crate::issue_cache::issue_cache_root_for_repo_hash(repo_hash);
    let repo_shared =
        index_status_projection::repo_shared_status(&index_root, repo_hash.as_str(), &cache_root);
    let probes: Vec<WorktreeProbeOutcome> = inputs
        .into_iter()
        .map(|input| {
            let mut status = repo_shared.clone();
            status.extend(index_status_projection::worktree_file_status(
                &index_root,
                repo_hash.as_str(),
                &input.worktree_hash,
            ));
            WorktreeProbeOutcome {
                input,
                status_payload: Ok(serde_json::json!({
                    "ok": true,
                    "runtime": {"healthy": true},
                    "status": status,
                })),
            }
        })
        .collect();
    let view = build_aggregated_status_view(
        &index_status_projection::runner_asset_hash_read_only(),
        &probes,
    );
    tracing::debug!(
        target: "gwt::index",
        repo_hash = repo_hash.as_str(),
        worktree_count = probes.len(),
        elapsed_ms = started.elapsed().as_millis() as u64,
        state = %view.state,
        "project index status projected from disk"
    );
    view
}

fn collect_current_worktree_probe_inputs(
    inputs: Vec<WorktreeProbeInput>,
    current_worktree_root: &Path,
) -> Vec<WorktreeProbeInput> {
    let current = canonicalize_path(current_worktree_root.to_path_buf());
    inputs
        .into_iter()
        .filter(|input| canonicalize_path(input.path.clone()) == current)
        .collect()
}

/// Enumerate active worktrees from `repo_root`'s shared worktree inventory.
/// Returned entries pair each worktree's canonicalized path with its branch
/// label and pre-computed `worktree_hash`.
pub fn list_worktree_probe_inputs(repo_root: &Path) -> Result<Vec<WorktreeProbeInput>, String> {
    list_worktree_probe_inputs_result(repo_root).map_err(|error| error.to_string())
}

/// Probe inputs from an already-listed inventory, filtered like
/// [`active_git_worktrees`]: the inventory has already dropped
/// prunable entries, and a checkout always has a `.git` entry while a bare
/// repository has none.
fn probe_inputs_from_inventory(
    entries: &[crate::worktree_inventory::WorktreeEntry],
) -> Result<Vec<WorktreeProbeInput>, String> {
    let mut inputs = Vec::new();
    for entry in entries {
        if !entry.path.join(".git").exists() {
            continue;
        }
        push_worktree_probe_input(&mut inputs, entry.path.clone(), entry.branch.clone())?;
    }
    Ok(inputs)
}

fn list_worktree_probe_inputs_result(repo_root: &Path) -> io::Result<Vec<WorktreeProbeInput>> {
    probe_inputs_from_worktrees(list_git_worktree_inventory(repo_root)?)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

fn probe_inputs_from_worktrees(
    worktrees: Vec<gwt_git::WorktreeInfo>,
) -> Result<Vec<WorktreeProbeInput>, String> {
    let mut inputs = Vec::new();
    for entry in active_git_worktrees(worktrees) {
        push_worktree_probe_input(&mut inputs, entry.path, entry.branch)?;
    }
    Ok(inputs)
}

fn list_git_worktree_inventory(repo_root: &Path) -> io::Result<Vec<gwt_git::WorktreeInfo>> {
    // An expired operation must fail even when the shared inventory is warm;
    // a failed listing cannot authorize orphan index deletion.
    gwt_core::operation_deadline::ensure_remaining("project index git probe")?;
    gwt_git::WorktreeManager::new(repo_root)
        .list()
        .map_err(io::Error::other)
}

fn active_git_worktrees(
    worktrees: Vec<gwt_git::WorktreeInfo>,
) -> impl Iterator<Item = gwt_git::WorktreeInfo> {
    worktrees
        .into_iter()
        // A checkout has a .git entry; the bare main repository does not.
        // Check existence on each read so a cached inventory cannot keep a
        // worktree whose directory has disappeared. A lock still protects an
        // existing worktree with a missing marker from orphan index deletion.
        .filter(|entry| {
            !entry.prunable
                && (entry.path.join(".git").exists() || (entry.locked && entry.path.exists()))
        })
        .map(|mut entry| {
            entry.path = canonicalize_path(entry.path);
            entry
        })
}

fn push_worktree_probe_input(
    inputs: &mut Vec<WorktreeProbeInput>,
    path: PathBuf,
    branch: Option<String>,
) -> Result<(), String> {
    let worktree_hash =
        compute_worktree_hash(&path).map_err(|err| format!("compute worktree hash: {err}"))?;
    inputs.push(WorktreeProbeInput {
        worktree_hash: worktree_hash.to_string(),
        branch: branch.unwrap_or_else(|| "(detached)".to_string()),
        path,
    });
    Ok(())
}

/// TTL cache for the aggregated status. Used to debounce repeated callers
/// (bootstrap, frontend reload, Settings.Index open) within a short window.
pub struct AggregatedStatusCache {
    entries: Mutex<HashMap<PathBuf, (Instant, ProjectIndexStatusView)>>,
    ttl: Duration,
}

impl AggregatedStatusCache {
    pub fn new(ttl: Duration) -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            ttl,
        }
    }

    pub fn get_or_compute<F>(&self, project_root: &Path, compute: F) -> ProjectIndexStatusView
    where
        F: FnOnce(&Path) -> ProjectIndexStatusView,
    {
        let key = canonicalize_path(project_root.to_path_buf());
        {
            let entries = self.entries.lock().expect("aggregator cache");
            if let Some((when, value)) = entries.get(&key) {
                if when.elapsed() < self.ttl {
                    return value.clone();
                }
            }
        }
        let value = compute(&key);
        if let Ok(mut entries) = self.entries.lock() {
            entries.insert(key, (Instant::now(), value.clone()));
        }
        value
    }

    pub fn invalidate(&self, project_root: &Path) {
        let key = canonicalize_path(project_root.to_path_buf());
        if let Ok(mut entries) = self.entries.lock() {
            entries.remove(&key);
        }
    }
}

const AGGREGATOR_DEFAULT_TTL: Duration = Duration::from_secs(2);

pub fn global_aggregated_status_cache() -> &'static AggregatedStatusCache {
    static CACHE: OnceLock<AggregatedStatusCache> = OnceLock::new();
    CACHE.get_or_init(|| AggregatedStatusCache::new(AGGREGATOR_DEFAULT_TTL))
}

/// Per-cell rebuild target identified by `(scope, worktree_hash?)`. `Issues`
/// and `Specs` are repo-shared and carry `worktree_hash = None`.
pub type RebuildTarget = (IndexRebuildScope, Option<String>);

/// Spawner used by the auto-rebuild orchestrator to actually run a rebuild
/// for `(scope, worktree_hash?)`. Production wires this to the same path the
/// CLI `gwt index rebuild` uses; tests inject a fake.
pub trait IndexRebuildSpawner: Send + 'static {
    fn rebuild(
        &self,
        project_root: &Path,
        scope: IndexRebuildScope,
        worktree_hash: Option<&str>,
    ) -> Result<(), String>;
}

/// Type alias for rebuild runner closures that talk to the actual Python
/// runtime. The default runner ([`default_rebuild_runner`]) shells out to
/// `chroma_index_runner.py` via the existing CLI helpers; tests inject a
/// fake.
pub type IndexRebuildRunnerFn =
    dyn Fn(&Path, IndexRebuildScope, Option<&str>) -> Result<(), String> + Send + Sync;

/// Perf-log operation the index build phases are recorded under (Issue
/// #8112 AC-1): `<scope>.total` for one rebuild request end to end, and
/// `<scope>.heavy_wait[.<cause>]` for each lease wait inside it.
const INDEX_REBUILD_PERF_OPERATION: &str = "index.rebuild";

/// How long a caller waits for job admission metadata operations.
const INDEX_JOB_ADMISSION_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a job owner waits for the host-wide heavy lease. Rebuilds queue
/// behind whichever embedding build currently owns the model slot (FR-379),
/// so this must cover a full large-repo build.
const INDEX_HEAVY_LEASE_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// How long a joined caller waits for the shared job outcome.
const INDEX_SHARED_JOB_WAIT_TIMEOUT: Duration = Duration::from_secs(30 * 60);

fn index_wait_timeout(limit: Duration, operation: &str) -> Result<Duration, String> {
    let Some(deadline) = gwt_core::operation_deadline::ensure_remaining(operation)
        .map_err(|error| error.to_string())?
    else {
        return Ok(limit);
    };
    Ok(limit.min(deadline.saturating_duration_since(Instant::now())))
}

/// Result of a coordinated index job (SPEC #1939 Phase 70 FR-382).
#[derive(Debug)]
pub(crate) enum CoordinatedRun<T> {
    /// This process owned the job and ran `build`.
    Ran(T),
    /// An equivalent job for the same target completed while we waited; the
    /// duplicate build was skipped.
    Coalesced,
}

/// One round of a coordinated build (FR-389).
pub(crate) enum BuildStep<T> {
    Done(T),
    /// The runner parked a resumable continuation to hand the heavy lease to
    /// a higher-priority claimant; the owner must re-acquire and resume.
    Yielded,
}

/// Backstop against a pathological yield loop; each round is additionally
/// bounded by the heavy lease timeout.
const MAX_BUILD_YIELDS: u32 = 1000;

/// Run one index build for `(repo_hash, scope, worktree_hash?)` through the
/// host-wide coordinator: at most one model-loaded runner tree host-wide
/// (FR-379), same-target requests coalesce into one shared job (FR-382),
/// and a yielded background build releases the heavy lease before resuming
/// (FR-389).
pub(crate) fn run_coordinated_index_job<T>(
    repo_hash: &str,
    scope_label: &str,
    worktree_hash: Option<&str>,
    priority: JobPriority,
    holder_context: Option<&HeavyHolderContext>,
    build: impl FnMut() -> Result<BuildStep<T>, String>,
) -> Result<CoordinatedRun<T>, String> {
    let coordinator = IndexCoordinator::open_default()
        .map_err(|err| format!("index coordinator unavailable: {err}"))?;
    run_coordinated_index_job_with_coordinator(
        &coordinator,
        repo_hash,
        scope_label,
        worktree_hash,
        priority,
        holder_context,
        build,
    )
}

fn run_coordinated_index_job_with_coordinator<T>(
    coordinator: &IndexCoordinator,
    repo_hash: &str,
    scope_label: &str,
    worktree_hash: Option<&str>,
    priority: JobPriority,
    holder_context: Option<&HeavyHolderContext>,
    mut build: impl FnMut() -> Result<BuildStep<T>, String>,
) -> Result<CoordinatedRun<T>, String> {
    let key = match worktree_hash {
        Some(worktree) => TargetKey::worktree(repo_hash, scope_label, worktree),
        None => TargetKey::repo_shared(repo_hash, scope_label),
    };
    // One retry when the previous owner vanished without publishing.
    for _ in 0..2 {
        let admission_timeout =
            index_wait_timeout(INDEX_JOB_ADMISSION_TIMEOUT, "index job admission")?;
        let admission = coordinator
            .request_job(&key, priority, admission_timeout)
            .map_err(|err| format!("index job admission failed: {err}"))?;
        match admission {
            JobAdmission::Owner(guard) => {
                let mut yields: u32 = 0;
                loop {
                    let heavy_timeout =
                        index_wait_timeout(INDEX_HEAVY_LEASE_TIMEOUT, "index heavy lease")?;
                    // Issue #4086: index leases carry a TTL horizon so status
                    // output never reports `expires_at_ms=unknown`.
                    let lease_ttl = if scope_label == "issues" {
                        gwt_core::index::runtime::ISSUE_INDEX_BUILD_TIMEOUT
                    } else {
                        INDEX_HEAVY_LEASE_TTL
                    };
                    // Issue #8112 AC-1: the lease wait of this build round,
                    // and the same wait under the holder that caused it.
                    let wait_started = Instant::now();
                    let acquired = guard.acquire_heavy_with_ttl(heavy_timeout, lease_ttl);
                    let waited = wait_started.elapsed();
                    let waited_behind = match &acquired {
                        Ok(heavy) => heavy.waited_behind(),
                        Err(_) => Some(
                            coordinator
                                .heavy_lease_status()
                                .ok()
                                .and_then(|status| status.wait_cause())
                                .unwrap_or(HeavyWaitCause::Other),
                        ),
                    };
                    crate::perf::record_operation_phase(
                        INDEX_REBUILD_PERF_OPERATION,
                        &format!("{scope_label}.heavy_wait"),
                        waited,
                    );
                    if let Some(cause) = waited_behind {
                        crate::perf::record_operation_phase(
                            INDEX_REBUILD_PERF_OPERATION,
                            &format!("{scope_label}.heavy_wait.{}", cause.as_str()),
                            waited,
                        );
                    }
                    let mut heavy = acquired
                        .map_err(|err| index_wait_error("index heavy lease", priority, err))?;
                    if waited_too_long_to_build(priority, waited) {
                        return Err(REFRESH_WAITED_FOR_ANOTHER_BUILD.to_string());
                    }
                    if let Some(context) = holder_context {
                        heavy.record_runner_context(
                            &context.project_root,
                            &context.action,
                            &context.qos,
                        );
                    }
                    let step = {
                        let _deadline = (scope_label == "issues").then(|| {
                            gwt_core::operation_deadline::ScopedOperationDeadline::enter(
                                Instant::now() + lease_ttl,
                            )
                        });
                        build()
                    };
                    drop(heavy);
                    match step {
                        Ok(BuildStep::Done(value)) => {
                            guard
                                .complete(JobOutcome::Completed)
                                .map_err(|err| format!("index job completion failed: {err}"))?;
                            return Ok(CoordinatedRun::Ran(value));
                        }
                        Ok(BuildStep::Yielded) => {
                            yields += 1;
                            if yields > MAX_BUILD_YIELDS {
                                let message =
                                    "index build yielded too many times without completing"
                                        .to_string();
                                let _ = guard.complete(JobOutcome::Failed {
                                    message: message.clone(),
                                });
                                return Err(message);
                            }
                            // Give the pending higher-priority claimant a
                            // chance to take the freshly released lease
                            // before re-queueing; acquire_heavy then defers
                            // for as long as higher-priority claimants stay
                            // pending (FR-383).
                            let yield_pause =
                                index_wait_timeout(Duration::from_millis(50), "index build yield")?;
                            std::thread::sleep(yield_pause);
                        }
                        Err(message) => {
                            guard
                                .complete(JobOutcome::Failed {
                                    message: message.clone(),
                                })
                                .map_err(|err| format!("index job completion failed: {err}"))?;
                            return Err(message);
                        }
                    }
                }
            }
            JobAdmission::Joined(waiter) => {
                let shared_wait =
                    index_wait_timeout(INDEX_SHARED_JOB_WAIT_TIMEOUT, "shared index job wait")?;
                let outcome = waiter
                    .wait(shared_wait)
                    .map_err(|err| index_wait_error("shared index job wait", priority, err))?;
                match outcome {
                    JobOutcome::Completed => return Ok(CoordinatedRun::Coalesced),
                    JobOutcome::Failed { message } => return Err(message),
                    JobOutcome::OwnerGone => continue,
                }
            }
        }
    }
    Err("index job owner disappeared repeatedly without publishing an outcome".to_string())
}

/// Production rebuild runner used by the background auto-rebuild
/// orchestrator. Runs at background priority so interactive and manual work
/// preempt the heavy lease (FR-383).
pub fn default_rebuild_runner(
    project_root: &Path,
    scope: IndexRebuildScope,
    worktree_hash: Option<&str>,
) -> Result<(), String> {
    rebuild_index_target(project_root, scope, worktree_hash, JobPriority::Background)
}

/// User-initiated rebuild runner for the per-cell GUI/background worker path.
pub fn manual_rebuild_runner(
    project_root: &Path,
    scope: IndexRebuildScope,
    worktree_hash: Option<&str>,
) -> Result<(), String> {
    rebuild_index_target(
        project_root,
        scope,
        worktree_hash,
        JobPriority::ManualRebuild,
    )
}

fn rebuild_action_uses_file_index_v2(action: crate::cli::index::runtime::RebuildAction) -> bool {
    matches!(action.scope, Some("files") | Some("files-docs"))
}

fn protocol_aware_rebuild_runner_args(
    context: &crate::cli::index::runtime::IndexContext,
    action: crate::cli::index::runtime::RebuildAction,
    qos: &str,
) -> Vec<OsString> {
    let mut args = crate::cli::index::runtime::rebuild_runner_args(context, action, qos);
    if rebuild_action_uses_file_index_v2(action) {
        args.extend([
            OsString::from("--file-index-protocol"),
            OsString::from("v2"),
        ]);
    }
    args
}

fn run_rebuild_runner_observing_deadline(
    context: &crate::cli::index::runtime::IndexContext,
    action: crate::cli::index::runtime::RebuildAction,
    qos: &str,
) -> io::Result<gwt_core::process_console::SpawnOutput> {
    let args = protocol_aware_rebuild_runner_args(context, action, qos);
    #[cfg(test)]
    let args = crate::cli::index::runtime::rebuild_runner_fixture_args().unwrap_or(args);

    let deadline = gwt_core::operation_deadline::ensure_remaining("project index rebuild runner")?;
    let mut options = gwt_core::process_console::SpawnOptions::new(format!(
        "project index rebuild {}",
        action.label,
    ))
    .current_dir(&context.project_root)
    .forward_output(false);
    options
        .envs
        .extend(crate::cli::index::runtime::runner_home_env());
    let run_id = deadline.filter(|_| qos == "background").map(|deadline| {
        let remaining = deadline.saturating_duration_since(gwt_core::operation_deadline::now());
        let soft_millis = remaining
            .saturating_sub(REFRESH_CHECKPOINT_RESERVE)
            .as_millis() as u64;
        let run_id = uuid::Uuid::new_v4().to_string();
        options.envs.push((
            OsString::from("GWT_INDEX_REFRESH_YIELD_AT_MS"),
            OsString::from(unix_millis_now().saturating_add(soft_millis).to_string()),
        ));
        options.envs.push((
            OsString::from("GWT_INDEX_REFRESH_RUN_ID"),
            OsString::from(&run_id),
        ));
        run_id
    });
    let result = gwt_core::process_console::spawn_logged_blocking(
        &gwt_core::process_console::ProcessConsoleHub::new(),
        gwt_core::process_console::ProcessKind::IndexRunner,
        context.python.clone(),
        &args,
        options,
    );
    if let (Err(error), Some(run_id)) = (&result, run_id) {
        // Only our reaped child reaching its known hard deadline may release
        // an incomplete Issues build. Other failures keep the repair stop.
        if action.label == "issues"
            && error
                .get_ref()
                .and_then(|cause| {
                    cause.downcast_ref::<gwt_core::process_console::spawn::ProcessDeadlineExpired>()
                })
                .is_some_and(|deadline| deadline.interrupted_child_reaped())
        {
            let repair = gwt_index_root()
                .join(context.repo_hash.as_str())
                .join("issues/repair.json");
            if let Err(error) = mark_expected_issue_budget_interruption(&repair, &run_id) {
                tracing::warn!(target: "gwt::index", error = %error,
                    "could not identify the interrupted issue build; explicit repair remains required");
            }
        }
    }
    result
}

fn mark_expected_issue_budget_interruption(path: &Path, run_id: &str) -> io::Result<bool> {
    let raw = match std::fs::read(path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    let mut repair: serde_json::Value = serde_json::from_slice(&raw)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    if repair["last_error"].as_str() != Some("BUILD_INCOMPLETE")
        || repair["refresh_run_id"].as_str() != Some(run_id)
    {
        return Ok(false);
    }
    let Some(fingerprint) = repair["fingerprint"]
        .as_str()
        .filter(|value| !value.is_empty())
    else {
        return Ok(false);
    };
    repair["expected_budget_interruption"] = serde_json::json!({
        "fingerprint": fingerprint, "run_id": run_id,
    });
    let bytes = serde_json::to_vec(&repair)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    gwt_core::atomic_file::write_atomic(path, &bytes)?;
    Ok(true)
}

enum RebuildRunnerOutput {
    Canonical(std::process::Output),
    Deadline(gwt_core::process_console::SpawnOutput),
}

impl RebuildRunnerOutput {
    fn success(&self) -> bool {
        match self {
            Self::Canonical(output) => output.status.success(),
            Self::Deadline(output) => output.success(),
        }
    }

    fn stdout(&self) -> &[u8] {
        match self {
            Self::Canonical(output) => &output.stdout,
            Self::Deadline(output) => output.stdout.as_bytes(),
        }
    }

    fn exit_status(&self) -> String {
        match self {
            Self::Canonical(output) => output.status.to_string(),
            Self::Deadline(output) => output
                .exit_code
                .map(|code| code.to_string())
                .unwrap_or_else(|| "?".to_string()),
        }
    }

    fn failure(&self) -> String {
        match self {
            Self::Canonical(output) => crate::cli::index::runtime::format_runner_failure(output),
            Self::Deadline(output) => format_rebuild_runner_failure(output),
        }
    }
}

fn run_rebuild_runner_for_target(
    context: &crate::cli::index::runtime::IndexContext,
    action: crate::cli::index::runtime::RebuildAction,
    qos: &str,
) -> Result<RebuildRunnerOutput, String> {
    if (action.label == "issues" && qos != "background")
        || gwt_core::operation_deadline::current().is_none()
    {
        if rebuild_action_uses_file_index_v2(action) {
            let args = protocol_aware_rebuild_runner_args(context, action, qos);
            #[cfg(test)]
            let args = crate::cli::index::runtime::rebuild_runner_fixture_args().unwrap_or(args);
            return gwt_core::process::hidden_command(&context.python)
                .args(&args)
                .envs(crate::cli::index::runtime::runner_home_env())
                .current_dir(&context.project_root)
                .output()
                .map(RebuildRunnerOutput::Canonical)
                .map_err(|error| error.to_string());
        }
        return crate::cli::index::runtime::run_runner_rebuild(context, action, qos)
            .map(RebuildRunnerOutput::Canonical)
            .map_err(|error| error.to_string());
    }
    run_rebuild_runner_observing_deadline(context, action, qos)
        .map(RebuildRunnerOutput::Deadline)
        .map_err(|error| error.to_string())
}

fn format_rebuild_runner_failure(output: &gwt_core::process_console::SpawnOutput) -> String {
    let stderr = output.stderr.trim();
    let stdout = output.stdout.trim();
    let detail = match (stderr.is_empty(), stdout.is_empty()) {
        (true, true) => String::new(),
        (true, false) => stdout.to_string(),
        (false, true) => stderr.to_string(),
        (false, false) => format!("{stderr}; stdout={stdout}"),
    };
    let exit = output
        .exit_code
        .map(|code| code.to_string())
        .unwrap_or_else(|| "?".to_string());
    format!("runner exit={exit} detail={detail}\n")
}

/// Resolve an `IndexContext` for the requested `(project_root,
/// worktree_hash?)` and invoke the runner via the same path used by
/// `gwt index rebuild`, gated by the host-wide index coordinator so
/// concurrent CLI/GUI/agent rebuilds coalesce and the heavy runner stays
/// exclusive host-wide.
/// The production runner action for every rebuildable scope. Keeping this a
/// total function over [`IndexRebuildScope`] is what guarantees no scope is
/// left without a rebuild path (Issue #4455 AC-4).
pub(crate) fn rebuild_action_for_scope(
    scope: IndexRebuildScope,
) -> crate::cli::index::runtime::RebuildAction {
    use crate::cli::index::runtime::RebuildAction;

    match scope {
        IndexRebuildScope::Issues | IndexRebuildScope::Specs => RebuildAction {
            label: "issues",
            action: "index-issues",
            scope: None,
            needs_worktree_hash: false,
        },
        IndexRebuildScope::Memory => RebuildAction {
            label: "memory",
            action: "index-memory",
            scope: None,
            needs_worktree_hash: false,
        },
        IndexRebuildScope::Discussions => RebuildAction {
            label: "discussions",
            action: "index-discussions",
            scope: None,
            needs_worktree_hash: false,
        },
        IndexRebuildScope::Board => RebuildAction {
            label: "board",
            action: "index-board",
            scope: None,
            needs_worktree_hash: false,
        },
        IndexRebuildScope::Works => RebuildAction {
            label: "works",
            action: "index-works",
            scope: None,
            needs_worktree_hash: false,
        },
        IndexRebuildScope::Reports => RebuildAction {
            label: "reports",
            action: "index-reports",
            scope: None,
            needs_worktree_hash: false,
        },
        IndexRebuildScope::Files => RebuildAction {
            label: "files",
            action: "index-files",
            scope: Some("files"),
            needs_worktree_hash: true,
        },
        IndexRebuildScope::FilesDocs => RebuildAction {
            label: "files-docs",
            action: "index-files",
            scope: Some("files-docs"),
            needs_worktree_hash: true,
        },
    }
}

/// Whether any process on this host is rebuilding the scope or waiting for
/// its turn to.
pub(crate) fn rebuild_job_is_live(
    repo_hash: &str,
    scope: IndexRebuildScope,
    worktree_hash: Option<&str>,
) -> bool {
    let label = rebuild_action_for_scope(scope).label;
    let key = match worktree_hash {
        Some(worktree) => TargetKey::worktree(repo_hash, label, worktree),
        None => TargetKey::repo_shared(repo_hash, label),
    };
    let Ok(coordinator) = IndexCoordinator::open_default() else {
        return false;
    };
    // Open only an existing lock: asking must not create one.
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(coordinator.target_lock_path(&key))
        .is_ok_and(|lock| fs2::FileExt::try_lock_exclusive(&lock).is_err())
}

pub fn rebuild_index_target(
    project_root: &Path,
    scope: IndexRebuildScope,
    worktree_hash: Option<&str>,
    priority: JobPriority,
) -> Result<(), String> {
    use crate::cli::index::runtime::resolve_index_context;

    let mut ctx = resolve_index_context(project_root).map_err(|err| err.to_string())?;
    #[cfg(test)]
    if [
        "GWT_INDEX_TEST_REBUILD_HANG",
        "GWT_INDEX_TEST_REBUILD_FAILURE",
    ]
    .iter()
    .any(|key| gwt_core::env::var_os(key).as_deref() == Some(OsStr::new("1")))
    {
        // Keep the deadline fixture away from the user's shared project-index
        // runtime. The local runner seam launches this test binary only.
        ctx.python = std::env::current_exe().map_err(|err| err.to_string())?;
        ctx.runner = PathBuf::from("--ignored");
    }
    if let Some(target_hash) = worktree_hash {
        let inputs = list_worktree_probe_inputs(&ctx.project_root)?;
        let target = inputs
            .into_iter()
            .find(|input| input.worktree_hash == target_hash)
            .ok_or_else(|| format!("worktree with hash {target_hash} not found"))?;
        ctx.project_root = target.path;
        ctx.worktree_hash = target_hash.to_string();
    }
    let action = rebuild_action_for_scope(scope);
    let coordinator_worktree = action
        .needs_worktree_hash
        .then(|| ctx.worktree_hash.clone());
    let request_started = Instant::now();
    let qos = match priority {
        JobPriority::Background => "background",
        JobPriority::ManualRebuild | JobPriority::InteractiveSearch => "interactive",
    };
    let run = run_coordinated_index_job(
        ctx.repo_hash.as_str(),
        action.label,
        coordinator_worktree.as_deref(),
        priority,
        Some(&HeavyHolderContext {
            project_root: ctx.project_root.clone(),
            action: action.action.to_string(),
            qos: qos.to_string(),
            session_id: None,
            artifact_lock: None,
        }),
        || {
            let rebuild_started = Instant::now();
            let rebuild_label = action.label;
            let rebuild_action = action.action;
            let rebuild_worktree_hash = ctx.worktree_hash.clone();
            tracing::info!(
                target: "gwt::index",
                scope = rebuild_label,
                worktree_hash = %rebuild_worktree_hash,
                action = rebuild_action,
                "project index rebuild started"
            );
            let output = run_rebuild_runner_for_target(&ctx, action, qos)?;
            if !output.success() {
                return Err(output.failure());
            }
            if let Some(failure) = runner_payload_failure(output.stdout()) {
                return Err(failure);
            }
            if runner_payload_yielded(output.stdout()) {
                if serde_json::from_slice::<serde_json::Value>(output.stdout())
                    .ok()
                    .and_then(|payload| {
                        payload
                            .get("budget_exhausted")
                            .and_then(serde_json::Value::as_bool)
                    })
                    == Some(true)
                {
                    return Err(REFRESH_QUANTUM_EXHAUSTED.to_string());
                }
                tracing::info!(
                    target: "gwt::index",
                    scope = rebuild_label,
                    "project index rebuild yielded to a higher-priority claimant"
                );
                return Ok(BuildStep::Yielded);
            }
            tracing::info!(
                target: "gwt::index",
                scope = rebuild_label,
                worktree_hash = %rebuild_worktree_hash,
                action = rebuild_action,
                elapsed_ms = rebuild_started.elapsed().as_millis() as u64,
                exit_status = %output.exit_status(),
                "project index rebuild completed"
            );
            Ok(BuildStep::Done(()))
        },
    );
    // A failed or coalesced request waited too, so it is recorded as well.
    crate::perf::record_operation_phase(
        INDEX_REBUILD_PERF_OPERATION,
        &format!("{}.total", action.label),
        request_started.elapsed(),
    );
    let run = run?;
    if let CoordinatedRun::Coalesced = run {
        tracing::info!(
            target: "gwt::index",
            scope = action.label,
            "project index rebuild coalesced into a concurrent equivalent job"
        );
    }
    Ok(())
}

/// True when the runner parked a resumable continuation instead of
/// completing (Phase 70 FR-389 `yielded` payload field).
pub(crate) fn runner_payload_yielded(stdout: &[u8]) -> bool {
    serde_json::from_slice::<serde_json::Value>(stdout)
        .ok()
        .and_then(|payload| payload.get("yielded").and_then(serde_json::Value::as_bool))
        .unwrap_or(false)
}

/// Convert an action-aware runner's structured failure into the build error
/// consumed by the coordinator. File-index-v2 intentionally uses exit status
/// 0 for typed action results, so process status alone cannot distinguish a
/// published generation from a failed publication.
fn runner_payload_failure(stdout: &[u8]) -> Option<String> {
    let payload = serde_json::from_slice::<serde_json::Value>(stdout).ok()?;
    if payload.get("ok").and_then(serde_json::Value::as_bool) != Some(false) {
        return None;
    }
    let code = payload
        .get("error_code")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("RUNNER_FAILED");
    let detail = ["error", "detail", "message"]
        .into_iter()
        .find_map(|field| payload.get(field).and_then(serde_json::Value::as_str));
    Some(match detail {
        Some(detail) if !detail.is_empty() => {
            format!("runner structured failure: {code}: {detail}")
        }
        _ => format!("runner structured failure: {code}"),
    })
}

/// Collect every unhealthy `(scope, worktree_hash?)` cell from an aggregated
/// status payload, in a deterministic order: issues, specs, files, files-docs.
pub fn collect_unhealthy_rebuild_targets(scopes: &ProjectIndexScopes) -> Vec<RebuildTarget> {
    let mut targets = Vec::new();
    if matches!(&scopes.issues, Some(view) if scope_requires_repair(view)) {
        targets.push((IndexRebuildScope::Issues, None));
    } else if matches!(&scopes.specs, Some(view) if scope_requires_repair(view)) {
        targets.push((IndexRebuildScope::Specs, None));
    }
    if matches!(&scopes.memory, Some(view) if scope_requires_repair(view)) {
        targets.push((IndexRebuildScope::Memory, None));
    }
    if matches!(&scopes.discussions, Some(view) if scope_requires_repair(view)) {
        targets.push((IndexRebuildScope::Discussions, None));
    }
    if matches!(&scopes.board, Some(view) if scope_requires_repair(view)) {
        targets.push((IndexRebuildScope::Board, None));
    }
    if matches!(&scopes.works, Some(view) if scope_requires_repair(view)) {
        targets.push((IndexRebuildScope::Works, None));
    }
    if matches!(&scopes.reports, Some(view) if scope_requires_repair(view)) {
        targets.push((IndexRebuildScope::Reports, None));
    }
    let worktree_hashes = scopes
        .files
        .keys()
        .chain(scopes.files_docs.keys())
        .cloned()
        .collect::<BTreeSet<_>>();
    for wt_hash in worktree_hashes {
        let file_view_requires_repair = scopes
            .files
            .get(&wt_hash)
            .is_some_and(scope_requires_immediate_repair)
            || scopes
                .files_docs
                .get(&wt_hash)
                .is_some_and(scope_requires_immediate_repair);
        if file_view_requires_repair {
            targets.push((IndexRebuildScope::Files, Some(wt_hash)));
        }
    }
    targets
}

/// Collect startup auto-repair targets for the currently opened worktree.
///
/// Repo-shared scopes (`issues`, `specs`) are still eligible, but per-worktree
/// file scopes are limited to `project_root`. Inactive worktrees remain
/// visible in the aggregated health table and can be repaired explicitly from
/// Settings.Index.
pub fn collect_unhealthy_rebuild_targets_for_project_root(
    scopes: &ProjectIndexScopes,
    project_root: &Path,
) -> Vec<RebuildTarget> {
    let current_hash = compute_worktree_hash(project_root).ok();
    collect_unhealthy_rebuild_targets_for_worktree_hash(
        scopes,
        current_hash.as_ref().map(|hash| hash.as_str()),
    )
}

fn collect_unhealthy_rebuild_targets_for_worktree_hash(
    scopes: &ProjectIndexScopes,
    current_worktree_hash: Option<&str>,
) -> Vec<RebuildTarget> {
    let mut targets = Vec::new();
    if matches!(&scopes.issues, Some(view) if scope_requires_repair(view)) {
        targets.push((IndexRebuildScope::Issues, None));
    } else if matches!(&scopes.specs, Some(view) if scope_requires_repair(view)) {
        targets.push((IndexRebuildScope::Specs, None));
    }
    if matches!(&scopes.memory, Some(view) if scope_requires_repair(view)) {
        targets.push((IndexRebuildScope::Memory, None));
    }
    if matches!(&scopes.discussions, Some(view) if scope_requires_repair(view)) {
        targets.push((IndexRebuildScope::Discussions, None));
    }
    if matches!(&scopes.board, Some(view) if scope_requires_repair(view)) {
        targets.push((IndexRebuildScope::Board, None));
    }
    if matches!(&scopes.works, Some(view) if scope_requires_repair(view)) {
        targets.push((IndexRebuildScope::Works, None));
    }
    if matches!(&scopes.reports, Some(view) if scope_requires_repair(view)) {
        targets.push((IndexRebuildScope::Reports, None));
    }
    if let Some(current_hash) = current_worktree_hash {
        let file_view_requires_repair = scopes
            .files
            .get(current_hash)
            .is_some_and(scope_requires_immediate_repair)
            || scopes
                .files_docs
                .get(current_hash)
                .is_some_and(scope_requires_immediate_repair);
        if file_view_requires_repair {
            targets.push((IndexRebuildScope::Files, Some(current_hash.to_string())));
        }
    }
    targets
}

/// Auto-repair every unhealthy scope reported in `initial_status` by
/// rebuilding them serially in a background thread.
///
/// Behaviour:
/// - Returns `None` immediately if `initial_status.state` is not
///   `RepairRequired` or no unhealthy scope is detected.
/// - Synchronously emits one `Repairing(0/N)` event so callers see the
///   transition out of `repair_required` before the rebuild work begins.
/// - Spawns a worker thread that rebuilds each unhealthy scope in order via
///   `spawner`, emitting `Repairing(i/N)` after each successful step. On the
///   first failure the orchestrator stops and emits a final `Error` view.
/// - When all rebuilds succeed, the orchestrator emits the view returned by
///   `final_status_provider` (typically a freshly aggregated status with the
///   cache invalidated).
pub fn auto_repair_unhealthy_scopes<S, F, P>(
    project_root: PathBuf,
    initial_status: &ProjectIndexStatusView,
    spawner: S,
    final_status_provider: P,
    event_sink: F,
) -> Option<std::thread::JoinHandle<()>>
where
    S: IndexRebuildSpawner,
    F: Fn(ProjectIndexStatusView) + Send + 'static,
    P: FnOnce(&Path) -> ProjectIndexStatusView + Send + 'static,
{
    if initial_status.state != ProjectIndexStatusState::RepairRequired {
        return None;
    }
    let targets = collect_unhealthy_rebuild_targets(&initial_status.scopes);
    auto_repair_unhealthy_targets(
        project_root,
        initial_status,
        targets,
        spawner,
        final_status_provider,
        event_sink,
    )
}

/// Auto-repair a preselected list of unhealthy targets while preserving the
/// full initial status payload in progress events.
pub fn auto_repair_unhealthy_targets<S, F, P>(
    project_root: PathBuf,
    initial_status: &ProjectIndexStatusView,
    targets: Vec<RebuildTarget>,
    spawner: S,
    final_status_provider: P,
    event_sink: F,
) -> Option<std::thread::JoinHandle<()>>
where
    S: IndexRebuildSpawner,
    F: Fn(ProjectIndexStatusView) + Send + 'static,
    P: FnOnce(&Path) -> ProjectIndexStatusView + Send + 'static,
{
    if initial_status.state != ProjectIndexStatusState::RepairRequired {
        return None;
    }
    if targets.is_empty() {
        return None;
    }
    let total = targets.len() as u32;
    let started_at = gwt_core::timestamp::UtcTimestamp::now();
    let initial_scopes = initial_status.scopes.clone();
    let initial_worktrees = initial_status.worktrees.clone();

    // Synchronous transition: switch the badge from `repair_required` to
    // `repairing(0/N)` before any rebuild work starts so observers don't see
    // a stale repair_required steady state.
    event_sink(ProjectIndexStatusView {
        state: ProjectIndexStatusState::Repairing,
        detail: format!("Rebuilding 0 of {total} scope(s)"),
        repair_started_at: Some(started_at),
        progress: Some(RebuildProgress {
            scopes_done: 0,
            scopes_total: total,
        }),
        scopes: initial_scopes.clone(),
        worktrees: initial_worktrees.clone(),
        coverage: None,
        rebuild: None,
    });

    let project_root_for_thread = project_root.clone();
    std::thread::Builder::new()
        .name("gwt-index-orchestrator".to_string())
        .spawn(move || {
            let mut done = 0u32;
            let mut failure: Option<String> = None;
            for (scope, worktree_hash) in &targets {
                match spawner.rebuild(&project_root_for_thread, *scope, worktree_hash.as_deref()) {
                    Ok(()) => {
                        done += 1;
                        event_sink(ProjectIndexStatusView {
                            state: ProjectIndexStatusState::Repairing,
                            detail: format!("Rebuilding {done} of {total} scope(s)"),
                            repair_started_at: Some(started_at),
                            progress: Some(RebuildProgress {
                                scopes_done: done,
                                scopes_total: total,
                            }),
                            scopes: initial_scopes.clone(),
                            worktrees: initial_worktrees.clone(),
                            coverage: None,
                            rebuild: None,
                        });
                    }
                    Err(error) => {
                        failure = Some(format!("Rebuild {} failed: {error}", scope.label()));
                        break;
                    }
                }
            }

            let final_view = match failure {
                Some(error) => ProjectIndexStatusView::new(ProjectIndexStatusState::Error, error),
                None => final_status_provider(&project_root_for_thread),
            };
            event_sink(final_view);
        })
        .ok()
}

fn project_index_status_for_path_inner(
    project_root: &Path,
) -> Result<ProjectIndexStatusView, String> {
    let Some(context) = project_index_git_context(project_root) else {
        return Ok(ProjectIndexStatusView::new(
            ProjectIndexStatusState::Skipped,
            "No git worktree detected",
        ));
    };
    let repo_root = context.repo_root;
    let Some(repo_hash) = detect_repo_hash(&repo_root) else {
        return Ok(ProjectIndexStatusView::new(
            ProjectIndexStatusState::Skipped,
            "No origin remote configured",
        ));
    };
    let worktree_root = context
        .current_worktree_root
        .or_else(|| first_active_worktree_path(&repo_root))
        .unwrap_or_else(|| repo_root.clone());
    let selection = select_probe_inputs_for_scope(
        list_worktree_probe_inputs(&repo_root)?,
        StatusProbeScope::CurrentWorktree,
        Some(&worktree_root),
        all_worktree_status_batch_limit(),
    );
    if selection.inputs.is_empty() {
        return Ok(ProjectIndexStatusView::new(
            ProjectIndexStatusState::Skipped,
            "No matching current worktree for project index status",
        )
        .with_coverage(selection.coverage));
    }
    let coverage = selection.coverage;
    Ok(project_disk_status_view(&repo_hash, selection.inputs).with_coverage(coverage))
}

fn issue_index_needs_rebuild_for_cache(
    index_root: &Path,
    repo_hash: &RepoHash,
    cache_root: &Path,
) -> Result<bool, String> {
    let interrupted = std::fs::read(
        index_root
            .join(repo_hash.as_str())
            .join("issues/repair.json"),
    )
    .ok()
    .and_then(|raw| serde_json::from_slice::<serde_json::Value>(&raw).ok());
    let interrupted = interrupted.is_some_and(|repair| {
        let expected = &repair["expected_budget_interruption"];
        repair["last_error"].as_str() == Some("BUILD_INCOMPLETE")
            && repair["fingerprint"].as_str().is_some_and(|fingerprint| {
                !fingerprint.is_empty() && expected["fingerprint"].as_str() == Some(fingerprint)
            })
            && repair["refresh_run_id"].as_str().is_some_and(|run_id| {
                !run_id.is_empty() && expected["run_id"].as_str() == Some(run_id)
            })
    });
    let meta = std::fs::read(index_root.join(repo_hash.as_str()).join("issues/meta.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .unwrap_or_default();
    let revision = std::fs::read_to_string(cache_root.join("source-revision"))
        .ok()
        .and_then(|value| uuid::Uuid::parse_str(&value).ok());
    let indexed = meta["source_cache_revision"]
        .as_str()
        .and_then(|value| uuid::Uuid::parse_str(value).ok());
    if !interrupted {
        if let (Some(revision), Some(indexed)) = (revision, indexed) {
            // Canonical UUIDs include SPEC section edits. A changed stamp still
            // cannot authorize rebuilding an empty/unparseable source corpus.
            return Ok(indexed != revision
                && crate::issue_cache::issue_cache_has_source_documents(cache_root)?);
        }
    }
    let Some(source) = crate::issue_cache::issue_cache_source_fingerprint(cache_root)? else {
        return Ok(false);
    };
    if source.document_count == 0 {
        return Ok(false);
    }
    if interrupted {
        // Publication may precede the deadline; drain its known interruption.
        return Ok(true);
    }
    if let Some(revision) = revision {
        return Ok(indexed != Some(revision));
    }
    Ok(meta
        .get("issue_cache_fingerprint")
        .or_else(|| meta.get("source_cache_fingerprint"))
        .and_then(serde_json::Value::as_str)
        != Some(source.fingerprint.as_str()))
}

/// Project roots this process registered with the Refresh Broker, keyed by
/// repo hash. Broker records carry only hashes, so the drain resolves an
/// executable path here and leaves foreign targets to their own owner.
#[derive(Debug, Clone)]
pub struct RegisteredRefreshProject {
    pub project_root: PathBuf,
    pub index_root: PathBuf,
    worktree_roots: Vec<PathBuf>,
}

fn refresh_project_registry() -> &'static Mutex<HashMap<String, RegisteredRefreshProject>> {
    static REGISTRY: OnceLock<Mutex<HashMap<String, RegisteredRefreshProject>>> = OnceLock::new();
    REGISTRY.get_or_init(Mutex::default)
}

fn register_refresh_project(repo_hash: &str, project_root: &Path, index_root: &Path) {
    let mut registry = refresh_project_registry()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    registry
        .entry(repo_hash.to_string())
        .and_modify(|project| {
            project.project_root = project_root.to_path_buf();
            project.index_root = index_root.to_path_buf();
            if !project
                .worktree_roots
                .iter()
                .any(|path| path == project_root)
            {
                project.worktree_roots.push(project_root.to_path_buf());
            }
        })
        .or_insert_with(|| RegisteredRefreshProject {
            project_root: project_root.to_path_buf(),
            index_root: index_root.to_path_buf(),
            worktree_roots: vec![project_root.to_path_buf()],
        });
}

/// Project registered for `repo_hash` by a bootstrap in this process.
pub fn registered_refresh_project(repo_hash: &str) -> Option<RegisteredRefreshProject> {
    refresh_project_registry()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(repo_hash)
        .cloned()
}

/// Both Files scopes always travel together so one View head publishes them
/// atomically (SPEC #1939 AS-23).
pub const REFRESH_FILE_SCOPES: [RefreshScope; 2] = [RefreshScope::Files, RefreshScope::FilesDocs];
const REFRESH_REPO_SCOPES: [RefreshScope; 6] = [
    RefreshScope::Issues,
    RefreshScope::Memory,
    RefreshScope::Discussions,
    RefreshScope::Board,
    RefreshScope::Works,
    RefreshScope::Reports,
];

fn repo_scope_source_paths(scope: RefreshScope, root: &Path, repo_hash: &RepoHash) -> Vec<PathBuf> {
    let home = gwt_core::paths::gwt_project_dir(repo_hash);
    match scope {
        RefreshScope::Issues | RefreshScope::Specs => {
            let cache_root = crate::issue_cache::issue_cache_root_for_repo_hash(repo_hash);
            let revision = cache_root.join("source-revision");
            // Cache refresh rewrites transport metadata even when the source
            // content is unchanged. Only its canonical revision admits retry.
            vec![if revision.is_file() {
                revision
            } else {
                cache_root
            }]
        }
        RefreshScope::Memory | RefreshScope::Discussions => {
            let name = if scope == RefreshScope::Memory {
                "memory.md"
            } else {
                "discussions.md"
            };
            let primary = home.join("work-notes").join(name);
            vec![if primary.is_file() {
                primary
            } else {
                root.join(".gwt/work").join(name)
            }]
        }
        RefreshScope::Board => {
            let primary = home.join("coordination");
            let source = if primary.join("events.manifest.json").is_file() {
                primary
            } else {
                root.join(".gwt/coordination")
            };
            vec![source.join("events.manifest.json"), source.join("events")]
        }
        RefreshScope::Reports => vec![
            home.join("project-state/pm-reports.jsonl"),
            home.join("project-state/user-instructions.json"),
        ],
        RefreshScope::Works => {
            let state = home.join("project-state");
            for name in ["works.json", "work_items.json"] {
                let projection = state.join(name);
                if projection.is_file() {
                    // Issue #8121: a host appends Work updates beside it.
                    let overlay = gwt_core::workspace_projection::workspace_work_items_overlay_path(
                        &projection,
                    );
                    return vec![projection, overlay];
                }
            }
            vec![
                state.join("work-events.jsonl"),
                root.join(".gwt/work/events.jsonl"),
                root.join(".gwt/work/events"),
            ]
        }
        RefreshScope::Files | RefreshScope::FilesDocs => Vec::new(),
    }
}

fn refresh_source_metadata(path: &Path) -> io::Result<std::fs::Metadata> {
    #[cfg(test)]
    REFRESH_SOURCE_READS.with(|reads| {
        *reads
            .borrow_mut()
            .path_metadata_probes
            .entry(path.to_path_buf())
            .or_default() += 1;
    });
    std::fs::symlink_metadata(path)
}

#[cfg(windows)]
fn refresh_source_entry_metadata(entry: &std::fs::DirEntry) -> Option<std::fs::Metadata> {
    use std::os::windows::fs::MetadataExt;
    let metadata = entry.metadata().ok()?;
    // Reparse points retain the original symlink_metadata behavior.
    (metadata.file_attributes() & 0x400 == 0).then_some(metadata)
}

/// Metadata-only source snapshot. Nanosecond mtimes detect same-size edits;
/// missing paths remain in the identity so creation/removal is observable.
fn refresh_source_snapshot(paths: &[PathBuf]) -> Result<String, String> {
    #[cfg(test)]
    REFRESH_SOURCE_READS.with(|reads| {
        *reads
            .borrow_mut()
            .fingerprints
            .entry(paths.to_vec())
            .or_default() += 1;
    });
    fn collect(
        path: &Path,
        metadata: io::Result<std::fs::Metadata>,
        files: &mut Vec<(PathBuf, u64, u128)>,
    ) -> io::Result<()> {
        let metadata = match metadata {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                files.push((path.to_path_buf(), 0, 0));
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        if metadata.is_dir() {
            for entry in std::fs::read_dir(path)? {
                let entry = entry?;
                let path = entry.path();
                #[cfg(windows)]
                let metadata = refresh_source_entry_metadata(&entry)
                    .map(Ok)
                    .unwrap_or_else(|| refresh_source_metadata(&path));
                #[cfg(not(windows))]
                let metadata = refresh_source_metadata(&path);
                collect(&path, metadata, files)?;
            }
        } else if metadata.is_file() {
            files.push((
                path.to_path_buf(),
                metadata.len(),
                metadata
                    .modified()?
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos(),
            ));
        }
        Ok(())
    }
    use sha2::{Digest, Sha256};
    // Windows directory enumeration supplies metadata without per-file syscalls.
    // Keep it only for this snapshot and only for names requested by the caller.
    #[cfg(windows)]
    let metadata_by_path = {
        let mut parents: HashMap<&Path, HashMap<&std::ffi::OsStr, &Path>> = HashMap::new();
        for path in paths {
            if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
                parents.entry(parent).or_default().insert(name, path);
            }
        }
        let mut metadata = HashMap::new();
        for (parent, mut names) in parents {
            // A singleton does not justify scanning unrelated directory entries.
            if names.len() < 2 {
                continue;
            }
            let Ok(entries) = std::fs::read_dir(parent) else {
                continue;
            };
            for entry in entries.flatten() {
                if let Some(path) = names.remove(entry.file_name().as_os_str()) {
                    if let Some(value) = refresh_source_entry_metadata(&entry) {
                        metadata.insert(path, value);
                    }
                    if names.is_empty() {
                        break;
                    }
                }
            }
        }
        metadata
    };
    let mut files = Vec::new();
    for path in paths {
        #[cfg(windows)]
        let metadata = metadata_by_path
            .get(path.as_path())
            .cloned()
            .map(Ok)
            .unwrap_or_else(|| refresh_source_metadata(path));
        #[cfg(not(windows))]
        let metadata = refresh_source_metadata(path);
        collect(path, metadata, &mut files)
            .map_err(|error| format!("index source snapshot {}: {error}", path.display()))?;
    }
    files.sort();
    let mut digest = Sha256::new();
    for (path, size, mtime) in files {
        digest.update(path.to_string_lossy().as_bytes());
        digest.update([0]);
        digest.update(size.to_le_bytes());
        digest.update(mtime.to_le_bytes());
    }
    Ok(format!("source:{:x}", digest.finalize()))
}

/// Legacy caches lack a canonical revision. Hash their indexed fields and
/// full SPEC payloads without admitting transport metadata rewrites as input.
pub(crate) fn legacy_issue_source_snapshot(cache_root: &Path) -> io::Result<String> {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    if let Some(source) =
        crate::issue_cache::issue_cache_source_fingerprint(cache_root).map_err(io::Error::other)?
    {
        digest.update(source.fingerprint.as_bytes());
    }
    let mut paths = Vec::new();
    for entry in std::fs::read_dir(cache_root)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir()
            || entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse::<u64>().ok())
                .is_none()
        {
            continue;
        }
        let body = entry.path().join("body.md");
        if body.is_file() {
            paths.push(body);
        }
        let sections = entry.path().join("sections");
        if sections.is_dir() {
            for section in std::fs::read_dir(sections)? {
                let section = section?;
                if section.file_type()?.is_file()
                    && section.path().extension() == Some(OsStr::new("md"))
                {
                    paths.push(section.path());
                }
            }
        }
    }
    paths.sort();
    for path in paths {
        digest.update(
            path.strip_prefix(cache_root)
                .unwrap_or(&path)
                .to_string_lossy()
                .as_bytes(),
        );
        digest.update([0]);
        let mut file = std::fs::File::open(&path)?;
        digest.update(file.metadata()?.len().to_le_bytes());
        io::copy(&mut file, &mut digest)?;
    }
    Ok(format!("source:{:x}", digest.finalize()))
}

#[cfg(test)]
#[derive(Default)]
struct RefreshSourceReads {
    broker_inspections: usize,
    fingerprints: HashMap<Vec<PathBuf>, usize>,
    path_metadata_probes: HashMap<PathBuf, usize>,
}

#[cfg(test)]
thread_local! {
    static REFRESH_SOURCE_READS: std::cell::RefCell<RefreshSourceReads> = Default::default();
}

/// Read the broker and each distinct repo source set once within a poll. A new
/// instance on every poll keeps discovery and the broker quiet window unchanged.
struct SourceRefreshPoll<'a> {
    broker: &'a RefreshBroker,
    previous: gwt_core::index::broker::RefreshBrokerSnapshot,
    repo_fingerprints: HashMap<Vec<PathBuf>, String>,
}

impl<'a> SourceRefreshPoll<'a> {
    fn new(broker: &'a RefreshBroker) -> Result<Self, String> {
        #[cfg(test)]
        REFRESH_SOURCE_READS.with(|reads| reads.borrow_mut().broker_inspections += 1);
        Ok(Self {
            broker,
            previous: broker.inspect().map_err(|error| error.to_string())?,
            repo_fingerprints: HashMap::new(),
        })
    }

    fn submit_repo_sources(
        &mut self,
        root: &Path,
        repo_hash: &RepoHash,
        look: SourceLook,
    ) -> Result<(), String> {
        let root = dunce::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        for scope in REFRESH_REPO_SCOPES {
            let target = RefreshTarget::base(repo_hash.as_str(), [scope]);
            if !self.is_looked_at(&target, look) {
                continue;
            }
            let snapshot =
                self.repo_snapshot(scope, repo_scope_source_paths(scope, &root, repo_hash))?;
            self.submit(target, snapshot)?;
        }
        Ok(())
    }

    fn is_looked_at(&self, target: &RefreshTarget, look: SourceLook) -> bool {
        look == SourceLook::All
            || self
                .previous
                .target(target)
                .is_some_and(|old| old.quiet_deadline_millis().is_some())
    }

    fn repo_snapshot(
        &mut self,
        scope: RefreshScope,
        paths: Vec<PathBuf>,
    ) -> Result<String, String> {
        match self.repo_fingerprints.get(&paths) {
            Some(snapshot) => Ok(snapshot.clone()),
            None => {
                let snapshot = if matches!(scope, RefreshScope::Issues | RefreshScope::Specs)
                    && paths.len() == 1
                    && paths[0].is_dir()
                {
                    legacy_issue_source_snapshot(&paths[0]).map_err(|error| {
                        format!(
                            "legacy index source snapshot {}: {error}",
                            paths[0].display()
                        )
                    })?
                } else {
                    refresh_source_snapshot(&paths)?
                };
                self.repo_fingerprints.insert(paths, snapshot.clone());
                Ok(snapshot)
            }
        }
    }

    fn submit(&self, target: RefreshTarget, snapshot: String) -> Result<(), String> {
        if self
            .previous
            .target(&target)
            .is_some_and(|old| old.desired_snapshot() == snapshot)
        {
            return Ok(());
        }
        let desired_epoch = unix_millis_now().max(
            self.previous
                .target(&target)
                .map_or(0, |old| old.desired_epoch().saturating_add(1)),
        );
        // The poll view is observational. submit rereads the current record
        // under its target lock and never replaces a newer producer's epoch.
        self.broker
            .submit(RefreshIntent {
                protocol_version: REFRESH_INTENT_PROTOCOL_VERSION,
                target,
                desired_epoch,
                desired_snapshot: snapshot,
                priority: JobPriority::Background,
                reason: RefreshReason::DirtyEvent,
                resource_class: RefreshResourceClass::Embedding,
            })
            .map_err(|error| error.to_string())?;
        Ok(())
    }
}

fn submit_repo_source_refreshes(
    broker: &RefreshBroker,
    root: &Path,
    repo_hash: &RepoHash,
) -> Result<(), String> {
    SourceRefreshPoll::new(broker)?.submit_repo_sources(root, repo_hash, SourceLook::All)
}

fn submit_repo_scope_refresh(
    broker: &RefreshBroker,
    root: &Path,
    repo_hash: &RepoHash,
    scope: RefreshScope,
) -> Result<(), String> {
    let root = dunce::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mut poll = SourceRefreshPoll::new(broker)?;
    let snapshot = poll.repo_snapshot(scope, repo_scope_source_paths(scope, &root, repo_hash))?;
    poll.submit(RefreshTarget::base(repo_hash.as_str(), [scope]), snapshot)
}

/// Queue the saved Reports sources immediately; the GUI broker drain does model work.
pub fn queue_reports_index_refresh(repo_path: &Path) -> Result<(), String> {
    let Some(repo_hash) = detect_repo_hash(repo_path) else {
        return Ok(());
    };
    let broker = RefreshBroker::open_default().map_err(|error| error.to_string())?;
    submit_repo_scope_refresh(&broker, repo_path, &repo_hash, RefreshScope::Reports)
}

/// Which index sources one look covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceLook {
    /// The sources of every registered project.
    All,
    /// Only those whose index waits for them to stay quiet. They have to be
    /// looked at again before it is built.
    Settling,
}

/// Observe repo-shared sources without starting a model or runner. Called by
/// the existing GUI drain; unchanged sources never reset the broker quiet window.
pub fn poll_registered_project_index_sources(
    broker: &RefreshBroker,
    look: SourceLook,
) -> Result<(), String> {
    if automatic_background_index_disabled() || test_fixture_status_path().is_some() {
        return Ok(());
    }
    let projects = refresh_project_registry()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    if projects.is_empty() {
        return Ok(());
    }
    let mut poll = SourceRefreshPoll::new(broker)?;
    for project in projects.values() {
        if let Some(repo_hash) = detect_repo_hash(&project.project_root) {
            poll.submit_repo_sources(&project.project_root, &repo_hash, look)?;
        }
        for root in &project.worktree_roots {
            if let Some(repo_hash) = detect_repo_hash(root) {
                let worktree_hash =
                    compute_worktree_hash(root).map_err(|error| error.to_string())?;
                let target = RefreshTarget::overlay(
                    repo_hash.as_str(),
                    worktree_hash.as_str(),
                    REFRESH_FILE_SCOPES,
                );
                if !poll.is_looked_at(&target, look) {
                    continue;
                }
                // File scopes share one overlay target and the existing path
                // policy. Git supplies tracked/unignored files without walking
                // build outputs; metadata observes edits as well as branch moves.
                let listed = |selection: &[&str]| -> Result<Vec<PathBuf>, String> {
                    let args = [&["ls-files", "--exclude-standard", "-z"], selection].concat();
                    let output = run_project_index_git_probe(root, &args)
                        .map_err(|error| error.to_string())?;
                    if !output.success() {
                        return Err("index source file inventory failed".to_string());
                    }
                    Ok(output
                        .stdout
                        .split('\0')
                        .filter(|name| !name.is_empty())
                        .map(|name| root.join(name))
                        .collect())
                };
                let policy = gwt_core::index::path_policy::default_index_path_policy();
                let files =
                    policy.filter_builtin_denied_paths(root, listed(&["--cached", "--others"])?);
                let files = policy.apply_ignore_files(root, files, || {
                    listed(&["--others", "--ignored", "--directory"])
                })?;
                let snapshot = refresh_source_snapshot(&files)?;
                poll.submit(target, snapshot)?;
            }
        }
    }
    Ok(())
}

fn unix_millis_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

/// Canonical repo base intent for startup admission (Flow A). The desired
/// snapshot pins the locally available canonical root tree without a fetch;
/// the epoch is wall-clock so a newer startup supersedes an older one.
fn startup_base_refresh_intent(repo_root: &Path, repo_hash: &RepoHash) -> Option<RefreshIntent> {
    let desired_epoch = unix_millis_now();
    let desired_snapshot = match gwt_git::refs::resolve_canonical_root_tree(repo_root) {
        // Git hashes the empty tree identically for every repository using
        // the same object format (SHA-1 or SHA-256).
        Ok(Some(tree))
            if matches!(
                tree.root_tree_oid.as_str(),
                "4b825dc642cb6eb9a060e54bf8d69288fbee4904"
                    | "6ef19b41225c5369f1c104d45d8d85efa9b057b53b14b4b9b939dd74decc5321"
            ) =>
        {
            return None
        }
        Ok(Some(tree)) => format!("tree:{}", tree.root_tree_oid),
        Ok(None) => return None,
        Err(error) => {
            tracing::warn!(
                target: "gwt::index",
                project_root = %repo_root.display(),
                error = %error,
                "canonical root tree unavailable for startup refresh intent"
            );
            format!("epoch:{desired_epoch}")
        }
    };
    Some(RefreshIntent {
        protocol_version: REFRESH_INTENT_PROTOCOL_VERSION,
        target: RefreshTarget::base(repo_hash.as_str(), REFRESH_FILE_SCOPES),
        desired_epoch,
        desired_snapshot,
        priority: JobPriority::Background,
        reason: RefreshReason::Startup,
        resource_class: RefreshResourceClass::Embedding,
    })
}

/// Injectable startup admission (SPEC #1939 FR-416). Registers the project
/// root for the broker drain and submits one canonical base intent. Main plus
/// N linked worktrees of one repository coalesce onto the same target; a
/// replay only refreshes the desired epoch. The spawner is accepted for
/// signature parity with the claim executor and is never invoked here:
/// registration must not spawn a runner.
pub fn bootstrap_project_index_for_path_with_broker<S: RunnerSpawner + ?Sized>(
    project_root: &Path,
    index_root: &Path,
    broker: &RefreshBroker,
    _spawner: &S,
) -> Result<(), String> {
    if test_fixture_status_path().is_some() {
        tracing::info!(
            target: "gwt::index",
            project_root = %project_root.display(),
            "GWT_INDEX_TEST_FIXTURE applied: skipping project index bootstrap registration"
        );
        return Ok(());
    }
    let bootstrap_started = Instant::now();
    let Some(context) = project_index_git_context(project_root) else {
        return Ok(());
    };
    let repo_root = context.repo_root;
    let refresh_project_root =
        default_project_index_worktree_root(project_root).unwrap_or_else(|| repo_root.clone());
    let Some(repo_hash) = detect_repo_hash(&repo_root) else {
        return Ok(());
    };
    register_refresh_project(repo_hash.as_str(), &refresh_project_root, index_root);
    let Some(intent) = startup_base_refresh_intent(&repo_root, &repo_hash) else {
        return submit_repo_source_refreshes(broker, &refresh_project_root, &repo_hash);
    };
    let existing = broker.inspect().map_err(|error| error.to_string())?;
    let snapshot = match existing.target(&intent.target) {
        Some(old) if old.desired_snapshot() == intent.desired_snapshot => old.clone(),
        _ => broker
            .submit(intent)
            .map_err(|err| format!("submit project index refresh intent: {err}"))?,
    };
    submit_repo_source_refreshes(broker, &refresh_project_root, &repo_hash)?;
    tracing::info!(
        target: "gwt::index",
        project_root = %repo_root.display(),
        repo_hash = repo_hash.as_str(),
        state = ?snapshot.state(),
        desired_epoch = snapshot.desired_epoch(),
        quiet_deadline_millis = snapshot.quiet_deadline_millis(),
        elapsed_ms = bootstrap_started.elapsed().as_millis() as u64,
        "project index base refresh intent registered"
    );
    Ok(())
}

fn registered_refresh_repositories() -> std::collections::HashSet<String> {
    refresh_project_registry()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .keys()
        .cloned()
        .collect()
}

/// Whether a registered project's index waits for its sources to stay quiet.
/// An unreadable broker counts as waiting, so the sources are looked at soon.
pub fn registered_project_index_is_settling(broker: &RefreshBroker) -> bool {
    let registered = registered_refresh_repositories();
    broker
        .is_settling_where(|target| registered.contains(target.repo_hash()))
        .unwrap_or(true)
}

/// Claim the next runnable target whose repository this process registered.
pub fn claim_registered_project_index_refresh(
    broker: &RefreshBroker,
) -> Result<Option<RefreshClaim>, String> {
    let registered = registered_refresh_repositories();
    broker
        .claim_next_where(|target| registered.contains(target.repo_hash()))
        .map_err(|err| format!("claim project index refresh: {err}"))
}

/// The project a claim is for.
pub fn claimed_refresh_project_root(claim: &RefreshClaim) -> Option<PathBuf> {
    registered_refresh_project(claim.target().repo_hash()).map(|project| project.project_root)
}

/// Execute one claimed refresh for a registered project. Returns the project
/// root so the caller can re-project status for it.
pub fn execute_claimed_project_index_refresh(claim: RefreshClaim) -> Result<PathBuf, String> {
    let Some(project) = registered_refresh_project(claim.target().repo_hash()) else {
        let message = format!(
            "no registered project root for repo {}",
            claim.target().repo_hash()
        );
        let _ = claim.fail(message.clone());
        return Err(message);
    };
    let broker = claim.broker().map_err(|error| error.to_string())?;
    execute_claimed_refresh(claim, |intent| {
        gwt_core::runtime::ensure_project_index_runtime().map_err(|error| {
            format!(
                "project index runtime ensure failed: {}",
                gwt_core::runtime::project_index_runtime_error_text(&error)
            )
        })?;
        execute_claimed_refresh_inner(intent, &broker, &project.project_root, &project.index_root)
    })
    .map(|()| project.project_root)
}

/// Broker-owned maintenance for one claimed target (SPEC #1939 Flow A). Only
/// the claim owner reconciles legacy / orphan index state, checks the Issue
/// source cache, and runs model work; all builds go through the host-wide
/// coordinator at the claim priority. The spawner is accepted for signature
/// parity and never invoked: there is no direct issue runner escape hatch.
pub fn execute_claimed_project_index_refresh_with<S: RunnerSpawner + ?Sized>(
    claim: RefreshClaim,
    project_root: &Path,
    index_root: &Path,
    _spawner: &S,
) -> Result<(), String> {
    let broker = claim.broker().map_err(|error| error.to_string())?;
    execute_claimed_refresh(claim, |intent| {
        execute_claimed_refresh_inner(intent, &broker, project_root, index_root)
    })
}

fn execute_claimed_refresh(
    claim: RefreshClaim,
    maintenance: impl FnOnce(&RefreshIntent) -> Result<(), String>,
) -> Result<(), String> {
    let started = Instant::now();
    let intent = claim.intent().clone();
    let result = {
        let _deadline = (intent.priority == JobPriority::Background).then(|| {
            gwt_core::operation_deadline::ScopedOperationDeadline::enter(
                gwt_core::operation_deadline::now() + DEFAULT_REFRESH_CLAIM_TIMEOUT,
            )
        });
        maintenance(&intent).and_then(|()| {
            gwt_core::operation_deadline::ensure_remaining("project index refresh completion")
                .map(|_| ())
                .map_err(|error| error.to_string())
        })
    };
    match result {
        Ok(()) => {
            tracing::info!(
                target: "gwt::index",
                repo_hash = intent.target.repo_hash(),
                kind = ?intent.target.kind(),
                desired_epoch = intent.desired_epoch,
                elapsed_ms = started.elapsed().as_millis() as u64,
                "project index refresh claim completed"
            );
            claim
                .complete()
                .map_err(|err| format!("complete project index refresh claim: {err}"))
        }
        Err(error)
            if error == REFRESH_QUANTUM_EXHAUSTED || error == REFRESH_WAITED_FOR_ANOTHER_BUILD =>
        {
            tracing::info!(
                target: "gwt::index",
                repo_hash = intent.target.repo_hash(),
                kind = ?intent.target.kind(),
                desired_epoch = intent.desired_epoch,
                elapsed_ms = started.elapsed().as_millis() as u64,
                reason = %error,
                "project index refresh stays pending for continuation"
            );
            claim
                .defer()
                .map_err(|err| format!("defer project index refresh claim: {err}"))
        }
        Err(error) => {
            tracing::warn!(
                target: "gwt::index",
                repo_hash = intent.target.repo_hash(),
                kind = ?intent.target.kind(),
                error = %error,
                elapsed_ms = started.elapsed().as_millis() as u64,
                "project index refresh claim failed"
            );
            let _ = claim.fail(error.clone());
            Err(error)
        }
    }
}

fn reconcile_claimed_refresh_worktrees(
    repo_root: &Path,
    index_root: &Path,
    repo_hash: &RepoHash,
) -> Result<Vec<PathBuf>, String> {
    // A failed inventory cannot authorize orphan deletion.
    let active_worktrees = list_git_worktree_paths(repo_root)?;
    reconcile_repo(&ReconcileOptions {
        index_root: index_root.to_path_buf(),
        repo_hash: repo_hash.clone(),
        active_worktree_paths: active_worktrees.clone(),
        legacy_worktree_dirs: active_worktrees.clone(),
    })
    .map_err(|err| err.to_string())?;
    Ok(active_worktrees)
}

fn execute_claimed_refresh_inner(
    intent: &RefreshIntent,
    broker: &RefreshBroker,
    project_root: &Path,
    index_root: &Path,
) -> Result<(), String> {
    let Some(context) = project_index_git_context(project_root) else {
        return Err(format!(
            "no git worktree detected for claimed refresh at {}",
            project_root.display()
        ));
    };
    let repo_root = context.repo_root;
    let refresh_project_root =
        default_project_index_worktree_root(project_root).unwrap_or_else(|| repo_root.clone());
    let repo_hash = detect_repo_hash(&repo_root)
        .ok_or_else(|| "no origin remote configured for claimed refresh".to_string())?;
    if repo_hash.as_str() != intent.target.repo_hash() {
        return Err(format!(
            "claimed target repo {} does not match project repo {}",
            intent.target.repo_hash(),
            repo_hash.as_str()
        ));
    }

    let active_worktrees = reconcile_claimed_refresh_worktrees(&repo_root, index_root, &repo_hash)?;

    // Repo sources have independent targets so a large/failing corpus cannot
    // consume another scope's finite refresh quantum.
    if let Some(scope) = intent
        .target
        .scopes()
        .iter()
        .find(|scope| REFRESH_REPO_SCOPES.contains(scope))
    {
        if *scope != RefreshScope::Issues {
            let rebuild_scope = match scope {
                RefreshScope::Specs => IndexRebuildScope::Specs,
                RefreshScope::Memory => IndexRebuildScope::Memory,
                RefreshScope::Discussions => IndexRebuildScope::Discussions,
                RefreshScope::Board => IndexRebuildScope::Board,
                RefreshScope::Works => IndexRebuildScope::Works,
                RefreshScope::Reports => IndexRebuildScope::Reports,
                _ => unreachable!(),
            };
            return rebuild_index_target(
                &refresh_project_root,
                rebuild_scope,
                None,
                intent.priority,
            );
        }
    }
    let priority = intent.priority;
    let file_scopes = file_rebuild_scopes(intent.target.scopes());
    if file_scopes.is_empty() {
        // Issue #4086 AC-3: an Issues-only intent is fully served here.
        return refresh_issue_index(&refresh_project_root, index_root, &repo_hash, priority);
    }
    // The Issues get a turn of their own: asking GitHub for them, or an index
    // of them that cannot be built, must not use up or fail this one.
    if let Err(error) =
        queue_due_issue_refresh(broker, &refresh_project_root, index_root, &repo_hash)
    {
        tracing::warn!(
            target: "gwt::index",
            project_root = %refresh_project_root.display(),
            error = %error,
            "could not queue the Issue index refresh"
        );
    }
    let build_root = match intent.target.kind() {
        RefreshTargetKind::Base => refresh_project_root,
        RefreshTargetKind::Overlay => {
            let wanted = intent.target.worktree_hash().unwrap_or_default();
            let active = active_worktrees.into_iter().find(|path| {
                compute_worktree_hash(path)
                    .map(|hash| hash.as_str() == wanted)
                    .unwrap_or(false)
            });
            let Some(active) = active else {
                tracing::info!(
                    target: "gwt::index",
                    worktree_hash = wanted,
                    "nothing to index: the worktree is gone"
                );
                return Ok(());
            };
            active
        }
    };
    let build_hash = compute_worktree_hash(&build_root)
        .map_err(|err| format!("compute worktree hash: {err}"))?
        .to_string();
    for rebuild_scope in file_scopes {
        rebuild_index_target(&build_root, rebuild_scope, Some(&build_hash), priority)?;
    }
    Ok(())
}

/// Queue a refresh of the Issues when their copy of GitHub is old or their
/// index does not follow it. One that already waits keeps its place: asking
/// again would start its quiet period, or its rest after a failure, over.
fn queue_due_issue_refresh(
    broker: &RefreshBroker,
    project_root: &Path,
    index_root: &Path,
    repo_hash: &RepoHash,
) -> Result<(), String> {
    let target = RefreshTarget::base(repo_hash.as_str(), [RefreshScope::Issues]);
    let waits = broker
        .inspect()
        .map_err(|error| error.to_string())?
        .target(&target)
        .is_some_and(|issues| issues.state() != gwt_core::index::broker::RefreshTargetState::Ready);
    if waits {
        return Ok(());
    }
    let cache_root = crate::issue_cache::issue_cache_root_for_repo_hash(repo_hash);
    let asks_github = crate::issue_cache::issue_cache_root_for_repo_path(project_root).is_some()
        && crate::issue_cache::issue_cache_refresh_is_stale(
            &cache_root,
            crate::issue_cache::ISSUE_CACHE_TTL,
        );
    if asks_github || issue_index_needs_rebuild_for_cache(index_root, repo_hash, &cache_root)? {
        // The same snapshot as the source poll names, so that the poll does
        // not take this for an older input and queue it once more.
        let root = dunce::canonicalize(project_root).unwrap_or_else(|_| project_root.to_path_buf());
        let paths = repo_scope_source_paths(RefreshScope::Issues, &root, repo_hash);
        let snapshot =
            SourceRefreshPoll::new(broker)?.repo_snapshot(RefreshScope::Issues, paths)?;
        submit_issue_refresh(broker, repo_hash.as_str(), snapshot)?;
    }
    Ok(())
}

/// Bring the Issue cache up to date when it is old, and its index after it.
fn refresh_issue_index(
    project_root: &Path,
    index_root: &Path,
    repo_hash: &RepoHash,
    priority: JobPriority,
) -> Result<(), String> {
    let cache_root = crate::issue_cache::issue_cache_root_for_repo_hash(repo_hash);
    match crate::issue_cache::sync_issue_cache_from_remote_if_stale(
        project_root,
        &cache_root,
        crate::issue_cache::ISSUE_CACHE_TTL,
    ) {
        Ok(refreshed) => {
            tracing::info!(
                target: "gwt::index",
                project_root = %project_root.display(),
                cache_refreshed = refreshed,
                "project index issue cache refresh checked"
            );
        }
        Err(error) => {
            tracing::warn!(
                target: "gwt::index",
                project_root = %project_root.display(),
                error = %error,
                "project index issue cache refresh failed; continuing with local cache/index"
            );
        }
    }
    if issue_index_needs_rebuild_for_cache(index_root, repo_hash, &cache_root)? {
        rebuild_index_target(project_root, IndexRebuildScope::Issues, None, priority)?;
    }
    Ok(())
}

/// One v2 action publishes both file scopes atomically; never start a second
/// cold runner for the same view. Non-file scopes are handled separately.
fn file_rebuild_scopes(scopes: &[RefreshScope]) -> Vec<IndexRebuildScope> {
    scopes
        .iter()
        .find_map(|scope| match scope {
            RefreshScope::Files => Some(IndexRebuildScope::Files),
            RefreshScope::FilesDocs => Some(IndexRebuildScope::FilesDocs),
            _ => None,
        })
        .into_iter()
        .collect()
}

/// Issue #4086 AC-3: register an Issue-index refresh intent instead of
/// rebuilding in-process. The host drains it after the broker quiet period
/// (`DEFAULT_REFRESH_QUIET_PERIOD`), so a burst of gwtd calls coalesces into
/// one background build that also defers to any pending search or manual
/// rebuild on the model lane (verification runs on its own lane, #4285).
pub fn submit_issue_index_refresh(
    broker: &RefreshBroker,
    repo_hash: &str,
) -> Result<gwt_core::index::broker::RefreshTargetSnapshot, String> {
    submit_issue_refresh(broker, repo_hash, format!("epoch:{}", unix_millis_now()))
}

fn submit_issue_refresh(
    broker: &RefreshBroker,
    repo_hash: &str,
    desired_snapshot: String,
) -> Result<gwt_core::index::broker::RefreshTargetSnapshot, String> {
    broker
        .submit(RefreshIntent {
            protocol_version: REFRESH_INTENT_PROTOCOL_VERSION,
            target: RefreshTarget::base(repo_hash, [RefreshScope::Issues]),
            desired_epoch: unix_millis_now(),
            desired_snapshot,
            priority: JobPriority::Background,
            reason: RefreshReason::DirtyEvent,
            resource_class: RefreshResourceClass::Embedding,
        })
        .map_err(|err| format!("submit issue index refresh intent: {err}"))
}

/// gwtd entrypoint for [`submit_issue_index_refresh`]: resolves the repo hash
/// of `repo_path` and the default broker. Repositories without an origin
/// remote have no index and are skipped.
pub fn queue_issue_index_refresh(repo_path: &Path) -> Result<(), String> {
    let Some(repo_hash) = detect_repo_hash(repo_path) else {
        return Ok(());
    };
    let broker = RefreshBroker::open_default()
        .map_err(|err| format!("open project index refresh broker: {err}"))?;
    submit_issue_index_refresh(&broker, repo_hash.as_str()).map(|_| ())
}

fn run_project_index_git_probe(
    current_dir: &Path,
    git_args: &[&str],
) -> io::Result<gwt_core::process_console::SpawnOutput> {
    gwt_core::operation_deadline::ensure_remaining("project index git probe")?;

    #[cfg(test)]
    let (program, args) = if gwt_core::env::var_os("GWT_INDEX_TEST_GIT_SPAWN_FAILURE").as_deref()
        == Some(OsStr::new("1"))
    {
        (
            OsString::from("gwt-definitely-missing-git-fixture"),
            Vec::new(),
        )
    } else if gwt_core::env::var_os("GWT_INDEX_TEST_GIT_HANG").as_deref() == Some(OsStr::new("1")) {
        if let Some(delay_ms) = gwt_core::env::var("GWT_INDEX_TEST_GIT_PRESPAWN_MS")
            .ok()
            .and_then(|raw| raw.parse::<u64>().ok())
        {
            std::thread::sleep(Duration::from_millis(delay_ms));
        }
        #[cfg(windows)]
        let command = (
            OsString::from("powershell.exe"),
            vec![
                OsString::from("-NoProfile"),
                OsString::from("-Command"),
                OsString::from("Start-Sleep -Seconds 600"),
            ],
        );
        #[cfg(not(windows))]
        let command = (
            OsString::from("sh"),
            vec![OsString::from("-c"), OsString::from("exec sleep 600")],
        );
        command
    } else {
        (
            OsString::from("git"),
            git_args.iter().map(OsString::from).collect::<Vec<_>>(),
        )
    };
    #[cfg(not(test))]
    let (program, args) = (
        OsString::from("git"),
        git_args.iter().map(OsString::from).collect::<Vec<_>>(),
    );

    gwt_core::process_console::spawn_logged_blocking(
        &gwt_core::process_console::ProcessConsoleHub::new(),
        gwt_core::process_console::ProcessKind::Git,
        program,
        &args,
        gwt_core::process_console::SpawnOptions::new(format!("git {}", git_args.join(" ")))
            .current_dir(current_dir)
            .forward_output(false),
    )
}

fn resolve_current_git_worktree_root(path: &Path) -> Option<PathBuf> {
    if !path.exists() {
        return None;
    }
    let output = gwt_core::process::hidden_command("git")
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(path)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let root = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if root.is_empty() {
        return None;
    }
    Some(canonicalize_path(PathBuf::from(root)))
}

fn resolve_current_git_worktree_root_result(path: &Path) -> io::Result<Option<PathBuf>> {
    if !path.exists() {
        return Ok(None);
    }
    let output = run_project_index_git_probe(path, &["rev-parse", "--show-toplevel"])?;
    if !output.success() {
        return Ok(None);
    }
    let root = output.stdout.trim();
    if root.is_empty() {
        return Ok(None);
    }
    Ok(Some(normalize_git_root(PathBuf::from(root))))
}

fn resolve_main_git_worktree_root_result(path: &Path) -> io::Result<Option<PathBuf>> {
    let output = run_project_index_git_probe(
        path,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    if !output.success() {
        return Ok(first_child_bare_repository(path).map(normalize_git_root));
    }
    let common_dir = PathBuf::from(output.stdout.trim());
    if common_dir.as_os_str().is_empty() {
        return Ok(None);
    }
    let repo_root = if common_dir.file_name().and_then(OsStr::to_str) == Some(".git") {
        let Some(parent) = common_dir.parent() else {
            return Ok(None);
        };
        parent.to_path_buf()
    } else {
        common_dir
    };
    Ok(Some(normalize_git_root(repo_root)))
}

fn first_child_bare_repository(repo_path: &Path) -> Option<PathBuf> {
    std::fs::read_dir(repo_path)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .filter(|path| {
            path.join("HEAD").exists()
                && path.join("objects").exists()
                && path.join("refs").exists()
        })
        .min()
}

fn first_active_worktree_path(repo_root: &Path) -> Option<PathBuf> {
    list_worktree_probe_inputs(repo_root)
        .ok()?
        .into_iter()
        .next()
        .map(|input| input.path)
}

fn first_active_worktree_path_result(repo_root: &Path) -> io::Result<Option<PathBuf>> {
    Ok(list_worktree_probe_inputs_result(repo_root)?
        .into_iter()
        .next()
        .map(|input| input.path))
}

fn process_cwd_worktree_root_for_repo_result(repo_root: &Path) -> io::Result<Option<PathBuf>> {
    let cwd = std::env::current_dir()?;
    let Some(cwd_worktree) = resolve_current_git_worktree_root_result(&cwd)? else {
        return Ok(None);
    };
    let Some(cwd_repo_root) = resolve_main_git_worktree_root_result(&cwd_worktree)? else {
        return Ok(None);
    };
    if canonicalize_path(cwd_repo_root) == canonicalize_path(repo_root.to_path_buf()) {
        Ok(Some(cwd_worktree))
    } else {
        Ok(None)
    }
}

fn process_cwd_worktree_root_for_repo(repo_root: &Path) -> Option<PathBuf> {
    let cwd = std::env::current_dir().ok()?;
    let cwd_worktree = resolve_current_git_worktree_root(&cwd)?;
    let cwd_repo_root = gwt_git::worktree::main_worktree_root(&cwd_worktree)
        .ok()
        .map(canonicalize_path)?;
    if canonicalize_path(cwd_repo_root) == canonicalize_path(repo_root.to_path_buf()) {
        Some(cwd_worktree)
    } else {
        None
    }
}

fn list_git_worktree_paths(project_root: &Path) -> Result<Vec<PathBuf>, String> {
    let mut worktrees: Vec<PathBuf> = active_git_worktrees(
        list_git_worktree_inventory(project_root).map_err(|error| error.to_string())?,
    )
    .map(|entry| entry.path)
    .collect();

    if worktrees.is_empty() {
        worktrees.push(canonicalize_path(project_root.to_path_buf()));
    }
    Ok(worktrees)
}

fn canonicalize_path(path: PathBuf) -> PathBuf {
    dunce::canonicalize(&path).unwrap_or(path)
}

fn normalize_git_root(path: PathBuf) -> PathBuf {
    gwt_core::paths::normalize_windows_child_process_path(&canonicalize_path(path))
}

pub(crate) fn project_index_python_path() -> PathBuf {
    gwt_core::runtime::project_index_python_path()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_refresh_maintenance_has_one_finite_deadline() {
        struct FixedBrokerClock;
        impl gwt_core::index::broker::RefreshBrokerClock for FixedBrokerClock {
            fn now_millis(&self) -> u64 {
                10_000
            }
        }
        let temp = tempfile::tempdir().expect("tempdir");
        let broker = RefreshBroker::open_with_clock(
            temp.path(),
            Duration::ZERO,
            std::sync::Arc::new(FixedBrokerClock),
        )
        .expect("broker");
        let target = RefreshTarget::base("budget-repo", [RefreshScope::Issues]);
        broker
            .submit(RefreshIntent {
                protocol_version: REFRESH_INTENT_PROTOCOL_VERSION,
                target: target.clone(),
                desired_epoch: 7,
                desired_snapshot: "snapshot-7".to_string(),
                priority: JobPriority::Background,
                reason: RefreshReason::Startup,
                resource_class: RefreshResourceClass::Embedding,
            })
            .expect("submit");
        let claim = broker.claim_next().expect("claim").expect("claimable");
        let started = Instant::now();
        let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(started);
        execute_claimed_refresh(claim, |_| Err(REFRESH_QUANTUM_EXHAUSTED.to_string()))
            .expect("checkpointed maintenance defers without failure");
        let snapshot = broker.inspect().expect("snapshot");
        let pending = snapshot.target(&target).expect("target");
        assert_eq!(pending.completed_epoch(), None);
        assert_eq!(pending.last_error(), None);
        assert_eq!(
            pending.state(),
            gwt_core::index::broker::RefreshTargetState::Quiet
        );
        assert_eq!(pending.quiet_deadline_millis(), Some(10_000));
        let claim = broker
            .claim_next()
            .expect("claim")
            .expect("checkpointed input remains resumable");
        execute_claimed_refresh(claim, |_| {
            assert_eq!(
                gwt_core::operation_deadline::current(),
                Some(started + Duration::from_secs(60)),
                "runtime provision and every nested runner share this deadline",
            );
            Ok(())
        })
        .expect("maintenance");
        assert!(gwt_core::operation_deadline::current().is_none());
        assert_eq!(
            broker
                .inspect()
                .expect("snapshot")
                .target(&target)
                .expect("target")
                .completed_epoch(),
            Some(7)
        );
    }

    /// semantic-search-infrastructure FR-456.
    #[test]
    fn background_refresh_behind_another_build_stays_pending_without_an_error() {
        let temp = tempfile::tempdir().expect("tempdir");
        let coordinator = IndexCoordinator::open(temp.path().join("coordinator")).expect("open");
        let JobAdmission::Owner(other) = coordinator
            .request_job(
                &TargetKey::repo_shared("repo", "issues"),
                JobPriority::Background,
                Duration::from_secs(5),
            )
            .expect("request")
        else {
            panic!("the first request owns its job");
        };
        let other_build = other
            .acquire_heavy_with_ttl(Duration::from_secs(5), INDEX_HEAVY_LEASE_TTL)
            .expect("lease");

        for scope in [RefreshScope::Works, RefreshScope::Issues] {
            // Each on its own, so that none rests after the other.
            let broker =
                RefreshBroker::open(temp.path().join(scope.as_str()), Duration::ZERO).unwrap();
            let target = RefreshTarget::base("repo", [scope]);
            broker
                .submit(RefreshIntent {
                    protocol_version: REFRESH_INTENT_PROTOCOL_VERSION,
                    target: target.clone(),
                    desired_epoch: 7,
                    desired_snapshot: "snapshot-7".to_string(),
                    priority: JobPriority::Background,
                    reason: RefreshReason::DirtyEvent,
                    resource_class: RefreshResourceClass::Embedding,
                })
                .unwrap();
            let claim = broker.claim_next().unwrap().expect("claimable");
            execute_claimed_refresh(claim, |intent| {
                // The quantum ends while it waits: for the lease of the other
                // build, or for the other build of the same index.
                let _quantum = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
                    // test-hygiene: allow-wall-clock-deadline The other build never ends, so the wait ends only here, and admission needs far less than this.
                    Instant::now() + Duration::from_millis(1500),
                );
                run_coordinated_index_job_with_coordinator(
                    &coordinator,
                    "repo",
                    scope.as_str(),
                    None,
                    intent.priority,
                    None,
                    || -> Result<BuildStep<()>, String> { panic!("no turn to build") },
                )
                .map(|_| ())
            })
            .expect("waiting is not a failure");
            let snapshot = broker.inspect().unwrap();
            let pending = snapshot.target(&target).unwrap();
            assert_eq!(pending.last_error(), None, "{scope:?}");
            assert_eq!(pending.completed_epoch(), None, "{scope:?}");
            assert!(pending.quiet_deadline_millis().is_some(), "{scope:?}");
        }
        drop(other_build);
    }

    #[test]
    fn background_refresh_deadline_keeps_required_work_pending() {
        let temp = tempfile::tempdir().expect("tempdir");
        let broker = RefreshBroker::open(temp.path(), Duration::ZERO).expect("broker");
        let target = RefreshTarget::base("budget-repo", [RefreshScope::Issues]);
        broker
            .submit(RefreshIntent {
                protocol_version: REFRESH_INTENT_PROTOCOL_VERSION,
                target: target.clone(),
                desired_epoch: 7,
                desired_snapshot: "snapshot-7".to_string(),
                priority: JobPriority::Background,
                reason: RefreshReason::DirtyEvent,
                resource_class: RefreshResourceClass::Embedding,
            })
            .expect("submit");
        let claim = broker.claim_next().expect("claim").expect("claimable");
        let started = Instant::now();
        let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(started);
        let error = execute_claimed_refresh(claim, |_| {
            let _expired = gwt_core::operation_deadline::ScopedOperationClock::set(
                started + Duration::from_secs(60),
            );
            gwt_core::operation_deadline::ensure_remaining("refresh maintenance")
                .map_err(|error| error.to_string())?;
            Ok(())
        })
        .expect_err("quantum expires");
        assert!(error.contains("deadline expired"));
        let snapshot = broker.inspect().expect("snapshot");
        let pending = snapshot.target(&target).expect("target");
        assert_eq!(
            pending.state(),
            gwt_core::index::broker::RefreshTargetState::Quiet
        );
        assert_eq!(pending.desired_epoch(), 7);
        assert_eq!(pending.completed_epoch(), None);
        assert_eq!(pending.quiet_deadline_millis(), None);
        assert!(broker.claim_next().expect("stopped input").is_none());
        assert!(pending
            .last_error()
            .expect("error")
            .contains("deadline expired"));
        assert!(gwt_core::operation_deadline::current().is_none());
    }

    #[test]
    fn background_issue_runner_backstop_marks_its_owned_interruption() {
        use gwt_core::test_support::{ScopedEnvOverride, ScopedGwtHome};
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().expect("tempdir");
        let home = temp.path().join("home");
        let _home = ScopedGwtHome::set(&home);
        let repo_hash =
            gwt_core::repo_hash::compute_repo_hash("https://github.com/example/budget.git");
        let repair = gwt_index_root()
            .join(repo_hash.as_str())
            .join("issues/repair.json");
        let ready = temp.path().join("ready");
        let _hang = ScopedEnvOverride::set("GWT_INDEX_TEST_REBUILD_HANG", "1");
        let _ready = ScopedEnvOverride::set("GWT_INDEX_TEST_REBUILD_MARKER", ready.as_os_str());
        let _repair = ScopedEnvOverride::set("GWT_INDEX_TEST_REPAIR_PATH", repair.as_os_str());
        let context = crate::cli::index::runtime::IndexContext {
            project_root: temp.path().to_path_buf(),
            repo_hash,
            worktree_hash: "wt-budget".to_string(),
            python: std::env::current_exe().expect("fixture binary"),
            runner: PathBuf::from("--ignored"),
        };
        let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
            gwt_core::test_support::hang_deadline(),
        );
        let error = gwt_core::process_console::spawn::with_spawn_ready_for_tests(
            // The cleanup reserve is a quarter of this budget, capped at the
            // 1s production grace. A 1s budget left only 250ms to reap the
            // Windows process tree on a loaded runner, so the fail-closed
            // path (no reap evidence, no marker) fired instead.
            Duration::from_secs(4),
            move || {
                gwt_core::test_support::wait_until("the runner child is ready", || ready.exists());
            },
            || {
                run_rebuild_runner_for_target(
                    &context,
                    rebuild_action_for_scope(IndexRebuildScope::Issues),
                    "background",
                )
            },
        )
        .err()
        .expect("child deadline");
        assert!(error.contains("process deadline expired"), "{error}");
        let marker: serde_json::Value =
            serde_json::from_slice(&std::fs::read(repair).expect("repair")).expect("JSON");
        assert_eq!(
            marker["expected_budget_interruption"]["fingerprint"],
            "source-fingerprint"
        );
        assert_eq!(
            marker["expected_budget_interruption"]["run_id"],
            marker["refresh_run_id"]
        );
        assert!(marker["refresh_run_id"].is_string());
    }

    static GWT_INDEX_TEST_FIXTURE_ENV_MUTEX: std::sync::Mutex<()> = std::sync::Mutex::new(());

    // Issue #4086 AC-3: gwtd issue.* calls hand the rebuild to the refresh
    // broker's quiet window instead of running a full index in-process.
    #[test]
    fn issue_index_refresh_is_queued_behind_the_broker_quiet_window() {
        use gwt_core::index::broker::{
            RefreshBroker, RefreshTargetState, DEFAULT_REFRESH_QUIET_PERIOD,
        };

        let tmp = tempfile::tempdir().unwrap();
        let broker = RefreshBroker::open(tmp.path(), DEFAULT_REFRESH_QUIET_PERIOD).unwrap();
        let before = unix_millis_now();
        let snapshot = submit_issue_index_refresh(&broker, "99a8660247f5bc49").unwrap();
        assert_eq!(snapshot.state(), RefreshTargetState::Quiet);
        assert_eq!(
            snapshot.target(),
            &RefreshTarget::base("99a8660247f5bc49", [RefreshScope::Issues])
        );
        let deadline = snapshot.quiet_deadline_millis().expect("quiet deadline");
        assert!(deadline >= before + DEFAULT_REFRESH_QUIET_PERIOD.as_millis() as u64);

        // A burst of gwtd calls coalesces onto the same quiet record.
        let again = submit_issue_index_refresh(&broker, "99a8660247f5bc49").unwrap();
        assert_eq!(again.state(), RefreshTargetState::Quiet);
        assert_eq!(broker.inspect().unwrap().target_count(), 1);
    }

    #[test]
    fn issues_only_refresh_target_builds_no_file_scopes() {
        assert!(file_rebuild_scopes(&[RefreshScope::Issues]).is_empty());
        assert_eq!(
            file_rebuild_scopes(&[
                RefreshScope::Files,
                RefreshScope::FilesDocs,
                RefreshScope::Issues
            ]),
            vec![IndexRebuildScope::Files]
        );
        assert_eq!(
            file_rebuild_scopes(&[RefreshScope::FilesDocs]),
            vec![IndexRebuildScope::FilesDocs]
        );
    }

    fn arg_pair_count(args: &[OsString], flag: &str, value: &str) -> usize {
        args.windows(2)
            .filter(|pair| pair[0] == flag && pair[1] == value)
            .count()
    }

    fn protocol_rebuild_context() -> crate::cli::index::runtime::IndexContext {
        crate::cli::index::runtime::IndexContext {
            project_root: PathBuf::from("project-root"),
            repo_hash: gwt_core::repo_hash::compute_repo_hash(
                "https://example.com/protocol-aware-rebuild.git",
            ),
            worktree_hash: "wt-hash".to_string(),
            python: PathBuf::from("python"),
            runner: PathBuf::from("runner.py"),
        }
    }

    #[test]
    fn protocol_aware_rebuild_args_request_v2_for_file_scopes() {
        use crate::cli::index::runtime::RebuildAction;

        let context = protocol_rebuild_context();
        let actions = [
            RebuildAction {
                label: "files",
                action: "index-files",
                scope: Some("files"),
                needs_worktree_hash: true,
            },
            RebuildAction {
                label: "files-docs",
                action: "index-files",
                scope: Some("files-docs"),
                needs_worktree_hash: true,
            },
        ];

        for action in actions {
            let args = protocol_aware_rebuild_runner_args(&context, action, "background");

            assert_eq!(arg_pair_count(&args, "--action", action.action), 1);
            assert_eq!(
                arg_pair_count(&args, "--repo-hash", context.repo_hash.as_str()),
                1
            );
            assert_eq!(arg_pair_count(&args, "--worktree-hash", "wt-hash"), 1);
            assert_eq!(
                arg_pair_count(&args, "--scope", action.scope.expect("file scope")),
                1
            );
            assert_eq!(arg_pair_count(&args, "--qos", "background"), 1);
            assert_eq!(arg_pair_count(&args, "--file-index-protocol", "v2"), 1);
            assert_eq!(
                args.iter()
                    .filter(|arg| arg.as_os_str() == OsStr::new("--file-index-protocol"))
                    .count(),
                1,
                "file rebuild protocol flag must appear exactly once: {args:?}"
            );
        }
    }

    #[test]
    fn protocol_aware_rebuild_args_keep_non_file_scopes_legacy() {
        use crate::cli::index::runtime::RebuildAction;

        let context = protocol_rebuild_context();
        let actions = [
            ("issues", "index-issues"),
            ("specs", "index-specs"),
            ("memory", "index-memory"),
            ("discussions", "index-discussions"),
            ("board", "index-board"),
            ("works", "index-works"),
            ("reports", "index-reports"),
        ];

        for (label, action_name) in actions {
            let action = RebuildAction {
                label,
                action: action_name,
                scope: None,
                needs_worktree_hash: false,
            };
            let args = protocol_aware_rebuild_runner_args(&context, action, "interactive");

            assert_eq!(arg_pair_count(&args, "--action", action_name), 1);
            assert_eq!(
                arg_pair_count(&args, "--repo-hash", context.repo_hash.as_str()),
                1
            );
            assert_eq!(arg_pair_count(&args, "--qos", "interactive"), 1);
            assert!(
                !args.iter().any(|arg| arg == "--file-index-protocol"),
                "repo scope {label} must retain legacy/default argv: {args:?}"
            );
        }
    }

    #[test]
    fn automatic_background_index_opt_out_is_exact() {
        assert!(automatic_background_index_disabled_value(Some(
            std::ffi::OsStr::new("1")
        )));
        assert!(!automatic_background_index_disabled_value(None));
        assert!(!automatic_background_index_disabled_value(Some(
            std::ffi::OsStr::new("true")
        )));
        assert!(!automatic_background_index_disabled_value(Some(
            std::ffi::OsStr::new("0")
        )));
    }

    #[test]
    #[ignore = "spawned only by the deadline-aware rebuild runner fixture"]
    fn rebuild_runner_hang_fixture() {
        if std::env::var_os("GWT_INDEX_TEST_REBUILD_HANG").as_deref()
            != Some(std::ffi::OsStr::new("1"))
        {
            return;
        }
        let marker = std::env::var_os("GWT_INDEX_TEST_REBUILD_MARKER")
            .map(PathBuf::from)
            .expect("rebuild marker path");
        if let Some(path) = std::env::var_os("GWT_INDEX_TEST_REPAIR_PATH").map(PathBuf::from) {
            std::fs::create_dir_all(path.parent().expect("repair parent"))
                .expect("repair directory");
            std::fs::write(path, serde_json::to_vec(&serde_json::json!({
                "fingerprint": "source-fingerprint", "failures": 1,
                "last_error": "BUILD_INCOMPLETE", "refresh_run_id": std::env::var("GWT_INDEX_REFRESH_RUN_ID").ok(),
            })).expect("repair JSON")).expect("write incomplete repair");
        }
        std::fs::write(marker, b"started").expect("write rebuild marker");
        // Outlive every budget of the parent fixture, so settlement proves
        // process-tree termination, not a normal child exit.
        std::thread::sleep(gwt_core::deadline_budget::HANG_GUARD);
    }

    #[test]
    #[ignore = "spawned only by the canonical rebuild runner fixture"]
    fn rebuild_runner_failure_fixture() {
        if std::env::var_os("GWT_INDEX_TEST_REBUILD_FAILURE").as_deref()
            != Some(std::ffi::OsStr::new("1"))
        {
            return;
        }
        println!("fixture stdout");
        println!(
            "fixture home={:?} userprofile={:?}",
            // home-seam: allow the child prints the home it was given
            std::env::var_os("HOME"),
            // home-seam: allow the child prints the home it was given
            std::env::var_os("USERPROFILE")
        );
        eprintln!("fixture stderr");
        std::process::exit(7);
    }

    /// SPEC #4072: the runner derives `~/.gwt` from HOME / USERPROFILE, so a
    /// rebuild started under a pinned home has to hand that home to the child.
    #[test]
    fn rebuild_runner_receives_the_callers_pinned_home() {
        use gwt_core::test_support::{ScopedEnvOverride, ScopedGwtHome};
        let temp = tempfile::tempdir().expect("tempdir");
        let home = temp.path().join("home");
        let _home = ScopedGwtHome::set(&home);
        let _failure = ScopedEnvOverride::set("GWT_INDEX_TEST_REBUILD_FAILURE", "1");
        let context = crate::cli::index::runtime::IndexContext {
            project_root: temp.path().to_path_buf(),
            repo_hash: gwt_core::repo_hash::compute_repo_hash(
                "https://github.com/example/pinned-home.git",
            ),
            worktree_hash: "wt-pinned-home".to_string(),
            python: std::env::current_exe().expect("fixture binary"),
            runner: PathBuf::from("--ignored"),
        };
        let expected = format!(
            "fixture home={:?} userprofile={:?}",
            Some(home.as_os_str()),
            Some(home.as_os_str())
        );
        // Deadline-observing, file-index v2 and canonical CLI spawn paths.
        for (scope, qos, deadline) in [
            (IndexRebuildScope::Issues, "background", true),
            (IndexRebuildScope::Files, "interactive", false),
            (IndexRebuildScope::Specs, "interactive", false),
        ] {
            let _deadline = deadline.then(|| {
                gwt_core::operation_deadline::ScopedOperationDeadline::enter(
                    // test-hygiene: allow-wall-clock-deadline The deadline only selects the deadline-observing spawn path; the fixture exits at once.
                    Instant::now() + gwt_core::deadline_budget::HANG_GUARD,
                )
            });
            let output =
                run_rebuild_runner_for_target(&context, rebuild_action_for_scope(scope), qos)
                    .expect("fixture runner starts");
            let stdout = String::from_utf8_lossy(output.stdout());
            assert!(stdout.contains(&expected), "{scope:?} {qos}: {stdout}");
        }
    }

    #[test]
    fn project_index_git_context_does_not_fall_through_an_expired_deadline() {
        let checkout_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = gwt_core::repo_hash::compute_repo_hash("https://example.test/inventory.git");
        let kept = temp
            .path()
            .join(repo.as_str())
            .join("worktrees/linked-index/keep");
        std::fs::create_dir_all(kept.parent().expect("parent")).expect("index directory");
        std::fs::write(&kept, b"live index").expect("live index");
        let now = Instant::now();
        let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(now);
        let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(now);

        assert!(
            project_index_git_context(&checkout_root).is_none(),
            "an expired git probe must not reuse an earlier raw probe result"
        );
        let error = list_git_worktree_paths(&checkout_root)
            .expect_err("worktree enumeration must honor the same expired deadline");
        assert!(error.contains("deadline expired"), "{error}");
        let result = reconcile_claimed_refresh_worktrees(temp.path(), temp.path(), &repo);
        assert_eq!(
            std::fs::read(kept).expect("expired inventory retains index"),
            b"live index"
        );
        assert!(result.is_err());
    }

    #[test]
    fn no_deadline_manual_rebuild_uses_canonical_cli_runner() {
        use gwt_core::test_support::ScopedEnvOverride;
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo directory");
        init_git_repo_with_origin(&repo);
        let _failure = ScopedEnvOverride::set("GWT_INDEX_TEST_REBUILD_FAILURE", "1");
        crate::cli::index::runtime::reset_legacy_rebuild_runner_calls();

        let error = manual_rebuild_runner(&repo, IndexRebuildScope::Issues, None)
            .expect_err("fixture runner must fail");

        assert!(
            crate::cli::index::runtime::legacy_rebuild_runner_calls() >= 1,
            "no-deadline manual rebuild must retain the canonical CLI runner"
        );
        // ExitStatus Display is platform-specific: "exit code: 7" on
        // Windows, "exit status: 7" on Unix. Assert the invariant parts.
        assert!(
            error.starts_with("runner exit=") && error.contains("7") && error.contains(" detail="),
            "legacy ExitStatus formatting changed: {error}"
        );
    }

    #[test]
    fn worktree_probe_inputs_skip_bare_prunable_and_missing_worktrees() {
        let temp = tempfile::tempdir().expect("tempdir");
        let bare = temp.path().join("gwt.git");
        let develop = temp.path().join("develop");
        let work = temp.path().join("work");
        let missing = temp.path().join("stale");
        let prunable = temp.path().join("prunable");
        let locked = temp.path().join("locked");
        std::fs::create_dir_all(&bare).expect("bare dir");
        std::fs::create_dir_all(&locked).expect("locked checkout without git marker");
        for path in [&develop, &work, &prunable] {
            std::fs::create_dir_all(path.join(".git")).expect("checkout git dir");
        }
        let entry = |path: &Path, branch: Option<&str>, prunable| gwt_git::WorktreeInfo {
            path: path.to_path_buf(),
            branch: branch.map(str::to_string),
            locked: false,
            prunable,
        };
        let worktrees = vec![
            entry(&bare, None, false),
            entry(&missing, Some("missing"), false),
            entry(&prunable, Some("prunable"), true),
            entry(&develop, Some("develop"), false),
            entry(&work, None, false),
            gwt_git::WorktreeInfo {
                locked: true,
                ..entry(&locked, Some("locked"), false)
            },
        ];
        let paths: Vec<_> = active_git_worktrees(worktrees.clone())
            .map(|entry| entry.path)
            .collect();
        let inputs = probe_inputs_from_worktrees(worktrees).expect("probe inputs");

        assert_eq!(inputs.len(), 3);
        assert_eq!(inputs[0].path, canonicalize_path(develop.clone()));
        assert_eq!(inputs[0].branch, "develop");
        assert_eq!(
            inputs[0].worktree_hash,
            compute_worktree_hash(&canonicalize_path(develop.clone()))
                .expect("develop hash")
                .to_string()
        );
        assert_eq!(inputs[1].path, canonicalize_path(work.clone()));
        assert_eq!(inputs[1].branch, "(detached)");
        assert_eq!(inputs[2].path, canonicalize_path(locked.clone()));
        assert_eq!(inputs[2].branch, "locked");
        assert_eq!(
            paths,
            vec![
                canonicalize_path(develop),
                canonicalize_path(work),
                canonicalize_path(locked)
            ]
        );
    }

    struct PanicRunnerSpawner;

    impl RunnerSpawner for PanicRunnerSpawner {
        fn spawn_index_issues(
            &self,
            _repo_hash: &str,
            _project_root: &Path,
            _respect_ttl: bool,
        ) -> std::io::Result<()> {
            panic!("fixture-backed bootstrap must not spawn the real runner");
        }
    }

    fn write_status_fixture(root: &Path, state: ProjectIndexStatusState, detail: &str) -> PathBuf {
        let fixture_path = root.join("status.json");
        let fixture = ProjectIndexStatusView {
            state,
            detail: detail.to_string(),
            repair_started_at: None,
            progress: None,
            scopes: ProjectIndexScopes {
                specs: Some(ScopeHealthView::unhealthy("count_mismatch")),
                ..Default::default()
            },
            worktrees: BTreeMap::new(),
            coverage: None,
            rebuild: None,
        };
        std::fs::write(
            &fixture_path,
            serde_json::to_string(&fixture).expect("serialize"),
        )
        .expect("write fixture");
        fixture_path
    }

    fn init_git_repo_with_origin(path: &Path) {
        let init = gwt_core::process::hidden_command("git")
            .args(["init", "-q", "-b", "develop"])
            .current_dir(path)
            .output()
            .expect("git init");
        assert!(init.status.success(), "git init failed");
        let remote = gwt_core::process::hidden_command("git")
            .args(["remote", "add", "origin", "https://example.com/gwt-e2e.git"])
            .current_dir(path)
            .output()
            .expect("git remote add origin");
        assert!(remote.status.success(), "git remote add origin failed");
    }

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

    fn make_bare_workspace_with_origin(home: &Path) -> (PathBuf, PathBuf) {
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
        (bare, develop)
    }

    #[test]
    fn current_worktree_status_reuses_startup_inventory_without_changing_coverage() {
        // Issue #4398 AC-3: the startup probe reuses the inventory the startup
        // path already listed; `coverage.total_worktrees` keeps its value
        // (the bare main entry stays excluded).
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _env_guard = GWT_INDEX_TEST_FIXTURE_ENV_MUTEX
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _fixture = gwt_core::test_support::ScopedEnvOverride::unset("GWT_INDEX_TEST_FIXTURE");
        let temp = tempfile::tempdir().expect("tempdir");
        let (bare, develop) = make_bare_workspace_with_origin(&temp.path().join("ws"));
        let feature = temp.path().join("ws").join("feature");
        run_git_at(
            &bare,
            &[
                "worktree",
                "add",
                "-b",
                "feature/x",
                feature.to_str().unwrap(),
                "develop",
            ],
        );
        let inventory =
            crate::worktree_inventory::enumerate_worktrees(&develop, None).expect("inventory");

        let listed = aggregate_current_worktree_index_status_for_path(&develop);
        let reused = aggregate_current_worktree_index_status_with_inventory(&develop, &inventory);

        let listed_coverage = listed.coverage.expect("listed coverage");
        assert_eq!(listed_coverage.total_worktrees, 2);
        assert_eq!(reused.coverage, Some(listed_coverage));
        assert_eq!(
            reused.worktrees.keys().collect::<Vec<_>>(),
            listed.worktrees.keys().collect::<Vec<_>>()
        );

        // The inventory is the only source: the probe does not list again.
        let without_feature: Vec<_> = inventory
            .iter()
            .filter(|entry| entry.branch.as_deref() != Some("feature/x"))
            .cloned()
            .collect();
        let trimmed =
            aggregate_current_worktree_index_status_with_inventory(&develop, &without_feature);
        assert_eq!(trimmed.coverage.expect("coverage").total_worktrees, 1);
    }

    #[test]
    fn worktree_listing_for_status_is_logged_and_shared() {
        // Issue #4398 AC-4: the listing reaches the gwt.log process summary
        // through the logged wrapper instead of an invisible hidden spawn.
        let temp = tempfile::tempdir().expect("tempdir");
        init_git_repo_with_origin(temp.path());

        let before = gwt_core::process::thread_git_spawn_count();
        list_worktree_probe_inputs(temp.path()).expect("list worktrees");

        assert_eq!(gwt_core::process::thread_git_spawn_count() - before, 1);

        list_worktree_probe_inputs_result(temp.path()).expect("reuse probe inventory");
        list_git_worktree_paths(temp.path()).expect("reuse reconcile inventory");
        assert_eq!(
            gwt_core::process::thread_git_spawn_count() - before,
            1,
            "status and reconcile must reuse the same worktree inventory"
        );
    }

    struct CurrentDirGuard {
        previous: PathBuf,
    }

    impl CurrentDirGuard {
        fn set(path: &Path) -> Self {
            let previous = std::env::current_dir().expect("current dir");
            std::env::set_current_dir(path).expect("set current dir");
            Self { previous }
        }
    }

    impl Drop for CurrentDirGuard {
        fn drop(&mut self) {
            let _ = std::env::set_current_dir(&self.previous);
        }
    }

    #[test]
    fn detect_repo_hash_reads_origin_from_workspace_home_child_bare_repo() {
        let temp = tempfile::tempdir().expect("tempdir");
        make_bare_workspace_with_origin(temp.path());

        let hash = detect_repo_hash(temp.path()).expect("repo hash from workspace home");

        assert_eq!(
            hash.as_str(),
            gwt_core::repo_hash::compute_repo_hash("https://github.com/example/gwt.git").as_str()
        );
    }

    #[test]
    fn default_project_index_worktree_root_prefers_process_cwd_worktree_for_workspace_home() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().expect("tempdir");
        let (bare, _develop) = make_bare_workspace_with_origin(temp.path());
        let active = temp.path().join("work").join("active");
        std::fs::create_dir_all(active.parent().expect("active parent")).expect("active parent");
        run_git_at(
            &bare,
            &[
                "worktree",
                "add",
                "-b",
                "work/active",
                active.to_str().unwrap(),
                "develop",
            ],
        );
        let _cwd = CurrentDirGuard::set(&active);

        let root = default_project_index_worktree_root(temp.path()).expect("default worktree root");

        assert_eq!(
            canonicalize_path(root),
            canonicalize_path(active),
            "workspace home should use the already-running worktree before the first listed worktree"
        );
    }

    #[test]
    fn deadline_default_worktree_matches_public_workspace_home_fallbacks() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        {
            let temp = tempfile::tempdir().expect("active workspace tempdir");
            let (bare, _develop) = make_bare_workspace_with_origin(temp.path());
            let active = temp.path().join("work").join("active");
            std::fs::create_dir_all(active.parent().expect("active parent"))
                .expect("active parent");
            run_git_at(
                &bare,
                &[
                    "worktree",
                    "add",
                    "-b",
                    "work/active-parity",
                    active.to_str().unwrap(),
                    "develop",
                ],
            );
            let _cwd = CurrentDirGuard::set(&active);
            let expected = default_project_index_worktree_root(temp.path())
                .expect("public active default root");
            let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
                gwt_core::test_support::hang_deadline(),
            );
            let actual = default_project_index_worktree_root(temp.path())
                .expect("deadline active default root");

            assert_eq!(canonicalize_path(actual), canonicalize_path(expected));
        }

        {
            let temp = tempfile::tempdir().expect("first workspace tempdir");
            let (_bare, develop) = make_bare_workspace_with_origin(temp.path());
            let outside = tempfile::tempdir().expect("outside cwd");
            let _cwd = CurrentDirGuard::set(outside.path());
            let expected = default_project_index_worktree_root(temp.path())
                .expect("public first-active default root");
            let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
                gwt_core::test_support::hang_deadline(),
            );
            let actual = default_project_index_worktree_root(temp.path())
                .expect("deadline first-active default root");

            assert_eq!(
                canonicalize_path(actual),
                canonicalize_path(expected.clone())
            );
            assert_eq!(canonicalize_path(develop), canonicalize_path(expected));
        }
    }

    #[test]
    fn deadline_aware_git_context_matches_public_resolver_path_semantics() {
        // Sibling tests change process cwd under env_test_lock. Without the
        // same lock, parallel `cargo test` can make the public resolver and
        // the deadline-aware probe observe different worktree/standalone
        // classifications for the same temp path.
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().expect("tempdir");
        let (bare, linked_worktree) = make_bare_workspace_with_origin(temp.path());
        let standalone = temp.path().join("standalone");
        std::fs::create_dir_all(&standalone).expect("standalone repo");
        init_git_repo_with_origin(&standalone);

        for path in [&standalone, &linked_worktree, &bare, temp.path()] {
            let expected = project_index_git_context(path).expect("public git context");
            // Known checkout roots must use their existing git metadata rather
            // than launching Git twice for every warmed search.
            let _git_unavailable = path.join(".git").exists().then(|| {
                gwt_core::test_support::ScopedEnvOverride::set(
                    "GWT_INDEX_TEST_GIT_SPAWN_FAILURE",
                    "1",
                )
            });
            let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
                gwt_core::test_support::hang_deadline(),
            );
            let actual = project_index_git_context_for_search(path)
                .expect("deadline-aware git probe")
                .expect("deadline-aware git context");

            assert_eq!(actual, expected, "context mismatch for {}", path.display());
        }
    }

    #[test]
    fn project_index_status_state_serializes_stable_protocol_values() {
        let status = ProjectIndexStatusView::new(
            ProjectIndexStatusState::RepairRequired,
            "1 scope requires repair",
        );

        let payload = serde_json::to_value(status).expect("serialize status");

        assert_eq!(payload["state"], "repair_required");
        assert_eq!(payload["detail"], "1 scope requires repair");
    }

    #[test]
    fn project_index_status_state_serializes_repairing_variant() {
        let status = ProjectIndexStatusView::new(
            ProjectIndexStatusState::Repairing,
            "rebuilding 1/4: issues",
        );

        let payload = serde_json::to_value(&status).expect("serialize status");

        assert_eq!(payload["state"], "repairing");
        assert_eq!(payload["detail"], "rebuilding 1/4: issues");
        assert_eq!(ProjectIndexStatusState::Repairing.as_str(), "repairing");
        assert_eq!(
            format!("{}", ProjectIndexStatusState::Repairing),
            "repairing"
        );
    }

    #[test]
    fn project_index_status_view_omits_repair_progress_when_absent() {
        let view = ProjectIndexStatusView {
            state: ProjectIndexStatusState::Ready,
            detail: "Runtime ready".to_string(),
            repair_started_at: None,
            progress: None,
            scopes: ProjectIndexScopes::default(),
            worktrees: BTreeMap::new(),
            coverage: None,
            rebuild: None,
        };

        let payload = serde_json::to_value(&view).expect("serialize ready view");

        assert_eq!(payload["state"], "ready");
        assert!(
            payload.get("repair_started_at").is_none(),
            "repair_started_at should be omitted when None: {payload:?}"
        );
        assert!(
            payload.get("progress").is_none(),
            "progress should be omitted when None: {payload:?}"
        );
    }

    #[test]
    fn project_index_status_view_emits_repair_progress_when_present() {
        let started = gwt_core::timestamp::UtcTimestamp::parse_rfc3339("2026-05-07T01:23:45Z")
            .expect("parse fixed timestamp");
        let view = ProjectIndexStatusView {
            state: ProjectIndexStatusState::Repairing,
            detail: "rebuilding 1/4: issues".to_string(),
            repair_started_at: Some(started),
            progress: Some(RebuildProgress {
                scopes_done: 1,
                scopes_total: 4,
            }),
            scopes: ProjectIndexScopes::default(),
            worktrees: BTreeMap::new(),
            coverage: None,
            rebuild: None,
        };

        let payload = serde_json::to_value(&view).expect("serialize repairing view");

        assert_eq!(payload["state"], "repairing");
        assert_eq!(payload["repair_started_at"], "2026-05-07T01:23:45Z");
        assert_eq!(payload["progress"]["scopes_done"], 1);
        assert_eq!(payload["progress"]["scopes_total"], 4);
    }

    #[test]
    fn project_index_status_state_variant_set_is_complete() {
        let variants = [
            ProjectIndexStatusState::Ready,
            ProjectIndexStatusState::Skipped,
            ProjectIndexStatusState::Error,
            ProjectIndexStatusState::RepairRequired,
            ProjectIndexStatusState::Repairing,
        ];
        let serialized: Vec<&'static str> = variants.iter().map(|state| state.as_str()).collect();
        assert_eq!(
            serialized,
            vec!["ready", "skipped", "error", "repair_required", "repairing",]
        );
    }

    #[test]
    fn project_index_status_view_omits_aggregated_fields_when_empty() {
        let view = ProjectIndexStatusView::new(ProjectIndexStatusState::Ready, "ready");

        let payload = serde_json::to_value(&view).expect("serialize default view");

        assert_eq!(payload["state"], "ready");
        assert!(
            payload.get("scopes").is_none(),
            "scopes should be omitted when default: {payload:?}"
        );
        assert!(
            payload.get("worktrees").is_none(),
            "worktrees should be omitted when default: {payload:?}"
        );
    }

    #[test]
    fn parse_scope_health_extracts_all_known_fields() {
        let payload = serde_json::json!({
            "healthy": false,
            "repair_required": true,
            "document_count": 42,
            "reason": "manifest_missing",
            "fallback_source": "previous",
            "view_id": "view-previous",
            "legacy_residue_detected": true,
            "last_repair_at": "2026-04-24T06:15:20Z"
        });

        let view = parse_scope_health(&payload).expect("scope payload parses");

        assert!(!view.healthy);
        assert!(view.repair_required);
        assert_eq!(view.document_count, 42);
        assert_eq!(view.reason, "manifest_missing");
        assert_eq!(view.fallback_source.as_deref(), Some("previous"));
        assert_eq!(view.view_id.as_deref(), Some("view-previous"));
        assert_eq!(view.legacy_residue_detected, Some(true));
        assert_eq!(
            view.last_repair_at.expect("timestamp").to_rfc3339(),
            "2026-04-24T06:15:20+00:00"
        );
    }

    fn fallback_serving_file_status_view() -> ProjectIndexStatusView {
        build_aggregated_status_view(
            "asset-hash-12",
            &[WorktreeProbeOutcome {
                input: WorktreeProbeInput {
                    worktree_hash: "wtAhash".to_string(),
                    branch: "develop".to_string(),
                    path: PathBuf::from("/abs/wtA"),
                },
                status_payload: Ok(serde_json::json!({
                    "status": {
                        "files": {
                            "healthy": true,
                            "repair_required": true,
                            "reason": "active_view_corrupt",
                            "fallback_source": "previous",
                            "view_id": "view-previous",
                            "document_count": 310
                        },
                        "files-docs": {
                            "healthy": true,
                            "repair_required": true,
                            "reason": "active_view_corrupt",
                            "fallback_source": "previous",
                            "view_id": "view-previous",
                            "document_count": 16
                        }
                    }
                })),
            }],
        )
    }

    #[test]
    fn fallback_serving_file_scope_still_requires_repair() {
        // T-IDX-431 RED: a previous View can keep queries healthy while the
        // corrupt active View still requires a coordinated repair.
        let view = fallback_serving_file_status_view();

        assert_eq!(view.state, ProjectIndexStatusState::RepairRequired);
        assert_eq!(view.detail, "2 index scope(s) require repair");
    }

    #[test]
    fn fallback_serving_file_scope_is_collected_as_rebuild_target() {
        let view = fallback_serving_file_status_view();
        let targets = collect_unhealthy_rebuild_targets(&view.scopes);

        assert!(
            targets.contains(&(IndexRebuildScope::Files, Some("wtAhash".to_string()))),
            "healthy fallback serving must not hide the required Files repair: {targets:?}"
        );
        assert_eq!(
            targets
                .iter()
                .filter(|(_, worktree)| worktree.as_deref() == Some("wtAhash"))
                .count(),
            1,
            "one atomic Files/FilesDocs View must map to one canonical rebuild: {targets:?}"
        );
    }

    #[test]
    fn healthy_legacy_file_fallback_does_not_trigger_eager_auto_repair() {
        let mut scopes = ProjectIndexScopes::default();
        for target in [&mut scopes.files, &mut scopes.files_docs] {
            target.insert(
                "wtAhash".to_string(),
                ScopeHealthView {
                    healthy: true,
                    repair_required: true,
                    document_count: 1,
                    reason: "view_head_missing".to_string(),
                    fallback_source: Some("legacy".to_string()),
                    view_id: None,
                    legacy_residue_detected: None,
                    last_repair_at: None,
                },
            );
        }

        assert!(
            collect_unhealthy_rebuild_targets(&scopes).is_empty(),
            "a readable legacy fallback migrates lazily on demand, not at startup"
        );
        assert!(
            collect_unhealthy_rebuild_targets_for_worktree_hash(&scopes, Some("wtAhash"))
                .is_empty(),
            "the current worktree bootstrap must preserve lazy migration"
        );
    }

    #[test]
    fn build_aggregated_status_view_reports_ready_when_all_scopes_healthy() {
        let probes = vec![WorktreeProbeOutcome {
            input: WorktreeProbeInput {
                worktree_hash: "wtAhash".to_string(),
                branch: "develop".to_string(),
                path: PathBuf::from("/abs/wtA"),
            },
            status_payload: Ok(serde_json::json!({
                "status": {
                    "issues": {"healthy": true, "document_count": 100, "reason": "ready"},
                    "specs": {"healthy": true, "document_count": 50, "reason": "ready"},
                    "memory": {"healthy": true, "document_count": 243, "reason": "ready"},
                    "files": {"healthy": true, "document_count": 310, "reason": "ready"},
                    "files-docs": {"healthy": true, "document_count": 16, "reason": "ready"}
                }
            })),
        }];

        let view = build_aggregated_status_view("asset-hash-12", &probes);

        assert_eq!(view.state, ProjectIndexStatusState::Ready);
        assert!(view.detail.contains("asset-hash-12"));
        assert!(view.scopes.issues.is_some());
        assert!(view.scopes.specs.is_some());
        assert!(
            view.scopes.memory.is_some(),
            "memory scope must be present in aggregated view (SPEC-2805)"
        );
        assert_eq!(
            view.scopes.memory.as_ref().map(|view| view.document_count),
            Some(243),
        );
        assert_eq!(view.scopes.files.len(), 1);
        assert_eq!(view.scopes.files_docs.len(), 1);
        assert_eq!(view.worktrees.len(), 1);
    }

    #[test]
    fn build_aggregated_status_view_counts_memory_in_unhealthy_summary() {
        let probes = vec![WorktreeProbeOutcome {
            input: WorktreeProbeInput {
                worktree_hash: "wtAhash".to_string(),
                branch: "develop".to_string(),
                path: PathBuf::from("/abs/wtA"),
            },
            status_payload: Ok(serde_json::json!({
                "status": {
                    "issues": {"healthy": true, "document_count": 100, "reason": "ready"},
                    "specs": {"healthy": true, "document_count": 50, "reason": "ready"},
                    "memory": {"healthy": false, "repair_required": true, "reason": "manifest_missing", "document_count": 0},
                    "files": {"healthy": true, "document_count": 310, "reason": "ready"},
                    "files-docs": {"healthy": true, "document_count": 16, "reason": "ready"}
                }
            })),
        }];

        let view = build_aggregated_status_view("asset-hash-12", &probes);

        assert_eq!(view.state, ProjectIndexStatusState::RepairRequired);
        assert!(
            view.detail.contains("1 index scope(s)"),
            "unhealthy memory must be counted (SPEC-2805); detail: {}",
            view.detail
        );
    }

    #[test]
    fn build_aggregated_status_view_aggregates_scope_health_across_worktrees() {
        let probes = vec![
            WorktreeProbeOutcome {
                input: WorktreeProbeInput {
                    worktree_hash: "wtAhash".to_string(),
                    branch: "develop".to_string(),
                    path: PathBuf::from("/abs/wtA"),
                },
                status_payload: Ok(serde_json::json!({
                    "status": {
                        "issues": {"healthy": true, "document_count": 100, "reason": "ready"},
                        "specs": {"healthy": false, "repair_required": true, "reason": "count_mismatch", "document_count": 5},
                        "files": {"healthy": true, "document_count": 310, "reason": "ready"},
                        "files-docs": {"healthy": false, "repair_required": true, "reason": "manifest_missing", "document_count": 0}
                    }
                })),
            },
            WorktreeProbeOutcome {
                input: WorktreeProbeInput {
                    worktree_hash: "wtBhash".to_string(),
                    branch: "feature/x".to_string(),
                    path: PathBuf::from("/abs/wtB"),
                },
                status_payload: Ok(serde_json::json!({
                    "status": {
                        "files": {"healthy": false, "repair_required": true, "reason": "manifest_missing", "document_count": 0},
                        "files-docs": {"healthy": true, "document_count": 16, "reason": "ready"}
                    }
                })),
            },
        ];

        let view = build_aggregated_status_view("asset-hash-12", &probes);

        assert_eq!(view.state, ProjectIndexStatusState::RepairRequired);
        // 1 specs + 1 files-docs (wtA) + 1 files (wtB) = 3 unhealthy
        assert!(
            view.detail.contains("3 index scope(s)"),
            "detail: {}",
            view.detail
        );
        assert!(view.scopes.issues.as_ref().unwrap().healthy);
        assert!(!view.scopes.specs.as_ref().unwrap().healthy);
        assert_eq!(view.scopes.files.len(), 2);
        assert!(view.scopes.files["wtAhash"].healthy);
        assert!(!view.scopes.files["wtBhash"].healthy);
        assert!(!view.scopes.files_docs["wtAhash"].healthy);
        assert!(view.scopes.files_docs["wtBhash"].healthy);
        assert_eq!(view.worktrees.len(), 2);
        assert_eq!(view.worktrees["wtAhash"].branch, "develop");
        assert_eq!(view.worktrees["wtBhash"].path, "/abs/wtB");
    }

    #[test]
    fn current_worktree_probe_inputs_exclude_inactive_worktrees() {
        let current = tempfile::tempdir().expect("current worktree");
        let inactive = tempfile::tempdir().expect("inactive worktree");
        let inputs = vec![
            WorktreeProbeInput {
                worktree_hash: "current-hash".to_string(),
                branch: "develop".to_string(),
                path: current.path().to_path_buf(),
            },
            WorktreeProbeInput {
                worktree_hash: "inactive-hash".to_string(),
                branch: "feature/inactive".to_string(),
                path: inactive.path().to_path_buf(),
            },
        ];

        let filtered = collect_current_worktree_probe_inputs(inputs, current.path());

        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].worktree_hash, "current-hash");
        assert_eq!(filtered[0].branch, "develop");
    }

    #[test]
    fn current_worktree_probe_selection_without_match_does_not_fall_back_to_all_worktrees() {
        let current = tempfile::tempdir().expect("current worktree");
        let inactive_a = tempfile::tempdir().expect("inactive worktree a");
        let inactive_b = tempfile::tempdir().expect("inactive worktree b");
        let inputs = vec![
            WorktreeProbeInput {
                worktree_hash: "inactive-a".to_string(),
                branch: "feature/a".to_string(),
                path: inactive_a.path().to_path_buf(),
            },
            WorktreeProbeInput {
                worktree_hash: "inactive-b".to_string(),
                branch: "feature/b".to_string(),
                path: inactive_b.path().to_path_buf(),
            },
        ];

        let selection = select_probe_inputs_for_scope(
            inputs,
            StatusProbeScope::CurrentWorktree,
            Some(current.path()),
            32,
        );

        assert!(selection.inputs.is_empty());
        assert_eq!(
            selection.coverage.scope,
            ProjectIndexStatusCoverageScope::CurrentWorktree
        );
        assert_eq!(selection.coverage.probed_worktrees, 0);
        assert_eq!(selection.coverage.total_worktrees, 2);
        assert!(!selection.coverage.truncated);
    }

    #[test]
    fn all_worktree_probe_selection_is_batch_limited_and_reports_partial_coverage() {
        let inputs: Vec<WorktreeProbeInput> = (0..5)
            .map(|index| WorktreeProbeInput {
                worktree_hash: format!("wt-{index}"),
                branch: format!("branch-{index}"),
                path: PathBuf::from(format!("/tmp/worktree-{index}")),
            })
            .collect();

        let selection =
            select_probe_inputs_for_scope(inputs, StatusProbeScope::AllWorktrees, None, 3);

        assert_eq!(selection.inputs.len(), 3);
        assert_eq!(
            selection.coverage.scope,
            ProjectIndexStatusCoverageScope::PartialAllWorktrees
        );
        assert_eq!(selection.coverage.probed_worktrees, 3);
        assert_eq!(selection.coverage.total_worktrees, 5);
        assert!(selection.coverage.truncated);
    }

    #[test]
    fn aggregate_uses_test_fixture_when_env_var_set() {
        // SPEC-1939 T-IDX-109/110 follow-up scaffolding: when
        // GWT_INDEX_TEST_FIXTURE is set, the aggregator returns the parsed
        // fixture verbatim. Playwright e2e drives gwt with this env var so
        // tests can assert badge transitions deterministically without
        // running real Python.
        let _lock = GWT_INDEX_TEST_FIXTURE_ENV_MUTEX
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().expect("tempdir");
        let fixture_path = write_status_fixture(
            temp.path(),
            ProjectIndexStatusState::RepairRequired,
            "fixture-driven repair_required",
        );
        let _fixture_env = gwt_core::test_support::ScopedEnvOverride::set(
            GWT_INDEX_TEST_FIXTURE_ENV,
            fixture_path.as_os_str(),
        );
        let view = aggregate_project_index_status_for_path(temp.path());

        assert_eq!(view.state, ProjectIndexStatusState::RepairRequired);
        assert_eq!(view.detail, "fixture-driven repair_required");
        assert!(view.scopes.specs.is_some());
    }

    #[test]
    fn project_index_status_uses_test_fixture_when_env_var_set() {
        let _lock = GWT_INDEX_TEST_FIXTURE_ENV_MUTEX
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().expect("tempdir");
        let fixture_path = write_status_fixture(
            temp.path(),
            ProjectIndexStatusState::RepairRequired,
            "fixture-driven repair_required",
        );
        let _fixture_env = gwt_core::test_support::ScopedEnvOverride::set(
            GWT_INDEX_TEST_FIXTURE_ENV,
            fixture_path.as_os_str(),
        );

        let view = project_index_status_for_path(temp.path());

        assert_eq!(view.state, ProjectIndexStatusState::RepairRequired);
        assert_eq!(view.detail, "fixture-driven repair_required");
        assert!(view.scopes.specs.is_some());
    }

    #[test]
    fn bootstrap_skips_real_runner_when_test_fixture_env_var_set() {
        // The Playwright e2e workflow launches the GUI with fixture-backed
        // status and waits for the embedded server URL. The synchronous
        // startup bootstrap must therefore bypass the real Python runner
        // before the GUI server is started.
        let _lock = GWT_INDEX_TEST_FIXTURE_ENV_MUTEX
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir(&repo).expect("create repo");
        init_git_repo_with_origin(&repo);
        let fixture_path = write_status_fixture(
            temp.path(),
            ProjectIndexStatusState::RepairRequired,
            "fixture-driven repair_required",
        );
        let _fixture_env = gwt_core::test_support::ScopedEnvOverride::set(
            GWT_INDEX_TEST_FIXTURE_ENV,
            fixture_path.as_os_str(),
        );

        let broker = RefreshBroker::open(temp.path().join("broker"), Duration::from_secs(30))
            .expect("open refresh broker");
        bootstrap_project_index_for_path_with_broker(
            &repo,
            &temp.path().join("index"),
            &broker,
            &PanicRunnerSpawner,
        )
        .expect("fixture-backed bootstrap");
        assert_eq!(
            broker.inspect().expect("inspect").target_count(),
            0,
            "fixture-backed bootstrap must not register a refresh intent"
        );
    }

    #[test]
    fn bootstrap_empty_trees_skip_files_but_register_shared_scopes() {
        let _lock = GWT_INDEX_TEST_FIXTURE_ENV_MUTEX
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        init_git_repo_with_origin(&repo);
        for committed in [false, true] {
            if committed {
                run_git_at(
                    &repo,
                    &[
                        "-c",
                        "user.name=Test",
                        "-c",
                        "user.email=test@example.com",
                        "commit",
                        "--allow-empty",
                        "-m",
                        "empty",
                    ],
                );
            }
            let broker = RefreshBroker::open(
                temp.path().join(format!("broker-{committed}")),
                Duration::from_secs(30),
            )
            .unwrap();
            bootstrap_project_index_for_path_with_broker(
                &repo,
                &temp.path().join("index"),
                &broker,
                &PanicRunnerSpawner,
            )
            .unwrap();
            let snapshot = broker.inspect().unwrap();
            assert_eq!(
                snapshot.target_count(),
                6,
                "only repo-shared scopes for empty tree"
            );
            assert!(snapshot
                .targets()
                .iter()
                .all(|target| !target.target().scopes().contains(&RefreshScope::Files)));
        }
    }

    #[test]
    fn bootstrap_with_broker_registers_all_scope_targets_without_touching_index_root() {
        let _lock = GWT_INDEX_TEST_FIXTURE_ENV_MUTEX
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir(&repo).expect("create repo");
        init_git_repo_with_origin(&repo);
        std::fs::write(repo.join("source.rs"), "fn main() {}\n").unwrap();
        run_git_at(&repo, &["add", "source.rs"]);
        run_git_at(
            &repo,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "-m",
                "nonempty tree",
            ],
        );
        let index_root = temp.path().join("index");
        let broker = RefreshBroker::open(temp.path().join("broker"), Duration::from_secs(30))
            .expect("open refresh broker");

        let mut first_base_epoch = None;
        for _ in 0..3 {
            bootstrap_project_index_for_path_with_broker(
                &repo,
                &index_root,
                &broker,
                &PanicRunnerSpawner,
            )
            .expect("register startup intent");
            let state = broker.inspect().unwrap();
            let target = RefreshTarget::base(
                detect_repo_hash(&repo).unwrap().as_str(),
                REFRESH_FILE_SCOPES,
            );
            let epoch = state.target(&target).unwrap().desired_epoch();
            if let Some(first) = first_base_epoch {
                assert_eq!(epoch, first);
            }
            first_base_epoch = Some(epoch);
        }

        let repo_hash = detect_repo_hash(&repo).expect("repo hash");
        let snapshot = broker.inspect().expect("inspect");
        assert_eq!(
            snapshot.target_count(),
            7,
            "replays coalesce onto one Files pair and six repo scope targets"
        );
        assert_eq!(snapshot.queue_depth(), 0);
        assert_eq!(snapshot.running_count(), 0);
        let expected = RefreshTarget::base(repo_hash.as_str(), REFRESH_FILE_SCOPES);
        let pending = snapshot.target(&expected).expect("base target");
        assert_eq!(
            pending.state(),
            gwt_core::index::broker::RefreshTargetState::Quiet
        );
        assert_eq!(pending.priority(), JobPriority::Background);
        assert!(pending.quiet_deadline_millis().is_some());
        assert!(
            broker.claim_next().expect("probe").is_none(),
            "startup target is not claimable before its quiet deadline"
        );
        assert!(
            !index_root.exists(),
            "registration must not create the index root"
        );
        assert_eq!(
            registered_refresh_project(repo_hash.as_str())
                .expect("registered project")
                .index_root,
            index_root
        );
        let memory_target = RefreshTarget::base(repo_hash.as_str(), [RefreshScope::Memory]);
        let before = broker
            .inspect()
            .unwrap()
            .target(&memory_target)
            .unwrap()
            .clone();
        submit_repo_source_refreshes(&broker, &repo, &repo_hash).unwrap();
        let unchanged = broker
            .inspect()
            .unwrap()
            .target(&memory_target)
            .unwrap()
            .clone();
        assert_eq!(before.desired_epoch(), unchanged.desired_epoch());
        assert_eq!(
            before.quiet_deadline_millis(),
            unchanged.quiet_deadline_millis()
        );
        let source = repo_scope_source_paths(RefreshScope::Memory, &repo, &repo_hash).remove(0);
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        std::fs::write(&source, "## Regression\nsource addition\n").unwrap();
        submit_repo_source_refreshes(&broker, &repo, &repo_hash).unwrap();
        let changed = broker
            .inspect()
            .unwrap()
            .target(&memory_target)
            .unwrap()
            .clone();
        assert_ne!(before.desired_snapshot(), changed.desired_snapshot());
        assert!(changed.desired_epoch() > before.desired_epoch());
        std::fs::remove_file(&source).unwrap();
        submit_repo_source_refreshes(&broker, &repo, &repo_hash).unwrap();
        assert_ne!(
            changed.desired_snapshot(),
            broker
                .inspect()
                .unwrap()
                .target(&memory_target)
                .unwrap()
                .desired_snapshot()
        );
        let first_root = registered_refresh_project(repo_hash.as_str())
            .unwrap()
            .project_root;
        let second_root = temp.path().join("second-worktree");
        register_refresh_project(repo_hash.as_str(), &second_root, &index_root);
        let project = registered_refresh_project(repo_hash.as_str()).unwrap();
        assert!(project.worktree_roots.contains(&first_root));
        assert!(project.worktree_roots.contains(&second_root));
    }

    /// SPEC semantic-search-infrastructure AC-382: a change of `.ignore` updates
    /// the index, and a change of a file it hides does not.
    #[test]
    fn source_poll_follows_the_ignore_file_of_a_project() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _env_guard = GWT_INDEX_TEST_FIXTURE_ENV_MUTEX
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let broker =
            RefreshBroker::open(temp.path().join("broker"), Duration::from_secs(30)).unwrap();
        let root = temp.path().join("project");
        std::fs::create_dir_all(root.join("runs")).unwrap();
        init_git_repo_with_origin(&root);
        run_git_at(
            &root,
            &[
                "remote",
                "set-url",
                "origin",
                "https://github.com/example/source-poll-ignore-file.git",
            ],
        );
        std::fs::write(root.join("lib.rs"), "fn initial() {}\n").unwrap();
        std::fs::write(root.join("runs/one.json"), "{}").unwrap();
        run_git_at(&root, &["add", "-A"]);
        let root = dunce::canonicalize(root).unwrap();
        let repo_hash = detect_repo_hash(&root).unwrap();
        register_refresh_project(repo_hash.as_str(), &root, &temp.path().join("index"));
        let target = RefreshTarget::overlay(
            repo_hash.as_str(),
            compute_worktree_hash(&root).unwrap().as_str(),
            REFRESH_FILE_SCOPES,
        );
        let look = || {
            poll_registered_project_index_sources(&broker, SourceLook::All).unwrap();
            let state = broker.inspect().unwrap();
            state.target(&target).unwrap().desired_snapshot().to_owned()
        };

        let everything = look();
        std::fs::write(root.join(".ignore"), "runs/\n").unwrap();
        let hidden = look();
        assert_ne!(everything, hidden, "added");
        std::fs::write(root.join("runs/one.json"), "{\"seconds\": 1}").unwrap();
        std::fs::write(root.join("runs/two.json"), "{}").unwrap();
        assert_eq!(hidden, look(), "a hidden file does not start an update");

        std::fs::write(root.join(".ignore"), "runs/two.json\n").unwrap();
        let changed = look();
        assert_ne!(hidden, changed, "changed");
        std::fs::write(root.join("runs/one.json"), "{\"seconds\": 22}").unwrap();
        let edited = look();
        assert_ne!(changed, edited, "a file that is back is watched again");
        std::fs::remove_file(root.join(".ignore")).unwrap();
        assert_ne!(edited, look(), "removed");
    }

    #[test]
    fn source_poll_detects_edits_in_each_registered_worktree() {
        // Source polling uses the same Git probe and process-wide fixture
        // overrides as the search fault-injection tests.
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _env_guard = GWT_INDEX_TEST_FIXTURE_ENV_MUTEX
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let broker =
            RefreshBroker::open(temp.path().join("broker"), Duration::from_secs(30)).unwrap();
        let mut roots = Vec::new();
        for name in ["first", "second"] {
            let root = temp.path().join(name);
            std::fs::create_dir_all(&root).unwrap();
            init_git_repo_with_origin(&root);
            // This process-wide registry is shared with other parallel fixtures.
            run_git_at(
                &root,
                &[
                    "remote",
                    "set-url",
                    "origin",
                    "https://github.com/example/source-poll-isolation.git",
                ],
            );
            std::fs::write(root.join("lib.rs"), "fn initial() {}\n").unwrap();
            std::fs::write(root.join("mod.rs"), "fn sibling() {}\n").unwrap();
            let root = dunce::canonicalize(root).unwrap();
            let repo_hash = detect_repo_hash(&root).unwrap();
            register_refresh_project(repo_hash.as_str(), &root, &temp.path().join("index"));
            roots.push(root);
        }
        let repo_hash = detect_repo_hash(&roots[0]).unwrap();
        let cache_root = crate::issue_cache::issue_cache_root_for_repo_hash(&repo_hash);
        std::fs::create_dir_all(&cache_root).unwrap();
        std::fs::write(cache_root.join("source-revision"), "content-revision-1").unwrap();
        std::fs::write(cache_root.join("refresh-meta.json"), "{}").unwrap();
        let issue_sources = repo_scope_source_paths(RefreshScope::Issues, &roots[0], &repo_hash);
        REFRESH_SOURCE_READS.with(|reads| *reads.borrow_mut() = RefreshSourceReads::default());
        poll_registered_project_index_sources(&broker, SourceLook::All).unwrap();
        REFRESH_SOURCE_READS.with(|reads| {
            let reads = reads.borrow();
            assert_eq!(
                (reads.broker_inspections, reads.fingerprints[&issue_sources]),
                (1, 1),
                "one source poll shares its broker read across repo/worktree scopes and fingerprints Issues/Specs sources once"
            );
            #[cfg(windows)]
            for root in &roots {
                assert_eq!(
                    reads.path_metadata_probes.get(&root.join("lib.rs")).copied().unwrap_or(0),
                    0,
                    "a regular file's parent enumeration already supplies its metadata"
                );
            }
        });
        let targets: Vec<_> = roots
            .iter()
            .map(|root| {
                RefreshTarget::overlay(
                    repo_hash.as_str(),
                    compute_worktree_hash(root).unwrap().as_str(),
                    REFRESH_FILE_SCOPES,
                )
            })
            .collect();
        let before = broker.inspect().unwrap();
        // A successful cache refresh can rewrite transport metadata while the
        // canonical content revision remains unchanged.
        std::fs::write(cache_root.join("refresh-meta.json"), "{\"refreshed\":true}").unwrap();
        std::fs::write(roots[0].join("lib.rs"), "fn changed_source() {}\n").unwrap();
        poll_registered_project_index_sources(&broker, SourceLook::All).unwrap();
        REFRESH_SOURCE_READS.with(|reads| {
            let reads = reads.borrow();
            assert_eq!(
                (reads.broker_inspections, reads.fingerprints[&issue_sources]),
                (2, 2),
                "the next source poll must read fresh broker and source state"
            );
        });
        let after = broker.inspect().unwrap();
        let issue_target = RefreshTarget::base(repo_hash.as_str(), [RefreshScope::Issues]);
        assert_eq!(
            before.target(&issue_target).unwrap().desired_snapshot(),
            after.target(&issue_target).unwrap().desired_snapshot(),
            "cache transport rewrites must not resume unchanged failed input"
        );
        assert_eq!(
            before.target(&issue_target).unwrap().desired_epoch(),
            after.target(&issue_target).unwrap().desired_epoch()
        );
        let memory_target = RefreshTarget::base(repo_hash.as_str(), [RefreshScope::Memory]);
        assert_eq!(
            before.target(&memory_target).unwrap().desired_epoch(),
            after.target(&memory_target).unwrap().desired_epoch(),
            "repo sources must not alternate between worktree fallback paths"
        );
        assert_ne!(
            before.target(&targets[0]).unwrap().desired_snapshot(),
            after.target(&targets[0]).unwrap().desired_snapshot()
        );
        assert_eq!(
            before.target(&targets[1]).unwrap().desired_epoch(),
            after.target(&targets[1]).unwrap().desired_epoch()
        );
        assert_eq!(
            before.target(&targets[1]).unwrap().quiet_deadline_millis(),
            after.target(&targets[1]).unwrap().quiet_deadline_millis()
        );

        // Issue #8121: between those looks only what waits to stay quiet is
        // looked at. No file is listed for a target that does not.
        let quiet =
            RefreshBroker::open(temp.path().join("quiet"), Duration::from_secs(30)).unwrap();
        REFRESH_SOURCE_READS.with(|reads| *reads.borrow_mut() = RefreshSourceReads::default());
        poll_registered_project_index_sources(&quiet, SourceLook::Settling).unwrap();
        REFRESH_SOURCE_READS.with(|reads| assert!(reads.borrow().fingerprints.is_empty()));
        assert!(quiet.inspect().unwrap().target(&issue_target).is_none());
        std::fs::write(cache_root.join("source-revision"), "content-revision-2").unwrap();
        poll_registered_project_index_sources(&broker, SourceLook::Settling).unwrap();
        assert_ne!(
            after.target(&issue_target).unwrap().desired_snapshot(),
            broker
                .inspect()
                .unwrap()
                .target(&issue_target)
                .unwrap()
                .desired_snapshot(),
            "a change before the quiet deadline is seen"
        );

        std::fs::remove_file(cache_root.join("source-revision")).unwrap();
        let issue_dir = cache_root.join("7");
        std::fs::create_dir_all(issue_dir.join("sections")).unwrap();
        let meta_path = issue_dir.join("meta.json");
        std::fs::write(
            &meta_path,
            r#"{"title":"Legacy SPEC","state":"open","labels":["design"],"generation":"initial"}"#,
        )
        .unwrap();
        let body = format!("{}original ending", "x".repeat(2000));
        std::fs::write(issue_dir.join("body.md"), &body).unwrap();
        let section_path = issue_dir.join("sections/spec.md");
        std::fs::write(&section_path, "Full specification").unwrap();
        poll_registered_project_index_sources(&broker, SourceLook::All).unwrap();
        let legacy_before = broker
            .inspect()
            .unwrap()
            .target(&issue_target)
            .unwrap()
            .clone();
        std::fs::write(
            &meta_path,
            r#"{"title":"Legacy SPEC","state":"open","labels":["design"],"generation":"refreshed transport"}"#,
        )
        .unwrap();
        std::fs::write(cache_root.join("refresh-meta.json"), "{\"refreshed\":2}").unwrap();
        std::fs::write(issue_dir.join("body.md"), &body).unwrap();
        std::fs::write(&section_path, "Full specification").unwrap();
        poll_registered_project_index_sources(&broker, SourceLook::All).unwrap();
        let legacy_after = broker
            .inspect()
            .unwrap()
            .target(&issue_target)
            .unwrap()
            .clone();
        assert_eq!(
            (
                legacy_before.desired_snapshot(),
                legacy_before.desired_epoch()
            ),
            (
                legacy_after.desired_snapshot(),
                legacy_after.desired_epoch()
            ),
            "legacy cache transport rewrites must not resume unchanged input"
        );
        std::fs::write(&section_path, "Changed full specification").unwrap();
        poll_registered_project_index_sources(&broker, SourceLook::All).unwrap();
        let section_changed = broker
            .inspect()
            .unwrap()
            .target(&issue_target)
            .unwrap()
            .clone();
        assert_ne!(
            legacy_after.desired_snapshot(),
            section_changed.desired_snapshot()
        );
        std::fs::write(
            issue_dir.join("body.md"),
            format!("{}new ending", "x".repeat(2000)),
        )
        .unwrap();
        poll_registered_project_index_sources(&broker, SourceLook::All).unwrap();
        assert_ne!(
            section_changed.desired_snapshot(),
            broker
                .inspect()
                .unwrap()
                .target(&issue_target)
                .unwrap()
                .desired_snapshot(),
            "legacy full body edits beyond the Issue preview remain observable"
        );
    }

    #[test]
    fn reports_refresh_observes_both_durable_sources_and_coalesces_noop() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let repo = temp.path().join("repo");
        let hash = gwt_core::repo_hash::compute_repo_hash("https://github.com/example/reports.git");
        let scope: RefreshScope = serde_json::from_str("\"reports\"").expect("Reports scope");
        let paths = repo_scope_source_paths(scope, &repo, &hash);
        assert_eq!(paths.len(), 2);
        assert!(paths[0].ends_with("project-state/pm-reports.jsonl"));
        assert!(paths[1].ends_with("project-state/user-instructions.json"));
        let broker =
            RefreshBroker::open(temp.path().join("broker"), Duration::from_secs(30)).unwrap();
        let target = RefreshTarget::base(hash.as_str(), [scope]);
        submit_repo_source_refreshes(&broker, &repo, &hash).unwrap();
        let original = broker.inspect().unwrap().target(&target).unwrap().clone();
        submit_repo_source_refreshes(&broker, &repo, &hash).unwrap();
        assert_eq!(
            broker
                .inspect()
                .unwrap()
                .target(&target)
                .unwrap()
                .desired_epoch(),
            original.desired_epoch()
        );
        std::fs::create_dir_all(paths[0].parent().unwrap()).unwrap();
        for path in paths {
            let before = broker
                .inspect()
                .unwrap()
                .target(&target)
                .unwrap()
                .desired_epoch();
            std::fs::write(path, "new post").unwrap();
            submit_repo_source_refreshes(&broker, &repo, &hash).unwrap();
            assert!(
                broker
                    .inspect()
                    .unwrap()
                    .target(&target)
                    .unwrap()
                    .desired_epoch()
                    > before
            );
        }
    }

    #[test]
    fn playwright_fixtures_deserialize_into_project_index_status_view() {
        // SPEC-1939 T-IDX-109/110 Playwright e2e: pin the fixture format so
        // a regression in `ProjectIndexStatusView` deserialization is
        // caught before CI shells out a misshapen fixture into the GUI.
        for relative in [
            "../gwt/playwright/fixtures/index-status-repair-required.json",
            "../gwt/playwright/fixtures/index-status-error.json",
        ] {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(relative);
            let payload = std::fs::read_to_string(&path)
                .unwrap_or_else(|err| panic!("read fixture {}: {err}", path.display()));
            let view: ProjectIndexStatusView = serde_json::from_str(&payload)
                .unwrap_or_else(|err| panic!("parse fixture {}: {err}", path.display()));
            assert!(
                matches!(
                    view.state,
                    ProjectIndexStatusState::RepairRequired | ProjectIndexStatusState::Error
                ),
                "fixture {} must seed a non-trivial badge state",
                path.display()
            );
        }
    }

    #[test]
    fn aggregate_test_fixture_invalid_json_surfaces_error_state() {
        let _lock = GWT_INDEX_TEST_FIXTURE_ENV_MUTEX
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().expect("tempdir");
        let fixture_path = temp.path().join("status.json");
        std::fs::write(&fixture_path, "{ this is not json }").expect("write fixture");

        let _fixture_env = gwt_core::test_support::ScopedEnvOverride::set(
            GWT_INDEX_TEST_FIXTURE_ENV,
            fixture_path.as_os_str(),
        );
        let view = aggregate_project_index_status_for_path(temp.path());

        assert_eq!(view.state, ProjectIndexStatusState::Error);
        assert!(view.detail.contains("parse error"));
    }

    #[test]
    fn aggregated_status_cache_returns_cached_value_within_ttl() {
        let cache = AggregatedStatusCache::new(Duration::from_secs(60));
        let temp = tempfile::tempdir().expect("tempdir");
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));

        let value1 = {
            let calls = calls.clone();
            cache.get_or_compute(temp.path(), |_| {
                calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                ProjectIndexStatusView::new(ProjectIndexStatusState::Ready, "first")
            })
        };
        let value2 = {
            let calls = calls.clone();
            cache.get_or_compute(temp.path(), |_| {
                calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                ProjectIndexStatusView::new(ProjectIndexStatusState::Ready, "second")
            })
        };

        assert_eq!(value1.detail, "first");
        assert_eq!(value2.detail, "first", "second call should be cached");
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn aggregated_status_cache_recomputes_after_invalidate() {
        let cache = AggregatedStatusCache::new(Duration::from_secs(60));
        let temp = tempfile::tempdir().expect("tempdir");

        let _initial = cache.get_or_compute(temp.path(), |_| {
            ProjectIndexStatusView::new(ProjectIndexStatusState::Ready, "initial")
        });
        cache.invalidate(temp.path());
        let recomputed = cache.get_or_compute(temp.path(), |_| {
            ProjectIndexStatusView::new(ProjectIndexStatusState::Ready, "recomputed")
        });

        assert_eq!(recomputed.detail, "recomputed");
    }

    #[test]
    fn aggregated_status_cache_recomputes_after_ttl_expires() {
        // An entry is fresh only while `elapsed < ttl`, which no elapsed time
        // satisfies for a zero ttl: the entry is expired the moment it lands.
        let cache = AggregatedStatusCache::new(Duration::ZERO);
        let temp = tempfile::tempdir().expect("tempdir");

        let _initial = cache.get_or_compute(temp.path(), |_| {
            ProjectIndexStatusView::new(ProjectIndexStatusState::Ready, "initial")
        });
        let next = cache.get_or_compute(temp.path(), |_| {
            ProjectIndexStatusView::new(ProjectIndexStatusState::Ready, "next")
        });

        assert_eq!(next.detail, "next");
    }

    #[test]
    fn build_aggregated_status_view_reports_error_when_probe_fails() {
        let probes = vec![WorktreeProbeOutcome {
            input: WorktreeProbeInput {
                worktree_hash: "wtAhash".to_string(),
                branch: "develop".to_string(),
                path: PathBuf::from("/abs/wtA"),
            },
            status_payload: Err("runner exited 2".to_string()),
        }];

        let view = build_aggregated_status_view("asset-hash-12", &probes);

        assert_eq!(view.state, ProjectIndexStatusState::Error);
        assert!(
            view.detail.contains("runner exited 2"),
            "detail: {}",
            view.detail
        );
        assert_eq!(view.worktrees.len(), 1);
    }

    type FakeRebuildSpawnerCalls =
        std::sync::Arc<std::sync::Mutex<Vec<(IndexRebuildScope, Option<String>)>>>;

    struct FakeRebuildSpawner {
        calls: FakeRebuildSpawnerCalls,
        fail_at: Option<usize>,
    }

    impl IndexRebuildSpawner for FakeRebuildSpawner {
        fn rebuild(
            &self,
            _project_root: &Path,
            scope: IndexRebuildScope,
            worktree_hash: Option<&str>,
        ) -> Result<(), String> {
            let mut calls = self.calls.lock().unwrap();
            let idx = calls.len();
            calls.push((scope, worktree_hash.map(String::from)));
            if Some(idx) == self.fail_at {
                Err("synthetic failure".to_string())
            } else {
                Ok(())
            }
        }
    }

    fn unhealthy_status_with_specs_and_files_wt_a() -> ProjectIndexStatusView {
        let mut scopes = ProjectIndexScopes {
            specs: Some(ScopeHealthView::unhealthy("count_mismatch")),
            ..Default::default()
        };
        scopes.files.insert(
            "wtAhash".to_string(),
            ScopeHealthView::unhealthy("manifest_missing"),
        );
        ProjectIndexStatusView {
            state: ProjectIndexStatusState::RepairRequired,
            detail: "2 index scope(s) require repair".to_string(),
            repair_started_at: None,
            progress: None,
            scopes,
            worktrees: BTreeMap::new(),
            coverage: None,
            rebuild: None,
        }
    }

    #[test]
    fn startup_auto_repair_targets_only_current_worktree_file_scopes() {
        let current = tempfile::tempdir().expect("current worktree");
        let inactive = tempfile::tempdir().expect("inactive worktree");
        let current_hash = compute_worktree_hash(current.path())
            .expect("current hash")
            .to_string();
        let inactive_hash = compute_worktree_hash(inactive.path())
            .expect("inactive hash")
            .to_string();

        let mut scopes = ProjectIndexScopes {
            issues: Some(ScopeHealthView::unhealthy("missing")),
            specs: Some(ScopeHealthView::unhealthy("count_mismatch")),
            ..Default::default()
        };
        scopes.files.insert(
            current_hash.clone(),
            ScopeHealthView::unhealthy("manifest_missing"),
        );
        scopes.files_docs.insert(
            current_hash.clone(),
            ScopeHealthView::unhealthy("collection_missing"),
        );
        scopes.files.insert(
            inactive_hash.clone(),
            ScopeHealthView::unhealthy("manifest_missing"),
        );
        scopes.files_docs.insert(
            inactive_hash,
            ScopeHealthView::unhealthy("collection_missing"),
        );

        let targets = collect_unhealthy_rebuild_targets_for_project_root(&scopes, current.path());

        assert_eq!(
            targets,
            vec![
                (IndexRebuildScope::Issues, None),
                (IndexRebuildScope::Files, Some(current_hash.clone())),
            ]
        );
    }

    #[test]
    fn auto_repair_orchestrator_does_nothing_when_state_is_ready() {
        let initial = ProjectIndexStatusView::new(ProjectIndexStatusState::Ready, "ready");
        let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded_for_sink = recorded.clone();
        let handle = auto_repair_unhealthy_scopes(
            PathBuf::from("/tmp/never"),
            &initial,
            FakeRebuildSpawner {
                calls: calls.clone(),
                fail_at: None,
            },
            |_| ProjectIndexStatusView::new(ProjectIndexStatusState::Ready, "still ready"),
            move |view| recorded_for_sink.lock().unwrap().push(view),
        );

        assert!(handle.is_none(), "no thread should be spawned");
        assert!(calls.lock().unwrap().is_empty());
        assert!(recorded.lock().unwrap().is_empty());
    }

    #[test]
    fn auto_repair_orchestrator_emits_repairing_progression_and_finishes_ready() {
        let initial = unhealthy_status_with_specs_and_files_wt_a();
        let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded_for_sink = recorded.clone();

        let handle = auto_repair_unhealthy_scopes(
            PathBuf::from("/tmp/test-project"),
            &initial,
            FakeRebuildSpawner {
                calls: calls.clone(),
                fail_at: None,
            },
            |_| ProjectIndexStatusView::new(ProjectIndexStatusState::Ready, "ready after rebuild"),
            move |view| recorded_for_sink.lock().unwrap().push(view),
        )
        .expect("orchestrator thread spawned");
        handle.join().expect("orchestrator thread joined");

        let calls_snapshot = calls.lock().unwrap().clone();
        assert_eq!(
            calls_snapshot,
            vec![
                (IndexRebuildScope::Specs, None),
                (IndexRebuildScope::Files, Some("wtAhash".to_string())),
            ]
        );

        let events = recorded.lock().unwrap().clone();
        assert_eq!(events.len(), 4, "expect 4 events: 0/2, 1/2, 2/2, ready");
        assert_eq!(events[0].state, ProjectIndexStatusState::Repairing);
        assert_eq!(events[0].progress.unwrap().scopes_done, 0);
        assert_eq!(events[0].progress.unwrap().scopes_total, 2);
        assert_eq!(events[1].state, ProjectIndexStatusState::Repairing);
        assert_eq!(events[1].progress.unwrap().scopes_done, 1);
        assert_eq!(events[2].state, ProjectIndexStatusState::Repairing);
        assert_eq!(events[2].progress.unwrap().scopes_done, 2);
        assert_eq!(events[3].state, ProjectIndexStatusState::Ready);
        assert_eq!(events[3].detail, "ready after rebuild");
    }

    #[test]
    fn auto_repair_orchestrator_stops_at_first_failure_with_error_state() {
        let initial = unhealthy_status_with_specs_and_files_wt_a();
        let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded_for_sink = recorded.clone();

        let handle = auto_repair_unhealthy_scopes(
            PathBuf::from("/tmp/test-project"),
            &initial,
            FakeRebuildSpawner {
                calls: calls.clone(),
                fail_at: Some(0),
            },
            |_| ProjectIndexStatusView::new(ProjectIndexStatusState::Ready, "should not be used"),
            move |view| recorded_for_sink.lock().unwrap().push(view),
        )
        .expect("orchestrator thread spawned");
        handle.join().expect("orchestrator thread joined");

        // First scope failed → exactly one call recorded.
        let calls_snapshot = calls.lock().unwrap().clone();
        assert_eq!(calls_snapshot.len(), 1);

        let events = recorded.lock().unwrap().clone();
        assert_eq!(events.len(), 2, "expect Repairing(0/N) then Error");
        assert_eq!(events[0].state, ProjectIndexStatusState::Repairing);
        assert_eq!(events[1].state, ProjectIndexStatusState::Error);
        assert!(events[1].detail.contains("synthetic failure"));
    }

    /// Issue #8121: every Issues-window reload chains this refresh. While the
    /// marker is inside its TTL no sync runs, so the corpus must not be scanned.
    #[test]
    fn fresh_knowledge_refresh_reads_only_the_marker() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().expect("tempdir");
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let repo = temp.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        init_git_repo_with_origin(&repo);
        let repo_hash = detect_repo_hash(&repo).expect("repo hash");
        let cache_root = crate::issue_cache::issue_cache_root_for_repo_hash(&repo_hash);
        std::fs::create_dir_all(cache_root.join("7")).unwrap();
        std::fs::write(
            cache_root.join("refresh-meta.json"),
            serde_json::json!({
                "last_full_refresh": gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(), "ttl_minutes": 15,
            })
            .to_string(),
        )
        .unwrap();

        crate::issue_cache::take_issue_source_fingerprint_scans();
        let refreshed = crate::knowledge_bridge::refresh_knowledge_bridge_cache(&repo, false)
            .expect("fresh refresh");
        assert!(!refreshed, "a fresh marker runs no sync");
        assert_eq!(
            crate::issue_cache::take_issue_source_fingerprint_scans(),
            0,
            "a fresh marker requires no complete Issue payload scan"
        );
    }

    #[test]
    fn fresh_issue_claim_uses_canonical_revision_without_full_payload_scans() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().expect("tempdir");
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let repo = temp.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        init_git_repo_with_origin(&repo);
        run_git_at(
            &repo,
            &[
                "-c",
                "user.name=Native latency",
                "-c",
                "user.email=native@example.invalid",
                "commit",
                "--allow-empty",
                "-m",
                "init",
            ],
        );
        let repo_hash = detect_repo_hash(&repo).expect("repo hash");
        let cache_root = crate::issue_cache::issue_cache_root_for_repo_hash(&repo_hash);
        gwt_github::Cache::new(cache_root.clone())
            .write_snapshot(&gwt_github::IssueSnapshot {
                author_login: None,
                number: gwt_github::IssueNumber(7),
                title: "Unchanged".into(),
                body: "body".into(),
                labels: vec![],
                state: gwt_github::IssueState::Closed,
                updated_at: gwt_github::UpdatedAt::new("2026-11-12T00:00:00Z"),
                comments: vec![],
            })
            .unwrap();
        std::fs::write(
            cache_root.join("refresh-meta.json"),
            serde_json::json!({
                "last_full_refresh": gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(), "ttl_minutes": 15,
            })
            .to_string(),
        )
        .unwrap();
        let revision = std::fs::read_to_string(cache_root.join("source-revision")).unwrap();
        let source = crate::issue_cache::issue_cache_source_fingerprint(&cache_root)
            .unwrap()
            .unwrap();
        let index_root = temp.path().join("index");
        let issues = index_root.join(repo_hash.as_str()).join("issues");
        std::fs::create_dir_all(&issues).unwrap();
        std::fs::write(
            issues.join("meta.json"),
            serde_json::json!({
                "source_cache_revision": revision, "issue_cache_fingerprint": source.fingerprint,
            })
            .to_string(),
        )
        .unwrap();
        let broker = RefreshBroker::open(temp.path().join("broker"), Duration::ZERO).unwrap();
        submit_issue_index_refresh(&broker, repo_hash.as_str()).unwrap();
        let claim = broker
            .claim_next()
            .unwrap()
            .expect("claimable without a real-time wait");
        crate::issue_cache::take_issue_source_fingerprint_scans();
        execute_claimed_project_index_refresh_with(claim, &repo, &index_root, &PanicRunnerSpawner)
            .expect("fresh unchanged Issue claim");
        assert_eq!(
            crate::issue_cache::take_issue_source_fingerprint_scans(),
            0,
            "fresh TTL and canonical UUID metadata require no complete Issue payload scans"
        );
    }

    /// semantic-search-infrastructure AC-132, issue-spec-store AC-026.
    #[test]
    fn a_startup_refresh_without_github_goes_on_with_the_local_copy_and_reports_it() {
        use gwt_core::{error_ledger, test_support::ScopedEnvOverride};
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().expect("tempdir");
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        // No request can leave: the `gh` this names does not exist.
        let _gh = ScopedEnvOverride::set("GWT_TEST_GH", temp.path().join("no-gh"));
        let repo = temp.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        init_git_repo_with_origin(&repo);
        run_git_at(
            &repo,
            &[
                "-c",
                "user.name=Offline",
                "-c",
                "user.email=offline@example.invalid",
                "commit",
                "--allow-empty",
                "-m",
                "init",
            ],
        );
        let repo_hash = detect_repo_hash(&repo).expect("repo hash");
        let cache_root = crate::issue_cache::issue_cache_root_for_repo_hash(&repo_hash);
        let cache = gwt_github::Cache::new(cache_root.clone());
        // It never saw a full refresh, so the startup asks GitHub.
        cache
            .write_snapshot(&gwt_github::IssueSnapshot {
                author_login: None,
                number: gwt_github::IssueNumber(7),
                title: "Kept".into(),
                body: "body".into(),
                labels: vec![],
                state: gwt_github::IssueState::Open,
                updated_at: gwt_github::UpdatedAt::new("2026-11-12T00:00:00Z"),
                comments: vec![],
            })
            .unwrap();
        let revision = std::fs::read_to_string(cache_root.join("source-revision")).unwrap();
        let index_root = temp.path().join("index");
        let index_meta = index_root.join(repo_hash.as_str()).join("issues/meta.json");
        std::fs::create_dir_all(index_meta.parent().unwrap()).unwrap();
        let indexed = serde_json::json!({"source_cache_revision": revision}).to_string();
        std::fs::write(&index_meta, &indexed).unwrap();
        let broker = RefreshBroker::open(temp.path().join("broker"), Duration::ZERO).unwrap();
        let target = RefreshTarget::base(repo_hash.as_str(), [RefreshScope::Issues]);
        broker
            .submit(RefreshIntent {
                protocol_version: REFRESH_INTENT_PROTOCOL_VERSION,
                target: target.clone(),
                desired_epoch: 7,
                desired_snapshot: "snapshot-7".to_string(),
                priority: JobPriority::Background,
                reason: RefreshReason::Startup,
                resource_class: RefreshResourceClass::Embedding,
            })
            .unwrap();
        let claim = broker.claim_next().unwrap().expect("claimable");

        execute_claimed_project_index_refresh_with(claim, &repo, &index_root, &PanicRunnerSpawner)
            .expect("the startup goes on without GitHub");

        let snapshot = broker.inspect().unwrap();
        let refreshed = snapshot.target(&target).unwrap();
        assert_eq!(refreshed.completed_epoch(), Some(7));
        assert_eq!(refreshed.last_error(), None);
        let kept = cache.load_entry(gwt_github::IssueNumber(7)).unwrap();
        assert_eq!(kept.snapshot.title, "Kept");
        assert_eq!(std::fs::read_to_string(&index_meta).unwrap(), indexed);
        let reported = error_ledger::list_since(None).unwrap();
        assert!(
            reported
                .iter()
                .any(|row| row.kind == error_ledger::ErrorKind::CacheRefreshFailure),
            "{reported:?}"
        );
    }

    /// semantic-search-infrastructure FR-456.
    #[test]
    fn background_build_starts_only_with_time_left_after_a_long_wait() {
        let now = Instant::now();
        let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(now);
        let long = Duration::from_secs(20);
        let background = JobPriority::Background;
        assert!(!waited_too_long_to_build(background, long), "no limit");
        let _quantum = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
            now + Duration::from_secs(40),
        );
        assert!(waited_too_long_to_build(background, long));
        assert!(!waited_too_long_to_build(JobPriority::ManualRebuild, long));
        // Without a wait it is this refresh's own time: it goes on.
        assert!(!waited_too_long_to_build(background, Duration::ZERO));
        let _clock =
            gwt_core::operation_deadline::ScopedOperationClock::set(now - Duration::from_secs(20));
        assert!(!waited_too_long_to_build(background, long), "enough left");
    }

    /// semantic-search-infrastructure FR-457.
    #[test]
    fn a_file_refresh_leaves_the_issues_to_a_turn_of_their_own() {
        use gwt_core::{error_ledger, test_support::ScopedEnvOverride};
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().expect("tempdir");
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let _gh = ScopedEnvOverride::set("GWT_TEST_GH", temp.path().join("no-gh"));
        let repo = temp.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        init_git_repo_with_origin(&repo);
        run_git_at(
            &repo,
            &[
                "-c",
                "user.name=Files",
                "-c",
                "user.email=files@example.invalid",
                "commit",
                "--allow-empty",
                "-m",
                "init",
            ],
        );
        let repo_hash = detect_repo_hash(&repo).expect("repo hash");
        // A turn takes no time on a clock that stands still, so no rest follows it.
        struct StoppedClock;
        impl gwt_core::index::broker::RefreshBrokerClock for StoppedClock {
            fn now_millis(&self) -> u64 {
                1_800_000_000_000
            }
        }
        let broker = RefreshBroker::open_with_clock(
            temp.path().join("broker"),
            Duration::ZERO,
            std::sync::Arc::new(StoppedClock),
        )
        .unwrap();
        broker
            .submit(RefreshIntent {
                protocol_version: REFRESH_INTENT_PROTOCOL_VERSION,
                target: RefreshTarget::base(repo_hash.as_str(), REFRESH_FILE_SCOPES),
                desired_epoch: 7,
                desired_snapshot: "snapshot-7".to_string(),
                priority: JobPriority::Background,
                reason: RefreshReason::Startup,
                resource_class: RefreshResourceClass::Embedding,
            })
            .unwrap();
        let claim = broker.claim_next().unwrap().expect("claimable");

        // This computer has no search tools, so the file build fails at once.
        execute_claimed_project_index_refresh_with(
            claim,
            &repo,
            &temp.path().join("index"),
            &PanicRunnerSpawner,
        )
        .expect_err("no search tools");

        let reported = error_ledger::list_since(None).unwrap();
        assert!(
            !reported
                .iter()
                .any(|row| row.kind == error_ledger::ErrorKind::CacheRefreshFailure),
            "GitHub was asked in the turn of the files: {reported:?}"
        );
        let issues = RefreshTarget::base(repo_hash.as_str(), [RefreshScope::Issues]);
        let due = |broker: &RefreshBroker| {
            broker
                .inspect()
                .unwrap()
                .target(&issues)
                .expect("the old copy of the Issues is queued, whatever became of the files")
                .quiet_deadline_millis()
        };
        let first = due(&broker).expect("it waits for its turn");

        // Later turns of the files neither push it back nor wake it early.
        let index_root = temp.path().join("index");
        let queue = || queue_due_issue_refresh(&broker, &repo, &index_root, &repo_hash).unwrap();
        queue();
        assert_eq!(due(&broker), Some(first));
        let claim = broker
            .claim_next_where(|target| *target == issues)
            .unwrap()
            .expect("the Issues get their turn");
        claim.fail("no luck").unwrap();
        queue();
        assert_eq!(due(&broker), None, "the rest after a failure stands");
    }

    #[test]
    fn issue_index_source_mismatch_requires_startup_rebuild() {
        let temp = tempfile::tempdir().expect("tempdir");
        let repo_hash =
            gwt_core::repo_hash::compute_repo_hash("https://github.com/example/gwt.git");
        let cache_root = temp.path().join("issue-cache");
        let snapshot = gwt_github::IssueSnapshot {
            author_login: None,
            number: gwt_github::IssueNumber(2867),
            title: "Recent Projects".to_string(),
            body: "workspace home".to_string(),
            labels: vec!["bug".to_string()],
            state: gwt_github::IssueState::Closed,
            updated_at: gwt_github::UpdatedAt::new("2026-05-23T00:00:00Z"),
            comments: vec![],
        };
        gwt_github::Cache::new(cache_root.clone())
            .write_snapshot(&snapshot)
            .expect("write cache");

        let index_root = temp.path().join("index");
        let issues_dir = index_root.join(repo_hash.as_str()).join("issues");
        std::fs::create_dir_all(&issues_dir).expect("issues dir");
        std::fs::write(
            issues_dir.join("meta.json"),
            serde_json::json!({
                "schema_version": 1,
                "last_full_refresh": gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
                "ttl_minutes": 15,
                "source_cache_fingerprint": "stale",
                "source_document_count": 1,
            })
            .to_string(),
        )
        .expect("write meta");

        assert!(
            issue_index_needs_rebuild_for_cache(&index_root, &repo_hash, &cache_root)
                .expect("rebuild decision"),
            "startup must rebuild issues when source cache fingerprint differs from index meta",
        );
        let source = crate::issue_cache::issue_cache_source_fingerprint(&cache_root)
            .expect("source fingerprint")
            .expect("source");
        let revision_path = cache_root.join("source-revision");
        let revision = std::fs::read_to_string(&revision_path).expect("canonical revision");
        std::fs::write(
            issues_dir.join("meta.json"),
            serde_json::json!({
                "source_cache_fingerprint": "unified-record-fingerprint",
                "issue_cache_fingerprint": source.fingerprint,
                "source_cache_revision": revision,
            })
            .to_string(),
        )
        .expect("current published metadata");
        crate::issue_cache::take_issue_source_fingerprint_scans();
        assert!(
            !issue_index_needs_rebuild_for_cache(&index_root, &repo_hash, &cache_root)
                .expect("current source")
        );
        assert_eq!(
            crate::issue_cache::take_issue_source_fingerprint_scans(),
            0,
            "equal known UUIDs do not re-read all Issue bodies"
        );
        std::fs::write(&revision_path, uuid::Uuid::new_v4().to_string()).unwrap();
        assert!(issue_index_needs_rebuild_for_cache(&index_root, &repo_hash, &cache_root).unwrap());
        assert_eq!(
            crate::issue_cache::take_issue_source_fingerprint_scans(),
            0,
            "changed known UUIDs only need a nonempty valid source guard"
        );
        for invalid in [None, Some("not-a-uuid")] {
            match invalid {
                None => std::fs::remove_file(&revision_path).unwrap(),
                Some(value) => std::fs::write(&revision_path, value).unwrap(),
            }
            assert!(
                !issue_index_needs_rebuild_for_cache(&index_root, &repo_hash, &cache_root).unwrap()
            );
            assert_eq!(
                crate::issue_cache::take_issue_source_fingerprint_scans(),
                1,
                "unversioned or invalid sources retain the complete fingerprint fallback"
            );
        }
        std::fs::write(&revision_path, &revision).unwrap();
        std::fs::write(
            issues_dir.join("repair.json"),
            serde_json::json!({
                "last_error": "BUILD_INCOMPLETE", "fingerprint": source.fingerprint,
                "refresh_run_id": "own-run", "expected_budget_interruption": {
                    "fingerprint": source.fingerprint, "run_id": "own-run",
                },
            })
            .to_string(),
        )
        .expect("budget interrupted after metadata publication");
        assert!(
            issue_index_needs_rebuild_for_cache(&index_root, &repo_hash, &cache_root)
                .expect("known interruption must resume and clear the marker")
        );
        assert_eq!(
            crate::issue_cache::take_issue_source_fingerprint_scans(),
            1,
            "known interruption keeps the complete nonempty-source check even after metadata publication"
        );
        std::fs::remove_dir_all(cache_root.join("2867")).unwrap();
        assert!(
            !issue_index_needs_rebuild_for_cache(&index_root, &repo_hash, &cache_root).unwrap(),
            "an empty source must not resume even a known interrupted build"
        );
        std::fs::remove_file(issues_dir.join("repair.json")).unwrap();
        std::fs::write(&revision_path, uuid::Uuid::new_v4().to_string()).unwrap();
        assert!(
            !issue_index_needs_rebuild_for_cache(&index_root, &repo_hash, &cache_root).unwrap(),
            "a changed UUID does not make an empty source indexable"
        );
        std::fs::create_dir_all(cache_root.join("2867")).unwrap();
        std::fs::write(cache_root.join("2867/meta.json"), "not-json").unwrap();
        assert!(
            !issue_index_needs_rebuild_for_cache(&index_root, &repo_hash, &cache_root).unwrap(),
            "numeric directories without a parseable Issue meta remain an empty source"
        );
    }

    #[test]
    fn project_index_status_view_serializes_aggregated_scopes_and_worktrees() {
        let mut scopes = ProjectIndexScopes {
            issues: Some(ScopeHealthView::ready(42)),
            specs: Some(ScopeHealthView::unhealthy("count_mismatch")),
            ..Default::default()
        };
        scopes
            .files
            .insert("wtAhash".to_string(), ScopeHealthView::ready(310));
        scopes.files_docs.insert(
            "wtBhash".to_string(),
            ScopeHealthView::unhealthy("manifest_missing"),
        );

        let mut worktrees: BTreeMap<String, WorktreeMeta> = BTreeMap::new();
        worktrees.insert(
            "wtAhash".to_string(),
            WorktreeMeta {
                branch: "develop".to_string(),
                path: "/abs/wtA".to_string(),
            },
        );
        worktrees.insert(
            "wtBhash".to_string(),
            WorktreeMeta {
                branch: "feature/x".to_string(),
                path: "/abs/wtB".to_string(),
            },
        );

        let view = ProjectIndexStatusView {
            state: ProjectIndexStatusState::Repairing,
            detail: "rebuilding 1/4".to_string(),
            repair_started_at: None,
            progress: Some(RebuildProgress {
                scopes_done: 1,
                scopes_total: 4,
            }),
            scopes,
            worktrees,
            coverage: None,
            rebuild: None,
        };

        let payload = serde_json::to_value(&view).expect("serialize aggregated view");

        assert_eq!(payload["state"], "repairing");
        assert_eq!(payload["scopes"]["issues"]["healthy"], true);
        assert_eq!(payload["scopes"]["issues"]["document_count"], 42);
        assert_eq!(payload["scopes"]["specs"]["repair_required"], true);
        assert_eq!(payload["scopes"]["specs"]["reason"], "count_mismatch");
        assert_eq!(payload["scopes"]["files"]["wtAhash"]["healthy"], true);
        assert_eq!(
            payload["scopes"]["files-docs"]["wtBhash"]["reason"],
            "manifest_missing"
        );
        assert_eq!(payload["worktrees"]["wtAhash"]["branch"], "develop");
        assert_eq!(payload["worktrees"]["wtBhash"]["path"], "/abs/wtB");
    }

    #[test]
    fn run_coordinated_index_job_runs_the_owner_build() {
        let temp = tempfile::tempdir().expect("tempdir");
        let coordinator =
            IndexCoordinator::open(temp.path().join("coordinator")).expect("open coordinator");
        let run = run_coordinated_index_job_with_coordinator(
            &coordinator,
            "ownertestrepo001",
            "files",
            Some("wt001"),
            JobPriority::Background,
            None,
            || Ok(BuildStep::Done(7)),
        )
        .expect("owner build succeeds");
        match run {
            CoordinatedRun::Ran(value) => assert_eq!(value, 7),
            CoordinatedRun::Coalesced => panic!("no concurrent job exists"),
        }
    }

    #[test]
    fn run_coordinated_index_job_propagates_build_failures() {
        let temp = tempfile::tempdir().expect("tempdir");
        let coordinator =
            IndexCoordinator::open(temp.path().join("coordinator")).expect("open coordinator");
        let error = run_coordinated_index_job_with_coordinator::<()>(
            &coordinator,
            "failtestrepo0001",
            "issues",
            None,
            JobPriority::Background,
            None,
            || Err("boom".to_string()),
        )
        .expect_err("build failure propagates");
        assert_eq!(error, "boom");
    }

    #[test]
    fn issues_build_has_a_deadline_and_bounded_heavy_lease() {
        let temp = tempfile::tempdir().unwrap();
        let coordinator = IndexCoordinator::open(temp.path()).unwrap();
        run_coordinated_index_job_with_coordinator(
            &coordinator,
            "issues-deadline",
            "issues",
            None,
            JobPriority::Background,
            None,
            || {
                let deadline =
                    gwt_core::operation_deadline::current().expect("issues build deadline");
                assert!(
                    // test-hygiene: allow-wall-clock-deadline An upper bound on what is left; load only shortens it.
                    deadline.saturating_duration_since(Instant::now()) <= Duration::from_secs(600)
                );
                let lease = coordinator.heavy_lease_status().unwrap();
                assert!(lease.remaining_ms.unwrap() <= 600_000);
                Ok(BuildStep::Done(()))
            },
        )
        .unwrap();
        assert!(gwt_core::operation_deadline::current().is_none());
    }

    #[test]
    fn run_coordinated_index_job_resumes_after_a_yield() {
        let temp = tempfile::tempdir().expect("tempdir");
        let coordinator =
            IndexCoordinator::open(temp.path().join("coordinator")).expect("open coordinator");
        let mut calls = 0;
        let run = run_coordinated_index_job_with_coordinator(
            &coordinator,
            "yieldtestrepo001",
            "files",
            Some("wt002"),
            JobPriority::Background,
            None,
            || {
                calls += 1;
                if calls == 1 {
                    Ok(BuildStep::Yielded)
                } else {
                    Ok(BuildStep::Done(()))
                }
            },
        )
        .expect("yielded build resumes");
        assert!(matches!(run, CoordinatedRun::Ran(())));
        assert_eq!(calls, 2, "the build must re-run after releasing the lease");
    }

    #[test]
    fn run_coordinated_index_job_coalesces_into_a_running_equivalent_job() {
        use gwt_core::index_coordinator::{IndexCoordinator, JobAdmission, JobOutcome, TargetKey};
        let tmp = tempfile::tempdir().expect("tempdir");
        let coordinator_root = tmp.path().join("coordinator");
        let coordinator =
            IndexCoordinator::open(&coordinator_root).expect("open isolated coordinator");
        let started = tmp.path().join("owner-started");
        let started_for_thread = started.clone();
        let owner_coordinator_root = coordinator_root.clone();

        let owner = std::thread::spawn(move || {
            let coordinator =
                IndexCoordinator::open(owner_coordinator_root).expect("open owner coordinator");
            let key = TargetKey::repo_shared("coalescetestrepo", "specs");
            let guard = match coordinator
                .request_job(
                    &key,
                    JobPriority::Background,
                    std::time::Duration::from_secs(5),
                )
                .expect("request job")
            {
                JobAdmission::Owner(guard) => guard,
                JobAdmission::Joined(_) => panic!("owner thread must win the target"),
            };
            std::fs::write(&started_for_thread, b"started").expect("write marker");
            // PR #3301 review: only release after the joiner is registered,
            // so the main thread can never race into ownership.
            gwt_core::test_support::wait_until("the joiner is registered", || {
                guard.waiter_count().expect("waiter count") > 0
            });
            guard.complete(JobOutcome::Completed).expect("complete");
        });

        gwt_core::test_support::wait_until("the owner started", || started.exists());
        let run = run_coordinated_index_job_with_coordinator::<()>(
            &coordinator,
            "coalescetestrepo",
            "specs",
            None,
            JobPriority::Background,
            None,
            || panic!("a coalesced caller must not run its own build"),
        )
        .expect("coalesced join succeeds");
        assert!(matches!(run, CoordinatedRun::Coalesced));
        owner.join().expect("owner thread");
    }
}
