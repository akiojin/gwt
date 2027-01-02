//! Active Work / Workspace projection view builders split out of
//! `app_runtime/mod.rs` for SPEC-3064 Phase 1 (Pass 2).
//!
//! Owns:
//! - The wire-format mappers for workspace status / lifecycle / event kinds
//!   (`workspace_status_category_wire`, `workspace_work_event_kind_wire`, ...)
//! - The Active Work projection view pipeline
//!   (`active_work_projection_from_saved_with_journal`,
//!   `active_work_items_from_projection`,
//!   `attach_registry_sessions_to_active_works`,
//!   `assign_and_merge_workspace_groups`, merge/remote-only marking, ...)
//! - Workspace resume-context derivation
//!   (`workspace_resume_context_from_projection` /
//!   `workspace_resume_context_from_journal` and the branch-existence checks
//!   consumed by `wizard.rs` through `super`)
//! - Launch-side projection persistence helpers
//!   (`save_start_work_workspace_projection`,
//!   `save_resumed_workspace_projection`)
//! - [`AppRuntime::schedule_active_work_projection_refresh`] and the projection
//!   reply / broadcast / prune handlers
//!
//! Behavior-preserving move: `INFLIGHT_LAUNCH_TTL` / `inflight_launch_key`
//! are launch-side and stay in `mod.rs` (Pass 2 moves them to `launch.rs`).

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

#[path = "workspace_watcher.rs"]
mod watcher;
pub(crate) use watcher::WorkspaceProjectionPatchPrepared;

use gwt::cli::hook::health::ManagedHookFailureSnapshot;

use super::{
    active_agent_summary_from_session, current_git_branch, local_branch_exists,
    merge_active_sessions_into_projection, normalize_branch_name, origin_remote_ref,
    retain_live_workspace_agents, workspace_cleanup_candidate_for_projection, ActiveAgentSession,
    AppRuntime, BackendEvent, ClientId, OutboundEvent, ProjectContext, ProjectTabRuntime,
    UserEvent, WindowProcessStatus, WorkspaceResumeContext,
};

#[derive(Debug, Clone, Copy)]
pub(crate) struct ActiveWorkProjectionProfile {
    pub(crate) source_event: &'static str,
    pub(crate) composed_state: &'static str,
    pub(crate) cache_hit: bool,
    pub(crate) lock_wait_ms: u64,
    pub(crate) parse_ms: u64,
    pub(crate) clone_ms: u64,
    pub(crate) serialization_ms: u64,
    pub(crate) projection_ms: u64,
}

impl Default for ActiveWorkProjectionProfile {
    fn default() -> Self {
        Self {
            source_event: "other",
            composed_state: "other",
            cache_hit: false,
            lock_wait_ms: 0,
            parse_ms: 0,
            clone_ms: 0,
            serialization_ms: 0,
            projection_ms: 0,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct PreparedActiveWorkDispatch {
    pub(crate) context: ProjectContext,
    pub(crate) payload: Arc<str>,
    pub(crate) profile: ActiveWorkProjectionProfile,
}

#[derive(Debug, Clone)]
pub(crate) struct PreparedActiveWorkProjection {
    projection: gwt::ActiveWorkProjectionView,
    dispatch: PreparedActiveWorkDispatch,
    memo: Option<Arc<ActiveWorkProjectionMemo>>,
}

#[derive(Debug, Clone)]
pub(crate) struct ActiveWorkProjectionPrepared {
    pub(crate) context: ProjectContext,
    pub(crate) project_root: PathBuf,
    pub(crate) tab_id: String,
    pub(crate) generation: u64,
    pub(crate) profile: ActiveWorkProjectionProfile,
    pub(crate) local_activity: Option<gwt::LocalAgentActivityView>,
    pub(crate) result: Result<Option<PreparedActiveWorkProjection>, String>,
    pub(crate) load_error: Option<gwt_core::WorkspaceStateLoadError>,
}

#[derive(Debug, Default)]
pub(crate) struct ActiveWorkProjectionCommit {
    pub(crate) prepared_dispatch: Option<PreparedActiveWorkDispatch>,
    pub(crate) local_activity: Option<OutboundEvent>,
    pub(crate) profile: Option<ActiveWorkProjectionProfile>,
}

#[derive(Debug, Clone, Copy)]
struct RuntimeHookProjectionProfileContext {
    source_event: &'static str,
    composed_state: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LocalAgentActivityCandidate {
    owner: gwt::daemon_subscriber::ProjectOwnerIdentity,
    window_id: String,
    session_id: String,
    runtime_incarnation: u64,
    child_pid: u32,
    worktree_path: PathBuf,
    is_pm: bool,
}

struct LocalAgentActivityRequest {
    context: ProjectContext,
    candidates: Vec<LocalAgentActivityCandidate>,
    sessions_dir: PathBuf,
    owner: Option<gwt::daemon_subscriber::ProjectOwnerIdentity>,
}

#[derive(Default)]
struct LocalAgentActivityRefresh {
    running: bool,
    pending: Option<LocalAgentActivityRequest>,
    latest: Option<gwt::LocalAgentActivityView>,
    /// Signalled when the observer has no request left (#8121).
    settled: Arc<std::sync::Condvar>,
}

// A census takes tens of milliseconds. Past this bound the build proceeds with
// the census it has; its completion still rejects a superseded one.
const LOCAL_AGENT_ACTIVITY_SETTLE_TIMEOUT: Duration = Duration::from_millis(500);

/// Issue #8121: the census a Work build embeds. Every refresh requests a
/// census and then a build; a build that read the latest census immediately
/// embedded the previous one, was rejected as superseded when the requested
/// census differed, and ran a second time. Waiting for the observer keeps it
/// the only writer of `latest`.
fn settled_local_agent_activity(
    refresh: &Mutex<LocalAgentActivityRefresh>,
    timeout: Duration,
) -> Option<gwt::LocalAgentActivityView> {
    let state = lock_recover(refresh);
    let settled = Arc::clone(&state.settled);
    let (state, _) = settled
        .wait_timeout_while(state, timeout, |state| {
            state.running || state.pending.is_some()
        })
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    state.latest.clone()
}

/// Called only by the blocking projection workers. The inventory supplies
/// actual child PID/start proof; the captured authenticated owner fences
/// restoration remnants and another host's otherwise live Session.
fn observe_local_agent_activity(
    context: &ProjectContext,
    candidates: &[LocalAgentActivityCandidate],
    sessions_dir: &Path,
    owner: Option<&gwt::daemon_subscriber::ProjectOwnerIdentity>,
) -> Option<gwt::LocalAgentActivityView> {
    let owner = owner.or_else(|| candidates.first().map(|candidate| &candidate.owner));
    let host_pid = owner.map_or_else(std::process::id, |owner| owner.pid);
    let host_started_at = gwt::process::host_process_start_time(host_pid)
        .filter(|start| *start > 0 && owner.is_none_or(|owner| owner.host_started_at == *start));
    let observed_at = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_millis();
    let mut activity = gwt::LocalAgentActivityView {
        project_key: context.project_key.to_string(),
        host_id: host_started_at
            .map(|started| format!("{host_pid}:{started}"))
            .unwrap_or_else(|| format!("{host_pid}:unknown")),
        observed_at,
        agents: None,
    };
    let Some(host_started_at) = host_started_at else {
        return Some(activity);
    };
    let inventory = if candidates.is_empty() {
        gwt::session_inventory::SessionInventory::default()
    } else {
        gwt::session_inventory::observe_sessions(&context.project_root, sessions_dir)
    };
    if inventory
        .uncertainties
        .iter()
        .any(|uncertainty| uncertainty.session_id.is_none())
    {
        return Some(activity);
    }
    let pm_status = candidates
        .iter()
        .any(|candidate| candidate.is_pm)
        .then(|| {
            gwt::pm_current::latest_status(&context.project_root)
                .ok()
                .flatten()
                .filter(|status| {
                    status
                        .stale_minutes(gwt_core::timestamp::UtcTimestamp::now())
                        .is_none()
                })
        })
        .flatten();
    let mut agents = Vec::new();
    let mut seen_processes = HashSet::new();
    for candidate in candidates {
        if owner.is_some_and(|owner| &candidate.owner != owner)
            || gwt_agent::validate_session_id_path_component(&candidate.session_id).is_err()
            || inventory.uncertainties.iter().any(|uncertainty| {
                uncertainty.session_id.as_deref() == Some(candidate.session_id.as_str())
            })
        {
            continue;
        }
        let Some(observed) = inventory.sessions.iter().find(|observed| {
            observed.host_pid == host_pid
                && observed.session_id == candidate.session_id
                && observed.child_pid == candidate.child_pid
                && projection_worktree_paths_match(
                    &observed.worktree_path,
                    &candidate.worktree_path,
                )
        }) else {
            continue;
        };
        let Ok(runtime) = gwt_agent::SessionRuntimeState::load(
            &gwt_agent::runtime_state_path_for_pid(sessions_dir, host_pid, &candidate.session_id),
        ) else {
            continue;
        };
        let Ok(session) =
            gwt_agent::Session::load(&sessions_dir.join(format!("{}.toml", candidate.session_id)))
        else {
            continue;
        };
        let Ok(identity) = gwt_agent::SessionExecutionIdentity::from_session(&session) else {
            continue;
        };
        if session.id != candidate.session_id
            || session.linked_issue_number != observed.issue_number
            || runtime.execution_identity != identity
            || runtime.runtime_incarnation != Some(candidate.runtime_incarnation)
            || runtime.host_started_at != Some(host_started_at)
            || runtime.child_pid != Some(candidate.child_pid)
            || runtime.child_started_at != Some(observed.child_started_at)
            || !seen_processes.insert((observed.child_pid, observed.child_started_at))
        {
            continue;
        }
        let status = pm_status.as_ref().filter(|_| candidate.is_pm);
        agents.push(gwt::LocalAgentActivityAgentView {
            window_id: candidate.window_id.clone(),
            session_id: candidate.session_id.clone(),
            runtime_incarnation: candidate.runtime_incarnation,
            issue_number: observed.issue_number,
            is_pm: candidate.is_pm,
            current_task: status.map(|status| {
                status
                    .items
                    .iter()
                    .map(|item| item.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" · ")
            }),
            next_trigger: status.map(|status| status.next_trigger.clone()),
            user_action: status.and_then(|status| status.user_action.clone()),
            review_dispatch: session.review_dispatch,
            agent_name: session.agent_name.clone(),
            verification: gwt::cli::verification_record::session_verification_view(
                &session.worktree_path,
                &session.id,
            ),
        });
    }
    agents.sort_by(|left, right| {
        right
            .is_pm
            .cmp(&left.is_pm)
            .then_with(|| left.window_id.cmp(&right.window_id))
    });
    activity.agents = Some(agents);
    Some(activity)
}

#[derive(Clone)]
struct ActiveWorkProjectionPrepareInput {
    pub(crate) context: ProjectContext,
    project_root: PathBuf,
    tab_id: String,
    tab: ProjectTabRuntime,
    sessions: Vec<ActiveAgentSession>,
    running_windows: HashSet<String>,
    local_agent_candidates: Vec<LocalAgentActivityCandidate>,
    local_agent_owner: Option<gwt::daemon_subscriber::ProjectOwnerIdentity>,
    local_activity_refresh: Arc<Mutex<LocalAgentActivityRefresh>>,
    sessions_dir: PathBuf,
    issue_link_cache_dir: PathBuf,
    session_ledger_cache: Arc<Mutex<crate::session_ledger_cache::SessionLedgerCache>>,
    work_items_cache: Arc<Mutex<gwt_core::workspace_projection::WorkItemsCache>>,
    work_known_branch_refs: Option<HashSet<String>>,
    work_merged_branches: Option<HashMap<String, gwt_core::timestamp::UtcTimestamp>>,
    work_dirty_branches: Option<HashSet<String>>,
    work_live_process_branches: Option<HashSet<String>>,
    work_cleanup_ready_branches: Option<HashMap<String, String>>,
    work_tip_subjects: Option<HashMap<String, String>>,
    work_pr_titles: Option<HashMap<String, String>>,
    work_ai_summaries: Option<HashMap<String, String>>,
    local_worktree_branches: Option<HashSet<String>>,
    profile_context: Option<RuntimeHookProjectionProfileContext>,
    memo: Option<Arc<ActiveWorkProjectionMemo>>,
    /// The dependency manifest the previous capture left behind (#8121).
    /// Shared with the project's refresh state so it survives across
    /// prepares; a capture replaces it with the manifest it produced.
    dependency_manifest: Arc<Mutex<Option<Arc<ActiveWorkProjectionDependencyManifest>>>>,
    /// Completed Works' execution diagnoses from the previous build (#8121),
    /// shared with the project's refresh state like the manifest above.
    completed_diagnoses: Arc<Mutex<Arc<CompletedWorkDiagnoses>>>,
    /// The project's newest requested generation, shared with its refresh
    /// state, and the generation this input runs as (#8121). `None` outside
    /// the refresh broker.
    latest_generation: Arc<std::sync::atomic::AtomicU64>,
    run_generation: Option<u64>,
}

impl ActiveWorkProjectionPrepareInput {
    /// Issue #8121: a newer request arrived after this run started. The
    /// broker discards whatever such a run produces, so the run stops at its
    /// next phase boundary instead of building a result nobody receives.
    fn overtaken(&self) -> bool {
        self.run_generation.is_some_and(|generation| {
            self.latest_generation
                .load(std::sync::atomic::Ordering::Relaxed)
                != generation
        })
    }
}

// Diagnosis also observes live processes/Git and health has time-based expiry.
// Recheck those inputs at least once per second of requested refreshes; hits
// never extend this lifetime. Fingerprinted file/runtime changes bypass it.
const ACTIVE_WORK_PROJECTION_MEMO_MAX_AGE: Duration = Duration::from_secs(1);

#[derive(Debug)]
struct ActiveWorkProjectionMemo {
    fingerprint: ActiveWorkProjectionFingerprint,
    diagnosis_dependencies: gwt::cli::execution_state::ProjectionDiagnosisDependencies,
    computed_at: Instant,
}

#[derive(Debug, PartialEq, Eq)]
struct ActiveWorkProjectionFingerprint {
    runtime: serde_json::Value,
    files: Vec<ProjectionDependencyStamp>,
}

/// A Session record is replaced, never written in place, so its directory moves
/// with it. A computer keeps ten thousand records, and each build asked the disk
/// about all of them twice (Issue #8631). Windows may write the time of a
/// directory late, so there each record is still looked at.
const SESSIONS_STAND_WITH_THEIR_DIRECTORY: bool = cfg!(unix);

/// The time of a directory moves in steps of up to 10 ms.
const DIRECTORY_TIME_STEP: Duration = Duration::from_millis(20);

/// Whether a change after `looked_at` gives the directory another time than the
/// one `stamp` has.
fn directory_time_has_passed(stamp: Option<(SystemTime, u64)>, looked_at: SystemTime) -> bool {
    let Some((modified, _)) = stamp else {
        return true;
    };
    // Whole seconds are all some file systems write.
    let whole = modified
        .duration_since(SystemTime::UNIX_EPOCH)
        .is_ok_and(|time| time.subsec_nanos() == 0);
    let step = if whole {
        Duration::from_secs(2)
    } else {
        DIRECTORY_TIME_STEP
    };
    looked_at
        .duration_since(modified)
        .is_ok_and(|age| age >= step)
}

/// Let the time of the last Session record that was replaced pass, and say
/// since when it has. A build often starts because of that record.
fn await_sessions_directory_time(sessions_dir: &Path) -> SystemTime {
    if SESSIONS_STAND_WITH_THEIR_DIRECTORY {
        let stamp = projection_dependency_stamp(sessions_dir).ok().flatten();
        let age = stamp.and_then(|(modified, _)| modified.elapsed().ok());
        if let Some(rest) = age.and_then(|age| DIRECTORY_TIME_STEP.checked_sub(age)) {
            std::thread::sleep(rest);
        }
    }
    SystemTime::now()
}

type ProjectionDependencyStamp = (PathBuf, Option<(SystemTime, u64)>);

/// One enumerated dependency tree from a fingerprint capture: the files it
/// contributed and the pre-enumeration stamp of every directory it visited.
#[derive(Debug, Clone)]
struct ProjectionDependencyScanUnit {
    files: Vec<PathBuf>,
    directories: Vec<ProjectionDependencyStamp>,
}

type ProjectionDependencyScanUnits = HashMap<usize, HashMap<PathBuf, ProjectionDependencyScanUnit>>;

/// The dependency manifest a capture leaves behind (#8121). The next
/// capture re-enumerates only the trees whose directory stamps moved;
/// every other tree's file list is reused verbatim. Verification is the
/// same (mtime, len) stamp comparison [`projection_dependencies_unchanged`]
/// already trusts after a build, so reuse never weakens the freshness
/// check: a reused tree is one whose directories provably did not change
/// since the enumeration that produced it, and every file in it is still
/// re-stamped for the fingerprint itself.
#[derive(Debug)]
struct ActiveWorkProjectionDependencyManifest {
    runtime_state_dir: PathBuf,
    issue_link_cache_dir: PathBuf,
    hook_revision: usize,
    /// Roots with their resolved scopes, sorted by root.
    roots: Vec<(PathBuf, gwt_core::paths::ProjectScope)>,
    units: ProjectionDependencyScanUnits,
    /// Per root, a digest of the stamps of the files this capture enumerated
    /// under it: its skill state and its trusted store, or the absent root.
    worktree_digests: HashMap<PathBuf, u64>,
}

/// Issue #8121: a build diagnosed the execution state of every Work row, and
/// most rows belong to Works that completed long ago. A completed Work's
/// diagnosis is carried to the next build while the files it is read from
/// stand: the worktree's skill state and trusted store, which the fingerprint
/// capture has already stamped, and the row's Session record. Inputs outside those files (another worktree's owner ledger, a stop request, Git
/// status) reach a carried row when it is diagnosed again, at the latest
/// after this long.
const COMPLETED_WORK_DIAGNOSIS_CARRY_MAX_AGE: Duration = Duration::from_secs(30);

type CompletedWorkDiagnosisKey = (PathBuf, Option<String>);

#[derive(Debug, Clone)]
struct CarriedCompletedWorkDiagnosis {
    dependencies: u64,
    computed_at: Instant,
    view: gwt::WorkspaceExecutionDiagnosisView,
}

type CompletedWorkDiagnoses = HashMap<CompletedWorkDiagnosisKey, CarriedCompletedWorkDiagnosis>;

/// One build's use of the previous build's completed-Work diagnoses.
struct CompletedWorkDiagnosisReuse<'a> {
    previous: &'a CompletedWorkDiagnoses,
    next: std::cell::RefCell<CompletedWorkDiagnoses>,
    worktree_digests: &'a HashMap<PathBuf, u64>,
    sessions_dir: &'a Path,
    now: Instant,
}

impl CompletedWorkDiagnosisReuse<'_> {
    fn diagnosis(
        &self,
        worktree: &Path,
        session_id: Option<&str>,
        diagnose: impl FnOnce() -> gwt::WorkspaceExecutionDiagnosisView,
    ) -> gwt::WorkspaceExecutionDiagnosisView {
        use std::hash::{Hash, Hasher};
        let session_id = session_id.map(str::trim).filter(|id| !id.is_empty());
        // A worktree the capture did not stamp has nothing to be judged by.
        let Some(worktree_digest) = self.worktree_digests.get(worktree) else {
            return diagnose();
        };
        let session_stamp = session_id.map(|id| {
            projection_dependency_stamp(&self.sessions_dir.join(format!("{id}.toml")))
                .ok()
                .flatten()
        });
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (worktree_digest, session_stamp).hash(&mut hasher);
        let dependencies = hasher.finish();
        let key = (worktree.to_path_buf(), session_id.map(str::to_string));
        let carried = self.previous.get(&key).filter(|carried| {
            carried.dependencies == dependencies
                && self.now.saturating_duration_since(carried.computed_at)
                    < COMPLETED_WORK_DIAGNOSIS_CARRY_MAX_AGE
        });
        let entry = carried.cloned().unwrap_or_else(|| {
            #[cfg(test)]
            COMPLETED_WORK_DIAGNOSES_COMPUTED.with(|count| count.set(count.get() + 1));
            CarriedCompletedWorkDiagnosis {
                dependencies,
                computed_at: self.now,
                view: diagnose(),
            }
        });
        let view = entry.view.clone();
        self.next.borrow_mut().insert(key, entry);
        view
    }
}

#[cfg(test)]
thread_local! {
    static COMPLETED_WORK_DIAGNOSES_COMPUTED: std::cell::Cell<usize> =
        const { std::cell::Cell::new(0) };
}

/// Enumerates projection dependency trees, reusing the units of a previous
/// manifest whose directories are unchanged.
struct ProjectionDependencyScan<'a> {
    previous: Option<&'a ProjectionDependencyScanUnits>,
    built: ProjectionDependencyScanUnits,
}

impl<'a> ProjectionDependencyScan<'a> {
    fn new(previous: Option<&'a ActiveWorkProjectionDependencyManifest>, reusable: bool) -> Self {
        Self {
            previous: if reusable {
                previous.map(|manifest| &manifest.units)
            } else {
                None
            },
            built: HashMap::new(),
        }
    }

    fn scan(
        &mut self,
        path: &Path,
        depth: usize,
        overtaken: impl Fn() -> bool,
    ) -> std::io::Result<(Vec<PathBuf>, Vec<ProjectionDependencyStamp>)> {
        let built = self.built.entry(depth).or_default();
        if let Some(unit) = built.get(path) {
            return Ok((unit.files.clone(), unit.directories.clone()));
        }
        if let Some(unit) = self
            .previous
            .and_then(|units| units.get(&depth))
            .and_then(|units| units.get(path))
        {
            if projection_dependencies_unchanged(&unit.directories, &overtaken) {
                built.insert(path.to_path_buf(), unit.clone());
                return Ok((unit.files.clone(), unit.directories.clone()));
            }
        }
        #[cfg(test)]
        PROJECTION_DEPENDENCY_ENUMERATIONS.with(|count| count.set(count.get() + 1));
        let mut files = Vec::new();
        let mut directories = Vec::new();
        projection_dependency_files(path, depth, &mut files, &mut directories, &overtaken)?;
        built.insert(
            path.to_path_buf(),
            ProjectionDependencyScanUnit {
                files: files.clone(),
                directories: directories.clone(),
            },
        );
        Ok((files, directories))
    }
}

#[cfg(test)]
thread_local! {
    static PROJECTION_DEPENDENCY_ENUMERATIONS: std::cell::Cell<usize> =
        const { std::cell::Cell::new(0) };
}

impl ActiveWorkProjectionFingerprint {
    /// Whether a Session record that was replaced after `looked_at`, when this
    /// capture began, changes the next one.
    fn tells_sessions_apart(&self, sessions_dir: &Path, looked_at: SystemTime) -> bool {
        !SESSIONS_STAND_WITH_THEIR_DIRECTORY
            || self
                .files
                .binary_search_by(|(path, _)| path.as_path().cmp(sessions_dir))
                .is_ok_and(|index| directory_time_has_passed(self.files[index].1, looked_at))
    }

    fn capture(
        input: &ActiveWorkProjectionPrepareInput,
        items: &gwt_core::workspace_projection::WorkItemsProjection,
        local_activity: Option<&gwt::LocalAgentActivityView>,
    ) -> Option<(Self, Vec<ProjectionDependencyStamp>)> {
        Self::capture_with_manifest(input, items, local_activity, None)
            .map(|(fingerprint, directories, _)| (fingerprint, directories))
    }

    fn capture_with_manifest(
        input: &ActiveWorkProjectionPrepareInput,
        items: &gwt_core::workspace_projection::WorkItemsProjection,
        local_activity: Option<&gwt::LocalAgentActivityView>,
        previous: Option<&ActiveWorkProjectionDependencyManifest>,
    ) -> Option<(
        Self,
        Vec<ProjectionDependencyStamp>,
        Arc<ActiveWorkProjectionDependencyManifest>,
    )> {
        fn sorted(values: &Option<HashSet<String>>) -> Option<std::collections::BTreeSet<&str>> {
            values
                .as_ref()
                .map(|set| set.iter().map(String::as_str).collect())
        }
        // A refresh may be superseded while loading Work or during the
        // dependency walk. Never publish a partial manifest to its successor.
        if input.overtaken() {
            return None;
        }
        let mut sessions = input.sessions.iter().collect::<Vec<_>>();
        sessions.sort_by(|left, right| left.window_id.cmp(&right.window_id));
        let runtime = serde_json::json!({
            "generation": input.context.generation,
            "local_agent_activity": local_activity.map(|activity| (&activity.host_id, &activity.agents)),
            "title": input.tab.title,
            "names": agent_names_for_tab(&input.tab),
            "sessions": sessions.iter().map(|s| (
                &s.window_id, &s.session_id, &s.agent_id, &s.branch_name,
                &s.display_name, &s.worktree_path, &s.agent_project_root,
                &s.runtime_target, &s.tab_id,
            )).collect::<Vec<_>>(),
            "running_windows": input.running_windows.iter().collect::<std::collections::BTreeSet<_>>(),
            "refs": sorted(&input.work_known_branch_refs),
            "merged": input.work_merged_branches,
            "dirty": sorted(&input.work_dirty_branches),
            "live": sorted(&input.work_live_process_branches),
            "cleanup": input.work_cleanup_ready_branches,
            "subjects": input.work_tip_subjects,
            "prs": input.work_pr_titles,
            "summaries": input.work_ai_summaries,
            "local": sorted(&input.local_worktree_branches),
        });
        let project_scope = gwt_core::paths::resolve_project_scope(&input.project_root);
        let project_hash = &project_scope.hash;
        let works = gwt_core::paths::gwt_workspace_work_items_path(project_hash);
        let mut paths = vec![
            works.with_extension("detachments.json"),
            gwt_core::workspace_projection::workspace_work_items_overlay_path(&works),
            works,
            gwt_core::paths::gwt_workspace_projection_path(project_hash),
            gwt_core::paths::gwt_workspace_journal_path(project_hash),
        ];
        // Enumerate only projection dependencies, never the whole HOME. Missing
        // directories are inputs too; any other I/O error disables memoization.
        let runtime_state_dir =
            gwt_agent::session::runtime_state_dir_for_pid(&input.sessions_dir, std::process::id());
        let mut listed = vec![
            (runtime_state_dir.clone(), 0),
            (input.issue_link_cache_dir.join("issue-links"), 0),
            (gwt_core::paths::gwt_error_ledger_dir(), 0),
        ];
        if SESSIONS_STAND_WITH_THEIR_DIRECTORY {
            paths.push(input.sessions_dir.clone());
        } else {
            listed.push((input.sessions_dir.clone(), 0));
        }
        let hook_revision = gwt::cli::hook::health::managed_hook_health_dependency_revision();
        let root_paths = std::iter::once(input.project_root.as_path())
            .chain(input.sessions.iter().map(|s| s.worktree_path.as_path()))
            .chain(
                items
                    .work_items
                    .iter()
                    .flat_map(|item| &item.execution_containers)
                    .filter_map(|container| container.worktree_path.as_deref()),
            )
            .collect::<HashSet<_>>();
        // A root that does not exist has no repository to resolve and every
        // path under it is absent, so its own stamp stands for all of them.
        // The stamp moves when the root appears, and that capture resolves
        // and stamps the root path by path again.
        let mut absent_roots = HashSet::new();
        let mut roots = Vec::with_capacity(root_paths.len());
        for root in root_paths {
            if input.overtaken() {
                return None;
            }
            let absent = projection_dependency_stamp(root).ok()?.is_none();
            let scope = if root == input.project_root {
                project_scope.clone()
            } else if absent {
                gwt_core::paths::ProjectScope {
                    hash: gwt_core::repo_hash::compute_path_hash(root),
                    source: gwt_core::paths::ProjectScopeSource::PathFallback,
                }
            } else {
                gwt_core::paths::resolve_project_scope(root)
            };
            if absent {
                absent_roots.insert(root);
            }
            roots.push((root.to_path_buf(), scope));
        }
        roots.sort_by(|left, right| left.0.cmp(&right.0));
        // The previous manifest is reusable only when everything that
        // decides the enumeration structure is unchanged: the fixed scan
        // roots, the root set with its resolved scopes, and the hook
        // dependency revision. A hook audit that discovered new dependency
        // paths bumps the revision, so those paths are re-enumerated in
        // full, exactly as before this differencing.
        let reusable = previous.is_some_and(|manifest| {
            manifest.runtime_state_dir == runtime_state_dir
                && manifest.issue_link_cache_dir == input.issue_link_cache_dir
                && manifest.hook_revision == hook_revision
                && manifest.roots == roots
        });
        let mut scan = ProjectionDependencyScan::new(previous, reusable);
        let mut directories = Vec::new();
        let mut worktree_files = Vec::with_capacity(roots.len());
        for (directory, depth) in listed {
            let (files, stamps) = scan.scan(&directory, depth, || input.overtaken()).ok()?;
            paths.extend(files);
            directories.extend(stamps);
        }
        for (root, scope) in &roots {
            if input.overtaken() {
                return None;
            }
            if absent_roots.contains(root.as_path()) {
                directories.push((root.clone(), None));
                paths.push(root.clone());
                worktree_files.push((root.clone(), vec![root.clone()]));
                // Hook health also reads outside the worktree: the user
                // home, the scope's work notes, an ancestor checkout.
                paths.extend(
                    gwt::cli::hook::health::managed_hook_health_dependency_paths(root, &scope.hash)
                        .into_iter()
                        .filter(|path| !path.starts_with(root)),
                );
                continue;
            }
            let (mut own_files, stamps) = scan
                .scan(&root.join(".gwt/skill-state"), 2, || input.overtaken())
                .ok()?;
            paths.extend(own_files.iter().cloned());
            directories.extend(stamps);
            paths.extend(
                gwt::cli::hook::health::managed_hook_health_dependency_paths(root, &scope.hash),
            );
            // The trusted store keys on the strict identity `detect_repo_hash`
            // returns: the path's own repository origin, never a nested bare
            // repository or a path fallback.
            if matches!(
                scope.source,
                gwt_core::paths::ProjectScopeSource::Repository(
                    gwt_core::repo_hash::RepoIdentitySource::Origin
                )
            ) {
                let trusted = gwt::cli::trusted_store::trusted_dir_for_worktree_with_repo_hash(
                    root,
                    &scope.hash,
                );
                let (files, stamps) = scan.scan(&trusted, 2, || input.overtaken()).ok()?;
                own_files.extend(files.iter().cloned());
                paths.extend(files);
                directories.extend(stamps);
            }
            worktree_files.push((root.clone(), own_files));
        }
        paths.sort();
        paths.dedup();
        let mut files = Vec::with_capacity(paths.len());
        for path in paths {
            if input.overtaken() {
                return None;
            }
            let stamp = projection_dependency_stamp(&path).ok()?;
            files.push((path, stamp));
        }
        let worktree_digests = worktree_files
            .into_iter()
            .map(|(root, mut own_files)| {
                use std::hash::{Hash, Hasher};
                own_files.sort();
                let mut hasher = std::collections::hash_map::DefaultHasher::new();
                for path in own_files {
                    let stamp = files
                        .binary_search_by(|(stamped, _)| stamped.cmp(&path))
                        .ok()
                        .map(|index| files[index].1);
                    (path, stamp).hash(&mut hasher);
                }
                (root, hasher.finish())
            })
            .collect();
        let manifest = Arc::new(ActiveWorkProjectionDependencyManifest {
            runtime_state_dir,
            issue_link_cache_dir: input.issue_link_cache_dir.clone(),
            hook_revision,
            roots,
            units: scan.built,
            worktree_digests,
        });
        Some((Self { runtime, files }, directories, manifest))
    }
}

fn projection_dependency_stamp(path: &Path) -> std::io::Result<Option<(SystemTime, u64)>> {
    match std::fs::metadata(path) {
        Ok(meta) => Ok(Some((meta.modified()?, meta.len()))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn projection_dependencies_unchanged(
    stamps: &[ProjectionDependencyStamp],
    overtaken: impl Fn() -> bool,
) -> bool {
    stamps.iter().all(|(path, before)| {
        !overtaken() && projection_dependency_stamp(path).is_ok_and(|after| after == *before)
    })
}

fn projection_work_items_stamp(project_root: &Path) -> Option<[Option<(SystemTime, u64)>; 3]> {
    let path = gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(project_root);
    Some([
        projection_dependency_stamp(&path).ok()?,
        projection_dependency_stamp(&path.with_extension("detachments.json")).ok()?,
        // Issue #8121: a host appends Work updates beside an unchanged file.
        projection_dependency_stamp(
            &gwt_core::workspace_projection::workspace_work_items_overlay_path(&path),
        )
        .ok()?,
    ])
}

fn projection_dependency_files(
    path: &Path,
    depth: usize,
    files: &mut Vec<PathBuf>,
    directories: &mut Vec<ProjectionDependencyStamp>,
    overtaken: &impl Fn() -> bool,
) -> std::io::Result<()> {
    // A superseded walk must not install a partial unit in the manifest.
    if overtaken() {
        return Err(std::io::ErrorKind::Interrupted.into());
    }
    // A directory stamp from before enumeration detects additions and
    // removals without enumerating the directory again after the build.
    directories.push((path.to_path_buf(), projection_dependency_stamp(path)?));
    let entries = match std::fs::read_dir(path) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            files.push(path.to_path_buf());
            return Ok(());
        }
        Err(error) => return Err(error),
    };
    for entry in entries {
        if overtaken() {
            return Err(std::io::ErrorKind::Interrupted.into());
        }
        let entry = entry?;
        let kind = entry.file_type()?;
        let path = entry.path();
        if kind.is_dir() && depth > 0 {
            projection_dependency_files(&path, depth - 1, files, directories, overtaken)?;
        } else if kind.is_file()
            && matches!(
                path.extension().and_then(|ext| ext.to_str()),
                Some("toml" | "json" | "jsonl")
            )
        {
            files.push(path);
        }
    }
    Ok(())
}

#[derive(Default)]
struct ActiveWorkProjectionProjectRefresh {
    latest_generation: u64,
    running_generation: Option<u64>,
    pending: Option<(u64, ActiveWorkProjectionPrepareInput)>,
    memo: Option<Arc<ActiveWorkProjectionMemo>>,
    close_cache_current: bool,
    local_activity_refresh: Arc<Mutex<LocalAgentActivityRefresh>>,
    dependency_manifest: Arc<Mutex<Option<Arc<ActiveWorkProjectionDependencyManifest>>>>,
    completed_diagnoses: Arc<Mutex<Arc<CompletedWorkDiagnoses>>>,
    /// Mirrors `latest_generation` for the worker that is running (#8121).
    latest_generation_signal: Arc<std::sync::atomic::AtomicU64>,
    /// The PM status file state the last PM-driven rebuild was requested for
    /// (#8121). `None` until the first PM notification of this project.
    pm_status_stamp: Option<PmStatusFileStamp>,
}

/// Length and modification time of `pm-status.jsonl`; `None` while absent.
type PmStatusFileStamp = Option<(u64, Option<std::time::SystemTime>)>;

#[derive(Default)]
pub(crate) struct ActiveWorkProjectionRefreshBroker {
    next_generation: u64,
    projects: HashMap<PathBuf, ActiveWorkProjectionProjectRefresh>,
    pending_cache_evictions: HashSet<PathBuf>,
}

fn projection_worktree_path_key(path: &Path) -> PathBuf {
    let mut key = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if key.file_name().is_some() {
                    key.pop();
                } else if !path.is_absolute() {
                    key.push(component.as_os_str());
                }
            }
            _ => key.push(component.as_os_str()),
        }
    }
    key
}

fn projection_worktree_paths_match(left: &Path, right: &Path) -> bool {
    left == right || projection_worktree_path_key(left) == projection_worktree_path_key(right)
}

fn workspace_status_category_wire(
    category: gwt_core::workspace_projection::WorkspaceStatusCategory,
) -> &'static str {
    use gwt_core::workspace_projection::WorkspaceStatusCategory;

    match category {
        WorkspaceStatusCategory::Active => "active",
        WorkspaceStatusCategory::Idle => "idle",
        WorkspaceStatusCategory::Blocked => "blocked",
        WorkspaceStatusCategory::Done => "done",
        WorkspaceStatusCategory::Unknown => "unknown",
    }
}

pub(super) fn workspace_work_status_category(
    item: &gwt_core::workspace_projection::WorkItem,
) -> &'static str {
    // SPEC-2359 W-12 FR-352: discarded is a terminal state distinct from Done.
    if item.discarded {
        "discarded"
    } else {
        workspace_status_category_wire(item.status_category)
    }
}

/// SPEC-2359 Phase W-12 (FR-349): map the agent-session Work lifecycle state
/// to its snake_case wire string for [`gwt::ActiveWorkItemView::lifecycle_state`].
fn work_active_lifecycle_state_wire(
    state: gwt_core::workspace_projection::WorkActiveLifecycleState,
) -> &'static str {
    use gwt_core::workspace_projection::WorkActiveLifecycleState;

    match state {
        WorkActiveLifecycleState::Active => "active",
        WorkActiveLifecycleState::Paused => "paused",
        WorkActiveLifecycleState::Done => "done",
        WorkActiveLifecycleState::Discarded => "discarded",
    }
}

pub(super) const WORKSPACE_OVERVIEW_JOURNAL_LIMIT: usize = 8;
pub(super) const WORKSPACE_CLEANUP_EVENT_ID: &str = "__workspace_cleanup__";

#[cfg(test)]
pub(super) fn active_work_projection_from_saved(
    projection: gwt_core::workspace_projection::WorkspaceProjection,
) -> gwt::ActiveWorkProjectionView {
    let cleanup_candidate = projection
        .cleanup_candidate(false)
        .map(active_work_cleanup_candidate_view_from_candidate);
    active_work_projection_from_saved_with_journal(
        projection,
        Vec::new(),
        Vec::new(),
        cleanup_candidate,
    )
}

pub(super) fn active_work_projection_from_saved_with_journal(
    projection: gwt_core::workspace_projection::WorkspaceProjection,
    journal_entries: Vec<gwt::WorkspaceJournalEntryView>,
    works: Vec<gwt::WorkspaceHistoryView>,
    cleanup_candidate: Option<gwt::ActiveWorkCleanupCandidateView>,
) -> gwt::ActiveWorkProjectionView {
    let project_root = projection.project_root.clone();
    let mut agents = projection
        .agents
        .iter()
        .filter(|agent| {
            agent.is_assigned() || workspace_agent_summary_work_id(&project_root, agent).is_some()
        })
        .map(active_work_agent_view_from_summary)
        .collect::<Vec<_>>();
    agents.sort_by(|left, right| {
        active_work_agent_priority_rank(left)
            .cmp(&active_work_agent_priority_rank(right))
            .then_with(|| left.display_name.cmp(&right.display_name))
            .then_with(|| left.session_id.cmp(&right.session_id))
    });
    let active_agents = agents
        .iter()
        .filter(|agent| agent.status_category == "active")
        .count();
    let blocked_agents = agents
        .iter()
        .filter(|agent| agent.status_category == "blocked")
        .count();
    let agent_branch = agents.iter().find_map(|agent| agent.branch.clone());
    let agent_worktree = agents.iter().find_map(|agent| agent.worktree_path.clone());
    let status_category =
        workspace_status_category_wire(projection.effective_status_category()).to_string();
    let (branch, worktree_path, pr_number, pr_url, pr_state, pr_created_at) =
        match projection.git_details.as_ref() {
            Some(details) => (
                details.branch.clone().or(agent_branch),
                details
                    .worktree_path
                    .as_ref()
                    .map(|path| path.display().to_string())
                    .or(agent_worktree),
                details.pr_number,
                details.pr_url.clone(),
                details.pr_state.clone(),
                details
                    .pr_created_at
                    .map(|created_at| created_at.to_rfc3339()),
            ),
            None => (agent_branch, agent_worktree, None, None, None, None),
        };
    let mut unassigned_agents = projection
        .agents
        .iter()
        .filter(|agent| {
            agent.is_unassigned() && workspace_agent_summary_work_id(&project_root, agent).is_none()
        })
        .map(active_work_agent_view_from_summary)
        .collect::<Vec<_>>();
    unassigned_agents.sort_by(|left, right| {
        left.display_name
            .cmp(&right.display_name)
            .then_with(|| left.session_id.cmp(&right.session_id))
    });
    // SPEC-3075: surface the agent-declared `title-summary` purpose recorded in
    // the journal so historical Works whose WorkItem title is only the branch
    // still get a human-readable rail summary.
    let journal_title_by_session = journal_title_summary_by_session(&journal_entries);
    let active_works =
        active_work_items_from_projection(&projection, &agents, &works, &journal_title_by_session);
    let active_work_count = active_works.len();

    gwt::ActiveWorkProjectionView {
        board_predecessors: Default::default(),
        id: projection.id,
        title: projection.title,
        status_category,
        status_text: projection.status_text,
        summary: projection.summary,
        progress_summary: projection.progress_summary,
        owner: projection.owner,
        next_action: projection.next_action,
        active_agents,
        blocked_agents,
        branch,
        worktree_path,
        pr_number,
        pr_url,
        pr_state,
        pr_created_at,
        board_refs: projection.board_refs,
        journal_entries,
        works,
        cleanup_candidate,
        managed_hook_health: None,
        local_agent_activity: None,
        active_work_count,
        active_works,
        agents,
        unassigned_agents,
    }
}

fn empty_active_work_projection_view(
    tab_id: &str,
    tab_title: &str,
) -> gwt::ActiveWorkProjectionView {
    gwt::ActiveWorkProjectionView {
        board_predecessors: Default::default(),
        id: tab_id.to_string(),
        title: format!("{tab_title} Work"),
        status_category: "idle".to_string(),
        status_text: String::new(),
        summary: None,
        progress_summary: None,
        owner: None,
        next_action: None,
        active_agents: 0,
        blocked_agents: 0,
        branch: None,
        worktree_path: None,
        pr_number: None,
        pr_url: None,
        pr_state: None,
        pr_created_at: None,
        board_refs: Vec::new(),
        journal_entries: Vec::new(),
        works: Vec::new(),
        cleanup_candidate: None,
        managed_hook_health: None,
        local_agent_activity: None,
        active_work_count: 0,
        active_works: Vec::new(),
        agents: Vec::new(),
        unassigned_agents: Vec::new(),
    }
}

fn active_work_projection_from_live_sessions(
    tab_id: &str,
    tab_title: &str,
    sessions: &[&ActiveAgentSession],
    managed_hook_health: Option<gwt::ManagedHookHealthView>,
) -> Option<gwt::ActiveWorkProjectionView> {
    let first = sessions.first()?;
    let active_agents = sessions.len();
    let working = sessions
        .iter()
        .filter(|session| !gwt::pm_registry::is_canonical_pm_worktree(&session.worktree_path))
        .collect::<Vec<_>>();
    let now = gwt_core::timestamp::UtcTimestamp::now();
    let mut agents = sessions
        .iter()
        .map(|session| {
            let summary = active_agent_summary_from_session(session, now);
            active_work_agent_view_from_summary(&summary)
        })
        .collect::<Vec<_>>();
    agents.sort_by(|left, right| {
        left.display_name
            .cmp(&right.display_name)
            .then_with(|| left.session_id.cmp(&right.session_id))
    });
    let active_works = working.first().map(|first| gwt::ActiveWorkItemView {
        linked_issue_numbers: Vec::new(),
        id: tab_id.to_string(),
        title: format!("{tab_title} Work"),
        status_category: "active".to_string(),
        status_text: if working.len() == 1 {
            "1 active agent".to_string()
        } else {
            format!("{} active agents", working.len())
        },
        summary: None,
        progress_summary: None,
        work_summary: None,
        owner: None,
        next_action: Some("Check Board for latest updates".to_string()),
        active_agents: working.len(),
        blocked_agents: 0,
        branch: Some(first.branch_name.clone()),
        worktree_path: Some(first.worktree_path.display().to_string()),
        managed_hook_health: None,
        pr_number: None,
        pr_url: None,
        pr_state: None,
        board_refs: Default::default(),
        agents: agents.clone(),
        works: Vec::new(),
        lifecycle_state: work_active_lifecycle_state_wire(
            gwt_core::workspace_projection::recompute_work_active_lifecycle(
                gwt_core::workspace_projection::WorkAgentRuntime::Running,
                None,
            ),
        )
        .to_string(),
        closed_at: None,
        session_agent_total: 0,
        merged_into_base: false,
        workspace_key: None,
        remote_only: false,
        done_equivalent: false,
        cleanup_candidate: None,
        cleanup_blocked_reason: None,
        updated_at: now.to_rfc3339_seconds(),
    });
    let active_works = active_works.into_iter().collect::<Vec<_>>();
    Some(gwt::ActiveWorkProjectionView {
        board_predecessors: Default::default(),
        id: tab_id.to_string(),
        title: format!("{tab_title} workspace"),
        status_category: "active".to_string(),
        status_text: if active_agents == 1 {
            "1 active agent".to_string()
        } else {
            format!("{active_agents} active agents")
        },
        summary: None,
        progress_summary: None,
        owner: None,
        next_action: Some("Check Board for latest updates".to_string()),
        active_agents,
        blocked_agents: 0,
        branch: Some(first.branch_name.clone()),
        worktree_path: Some(first.worktree_path.display().to_string()),
        pr_number: None,
        pr_url: None,
        pr_state: None,
        pr_created_at: None,
        board_refs: Vec::new(),
        journal_entries: Vec::new(),
        works: Vec::new(),
        cleanup_candidate: None,
        managed_hook_health,
        local_agent_activity: None,
        active_work_count: active_works.len(),
        active_works,
        agents,
        unassigned_agents: Vec::new(),
    })
}

fn managed_hook_health_view_for_project(
    project_root: &Path,
    sessions_dir: &Path,
    sessions: &[&ActiveAgentSession],
    hook_failures: &ManagedHookFailureSnapshot,
) -> Option<gwt::ManagedHookHealthView> {
    managed_hook_health_view_for_worktree(project_root, sessions_dir, sessions, hook_failures)
}

pub(super) fn managed_hook_health_view_for_worktree(
    worktree: &Path,
    sessions_dir: &Path,
    sessions: &[&ActiveAgentSession],
    hook_failures: &ManagedHookFailureSnapshot,
) -> Option<gwt::ManagedHookHealthView> {
    let mut input = gwt::cli::hook::health::ManagedHookHealthInput::new(worktree);
    input.runtime_state_path = None;
    let selected_runtime_state = sessions
        .iter()
        .map(|session| {
            let path = gwt_agent::runtime_state_path(sessions_dir, &session.session_id);
            let updated_at = hook_failures.runtime_state_updated_at(&path);
            (updated_at, session.session_id.as_str(), path)
        })
        .max_by(|left, right| left.0.cmp(&right.0).then_with(|| left.1.cmp(right.1)))
        .map(|(_, _, path)| path);
    if let Some(runtime_state_path) = selected_runtime_state {
        input = input.with_runtime_state_path(runtime_state_path);
    }
    let health = hook_failures.read_health(&input);
    let should_show = health.status != gwt::cli::hook::health::ManagedHookHealthStatus::Inactive
        || health.pending_discussion.is_some()
        || health.pending_goal.is_some()
        || !health.slow_handlers.is_empty()
        || !health.issues.is_empty();
    should_show.then(|| managed_hook_health_view_from_health(health))
}

fn attach_managed_hook_health_to_active_works(
    active_works: &mut [gwt::ActiveWorkItemView],
    sessions_dir: &Path,
    sessions: &[&ActiveAgentSession],
    hook_failures: &ManagedHookFailureSnapshot,
) {
    // Count the input Work rows, including rows without a materialized worktree.
    let work_count = active_works.len();
    let started = std::time::Instant::now();
    for work in active_works {
        let Some(worktree) = work.worktree_path.as_deref().map(Path::new) else {
            continue;
        };
        let matching_sessions = sessions
            .iter()
            .copied()
            .filter(|session| projection_worktree_paths_match(&session.worktree_path, worktree))
            .collect::<Vec<_>>();
        work.managed_hook_health = managed_hook_health_view_for_worktree(
            worktree,
            sessions_dir,
            &matching_sessions,
            hook_failures,
        );
    }
    let elapsed = started.elapsed();
    // Issue #4370 AC-4: report the aggregation as a budgeted route so an
    // overrun reaches `perf.summary` as telemetry, not as a stalled GUI.
    gwt::perf::record_route(gwt::perf::PerfRoute::WorkHookHealth, elapsed);
    log_work_hook_health_timing(elapsed.as_millis() as u64, work_count);
}

fn log_work_hook_health_timing(elapsed_ms: u64, work_count: usize) {
    if elapsed_ms >= crate::GUI_EVENT_LOOP_SLOW_DISPATCH_MS {
        tracing::warn!(
            target: "gwt.frontend.timing",
            stage = "work_rows_hook_health_excluding_project",
            elapsed_ms,
            work_count,
            "Work row hook health aggregation exceeded budget (project health excluded)"
        );
    } else {
        tracing::debug!(
            target: "gwt.frontend.timing",
            stage = "work_rows_hook_health_excluding_project",
            elapsed_ms,
            work_count,
            "Work row hook health aggregated (project health excluded)"
        );
    }
}

#[cfg(test)]
#[test]
fn work_hook_health_timing_warns_at_budget_with_work_count() {
    let output = crate::tests::capture_timing_warnings(|| {
        log_work_hook_health_timing(30, 9);
        log_work_hook_health_timing(29, 9);
    });
    let logs: Vec<serde_json::Value> = output
        .lines()
        .map(|line| serde_json::from_str(line).expect("hook health timing JSON"))
        .collect();
    assert_eq!(logs.len(), 1, "29ms must not warn; 30ms must warn");
    let fields = &logs[0]["fields"];
    assert_eq!(fields["stage"], "work_rows_hook_health_excluding_project");
    assert_eq!(fields["elapsed_ms"], 30);
    assert_eq!(fields["work_count"], 9);
}

fn managed_hook_health_status_wire(
    status: gwt::cli::hook::health::ManagedHookHealthStatus,
) -> &'static str {
    match status {
        gwt::cli::hook::health::ManagedHookHealthStatus::Ready => "ready",
        gwt::cli::hook::health::ManagedHookHealthStatus::NeedsAttention => "needs_attention",
        gwt::cli::hook::health::ManagedHookHealthStatus::SelfHealed => "self_healed",
        gwt::cli::hook::health::ManagedHookHealthStatus::Degraded => "degraded",
        gwt::cli::hook::health::ManagedHookHealthStatus::Inactive => "inactive",
        gwt::cli::hook::health::ManagedHookHealthStatus::WaitingForFirstHookEvent => {
            "waiting_for_first_hook_event"
        }
    }
}

fn managed_hook_health_view_from_health(
    health: gwt::cli::hook::health::ManagedHookHealth,
) -> gwt::ManagedHookHealthView {
    gwt::ManagedHookHealthView {
        status: managed_hook_health_status_wire(health.status).to_string(),
        last_event: health.last_event,
        last_event_at: health.last_event_at,
        pending_discussion: health.pending_discussion.map(|pending| {
            gwt::ManagedHookPendingDiscussionView {
                proposal_label: pending.proposal_label,
                proposal_title: pending.proposal_title,
                next_question: pending.next_question,
            }
        }),
        pending_goal: health
            .pending_goal
            .map(|goal| gwt::ManagedHookPendingGoalView {
                proposal_label: goal.proposal_label,
                proposal_title: goal.proposal_title,
                condition: goal.condition,
            }),
        slow_handlers: health
            .slow_handlers
            .into_iter()
            .map(|handler| gwt::ManagedHookSlowHandlerView {
                event: handler.event,
                handler: handler.handler,
                status: handler.status,
                duration_ms: handler.duration_ms.max(0.0).round() as u64,
                occurred_at: handler.occurred_at,
            })
            .collect(),
        issues: health.issues,
    }
}

#[cfg(test)]
mod managed_hook_health_tests {
    use super::managed_hook_health_view_from_health;

    #[test]
    fn managed_hook_health_view_preserves_six_states_and_pending_metadata() {
        use gwt::cli::hook::health::{ManagedHookHealth, ManagedHookHealthStatus, PendingHookGoal};

        let mut health = ManagedHookHealth {
            status: ManagedHookHealthStatus::Ready,
            last_event: None,
            last_event_at: None,
            pending_discussion: None,
            pending_goal: None,
            slow_handlers: Vec::new(),
            issues: Vec::new(),
            external_skill_conflicts: Default::default(),
        };
        let view = managed_hook_health_view_from_health(health.clone());
        assert!(view.last_event.is_none());
        assert!(view.last_event_at.is_none());
        assert!(view.pending_discussion.is_none());
        assert!(view.pending_goal.is_none());

        health.last_event = Some("PreToolUse".to_string());
        health.last_event_at = Some("2026-11-03T00:00:00Z".to_string());
        health.pending_discussion = Some(gwt_agent::PendingDiscussionResume {
            proposal_label: "Proposal A".to_string(),
            proposal_title: "Managed Hooks".to_string(),
            next_question: Some("Choose a repair path".to_string()),
        });
        health.pending_goal = Some(PendingHookGoal {
            proposal_label: "Proposal A".to_string(),
            proposal_title: "Managed Hooks".to_string(),
            condition: "Verify managed hooks".to_string(),
        });
        for (status, expected) in [
            (ManagedHookHealthStatus::Ready, "ready"),
            (ManagedHookHealthStatus::NeedsAttention, "needs_attention"),
            (ManagedHookHealthStatus::SelfHealed, "self_healed"),
            (ManagedHookHealthStatus::Degraded, "degraded"),
            (ManagedHookHealthStatus::Inactive, "inactive"),
            (
                ManagedHookHealthStatus::WaitingForFirstHookEvent,
                "waiting_for_first_hook_event",
            ),
        ] {
            health.status = status;
            let view = managed_hook_health_view_from_health(health.clone());
            assert_eq!(view.status, expected);
            assert_eq!(view.last_event, health.last_event);
            assert_eq!(view.last_event_at, health.last_event_at);
            let discussion = view.pending_discussion.expect("pending discussion");
            assert_eq!(discussion.proposal_label, "Proposal A");
            assert_eq!(discussion.proposal_title, "Managed Hooks");
            assert_eq!(
                discussion.next_question.as_deref(),
                Some("Choose a repair path")
            );
            let goal = view.pending_goal.expect("pending goal");
            assert_eq!(goal.proposal_label, "Proposal A");
            assert_eq!(goal.proposal_title, "Managed Hooks");
            assert_eq!(goal.condition, "Verify managed hooks");
        }
    }
}

fn workspace_agent_summary_work_id(
    project_root: &Path,
    agent: &gwt_core::workspace_projection::WorkspaceAgentSummary,
) -> Option<String> {
    gwt_core::workspace_projection::canonical_work_id(
        project_root,
        agent.branch.as_deref(),
        agent.worktree_path.as_deref(),
    )
}

pub(super) fn board_predecessors(
    items: &[gwt_core::workspace_projection::WorkItem],
) -> std::collections::BTreeMap<String, String> {
    items
        .iter()
        .filter(|item| item.id.starts_with("work-successor-"))
        .filter_map(|item| {
            let event = item.events.iter().find(|event| {
                event.work_item_id == item.id && event.is_successor_lineage_anchor()
            })?;
            Some((item.id.clone(), event.related_work_item_id.clone()?))
        })
        .collect()
}

/// Resolve the Work identity for an active agent. A persisted assignment wins
/// only when the repo-global WorkItems SOT contains that Work; this keeps a
/// launch-published canonical id stable across Active → Paused. Older
/// projection-only agents retain the session-derived identity fallback.
fn active_work_agent_work_id(
    project_root: &Path,
    agent: &gwt::ActiveWorkAgentView,
    history_by_id: &HashMap<&str, &gwt::WorkspaceHistoryView>,
    legacy_fallback: Option<&str>,
) -> Option<String> {
    if let Some(workspace_id) = agent
        .workspace_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .filter(|workspace_id| history_by_id.contains_key(workspace_id))
    {
        return Some(workspace_id.to_string());
    }
    let session_id = agent.session_id.trim();
    if !session_id.is_empty() {
        return Some(format!("work-session-{session_id}"));
    }
    let worktree_path = agent.worktree_path.as_deref().map(Path::new);
    gwt_core::workspace_projection::canonical_work_id(
        project_root,
        agent.branch.as_deref(),
        worktree_path,
    )
    .or_else(|| {
        agent
            .workspace_id
            .as_ref()
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    })
    .or_else(|| legacy_fallback.map(str::to_string))
}

/// SPEC-2359 Phase W-12 Slice 2 (FR-348): with `agent_session_id` as the
/// primary Work identity, a session-derived `work_id` no longer matches the
/// branch-derived id computed from the projection's `git_details`. The current
/// projection's Work row is now identified by checking whether the group's
/// representative agent shares the projection's branch or worktree, so the
/// title / status_text / summary / PR selection driven by `is_current_projection`
/// keeps choosing the live projection values.
fn agent_matches_projection_git_details(
    projection: &gwt_core::workspace_projection::WorkspaceProjection,
    agent: &gwt::ActiveWorkAgentView,
) -> bool {
    let Some(details) = projection.git_details.as_ref() else {
        return false;
    };
    let branch_matches = details
        .branch
        .as_deref()
        .map(normalize_branch_name)
        .zip(agent.branch.as_deref().map(normalize_branch_name))
        .is_some_and(|(left, right)| left == right);
    let branch_conflicts = details.branch.is_some() && agent.branch.is_some() && !branch_matches;
    let worktree_matches = details
        .worktree_path
        .as_deref()
        .zip(agent.worktree_path.as_deref())
        .is_some_and(|(left, right)| projection_worktree_paths_match(left, Path::new(right)));
    let worktree_conflicts =
        details.worktree_path.is_some() && agent.worktree_path.is_some() && !worktree_matches;
    (branch_matches || worktree_matches) && !branch_conflicts && !worktree_conflicts
}

fn history_git_identity_conflicts(
    branch: Option<&str>,
    worktree: Option<&str>,
    work: &gwt::WorkspaceHistoryView,
) -> bool {
    #[cfg(test)]
    HISTORY_GIT_IDENTITY_CONFLICT_CHECKS.with(|count| count.set(count.get() + 1));
    let branch = branch
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(normalize_branch_name);
    let worktree = worktree.map(str::trim).filter(|value| !value.is_empty());
    let container_branches = work
        .execution_containers
        .iter()
        .filter_map(|container| container.branch.as_deref())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(normalize_branch_name)
        .collect::<Vec<_>>();
    let container_worktrees = work
        .execution_containers
        .iter()
        .filter_map(|container| container.worktree_path.as_deref())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>();
    let branch_matches = branch
        .as_deref()
        .is_some_and(|left| container_branches.iter().any(|right| left == right));
    let worktree_matches = worktree.is_some_and(|left| {
        container_worktrees
            .iter()
            .any(|right| projection_worktree_paths_match(Path::new(left), Path::new(right)))
    });
    let branch_conflicts = branch.is_some() && !container_branches.is_empty() && !branch_matches;
    let worktree_conflicts =
        worktree.is_some() && !container_worktrees.is_empty() && !worktree_matches;
    branch_conflicts || worktree_conflicts
}

#[cfg(test)]
thread_local! {
    static HISTORY_GIT_IDENTITY_CONFLICT_CHECKS: std::cell::Cell<usize> =
        const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(super) fn reset_history_git_identity_conflict_checks() {
    HISTORY_GIT_IDENTITY_CONFLICT_CHECKS.with(|count| count.set(0));
}

#[cfg(test)]
pub(super) fn history_git_identity_conflict_checks() -> usize {
    HISTORY_GIT_IDENTITY_CONFLICT_CHECKS.with(std::cell::Cell::get)
}

/// SPEC-3075: title shapes that are identifiers, not a declared work purpose.
/// Resume events leak the agent's `gwt-*` skill name into the recorded title,
/// and backfill paths leave the work-item id or a bare UUID — none answer "what
/// work was running", so the rail summary derivation skips them.
pub(super) fn is_identifier_like_title(text: &str) -> bool {
    is_gwt_skill_name(text) || is_work_item_id(text) || is_uuid_like(text)
}

fn is_gwt_skill_name(text: &str) -> bool {
    // ^gwt-[a-z0-9-]+$
    match text.strip_prefix("gwt-") {
        Some(rest) => {
            !rest.is_empty()
                && rest
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        }
        None => false,
    }
}

fn is_work_item_id(text: &str) -> bool {
    // ^work-[a-z0-9-]+-[0-9a-f]{6,}$ — "work-" prefix, then a lowercase/digit/'-'
    // body, then a final '-'-separated segment of 6+ hex chars (the id suffix).
    let Some(rest) = text.strip_prefix("work-") else {
        return false;
    };
    let Some((body, tail)) = rest.rsplit_once('-') else {
        return false;
    };
    let body_ok = !body.is_empty()
        && body
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    let tail_ok = tail.len() >= 6 && tail.chars().all(|c| c.is_ascii_hexdigit());
    body_ok && tail_ok
}

fn is_uuid_like(text: &str) -> bool {
    let segments: [usize; 5] = [8, 4, 4, 4, 12];
    let parts: Vec<&str> = text.split('-').collect();
    parts.len() == segments.len()
        && parts
            .iter()
            .zip(segments.iter())
            .all(|(part, len)| part.len() == *len && part.chars().all(|c| c.is_ascii_hexdigit()))
}

/// SPEC-3075: a purpose candidate is non-empty text that is neither the branch
/// name nor an identifier shape (skill name / work id / UUID).
fn purpose_candidate(value: Option<&str>, branch: Option<&str>) -> Option<String> {
    let branch = branch.map(str::trim).filter(|value| !value.is_empty());
    let text = value.map(str::trim).filter(|value| !value.is_empty())?;
    if Some(text) == branch || is_identifier_like_title(text) {
        return None;
    }
    Some(text.to_string())
}

/// SPEC-3075: the agent-declared-purpose tier of the "what work was running"
/// Workspace summary. Surfaces the `title-summary` the LLM sets — live agent
/// focus, then the recorded journal purpose, then a non-identifier recorded
/// title. Returns `None` when no declared purpose is known; the caller then
/// layers the PR title / branch tip commit subject on top (see
/// [`apply_work_summary_external_sources`]) before falling back to the branch.
/// The owner is shown as a separate meta chip, not folded into this summary.
/// Display-only; never mutates Work identity.
pub(super) fn derive_work_summary(
    agent_title_summary: Option<&str>,
    journal_title_summary: Option<&str>,
    recorded_title: Option<&str>,
    branch: Option<&str>,
) -> Option<String> {
    purpose_candidate(agent_title_summary, branch)
        .or_else(|| purpose_candidate(journal_title_summary, branch))
        .or_else(|| purpose_candidate(recorded_title, branch))
}

/// SPEC-3075: most-recent agent-declared `title-summary` per agent session, read
/// from the journal so a historical Work that recorded a purpose still surfaces
/// it on the rail even when its WorkItem title is only the branch.
fn journal_title_summary_by_session(
    journal_entries: &[gwt::WorkspaceJournalEntryView],
) -> std::collections::HashMap<String, String> {
    let mut map: std::collections::HashMap<String, (String, String)> =
        std::collections::HashMap::new();
    for entry in journal_entries {
        let (Some(session), Some(summary)) = (
            entry.agent_session_id.as_ref(),
            entry.agent_title_summary.as_ref(),
        ) else {
            continue;
        };
        if summary.trim().is_empty() {
            continue;
        }
        match map.get(session) {
            Some((seen_at, _)) if seen_at.as_str() >= entry.updated_at.as_str() => {}
            _ => {
                map.insert(session.clone(), (entry.updated_at.clone(), summary.clone()));
            }
        }
    }
    map.into_iter()
        .map(|(session, (_, summary))| (session, summary))
        .collect()
}

/// SPEC-3075: fill the rail row's `work_summary` "what work was running" label
/// from the external (background-scanned) sources, in priority order.
///
/// First the PR title — the human-written purpose — which OVERRIDES the
/// agent-declared `title-summary` already in `work_summary` (the user's chosen
/// precedence). Then, for rows still missing a summary, the AI-polished summary
/// (FR-006, present only when AI is enabled — it cleans merge/release commit
/// noise), and finally the raw branch tip commit subject — the historical
/// fallback for the ~96% of Workspaces that predate `title-summary`. All maps
/// come from background scan caches, mirroring [`mark_merged_active_works`]; no
/// git, network, or AI call runs on this view-build path.
pub(super) fn apply_work_summary_external_sources(
    active_works: &mut [gwt::ActiveWorkItemView],
    pr_titles: Option<&std::collections::HashMap<String, String>>,
    ai_summaries: Option<&std::collections::HashMap<String, String>>,
    tip_subjects: Option<&std::collections::HashMap<String, String>>,
) {
    let lookup = |map: Option<&std::collections::HashMap<String, String>>, branch: &str| {
        map.and_then(|map| {
            map.get(branch)
                .or_else(|| map.get(&format!("origin/{branch}")))
        })
        .and_then(|value| purpose_candidate(Some(value.as_str()), Some(branch)))
        .filter(|value| !super::is_summary_noise(value))
    };
    for work in active_works.iter_mut() {
        let Some(branch) = work
            .branch
            .as_deref()
            .map(crate::runtime_support::normalize_branch_name)
            .filter(|branch| !branch.is_empty())
        else {
            continue;
        };
        // 1. PR title — top priority, overrides any declared title-summary.
        if let Some(title) = lookup(pr_titles, &branch) {
            work.work_summary = Some(title);
            continue;
        }
        // 2/3. AI summary then raw commit subject — only fill a row with no
        // declared purpose. The AI-polished summary cleans the noise the raw
        // commit subject would otherwise show, so it wins over it.
        if work.work_summary.is_some() {
            continue;
        }
        if let Some(summary) =
            lookup(ai_summaries, &branch).or_else(|| lookup(tip_subjects, &branch))
        {
            work.work_summary = Some(summary);
        }
    }
}

/// Resolve associations from authoritative records before the UI filters Issue rows.
/// Registry sessions remain uncapped here; the visible Agent summary is bounded.
pub(super) fn attach_active_work_issue_numbers<'a>(
    active_works: &mut [gwt::ActiveWorkItemView],
    items: &[gwt_core::workspace_projection::WorkItem],
    sessions: impl IntoIterator<Item = &'a gwt_agent::Session> + Clone,
    project_repo_hash: Option<gwt_core::repo_hash::RepoHash>,
    issue_by_branch: &HashMap<String, u64>,
) {
    use super::knowledge::{
        issue_number_for_branch, issue_number_for_session, issue_number_for_work_item,
    };
    let session_index = work_session_index(sessions.clone());
    let item_index: HashMap<_, _> = items.iter().map(|item| (item.id.as_str(), item)).collect();
    let registry = crate::workspace_session_registry::branch_session_registry(
        sessions,
        project_repo_hash.as_ref().map(|hash| hash.as_str()),
    );
    for work in active_works {
        // A terminal Work's remaining local materialization belongs in Other;
        // its closed children keep their historical owners without reopening it.
        if work.owner.is_none() && matches!(work.lifecycle_state.as_str(), "done" | "discarded") {
            work.linked_issue_numbers.clear();
            continue;
        }
        let mut numbers = Vec::new();
        numbers.extend(workspace_resume_owner_issue_number(work.owner.as_deref()));
        numbers.extend(issue_number_for_branch(
            work.branch.as_deref(),
            issue_by_branch,
        ));
        for child in &work.works {
            numbers.extend(workspace_resume_owner_issue_number(child.owner.as_deref()));
        }
        for id in std::iter::once(work.id.as_str())
            .chain(work.works.iter().map(|child| child.id.as_str()))
        {
            if let Some(item) = item_index.get(id) {
                numbers.extend(issue_number_for_work_item(
                    item,
                    &session_index,
                    issue_by_branch,
                ));
                for container in &item.execution_containers {
                    numbers.extend(issue_number_for_branch(
                        container.branch.as_deref(),
                        issue_by_branch,
                    ));
                }
                for agent in &item.agents {
                    numbers.extend(
                        session_index
                            .get(agent.session_id.as_str())
                            .and_then(|session| issue_number_for_session(session, issue_by_branch)),
                    );
                }
            }
        }
        for agent in work
            .agents
            .iter()
            .chain(work.works.iter().flat_map(|child| child.agents.iter()))
        {
            numbers.extend(issue_number_for_branch(
                agent.branch.as_deref(),
                issue_by_branch,
            ));
            numbers.extend(
                session_index
                    .get(agent.session_id.as_str())
                    .and_then(|session| issue_number_for_session(session, issue_by_branch)),
            );
        }
        if let Some(group) = work
            .branch
            .as_deref()
            .and_then(|branch| registry.get(&normalize_branch_name(branch)))
        {
            numbers.extend(
                group
                    .iter()
                    .filter_map(|session| issue_number_for_session(session, issue_by_branch)),
            );
        }
        numbers.sort_unstable();
        numbers.dedup();
        work.linked_issue_numbers = numbers;
    }
}

fn active_work_items_from_projection(
    projection: &gwt_core::workspace_projection::WorkspaceProjection,
    agents: &[gwt::ActiveWorkAgentView],
    works: &[gwt::WorkspaceHistoryView],
    journal_title_by_session: &std::collections::HashMap<String, String>,
) -> Vec<gwt::ActiveWorkItemView> {
    let mut history_by_id = HashMap::with_capacity(works.len());
    let mut history_by_session: HashMap<&str, Vec<_>> = HashMap::new();
    for work in works {
        history_by_id.entry(work.id.as_str()).or_insert(work);
        for agent in &work.agents {
            if !agent.session_id.is_empty() {
                history_by_session
                    .entry(agent.session_id.as_str())
                    .or_default()
                    .push(work);
            }
        }
    }
    let mut grouped: Vec<(String, Vec<gwt::ActiveWorkAgentView>)> = Vec::new();
    let mut group_positions = HashMap::with_capacity(agents.len());
    for agent in agents {
        let work_id = active_work_agent_work_id(
            &projection.project_root,
            agent,
            &history_by_id,
            Some(&projection.id),
        )
        .unwrap_or_else(|| projection.id.clone());
        // Preserve the first agent's row position and the priority order within each Work.
        let position = *group_positions.entry(work_id).or_insert_with_key(|id| {
            grouped.push((id.clone(), Vec::new()));
            grouped.len() - 1
        });
        grouped[position].1.push(agent.clone());
    }

    let projection_work_id = projection.git_details.as_ref().and_then(|details| {
        gwt_core::workspace_projection::canonical_work_id(
            &projection.project_root,
            details.branch.as_deref(),
            details.worktree_path.as_deref(),
        )
    });
    let fallback_status = std::cell::OnceCell::new();
    let mut active_works = grouped
        .into_iter()
        .map(|(work_id, agents)| {
            let first_agent = agents.first();
            let is_current_projection = work_id == projection.id
                || projection_work_id.as_deref() == Some(work_id.as_str())
                || first_agent
                    .is_some_and(|agent| agent_matches_projection_git_details(projection, agent));
            // Effective live identity is the Agent value plus current
            // projection fallback for a missing dimension. Use the same
            // identity for history selection and final row rendering.
            let live_branch_value =
                first_agent
                    .and_then(|agent| agent.branch.clone())
                    .or_else(|| {
                        if is_current_projection {
                            projection
                                .git_details
                                .as_ref()
                                .and_then(|details| details.branch.clone())
                        } else {
                            None
                        }
                    });
            let live_worktree_value = first_agent
                .and_then(|agent| agent.worktree_path.clone())
                .or_else(|| {
                    if is_current_projection {
                        projection.git_details.as_ref().and_then(|details| {
                            details
                                .worktree_path
                                .as_ref()
                                .map(|path| path.display().to_string())
                        })
                    } else {
                        None
                    }
                });
            let history = history_by_id.get(work_id.as_str()).copied().or_else(|| {
                history_by_session
                    .get(first_agent?.session_id.trim())?
                    .iter()
                    .copied()
                    .find(|item| {
                        !history_git_identity_conflicts(
                            live_branch_value.as_deref(),
                            live_worktree_value.as_deref(),
                            item,
                        )
                    })
            });
            let container = history.and_then(|item| item.execution_containers.first());
            let active_agents = agents
                .iter()
                .filter(|agent| agent.status_category == "active")
                .count();
            let blocked_agents = agents
                .iter()
                .filter(|agent| agent.status_category == "blocked")
                .count();
            // FR-403: live rows sort by their freshest agent activity.
            let row_updated_at = agents
                .iter()
                .map(|agent| agent.updated_at.clone())
                .max()
                .unwrap_or_default();
            let status_category = if blocked_agents > 0 {
                "blocked".to_string()
            } else if active_agents > 0 {
                "active".to_string()
            } else if let Some(history) = history {
                history.status_category.clone()
            } else {
                fallback_status
                    .get_or_init(|| {
                        workspace_status_category_wire(projection.effective_status_category())
                    })
                    .to_string()
            };
            // The shared record keeps the last words of its Work after it is done.
            let current_words = is_current_projection
                && history.is_none_or(|history| !work_is_closed(&history.status_category));
            let status_text = if current_words {
                projection.status_text.clone()
            } else if let Some(closed) =
                history.filter(|history| work_is_closed(&history.status_category))
            {
                workspace_history_status_text(closed)
            } else {
                history
                    .and_then(workspace_history_words)
                    .unwrap_or_else(|| {
                        if blocked_agents > 0 {
                            format!("{blocked_agents} blocked agents")
                        } else if active_agents == 1 {
                            "1 active agent".to_string()
                        } else {
                            format!("{} active agents", agents.len())
                        }
                    })
            };
            let owner_value = history.and_then(|item| item.owner.clone()).or_else(|| {
                is_current_projection
                    .then(|| projection.owner.clone())
                    .flatten()
            });
            // Keep the live Agent's git identity authoritative on every live
            // row. Projection/history metadata may fill a missing dimension,
            // but cannot erase a conflict before shared-Session deduplication.
            let branch_value =
                live_branch_value.or_else(|| container.and_then(|value| value.branch.clone()));
            let worktree_value = live_worktree_value
                .or_else(|| container.and_then(|value| value.worktree_path.clone()));
            // SPEC-3075: the agent-declared-purpose tier of the rail "what work
            // was running" summary. PR title / commit subject are layered on
            // top later (apply_work_summary_external_sources); branch is the
            // final fallback. Display-only — never the Work identity.
            let work_summary = derive_work_summary(
                first_agent.and_then(|agent| agent.title_summary.as_deref()),
                agents
                    .iter()
                    .find_map(|agent| journal_title_by_session.get(&agent.session_id))
                    .map(String::as_str),
                history.map(|item| item.title.as_str()),
                branch_value.as_deref(),
            );
            gwt::ActiveWorkItemView {
                linked_issue_numbers: workspace_resume_owner_issue_number(owner_value.as_deref())
                    .into_iter()
                    .collect(),
                id: work_id.clone(),
                // SPEC-3075 FR-002/FR-004: the Work title is its *identity*
                // (purpose). `current_focus` is the agent's live "what now"
                // (status) and must never become the Work title — otherwise a
                // status line like "...execution mode..." leaks in as the
                // identity. `title_summary` is the agent-declared purpose, so it
                // stays as a fallback; `current_focus` is removed entirely.
                title: history
                    .map(|item| item.title.clone())
                    .filter(|value| !value.trim().is_empty())
                    .or_else(|| is_current_projection.then(|| projection.title.clone()))
                    .or_else(|| first_agent.and_then(|agent| agent.title_summary.clone()))
                    .unwrap_or(work_id),
                status_category,
                status_text,
                summary: history
                    .and_then(workspace_history_words)
                    .or_else(|| current_words.then(|| projection.summary.clone()).flatten()),
                progress_summary: history
                    .and_then(|item| item.progress_summary.clone())
                    .or_else(|| {
                        current_words
                            .then(|| projection.progress_summary.clone())
                            .flatten()
                    }),
                work_summary,
                owner: owner_value,
                next_action: if current_words {
                    projection.next_action.clone()
                } else {
                    None
                },
                active_agents,
                blocked_agents,
                branch: branch_value,
                worktree_path: worktree_value,
                managed_hook_health: None,
                pr_number: if is_current_projection {
                    projection
                        .git_details
                        .as_ref()
                        .and_then(|details| details.pr_number)
                } else {
                    container.and_then(|value| value.pr_number)
                },
                pr_url: if is_current_projection {
                    projection
                        .git_details
                        .as_ref()
                        .and_then(|details| details.pr_url.clone())
                } else {
                    container.and_then(|value| value.pr_url.clone())
                },
                pr_state: if is_current_projection {
                    projection
                        .git_details
                        .as_ref()
                        .and_then(|details| details.pr_state.clone())
                } else {
                    container.and_then(|value| value.pr_state.clone())
                },
                board_refs: if is_current_projection {
                    projection.board_refs.clone()
                } else {
                    history
                        .map(|item| item.board_refs.clone())
                        .unwrap_or_default()
                }
                .into(),
                agents,
                // SPEC-2359 Phase W-12 (FR-349): active_work_items groups live
                // assigned agents, so the owning agent session is Running and
                // not user-closed → Active.
                works: Vec::new(),
                lifecycle_state: work_active_lifecycle_state_wire(
                    gwt_core::workspace_projection::recompute_work_active_lifecycle(
                        gwt_core::workspace_projection::WorkAgentRuntime::Running,
                        None,
                    ),
                )
                .to_string(),
                closed_at: None,
                session_agent_total: 0,
                merged_into_base: false,
                workspace_key: None,
                remote_only: false,
                done_equivalent: false,
                cleanup_candidate: None,
                cleanup_blocked_reason: None,
                updated_at: row_updated_at,
            }
        })
        .collect::<Vec<_>>();

    // SPEC-2359 Phase W-12 Slice 5a (FR-350): merge in Paused Work — items that
    // persist in the work history but have no live agent group. These are Works
    // whose owning agent stopped without an explicit user close, so they stay on
    // the Work surface as Paused until closed. Dedupe against existing rows by
    // exact Work id or shared Session identity so a resumed Work surfaces once
    // as Active without hiding a different launch on the same Workspace.
    append_paused_work_items(&mut active_works, works, journal_title_by_session);
    active_works
}

fn work_is_closed(status_category: &str) -> bool {
    matches!(status_category, "done" | "discarded")
}

/// What a row says about a recorded Work. What a closed one set out to do is no
/// state of it (Issue #9839).
fn workspace_history_words(work: &gwt::WorkspaceHistoryView) -> Option<String> {
    work.summary.clone().or_else(|| {
        work.intent
            .clone()
            .filter(|_| !work_is_closed(&work.status_category))
    })
}

fn workspace_history_status_text(work: &gwt::WorkspaceHistoryView) -> String {
    workspace_history_words(work).unwrap_or_else(|| {
        match work.status_category.as_str() {
            "done" => "Done",
            "discarded" => "Discarded",
            _ => "Paused",
        }
        .to_string()
    })
}

/// SPEC-2359 Phase W-12 Slice 5a (FR-350): append Paused `active_works` rows for
/// retained Work-history items that have no live agent group. A history item is
/// Paused when it is incomplete (not Done) and is not already represented by a
/// live row (matched by exact Work id or shared Session identity without
/// conflicting git identity). Closed Issue worktrees remain physical Workspace
/// rows only while their local directory exists; their Work stays terminal.
fn append_paused_work_items(
    active_works: &mut Vec<gwt::ActiveWorkItemView>,
    works: &[gwt::WorkspaceHistoryView],
    journal_title_by_session: &std::collections::HashMap<String, String>,
) {
    let mut presence = ActiveWorkPresenceIndex::from_active_works(active_works);
    // Existing current/paused rows take precedence over a closed Work that
    // happens to refer to the same physical materialization.
    for work in works
        .iter()
        .filter(|work| !matches!(work.status_category.as_str(), "done" | "discarded"))
        .chain(
            works
                .iter()
                .filter(|work| matches!(work.status_category.as_str(), "done" | "discarded")),
        )
    {
        let terminal = matches!(work.status_category.as_str(), "done" | "discarded");
        if presence.contains_history(work) {
            continue;
        }
        let container =
            if terminal {
                work.execution_containers.iter().find(|container| {
                    container.branch.as_deref().is_some_and(|branch| {
                        normalize_branch_name(branch).starts_with("work/issue-")
                    }) && container
                        .worktree_path
                        .as_deref()
                        .is_some_and(|path| Path::new(path).is_dir())
                })
            } else {
                work.execution_containers.first()
            };
        if terminal && container.is_none() {
            continue;
        }
        let branch = container.and_then(|value| value.branch.clone());
        let worktree_path = container.and_then(|value| value.worktree_path.clone());
        if terminal
            && presence.contains_materialization(branch.as_deref(), worktree_path.as_deref())
        {
            continue;
        }
        let title = Some(work.title.clone())
            .filter(|value| !value.trim().is_empty())
            .or_else(|| work.summary.clone())
            .or_else(|| work.intent.clone())
            .unwrap_or_else(|| work.id.clone());
        let status_text = workspace_history_status_text(work);
        // SPEC-3075: a paused/backfill Work has no live agent — surface the
        // purpose recorded in the journal (agent `title-summary`), then a
        // non-identifier recorded title. PR title / commit subject layer on top
        // later; None falls back to the branch as the rail label.
        let work_summary = derive_work_summary(
            None,
            work.agents
                .iter()
                .find_map(|agent| journal_title_by_session.get(&agent.session_id))
                .map(String::as_str),
            Some(work.title.as_str()),
            branch.as_deref(),
        );
        let mut row = gwt::ActiveWorkItemView {
            linked_issue_numbers: workspace_resume_owner_issue_number(work.owner.as_deref())
                .into_iter()
                .collect(),
            id: work.id.clone(),
            title,
            status_category: if terminal {
                work.status_category.clone()
            } else {
                "idle".to_string()
            },
            status_text,
            summary: workspace_history_words(work),
            progress_summary: work.progress_summary.clone(),
            work_summary,
            owner: work.owner.clone(),
            next_action: None,
            active_agents: 0,
            blocked_agents: 0,
            branch,
            worktree_path,
            managed_hook_health: None,
            pr_number: container.and_then(|value| value.pr_number),
            pr_url: container.and_then(|value| value.pr_url.clone()),
            pr_state: container.and_then(|value| value.pr_state.clone()),
            board_refs: work.board_refs.clone().into(),
            // Carry the persisted Work's agents (each with its Session history)
            // so a Paused Workspace still renders Work → Session in the detail.
            agents: work
                .agents
                .iter()
                .map(paused_work_agent_view_from_history)
                .collect(),
            // A retained physical materialization never changes the closed
            // Work lifecycle. Other non-running Work stays Paused (FR-350).
            works: Vec::new(),
            lifecycle_state: if terminal {
                work.status_category.clone()
            } else {
                work_active_lifecycle_state_wire(
                    gwt_core::workspace_projection::recompute_work_active_lifecycle(
                        gwt_core::workspace_projection::WorkAgentRuntime::None,
                        None,
                    ),
                )
                .to_string()
            },
            closed_at: if terminal {
                work.completed_at.clone().or_else(|| {
                    work.events
                        .iter()
                        .filter(|event| event.kind == "discard")
                        .map(|event| event.updated_at.clone())
                        .min()
                })
            } else {
                None
            },
            session_agent_total: 0,
            merged_into_base: false,
            workspace_key: None,
            remote_only: false,
            done_equivalent: false,
            cleanup_candidate: None,
            cleanup_blocked_reason: None,
            // FR-403: paused/backfill rows carry the record's last update.
            updated_at: work.updated_at.clone(),
        };
        if terminal {
            // Keep the closed Work as history inside its physical Workspace.
            // Removing the parent owner keeps this materialization out of an
            // active Issue row; its child retains the original close metadata.
            let child = active_workspace_child_work(&row, None, None);
            row.works.push(child);
            row.owner = None;
            row.linked_issue_numbers.clear();
        }
        presence.register(&row);
        active_works.push(row);
    }
}

/// SPEC-2359 Phase W-12 Slice 5a (FR-350): a Work-history item is already
/// represented by an existing `active_works` row when their ids match, or when
/// they share a Session identity without conflicting git identities. Branch /
/// worktree identify the parent Workspace and cannot collapse distinct Works.
///
/// Issue #3213: a shared agent session id never collapses two Works whose git
/// identities conflict — a stray session ref recorded under another branch's
/// Work must not swallow the real owner's row (mirrors
/// `active_work_agent_matches_workspace_row_identity`).
#[derive(Clone)]
struct ActiveWorkGitIdentity {
    branch: Option<String>,
    worktree_path: Option<String>,
}

#[derive(Default)]
struct ActiveWorkPresenceIndex {
    ids: HashSet<String>,
    git_identities_by_session: HashMap<String, Vec<ActiveWorkGitIdentity>>,
    branches: HashSet<String>,
    worktree_paths: HashSet<PathBuf>,
}

impl ActiveWorkPresenceIndex {
    fn from_active_works(active_works: &[gwt::ActiveWorkItemView]) -> Self {
        let mut index = Self::default();
        for work in active_works {
            index.register(work);
        }
        index
    }

    fn register(&mut self, work: &gwt::ActiveWorkItemView) {
        self.ids.insert(work.id.clone());
        if let Some(branch) = work.branch.as_deref() {
            self.branches.insert(normalize_branch_name(branch));
        }
        if let Some(path) = work.worktree_path.as_deref() {
            self.worktree_paths
                .insert(projection_worktree_path_key(Path::new(path)));
        }
        let identity = ActiveWorkGitIdentity {
            branch: work.branch.clone(),
            worktree_path: work.worktree_path.clone(),
        };
        for session_id in work
            .agents
            .iter()
            .map(|agent| agent.session_id.trim())
            .filter(|session_id| !session_id.is_empty())
        {
            self.git_identities_by_session
                .entry(session_id.to_string())
                .or_default()
                .push(identity.clone());
        }
    }

    fn contains_materialization(&self, branch: Option<&str>, worktree: Option<&str>) -> bool {
        branch.is_some_and(|branch| self.branches.contains(&normalize_branch_name(branch)))
            || worktree.is_some_and(|path| {
                self.worktree_paths
                    .contains(&projection_worktree_path_key(Path::new(path)))
            })
    }

    fn contains_history(&self, work: &gwt::WorkspaceHistoryView) -> bool {
        if self.ids.contains(&work.id) {
            return true;
        }
        work.agents
            .iter()
            .map(|agent| agent.session_id.trim())
            .filter(|session_id| !session_id.is_empty())
            .filter_map(|session_id| self.git_identities_by_session.get(session_id))
            .flatten()
            .any(|identity| {
                !history_git_identity_conflicts(
                    identity.branch.as_deref(),
                    identity.worktree_path.as_deref(),
                    work,
                )
            })
    }
}

pub(super) fn active_work_cleanup_candidate_view_from_candidate(
    candidate: gwt_core::workspace_projection::WorkspaceCleanupCandidate,
) -> gwt::ActiveWorkCleanupCandidateView {
    gwt::ActiveWorkCleanupCandidateView {
        branch: candidate.branch,
        worktree_path: candidate
            .worktree_path
            .as_ref()
            .map(|path| path.display().to_string()),
        reason: candidate.reason.as_str().to_string(),
        default_delete_remote: candidate.default_delete_remote,
        remote_delete_available: candidate.remote_delete_available,
    }
}

pub(super) fn workspace_journal_entry_view_from_entry(
    entry: &gwt_core::workspace_projection::WorkspaceJournalEntry,
) -> gwt::WorkspaceJournalEntryView {
    gwt::WorkspaceJournalEntryView {
        id: entry.id.clone(),
        updated_at: entry.updated_at.to_rfc3339_seconds(),
        title: entry.title.clone(),
        status_category: entry
            .status_category
            .map(workspace_status_category_wire)
            .map(str::to_string),
        status_text: entry.status_text.clone(),
        summary: entry.summary.clone(),
        progress_summary: entry.progress_summary.clone(),
        owner: entry.owner.clone(),
        next_action: entry.next_action.clone(),
        agent_session_id: entry.agent_session_id.clone(),
        agent_current_focus: entry.agent_current_focus.clone(),
        agent_title_summary: entry.agent_title_summary.clone(),
    }
}

/// Index agent sessions by their gwt session id (the Work / launch id) so the
/// view builder can attach each Work's Session history.
pub(super) fn work_session_index<'a>(
    sessions: impl IntoIterator<Item = &'a gwt_agent::Session>,
) -> std::collections::HashMap<&'a str, &'a gwt_agent::Session> {
    sessions
        .into_iter()
        .map(|session| (session.id.as_str(), session))
        .collect()
}

pub(crate) fn workspace_work_item_view_from_item(
    item: &gwt_core::workspace_projection::WorkItem,
    session_index: &std::collections::HashMap<&str, &gwt_agent::Session>,
    resume_branches: ResumeBranchIndex<'_>,
) -> gwt::WorkspaceHistoryView {
    workspace_work_item_view_from_item_with_owner_ledgers(
        item,
        session_index,
        resume_branches,
        None,
        None,
    )
}

/// [`workspace_work_item_view_from_item`] for one projection build: every row's
/// diagnosis shares `owner_ledgers` instead of decoding the owner ledger store
/// again (Issue #8121).
fn workspace_work_item_view_from_item_with_owner_ledgers(
    item: &gwt_core::workspace_projection::WorkItem,
    session_index: &std::collections::HashMap<&str, &gwt_agent::Session>,
    resume_branches: ResumeBranchIndex<'_>,
    owner_ledgers: Option<&gwt::cli::execution_state::ProjectionOwnerLedgerCache>,
    completed_diagnoses: Option<&CompletedWorkDiagnosisReuse<'_>>,
) -> gwt::WorkspaceHistoryView {
    // Only a completed Work's diagnosis is carried between builds.
    let completed_diagnoses = completed_diagnoses.filter(|_| item.completed_at.is_some());
    gwt::WorkspaceHistoryView {
        id: item.id.clone(),
        title: item.title.clone(),
        intent: item.intent.clone(),
        summary: item.summary_for_now().map(str::to_owned),
        progress_summary: item.progress_for_now().map(str::to_owned),
        status_category: workspace_work_status_category(item).into(),
        owner: item.owner.clone(),
        created_at: item.created_at.to_rfc3339_seconds(),
        updated_at: item.updated_at.to_rfc3339_seconds(),
        completed_at: item.completed_at.map(|value| value.to_rfc3339_seconds()),
        agents: item
            .agents
            .iter()
            .map(|agent| workspace_work_agent_view_from_ref(agent, session_index, resume_branches))
            .collect(),
        execution_containers: item
            .execution_containers
            .iter()
            .map(|container| {
                workspace_execution_container_view_from_ref(
                    container,
                    item.agents.first().map(|agent| agent.session_id.as_str()),
                    session_index,
                    owner_ledgers,
                    completed_diagnoses,
                )
            })
            .collect(),
        board_refs: item.board_refs.clone(),
        related_workspace_ids: item.related_work_item_ids.clone(),
        events: item
            .events
            .iter()
            .map(workspace_work_event_view_from_event)
            .collect(),
    }
}

pub(super) fn workspace_work_agent_view_from_ref(
    agent: &gwt_core::workspace_projection::WorkAgentRef,
    session_index: &std::collections::HashMap<&str, &gwt_agent::Session>,
    resume_branches: ResumeBranchIndex<'_>,
) -> gwt::WorkspaceHistoryAgentView {
    // A Work's `session_id` is the gwt session id (the launch). It keys into the
    // persisted Session whose forward-only `session_history` is the Session list
    // (agent-tool conversation UUIDs) under this Work; the latest
    // `agent_session_id` marks the currently active Session.
    let sessions = session_index
        .get(agent.session_id.as_str())
        .map(|session| {
            let latest = session.agent_session_id.as_deref();
            let exact_resume_available =
                resume_branches.session_exact_resume_materializable(session);
            // Render Sessions in stable chronological order (oldest first) so
            // clock skew or delayed persistence cannot scramble the timeline;
            // the append order alone is not guaranteed monotonic.
            let mut entries: Vec<_> = session.session_history.iter().collect();
            entries.sort_by_key(|entry| entry.started_at);
            if entries.is_empty() {
                // SPEC-2359 W-16 (FR-402 follow-up): `session_history` is newer
                // than most ledger TOMLs (zero coverage on long-lived machines),
                // but the latest conversation pointer still exists. Synthesize
                // it as the single Session row instead of "No session yet".
                return latest
                    .map(|conversation| {
                        vec![gwt::WorkspaceHistorySessionView {
                            agent_session_id: conversation.to_string(),
                            started_at: session.updated_at.to_rfc3339_seconds(),
                            is_active: true,
                            resumable: exact_resume_available
                                && session.is_resumable_conversation(conversation),
                        }]
                    })
                    .unwrap_or_default();
            }
            entries
                .into_iter()
                .map(|entry| gwt::WorkspaceHistorySessionView {
                    agent_session_id: entry.agent_session_id.clone(),
                    started_at: entry.started_at.to_rfc3339_seconds(),
                    is_active: latest == Some(entry.agent_session_id.as_str()),
                    // A Session whose conversation handle is structurally
                    // unusable (empty / Codex placeholder) is history-only; the
                    // surface hides its Resume control. A machine-local ledger
                    // whose worktree and branch are gone is also history-only;
                    // Workspace Continue remains the fallback.
                    resumable: exact_resume_available
                        && session.is_resumable_conversation(&entry.agent_session_id),
                })
                .collect()
        })
        .unwrap_or_default();
    // Work records written without agent metadata (older record paths)
    // would render as an anonymous "Agent" group (user verification
    // 2026-06-12) — borrow identity from the ledger TOML when available.
    let ledger = session_index.get(agent.session_id.as_str());
    let display_name = agent
        .display_name
        .clone()
        .filter(|name| !name.trim().is_empty())
        .or_else(|| {
            ledger
                .map(|session| session.display_name.clone())
                .filter(|name| !name.trim().is_empty())
        });
    let agent_id = agent
        .agent_id
        .clone()
        .filter(|id| !id.trim().is_empty())
        .or_else(|| ledger.map(|session| session.agent_id.command().to_string()));
    gwt::WorkspaceHistoryAgentView {
        session_id: agent.session_id.clone(),
        agent_color: agent_id.as_deref().and_then(agent_color),
        agent_id,
        display_name,
        updated_at: agent.updated_at.to_rfc3339_seconds(),
        sessions,
    }
}

fn workspace_execution_container_view_from_ref(
    container: &gwt_core::workspace_projection::WorkspaceExecutionContainerRef,
    session_id: Option<&str>,
    session_index: &std::collections::HashMap<&str, &gwt_agent::Session>,
    owner_ledgers: Option<&gwt::cli::execution_state::ProjectionOwnerLedgerCache>,
    completed_diagnoses: Option<&CompletedWorkDiagnosisReuse<'_>>,
) -> gwt::WorkspaceExecutionContainerView {
    gwt::WorkspaceExecutionContainerView {
        branch: container.branch.clone(),
        worktree_path: container
            .worktree_path
            .as_ref()
            .map(|path| path.display().to_string()),
        pr_number: container.pr_number,
        pr_url: container.pr_url.clone(),
        pr_state: container.pr_state.clone(),
        diagnosis: container.worktree_path.as_deref().map(|worktree| {
            let diagnose = || {
                let session = session_id.and_then(|id| session_index.get(id.trim()).copied());
                workspace_execution_diagnosis_view(
                    gwt::cli::execution_state::diagnose_for_projection_with_owner_ledgers(
                        worktree,
                        session_id,
                        session,
                        owner_ledgers,
                    ),
                )
            };
            match completed_diagnoses {
                Some(reuse) => reuse.diagnosis(worktree, session_id, diagnose),
                None => diagnose(),
            }
        }),
    }
}

pub(super) fn workspace_execution_diagnosis_view(
    snapshot: gwt::cli::execution_state::ExecutionDiagnosisSnapshot,
) -> gwt::WorkspaceExecutionDiagnosisView {
    let ecr_status = match snapshot.ecr_status {
        gwt::cli::execution_state::ExecutionDiagnosisState::Active => "active",
        gwt::cli::execution_state::ExecutionDiagnosisState::Completed => "completed",
        gwt::cli::execution_state::ExecutionDiagnosisState::Blocked => "blocked",
        gwt::cli::execution_state::ExecutionDiagnosisState::Missing => "missing",
        gwt::cli::execution_state::ExecutionDiagnosisState::Corrupt => "corrupt",
    };
    let binding_state = match snapshot.binding_state {
        gwt::cli::execution_state::ExecutionBindingState::Bound => "bound",
        gwt::cli::execution_state::ExecutionBindingState::Missing => "missing",
        gwt::cli::execution_state::ExecutionBindingState::Stale => "stale",
        gwt::cli::execution_state::ExecutionBindingState::Terminal => "terminal",
        gwt::cli::execution_state::ExecutionBindingState::HostUnreachable => "host_unreachable",
        gwt::cli::execution_state::ExecutionBindingState::Unknown => "unknown",
        gwt::cli::execution_state::ExecutionBindingState::Corrupt => "corrupt",
    };
    gwt::WorkspaceExecutionDiagnosisView {
        schema_version: snapshot.schema_version,
        ecr_status: ecr_status.to_string(),
        owner_kind: snapshot.owner_kind.map(|kind| kind.as_str().to_string()),
        owner_number: snapshot.owner_number,
        blocked_reason: snapshot.blocked_reason,
        missing_verification: snapshot.missing_verification,
        generation_id: snapshot.generation_id,
        binding_state: binding_state.to_string(),
        binding_cause: snapshot.binding_cause,
        verification_state: snapshot.verification_state,
        trivial_reason: snapshot.trivial_reason,
        generated_outputs: snapshot.generated_outputs,
        capability_generation: snapshot.capability_generation,
        continuation: snapshot
            .continuation
            .map(|value| serde_json::to_value(value).expect("continuation serializes")),
        workspace_update_applicable: snapshot.workspace_update_applicable,
        workspace_update_applicability_reason: snapshot.workspace_update_applicability_reason,
        obligation_revival: snapshot
            .obligation_revival
            .map(|value| serde_json::to_value(value).expect("obligation revival serializes")),
        binding_repair: snapshot
            .binding_repair
            .map(|value| serde_json::to_value(value).expect("binding repair serializes")),
        repair: snapshot
            .repair
            .map(|value| serde_json::to_value(value).expect("repair serializes")),
        work_event_receipt_generation_id: snapshot.work_event_receipt_generation_id,
        work_event_receipt_matches_current_generation: snapshot
            .work_event_receipt_matches_current_generation,
        settlement: snapshot
            .settlement
            .map(|status| serde_json::to_value(status).expect("settlement status serializes")),
        settlement_severity: snapshot.settlement_severity,
        settlement_obligation_open: snapshot.settlement_obligation_open,
        open_obligations: snapshot.open_obligations,
        available_recoveries: snapshot.available_recoveries,
        warnings: snapshot.warnings,
    }
}

fn workspace_work_event_view_from_event(
    event: &gwt_core::workspace_projection::WorkEvent,
) -> gwt::WorkspaceHistoryEventView {
    gwt::WorkspaceHistoryEventView {
        id: event.id.clone(),
        workspace_id: event.work_item_id.clone(),
        kind: workspace_work_event_kind_wire(event.kind).to_string(),
        title: event.title.clone(),
        intent: event.intent.clone(),
        summary: event.summary.clone(),
        progress_summary: event.progress_summary.clone(),
        status_category: event
            .status_category
            .map(workspace_status_category_wire)
            .map(str::to_string),
        owner: event.owner.clone(),
        next_action: event.next_action.clone(),
        agent_session_id: event.agent_session_id.clone(),
        board_entry_id: event.board_entry_id.clone(),
        related_workspace_id: event.related_work_item_id.clone(),
        updated_at: event.updated_at.to_rfc3339_seconds(),
    }
}

pub(super) fn workspace_work_event_kind_wire(
    kind: gwt_core::workspace_projection::WorkEventKind,
) -> &'static str {
    use gwt_core::workspace_projection::WorkEventKind;

    match kind {
        WorkEventKind::Start => "start",
        WorkEventKind::Claim => "claim",
        WorkEventKind::Update => "update",
        WorkEventKind::Blocked => "blocked",
        WorkEventKind::Handoff => "handoff",
        WorkEventKind::Resume => "resume",
        WorkEventKind::Split => "split",
        WorkEventKind::Merge => "merge",
        WorkEventKind::Pr => "pr",
        WorkEventKind::Pause => "pause",
        WorkEventKind::Done => "done",
        WorkEventKind::Discard => "discard",
        WorkEventKind::Backfill => "backfill",
    }
}

pub(super) fn workspace_resume_context_from_projection(
    projection: &gwt_core::workspace_projection::WorkspaceProjection,
) -> WorkspaceResumeContext {
    WorkspaceResumeContext {
        title: non_empty_workspace_text(Some(&projection.title)),
        owner: non_empty_workspace_text(projection.owner.as_deref()),
        summary: non_empty_workspace_text(projection.summary.as_deref()),
        next_action: non_empty_workspace_text(projection.next_action.as_deref()),
    }
}

pub(super) fn workspace_resume_context_from_journal(
    entry: &gwt_core::workspace_projection::WorkspaceJournalEntry,
) -> WorkspaceResumeContext {
    WorkspaceResumeContext {
        title: non_empty_workspace_text(entry.title.as_deref())
            .or_else(|| non_empty_workspace_text(entry.agent_title_summary.as_deref())),
        owner: non_empty_workspace_text(entry.owner.as_deref()),
        summary: non_empty_workspace_text(entry.summary.as_deref())
            .or_else(|| non_empty_workspace_text(entry.agent_current_focus.as_deref()))
            .or_else(|| non_empty_workspace_text(entry.status_text.as_deref())),
        next_action: non_empty_workspace_text(entry.next_action.as_deref()),
    }
}

pub(super) use gwt::project_runtime::installation::workspace_resume_context_for_work_item;

pub(super) fn workspace_resume_owner_issue_number(owner: Option<&str>) -> Option<u64> {
    let owner = owner?.trim();
    if owner.is_empty() {
        return None;
    }
    let lower = owner.to_ascii_lowercase();
    if !(owner.starts_with('#') || lower.contains("issue") || lower.contains("spec")) {
        return None;
    }

    let mut digits = String::new();
    let mut started = false;
    for character in owner.chars() {
        if character.is_ascii_digit() {
            started = true;
            digits.push(character);
        } else if started {
            break;
        }
    }
    digits.parse::<u64>().ok()
}

pub(super) fn linked_issue_workspace_context(
    project_root: &Path,
    issue_number: u64,
    owner_label: impl Into<String>,
) -> WorkspaceResumeContext {
    let owner_label = owner_label.into();
    WorkspaceResumeContext {
        title: gwt::project_runtime::installation::issue_title_from_cache(
            project_root,
            issue_number,
        )
        .or_else(|| Some(owner_label.clone())),
        owner: Some(owner_label),
        summary: None,
        next_action: None,
    }
}

pub(super) fn workspace_resume_branch_from_journal_project_root(
    project_root: &Path,
    active_project_root: &Path,
) -> Option<String> {
    if let Ok(branch) = current_git_branch(project_root) {
        let branch = normalize_branch_name(branch.trim());
        if !branch.is_empty() {
            return Some(branch);
        }
    }

    let main_repo_path = gwt_git::worktree::main_worktree_root(active_project_root).ok()?;
    let layout_root = main_repo_path.parent()?;
    let normalized_project_root = normalize_existing_path_prefix(project_root);
    let normalized_layout_root = normalize_existing_path_prefix(layout_root);
    let relative_path = normalized_project_root
        .strip_prefix(&normalized_layout_root)
        .ok()?;
    let branch = relative_path
        .components()
        .filter_map(|component| match component {
            std::path::Component::Normal(value) => value.to_str(),
            _ => None,
        })
        .filter(|segment| !segment.is_empty())
        .collect::<Vec<_>>()
        .join("/");
    if branch.is_empty() {
        return None;
    }
    Some(branch)
}

fn normalize_existing_path_prefix(path: &Path) -> PathBuf {
    if path.exists() {
        return std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    }

    let mut missing_components = Vec::new();
    let mut current = path;
    while !current.exists() {
        let Some(name) = current.file_name() else {
            return path.to_path_buf();
        };
        missing_components.push(name.to_os_string());
        let Some(parent) = current.parent() else {
            return path.to_path_buf();
        };
        current = parent;
    }

    let mut normalized = std::fs::canonicalize(current).unwrap_or_else(|_| current.to_path_buf());
    for component in missing_components.iter().rev() {
        normalized.push(component);
    }
    normalized
}

pub(super) fn workspace_resume_branch_exists(project_root: &Path, branch_name: &str) -> bool {
    let branch_name = normalize_branch_name(branch_name.trim());
    if branch_name.is_empty() {
        return false;
    }
    let Ok(main_repo_path) = gwt_git::worktree::main_worktree_root(project_root) else {
        return false;
    };
    if local_branch_exists(&main_repo_path, &branch_name).unwrap_or(false) {
        return true;
    }
    let manager = gwt_git::WorktreeManager::new(&main_repo_path);
    manager
        .remote_branch_exists(&origin_remote_ref(&branch_name))
        .unwrap_or(false)
}

pub(super) fn session_exact_resume_materializable(
    project_root: &Path,
    session: &gwt_agent::Session,
) -> bool {
    if session.worktree_path.as_path().exists() {
        return true;
    }
    workspace_resume_branch_exists(project_root, &session.branch)
}

/// Issue #3611: every short branch name (`work/x`, `origin/work/x`) that exists
/// in `project_root`, resolved in ONE `for-each-ref` spawn.
///
/// This is the same inventory [`workspace_resume_branch_exists`] derives with a
/// `git rev-parse --git-common-dir` plus two `git show-ref --verify` spawns
/// **per branch**. Resolving it once is what keeps the Git process count flat
/// as the Session count grows (AC-2); the GUI event loop never calls it — it
/// consumes the snapshot published by the background merge scan instead.
pub(crate) fn resume_branch_refs_snapshot(project_root: &Path) -> HashSet<String> {
    gwt_git::refs::branch_tip_committer_times(project_root)
        .map(|tips| tips.into_keys().collect())
        .unwrap_or_default()
}

/// Issue #3611: resolves "can this Session's exact worktree be re-materialized?"
/// for the projection view builders without spawning Git per Session.
///
/// The GUI event loop is single-threaded, so the former per-Session
/// `rev-parse` + `show-ref` pair stalled it for seconds on repositories with
/// many historical Sessions and starved the `pane.*` route (#3510). Every
/// builder now answers from a branch-ref snapshot: the background merge scan
/// publishes it for the event-loop path, and blocking-task builders resolve
/// their own with [`resume_branch_refs_snapshot`].
#[derive(Clone, Copy)]
pub(crate) struct ResumeBranchIndex<'a> {
    /// `None` means "this project has not been scanned yet". A Session is then
    /// left optimistically resumable: the Launch Wizard re-verifies branch
    /// existence before materializing, so an unnecessary Resume control is
    /// recoverable while a missing one hides a working Resume.
    known_branch_refs: Option<&'a HashSet<String>>,
}

impl<'a> ResumeBranchIndex<'a> {
    pub(crate) fn scanned(known_branch_refs: Option<&'a HashSet<String>>) -> Self {
        Self { known_branch_refs }
    }

    pub(crate) fn branch_exists(&self, branch_name: &str) -> bool {
        let branch_name = normalize_branch_name(branch_name.trim());
        if branch_name.is_empty() {
            return false;
        }
        let Some(known_branch_refs) = self.known_branch_refs else {
            return true;
        };
        known_branch_refs.contains(&branch_name)
            || known_branch_refs.contains(&origin_remote_ref(&branch_name))
    }

    pub(crate) fn session_exact_resume_materializable(&self, session: &gwt_agent::Session) -> bool {
        session.worktree_path.as_path().exists() || self.branch_exists(&session.branch)
    }
}

fn active_work_agent_priority_rank(agent: &gwt::ActiveWorkAgentView) -> u8 {
    match agent.status_category.as_str() {
        "blocked" => 0,
        "active" => match agent.last_board_entry_kind.as_deref() {
            Some("handoff") => 1,
            Some("next") => 2,
            Some("claim") => 3,
            Some("decision") => 4,
            Some("status") => 5,
            _ => 6,
        },
        "idle" => 7,
        "done" => 8,
        _ => 9,
    }
}

/// What a blocked agent said it waits for. Its focus is the body of its last
/// post, so any later kind of post no longer tells.
fn blocked_agent_stuck_reason(
    agent: &gwt_core::workspace_projection::WorkspaceAgentSummary,
) -> Option<gwt_core::stuck_reason::StuckReason> {
    use gwt_core::{coordination::BoardEntryKind, workspace_projection::WorkspaceStatusCategory};
    (agent.status_category == WorkspaceStatusCategory::Blocked
        && agent.last_board_entry_kind == Some(BoardEntryKind::Blocked))
    .then(|| {
        gwt_core::stuck_reason::StuckReason::from_blocked_body(
            agent.current_focus.as_deref().unwrap_or_default(),
        )
    })
}

fn agent_color(agent_id: &str) -> Option<gwt_agent::AgentColor> {
    gwt_agent::resolve_agent_id(agent_id).map(|id| id.default_color())
}

fn active_work_agent_view_from_summary(
    agent: &gwt_core::workspace_projection::WorkspaceAgentSummary,
) -> gwt::ActiveWorkAgentView {
    let affiliation_status = match agent.affiliation_status {
        gwt_core::workspace_projection::WorkspaceAgentAffiliationStatus::Unassigned => "unassigned",
        gwt_core::workspace_projection::WorkspaceAgentAffiliationStatus::Assigned => "assigned",
    };
    gwt::ActiveWorkAgentView {
        stuck: blocked_agent_stuck_reason(agent),
        session_id: agent.session_id.clone(),
        window_id: agent.window_id.clone(),
        agent_id: agent.agent_id.clone(),
        agent_color: agent_color(&agent.agent_id),
        agent_name: None,
        display_name: agent.display_name.clone(),
        affiliation_status: affiliation_status.to_string(),
        workspace_id: agent.workspace_id.clone(),
        status_category: workspace_status_category_wire(agent.status_category).to_string(),
        current_focus: agent.current_focus.clone(),
        title_summary: agent.title_summary.clone(),
        branch: agent.branch.clone(),
        worktree_path: agent
            .worktree_path
            .as_ref()
            .map(|path| path.display().to_string()),
        last_board_entry_id: agent.last_board_entry_id.clone(),
        last_board_entry_kind: agent
            .last_board_entry_kind
            .as_ref()
            .map(|kind| kind.as_str().to_string()),
        coordination_scope: agent.coordination_scope.clone(),
        updated_at: agent.updated_at.to_rfc3339(),
        // Live projection summaries do not carry conversation history; Paused
        // Works fill this in from the persisted Session via
        // `paused_work_agent_view_from_history`.
        sessions: Vec::new(),
    }
}

fn active_work_agent_identity_key(agent: &gwt::ActiveWorkAgentView) -> Option<String> {
    for raw in [&agent.agent_id, &agent.display_name] {
        let value = raw.trim();
        if value.is_empty() {
            continue;
        }
        if let Some(agent_id) = gwt_agent::resolve_agent_id(value) {
            return Some(format!("agent:{}", agent_id.command()));
        }
    }

    [&agent.agent_id, &agent.display_name]
        .into_iter()
        .map(|value| value.trim())
        .find(|value| !value.is_empty())
        .map(|value| format!("label:{}", value.to_lowercase()))
}

fn recompute_active_work_agent_counters(work: &mut gwt::ActiveWorkItemView) {
    work.active_agents = work
        .agents
        .iter()
        .filter(|agent| matches!(agent.status_category.as_str(), "active" | "running"))
        .count();
    work.blocked_agents = work
        .agents
        .iter()
        .filter(|agent| agent.status_category == "blocked")
        .count();
}

fn collapse_active_work_agents_by_conversation(
    agents: &mut Vec<gwt::ActiveWorkAgentView>,
) -> usize {
    let mut sorted = std::mem::take(agents);
    sorted.sort_by(compare_active_work_agents_newest_first);
    let mut seen_conversations: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    let mut kept: Vec<gwt::ActiveWorkAgentView> = Vec::with_capacity(sorted.len());
    let mut dropped = 0usize;
    for agent in sorted {
        let conversation = agent
            .sessions
            .iter()
            .find(|session| session.is_active)
            .or_else(|| agent.sessions.first())
            .map(|session| session.agent_session_id.clone());
        match conversation {
            Some(conversation) if !conversation.is_empty() => {
                if let Some(&index) = seen_conversations.get(&conversation) {
                    if kept[index].display_name.trim().is_empty()
                        && !agent.display_name.trim().is_empty()
                    {
                        kept[index].display_name = agent.display_name.clone();
                    }
                    dropped += 1;
                } else {
                    seen_conversations.insert(conversation, kept.len());
                    kept.push(agent);
                }
            }
            _ => kept.push(agent),
        }
    }
    *agents = kept;
    dropped
}

fn retain_summary_active_work_agent_per_identity(agents: &mut Vec<gwt::ActiveWorkAgentView>) {
    let mut sorted = std::mem::take(agents);
    sorted.sort_by(compare_active_work_agents_for_summary);
    let mut seen_identities: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut kept: Vec<gwt::ActiveWorkAgentView> = Vec::with_capacity(sorted.len());
    for agent in sorted {
        let Some(identity) = active_work_agent_identity_key(&agent) else {
            kept.push(agent);
            continue;
        };
        if seen_identities.insert(identity) {
            kept.push(agent);
        }
    }
    *agents = kept;
}

fn compare_active_work_agents_for_summary(
    left: &gwt::ActiveWorkAgentView,
    right: &gwt::ActiveWorkAgentView,
) -> std::cmp::Ordering {
    left.sessions
        .is_empty()
        .cmp(&right.sessions.is_empty())
        .then_with(|| compare_active_work_agents_newest_first(left, right))
}

fn active_work_payload_agents(
    agents: &[gwt::ActiveWorkAgentView],
    cap: usize,
) -> Vec<gwt::ActiveWorkAgentView> {
    let mut summary_agents = agents.to_vec();
    retain_summary_active_work_agent_per_identity(&mut summary_agents);
    summary_agents.truncate(cap);

    let mut selected_session_ids: HashSet<String> = summary_agents
        .iter()
        .map(|agent| agent.session_id.clone())
        .collect();
    let mut payload_agents = summary_agents;
    let mut remaining_agents = agents.to_vec();
    remaining_agents.sort_by(compare_active_work_agents_newest_first);
    for agent in remaining_agents {
        if payload_agents.len() >= cap {
            break;
        }
        if selected_session_ids.insert(agent.session_id.clone()) {
            payload_agents.push(agent);
        }
    }
    payload_agents.sort_by(compare_active_work_agents_newest_first);
    payload_agents
}

fn sync_active_workspace_child_agents(
    work: &mut gwt::ActiveWorkItemView,
    payload_agents: &[gwt::ActiveWorkAgentView],
) {
    if work.works.len() == 1 {
        work.works[0].agents = payload_agents.to_vec();
        return;
    }

    let child_session_ids: Vec<HashSet<String>> = work
        .works
        .iter()
        .map(|child| {
            child
                .agents
                .iter()
                .map(|agent| agent.session_id.clone())
                .collect()
        })
        .collect();
    for child in &mut work.works {
        child.agents.clear();
    }

    for agent in payload_agents {
        let canonical_child_id = format!("work-session-{}", agent.session_id);
        let target_index = work
            .works
            .iter()
            .position(|child| child.id == canonical_child_id)
            .or_else(|| {
                child_session_ids
                    .iter()
                    .enumerate()
                    .filter(|(_, session_ids)| session_ids.contains(agent.session_id.as_str()))
                    .max_by(|(left_index, _), (right_index, _)| {
                        let left = &work.works[*left_index];
                        let right = &work.works[*right_index];
                        left.updated_at
                            .cmp(&right.updated_at)
                            .then_with(|| left.id.cmp(&right.id))
                    })
                    .map(|(index, _)| index)
            });
        if let Some(index) = target_index {
            work.works[index].agents.push(agent.clone());
        }
    }
}

fn compare_active_work_agents_newest_first(
    left: &gwt::ActiveWorkAgentView,
    right: &gwt::ActiveWorkAgentView,
) -> std::cmp::Ordering {
    right
        .updated_at
        .cmp(&left.updated_at)
        .then_with(|| right.session_id.cmp(&left.session_id))
        .then_with(|| right.window_id.cmp(&left.window_id))
        .then_with(|| right.display_name.cmp(&left.display_name))
        .then_with(|| right.agent_id.cmp(&left.agent_id))
}

fn active_work_agent_matches_workspace_row_identity(
    row_branch: Option<&str>,
    row_worktree: Option<&Path>,
    agent: &gwt::ActiveWorkAgentView,
    session_index: &std::collections::HashMap<&str, &gwt_agent::Session>,
) -> bool {
    let row_branch = row_branch
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(normalize_branch_name);
    let row_has_git_identity = row_branch.is_some() || row_worktree.is_some();

    let ledger = session_index.get(agent.session_id.as_str());
    let agent_branch = ledger
        .map(|session| session.branch.as_str())
        .or(agent.branch.as_deref())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(normalize_branch_name);
    let agent_worktree = ledger
        .map(|session| session.worktree_path.as_path())
        .or_else(|| agent.worktree_path.as_deref().map(Path::new));

    if !row_has_git_identity {
        return true;
    }

    let branch_matches = row_branch
        .as_deref()
        .zip(agent_branch.as_deref())
        .is_some_and(|(left, right)| left == right);
    let worktree_matches = row_worktree
        .zip(agent_worktree)
        .is_some_and(|(left, right)| projection_worktree_paths_match(left, right));
    if branch_matches || worktree_matches {
        return true;
    }

    let branch_conflicts = row_branch.is_some() && agent_branch.is_some();
    let worktree_conflicts = row_worktree.is_some() && agent_worktree.is_some();
    !(branch_conflicts || worktree_conflicts)
}

/// Convert a persisted Work's agent (a launch, carrying its Session history) to
/// the active-surface agent view so Paused Workspaces render their Work →
/// Session list instead of an empty agent list.
/// SPEC-2359 Phase W-16 (FR-402): attach machine-local ledger sessions to
/// each Workspace (branch) row. Sessions whose TOML carries this project's
/// repo hash and the row's branch join the row's agents (deduped by gwt
/// session id, capped per [`crate::workspace_session_registry`]); the
/// uncapped count rides `session_agent_total` so the frontend can render
/// "+N more sessions".
pub(super) fn attach_registry_sessions_to_active_works<'a>(
    active_works: &mut [gwt::ActiveWorkItemView],
    agent_sessions: impl IntoIterator<Item = &'a gwt_agent::Session>,
    project_repo_hash: Option<gwt_core::repo_hash::RepoHash>,
    session_index: &std::collections::HashMap<&str, &gwt_agent::Session>,
    resume_branches: ResumeBranchIndex<'_>,
) {
    let registry = crate::workspace_session_registry::branch_session_registry(
        agent_sessions,
        project_repo_hash.as_ref().map(|hash| hash.as_str()),
    );
    let cap = crate::workspace_session_registry::REGISTRY_SESSION_CAP;
    for work in active_works.iter_mut() {
        let row_branch = work.branch.clone();
        let row_worktree = work.worktree_path.as_deref().map(PathBuf::from);
        work.agents.retain(|agent| {
            active_work_agent_matches_workspace_row_identity(
                row_branch.as_deref(),
                row_worktree.as_deref(),
                agent,
                session_index,
            )
        });
        let existing: Vec<&str> = work
            .agents
            .iter()
            .map(|agent| agent.session_id.as_str())
            .collect();
        let (additions, extra_total) =
            crate::workspace_session_registry::registry_sessions_for_branch(
                &registry,
                work.branch.as_deref(),
                &existing,
                cap,
            );
        work.session_agent_total = (work.agents.len() + extra_total) as u32;
        for session in additions {
            let agent_ref = gwt_core::workspace_projection::WorkAgentRef {
                session_id: session.id.clone(),
                agent_id: Some(session.agent_id.command().to_string()),
                display_name: Some(session.display_name.clone()),
                updated_at: session.last_activity_at,
                attached_by: None,
            };
            let history_view =
                workspace_work_agent_view_from_ref(&agent_ref, session_index, resume_branches);
            work.agents
                .push(paused_work_agent_view_from_history(&history_view));
        }
        // User verification 2026-06-12 (follow-up): ghost record agents —
        // ledger TOML gone, no identity recorded, no conversation — render
        // as a dead "Agent / No session yet" group whose Resume cannot work.
        // Drop them from the view; the Work row itself stays.
        {
            let before = work.agents.len();
            work.agents.retain(|agent| {
                !agent.display_name.trim().is_empty()
                    || !agent.agent_id.trim().is_empty()
                    || !agent.sessions.is_empty()
            });
            let dropped = (before - work.agents.len()) as u32;
            work.session_agent_total = work.session_agent_total.saturating_sub(dropped);
        }
        // User verification 2026-06-12: a Resume creates a new gwt session for
        // the SAME agent conversation, which used to render as two Work rows
        // ("Agent" + "Claude Code") carrying one conversation id. Collapse
        // agents whose latest conversation matches — newest updated_at wins
        // and borrows the duplicate's display_name when its own is empty.
        {
            let dropped = collapse_active_work_agents_by_conversation(&mut work.agents);
            work.session_agent_total = work.session_agent_total.saturating_sub(dropped as u32);
        }
        // Select one bounded Agent set for every child Work before the parent
        // summary collapses identities. The latest Agent per identity is
        // reserved first so the summary remains stable; remaining slots keep
        // distinct conversations visible in their owning child Work.
        let payload_agents = active_work_payload_agents(&work.agents, cap);
        sync_active_workspace_child_agents(work, &payload_agents);
        for child in &mut work.works {
            retain_summary_active_work_agent_per_identity(&mut child.agents);
        }
        // User verification 2026-06-17 (follow-up): Workspace detail is a
        // session summary, not a live process inventory. Per agent identity
        // only one history entry stays; a usable conversation wins before
        // recency so empty replacement records cannot hide it. Child Works use
        // the same rule to avoid rendering Current beside "No session yet".
        retain_summary_active_work_agent_per_identity(&mut work.agents);
        recompute_active_work_agent_counters(work);
        // The cap applies to the row's TOTAL agents: a decomposed legacy row
        // can carry hundreds of record agents, and the workspace payload feeds
        // every connected client (unbounded fan-out amplifies the WebSocket
        // eviction storm). Keep the newest agents; the uncapped count already
        // rides `session_agent_total`. RFC3339 UTC strings sort lexically.
        if work.agents.len() > cap {
            work.agents.sort_by(compare_active_work_agents_newest_first);
            work.agents.truncate(cap);
        }
    }
    // SPEC-2359 Phase W-16 (FR-403): order the list by last update, newest
    // first — the row stamp or its freshest agent/ledger session, whichever
    // is newer. RFC3339 UTC strings compare lexically.
    let row_sort_key = |work: &gwt::ActiveWorkItemView| -> String {
        work.agents
            .iter()
            .map(|agent| agent.updated_at.clone())
            .chain(std::iter::once(work.updated_at.clone()))
            .max()
            .unwrap_or_default()
    };
    active_works.sort_by_key(|work| std::cmp::Reverse(row_sort_key(work)));
}

/// SPEC-2359 W16-2 (FR-389 / SC-259): assign every row its Workspace
/// grouping key (canonical branch identity → canonical worktree identity →
/// own id) and merge rows that share a key into ONE Workspace row. The
/// newest row is the representative; agents concatenate (the identity
/// collapse downstream dedups), numeric counts sum, `merged_into_base` ORs,
/// and missing PR metadata is filled from another row in the same branch
/// group. Old branchless ids keep their own key, so legacy rows never vanish
/// or fuse.
///
/// Projection builds call the `_impl` directly so every row of one build
/// shares its owner ledger decode; this entry reads the store per row.
#[cfg(test)]
pub(super) fn assign_and_merge_workspace_groups(
    active_works: &mut Vec<gwt::ActiveWorkItemView>,
    project_root: &Path,
    session_index: &std::collections::HashMap<&str, &gwt_agent::Session>,
) {
    assign_and_merge_workspace_groups_impl(active_works, project_root, Some(session_index), None);
}

fn assign_and_merge_workspace_groups_cache_only(
    active_works: &mut Vec<gwt::ActiveWorkItemView>,
    project_root: &Path,
) {
    assign_and_merge_workspace_groups_impl(active_works, project_root, None, None);
}

/// Rows mix second-precision `...Z` and fractional `...+00:00` stamps, so
/// compare instants; text order would rank `...56Z` above `...56.8+00:00`.
fn updated_at_is_newer(candidate: &str, current: &str) -> bool {
    let parse = |stamp: &str| gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(stamp).ok();
    match (parse(candidate), parse(current)) {
        (Some(candidate), Some(current)) => candidate > current,
        _ => candidate > current,
    }
}

fn assign_and_merge_workspace_groups_impl(
    active_works: &mut Vec<gwt::ActiveWorkItemView>,
    project_root: &Path,
    session_index: Option<&std::collections::HashMap<&str, &gwt_agent::Session>>,
    owner_ledgers: Option<&gwt::cli::execution_state::ProjectionOwnerLedgerCache>,
) {
    // A large shell history can share one worktree. Resolve each distinct
    // spelling once in this projection, including the fallback for missing paths.
    let mut group_keys = HashMap::new();
    for work in active_works.iter_mut() {
        if work.works.is_empty() {
            let child = active_workspace_child_work(work, session_index, owner_ledgers);
            work.works.push(child);
        }
        let branch = work
            .branch
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let worktree = if branch.is_some() {
            None
        } else {
            work.worktree_path.as_deref()
        };
        let key = group_keys
            .entry((branch, worktree))
            .or_insert_with(|| {
                gwt_core::workspace_projection::canonical_work_id(
                    project_root,
                    branch,
                    worktree.map(Path::new),
                )
            })
            .clone()
            .unwrap_or_else(|| work.id.clone());
        work.workspace_key = Some(key);
    }

    let mut merged: Vec<(gwt::ActiveWorkItemView, bool)> = Vec::with_capacity(active_works.len());
    let mut index_by_key: HashMap<String, usize> = HashMap::new();
    for mut work in active_works.drain(..) {
        let key = work
            .workspace_key
            .clone()
            .unwrap_or_else(|| work.id.clone());
        match index_by_key.get(&key) {
            Some(&slot) => {
                let (target, has_merged_children) = &mut merged[slot];
                *has_merged_children = true;
                let mut linked_issue_numbers = target.linked_issue_numbers.clone();
                linked_issue_numbers.extend(&work.linked_issue_numbers);
                linked_issue_numbers.sort_unstable();
                linked_issue_numbers.dedup();
                let newer = updated_at_is_newer(&work.updated_at, &target.updated_at);
                let mut agents = std::mem::take(&mut target.agents);
                agents.append(&mut work.agents);
                let mut child_works = std::mem::take(&mut target.works);
                child_works.append(&mut work.works);
                let active_agents = target.active_agents + work.active_agents;
                let blocked_agents = target.blocked_agents + work.blocked_agents;
                let session_agent_total = target.session_agent_total + work.session_agent_total;
                let merged_into_base = target.merged_into_base || work.merged_into_base;
                let (pr_number, pr_url, pr_state) = if newer {
                    (
                        work.pr_number.or(target.pr_number),
                        work.pr_url.clone().or_else(|| target.pr_url.clone()),
                        work.pr_state.clone().or_else(|| target.pr_state.clone()),
                    )
                } else {
                    (
                        target.pr_number.or(work.pr_number),
                        target.pr_url.clone().or_else(|| work.pr_url.clone()),
                        target.pr_state.clone().or_else(|| work.pr_state.clone()),
                    )
                };
                if newer {
                    let key = target.workspace_key.clone();
                    // SPEC-3075 FR-004: a session-derived row's title/owner is
                    // agent content (the live session), not the branch's
                    // identity. When a fresher session row merges into a
                    // branch-backed Work, take its fresher status but preserve
                    // the branch-backed identity so another agent's content
                    // never surfaces as this Work's title.
                    let target_branch_backed = !target.id.starts_with("work-session-");
                    let work_session_derived = work.id.starts_with("work-session-");
                    let preserved_identity = (target_branch_backed && work_session_derived)
                        .then(|| (target.title.clone(), target.owner.clone()));
                    *target = work;
                    target.workspace_key = key;
                    if let Some((title, owner)) = preserved_identity {
                        target.title = title;
                        if owner.is_some() {
                            target.owner = owner;
                        }
                    }
                }
                target.linked_issue_numbers = linked_issue_numbers;
                target.agents = agents;
                target.works = child_works;
                target.active_agents = active_agents;
                target.blocked_agents = blocked_agents;
                target.session_agent_total = session_agent_total;
                target.merged_into_base = merged_into_base;
                target.pr_number = pr_number;
                target.pr_url = pr_url;
                target.pr_state = pr_state;
            }
            None => {
                index_by_key.insert(key, merged.len());
                merged.push((work, false));
            }
        }
    }
    active_works.extend(merged.into_iter().map(|(mut work, has_merged_children)| {
        if has_merged_children {
            // Membership order is stable across appends. Look for a fallback
            // once, after the newest representative and all members are known.
            if work.branch.is_none() {
                work.branch = merged_branch_fallback(&work.agents);
            }
            work.works
                .sort_by(|left, right| right.updated_at.cmp(&left.updated_at));
            let mut seen_work_ids = HashSet::new();
            work.works
                .retain(|child| seen_work_ids.insert(child.id.clone()));
        }
        work
    }));
}

fn active_workspace_child_work(
    work: &gwt::ActiveWorkItemView,
    session_index: Option<&std::collections::HashMap<&str, &gwt_agent::Session>>,
    owner_ledgers: Option<&gwt::cli::execution_state::ProjectionOwnerLedgerCache>,
) -> gwt::ActiveWorkspaceWorkView {
    let lifecycle_state = work.lifecycle_state.clone();
    let (manual_close_allowed, close_blocked_reason) =
        gwt::project_runtime::agent_dispatch::manual_work_close_policy(
            &lifecycle_state,
            work.active_agents,
            false,
        );
    gwt::ActiveWorkspaceWorkView {
        id: work.id.clone(),
        title: work.title.clone(),
        work_summary: work.work_summary.clone(),
        status_category: work.status_category.clone(),
        status_text: work.status_text.clone(),
        owner: work.owner.clone(),
        lifecycle_state,
        closed_at: work.closed_at.clone(),
        manual_close_allowed,
        close_blocked_reason,
        agents: work.agents.clone(),
        execution_diagnosis: session_index.and_then(|session_index| {
            work.worktree_path.as_deref().map(|worktree| {
                let session_id = work.agents.first().map(|agent| agent.session_id.as_str());
                let session = session_id.and_then(|id| session_index.get(id.trim()).copied());
                workspace_execution_diagnosis_view(
                    gwt::cli::execution_state::diagnose_for_projection_with_owner_ledgers(
                        Path::new(worktree),
                        session_id,
                        session,
                        owner_ledgers,
                    ),
                )
            })
        }),
        updated_at: work.updated_at.clone(),
    }
}

fn merged_branch_fallback(agents: &[gwt::ActiveWorkAgentView]) -> Option<String> {
    agents.iter().find_map(|agent| agent.branch.clone())
}

/// SPEC-2359 W16-3 (FR-390): flag rows whose branch exists only as a fetched
/// remote ref — no recorded worktree path and no local worktree for the
/// branch. Display-only marking (FR-381/FR-390: rendering generates no
/// events); the existing Launch path materializes a worktree on demand.
pub(super) fn mark_remote_only_active_works(
    active_works: &mut [gwt::ActiveWorkItemView],
    local_branches: Option<&std::collections::HashSet<String>>,
) {
    for work in active_works.iter_mut() {
        let has_worktree = work
            .worktree_path
            .as_deref()
            .map(str::trim)
            .is_some_and(|path| !path.is_empty());
        if has_worktree {
            work.remote_only = false;
            continue;
        }
        let branch_local = work
            .branch
            .as_deref()
            .map(crate::runtime_support::normalize_branch_name)
            .filter(|branch| !branch.is_empty())
            .and_then(|branch| local_branches.map(|set| set.contains(&branch)));
        // Branchless rows are never "remote": there is nothing to fetch.
        work.remote_only = matches!(branch_local, Some(false));
        if work.remote_only {
            for child in &mut work.works {
                (child.manual_close_allowed, child.close_blocked_reason) =
                    gwt::project_runtime::agent_dispatch::manual_work_close_policy(
                        &child.lifecycle_state,
                        0,
                        true,
                    );
            }
        }
    }
}

/// SPEC-2359 W-15 (FR-386): flag rows whose branch is merged into a base on
/// origin (background scan cache) or whose recorded PR state is merged — the
/// "safe to delete" signal. Display-only; no automatic close (US-61).
pub(super) fn mark_merged_active_works(
    active_works: &mut [gwt::ActiveWorkItemView],
    merged_branches: Option<&HashMap<String, gwt_core::timestamp::UtcTimestamp>>,
    dirty_branches: Option<&HashSet<String>>,
) {
    for work in active_works.iter_mut() {
        if active_work_dirty_from_cache(work, dirty_branches).unwrap_or(true) {
            work.merged_into_base = false;
            work.done_equivalent = false;
            continue;
        }
        let merge_reference = work
            .branch
            .as_deref()
            .map(crate::runtime_support::normalize_branch_name)
            .and_then(|branch| merged_branches.and_then(|map| map.get(&branch)))
            .copied();
        let by_pr = work
            .pr_state
            .as_deref()
            .is_some_and(|state| state.eq_ignore_ascii_case("merged"));
        work.merged_into_base = merge_reference.is_some() || by_pr;

        // SPEC-2359 W16-4 (FR-391): merged ∧ stale → derived Done-equivalent.
        // Membership rides the scan verdict ONLY (pr_state stays badge-only);
        // explicit terminal closes keep their own lifecycle; no event is ever
        // recorded from this classification (US-61).
        let terminal = matches!(work.lifecycle_state.as_str(), "done" | "discarded");
        let last_activity = work
            .agents
            .iter()
            .map(|agent| agent.updated_at.as_str())
            .chain(std::iter::once(work.updated_at.as_str()))
            .filter_map(|stamp| gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(stamp).ok())
            .max();
        work.done_equivalent = !terminal
            && last_activity.is_some_and(|last| {
                gwt_core::workspace_projection::derive_merged_done_equivalent(
                    merge_reference.is_some(),
                    last,
                    merge_reference,
                )
            });
    }
}

fn active_work_dirty_from_cache(
    work: &gwt::ActiveWorkItemView,
    dirty_branches: Option<&HashSet<String>>,
) -> Option<bool> {
    let has_worktree = work
        .worktree_path
        .as_deref()
        .is_some_and(|path| !path.trim().is_empty());
    if !has_worktree {
        return Some(false);
    }
    let branch = work
        .branch
        .as_deref()
        .map(normalize_branch_name)
        .filter(|branch| !branch.is_empty())?;
    Some(dirty_branches?.contains(&branch))
}

/// SPEC-2359 US-78: cleanup eligibility is backend-owned per Workspace row.
/// `merged_into_base` remains a display badge; this candidate is the action
/// gate after filtering out live-agent branches/worktrees and remote-only rows.
pub(super) fn mark_workspace_cleanup_candidates(
    active_works: &mut [gwt::ActiveWorkItemView],
    cleanup_ready_branches: Option<&HashMap<String, String>>,
    dirty_branches: Option<&HashSet<String>>,
    sessions: &[&ActiveAgentSession],
    live_process_branches: Option<&HashSet<String>>,
) {
    for work in active_works.iter_mut() {
        work.cleanup_candidate = None;
        work.cleanup_blocked_reason = None;
        if work.remote_only {
            continue;
        }
        let Some(branch) = work
            .branch
            .as_deref()
            .map(normalize_branch_name)
            .filter(|branch| branch.starts_with("work/"))
        else {
            continue;
        };
        let Some(reason) =
            cleanup_reason_for_work(work, cleanup_ready_branches, dirty_branches, &branch)
        else {
            continue;
        };
        let worktree_path = work.worktree_path.as_deref().map(Path::new);
        if sessions.iter().any(|session| {
            active_agent_session_matches_work(session, Some(branch.as_str()), worktree_path)
        }) {
            work.cleanup_blocked_reason = Some("live_agent".to_string());
            continue;
        }
        let Some(live_process_branches) = live_process_branches else {
            work.cleanup_blocked_reason = Some("process_liveness_unknown".to_string());
            continue;
        };
        if live_process_branches.contains(&branch) {
            work.cleanup_blocked_reason = Some("live_process".to_string());
            continue;
        }
        work.cleanup_candidate = Some(gwt::ActiveWorkCleanupCandidateView {
            branch: branch.to_string(),
            worktree_path: work.worktree_path.clone(),
            reason,
            default_delete_remote: false,
            remote_delete_available: true,
        });
    }
}

fn cleanup_reason_for_work(
    work: &gwt::ActiveWorkItemView,
    cleanup_ready_branches: Option<&HashMap<String, String>>,
    dirty_branches: Option<&HashSet<String>>,
    branch: &str,
) -> Option<String> {
    if active_work_dirty_from_cache(work, dirty_branches).unwrap_or(true) {
        return None;
    }
    if let Some(reason) = cleanup_ready_branches
        .and_then(|map| map.get(branch))
        .cloned()
    {
        return Some(reason);
    }
    // An old merged PR cannot prove a reused Issue branch is still delivered.
    // Require the background scan's current base/readiness verdict.
    if branch.starts_with("work/issue-") {
        return None;
    }
    if work.merged_into_base
        || work
            .pr_state
            .as_deref()
            .is_some_and(|state| state.eq_ignore_ascii_case("merged"))
    {
        return Some(
            gwt_core::workspace_projection::WorkspaceCleanupReason::PrMerged
                .as_str()
                .to_string(),
        );
    }
    None
}

fn cleanup_candidate_has_live_process(
    candidate: &gwt::ActiveWorkCleanupCandidateView,
    live_process_branches: Option<&HashSet<String>>,
) -> bool {
    let Some(live_process_branches) = live_process_branches else {
        return true;
    };
    let branch = normalize_branch_name(&candidate.branch);
    live_process_branches.contains(&branch)
}

fn paused_work_agent_view_from_history(
    agent: &gwt::WorkspaceHistoryAgentView,
) -> gwt::ActiveWorkAgentView {
    gwt::ActiveWorkAgentView {
        stuck: None,
        session_id: agent.session_id.clone(),
        window_id: None,
        agent_id: agent.agent_id.clone().unwrap_or_default(),
        agent_color: agent.agent_color,
        agent_name: None,
        display_name: agent.display_name.clone().unwrap_or_default(),
        affiliation_status: "assigned".to_string(),
        workspace_id: None,
        status_category: "idle".to_string(),
        current_focus: None,
        title_summary: None,
        branch: None,
        worktree_path: None,
        last_board_entry_id: None,
        last_board_entry_kind: None,
        coordination_scope: None,
        updated_at: agent.updated_at.clone(),
        sessions: agent.sessions.clone(),
    }
}

pub(super) fn active_agent_session_matches_work(
    session: &ActiveAgentSession,
    normalized_branch: Option<&str>,
    worktree_path: Option<&Path>,
) -> bool {
    let branch_matches = normalized_branch
        .is_some_and(|branch| normalize_branch_name(session.branch_name.trim()) == branch);
    let worktree_matches = worktree_path
        .is_some_and(|path| projection_worktree_paths_match(&session.worktree_path, path));
    branch_matches || worktree_matches
}

#[cfg(test)]
pub(super) use gwt::project_runtime::installation::agent_launch_purpose_title;

/// The Project Manager talks and decides; what it does is no work of its own
/// (issue-window-sole-work-surface FR-082). Listed as "Work without a task" it
/// could be continued, finished or discarded like one.
fn is_pm_work(work: &gwt::ActiveWorkItemView) -> bool {
    work.worktree_path
        .as_deref()
        .is_some_and(|path| gwt::pm_registry::is_canonical_pm_worktree(Path::new(path)))
}

fn drop_pm_works(view: &mut gwt::ActiveWorkProjectionView) {
    view.active_works.retain(|work| !is_pm_work(work));
    view.active_work_count = view.active_works.len();
}

fn prepare_active_work_projection(
    input: ActiveWorkProjectionPrepareInput,
    local_activity: Option<gwt::LocalAgentActivityView>,
) -> gwt_core::error::Result<Option<PreparedActiveWorkProjection>> {
    gwt_core::repo_hash::with_repo_identity_memo(|repo_identities| {
        prepare_active_work_projection_with_identities(input, local_activity, repo_identities)
    })
}

fn prepare_active_work_projection_with_identities(
    input: ActiveWorkProjectionPrepareInput,
    local_activity: Option<gwt::LocalAgentActivityView>,
    repo_identities: &gwt_core::repo_hash::RepoIdentityMemo,
) -> gwt_core::error::Result<Option<PreparedActiveWorkProjection>> {
    if input.overtaken() {
        return Ok(None);
    }
    let sessions = input.sessions.iter().collect::<Vec<_>>();
    // The stability window includes the load, including synthesized empty
    // Work state whose Arc identity can legitimately change on every read.
    let work_items_stamp = projection_work_items_stamp(&input.project_root);
    let cache_lock_started = gwt_core::operation_deadline::now();
    let mut work_items_cache = input
        .work_items_cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let cache_lock_wait_micros = gwt_core::operation_deadline::now()
        .saturating_duration_since(cache_lock_started)
        .as_micros() as u64;
    let (work_items, mut load_profile) =
        work_items_cache.load_or_synthesize_shared(&input.project_root)?;
    load_profile.lock_wait_micros = load_profile
        .lock_wait_micros
        .saturating_add(cache_lock_wait_micros);
    drop(work_items_cache);
    let hook_dependencies = gwt::cli::hook::health::managed_hook_health_dependency_revision();
    let previous_manifest = lock_recover(&input.dependency_manifest).clone();
    let sessions_looked_at = await_sessions_directory_time(&input.sessions_dir);
    let captured = ActiveWorkProjectionFingerprint::capture_with_manifest(
        &input,
        &work_items,
        local_activity.as_ref(),
        previous_manifest.as_deref(),
    );
    if let Some((_, _, manifest)) = &captured {
        *lock_recover(&input.dependency_manifest) = Some(Arc::clone(manifest));
    }
    let capture_manifest = captured
        .as_ref()
        .map(|(_, _, manifest)| Arc::clone(manifest));
    let dependencies = captured.map(|(fingerprint, directories, _)| (fingerprint, directories));
    if input.memo.as_ref().is_some_and(|memo| {
        memo.computed_at.elapsed() < ACTIVE_WORK_PROJECTION_MEMO_MAX_AGE
            && work_items_stamp.is_some()
            && work_items_stamp == projection_work_items_stamp(&input.project_root)
            && dependencies
                .as_ref()
                .is_some_and(|(fingerprint, _)| fingerprint == &memo.fingerprint)
            && memo.diagnosis_dependencies.unchanged()
            && repo_identities.dependencies_unchanged()
    }) {
        return Ok(None);
    }
    if input.overtaken() {
        return Ok(None);
    }
    #[cfg(test)]
    FULL_ACTIVE_WORK_PROJECTION_BUILDS.with(|count| count.set(count.get() + 1));
    // Read Current after the cache loader admits the canonical Work state.
    // Legacy layouts fail the same load boundary instead of creating new state.
    let saved_parse_started = gwt_core::operation_deadline::now();
    let saved_projection_path =
        gwt_core::paths::gwt_workspace_projection_path_for_repo_path(&input.project_root);
    let saved_projection = gwt_core::workspace_projection::load_workspace_projection_from_path(
        &saved_projection_path,
    )?;
    load_profile.parse_micros = load_profile.parse_micros.saturating_add(
        gwt_core::operation_deadline::now()
            .saturating_duration_since(saved_parse_started)
            .as_micros() as u64,
    );
    let loaded_projection = saved_projection.or_else(|| {
        (!work_items.work_items.is_empty()).then(|| {
            gwt_core::workspace_projection::WorkspaceProjection::default_for_project(
                &input.project_root,
            )
        })
    });
    let projection_started = Instant::now();

    #[cfg(test)]
    ACTIVE_WORK_PROJECTION_SESSION_LEDGER_LOADS.with(|count| count.set(count.get() + 1));
    let agent_sessions = input
        .session_ledger_cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .load_shared(&input.sessions_dir);
    let owner_ledgers = gwt::cli::execution_state::ProjectionOwnerLedgerCache::for_project_layout(
        &input.project_root,
    );
    let mut view = if let Some(mut projection) = loaded_projection {
        let had_saved_agents = !projection.agents.is_empty();
        let cleanup_candidate = workspace_cleanup_candidate_for_projection(&projection, &sessions);
        merge_active_sessions_into_projection(
            &mut projection,
            sessions.iter().copied(),
            gwt_core::timestamp::UtcTimestamp::now(),
        );
        let updated_at = gwt_core::timestamp::UtcTimestamp::now();
        retain_live_workspace_agents(&mut projection, &sessions, updated_at);
        projection.reconcile_shell_status(|id| input.running_windows.contains(id), None);
        if had_saved_agents && !projection.has_current_agents() {
            projection.reset_idle_identity(&input.tab.title, updated_at);
        }
        #[cfg(test)]
        ACTIVE_WORK_PROJECTION_JOURNAL_LOADS.with(|count| count.set(count.get() + 1));
        let journal_entries =
            gwt_core::workspace_projection::load_recent_workspace_journal_entries(
                &input.project_root,
                WORKSPACE_OVERVIEW_JOURNAL_LIMIT,
            )?
            .iter()
            .map(workspace_journal_entry_view_from_entry)
            .collect::<Vec<_>>();
        let session_index = work_session_index(agent_sessions.iter().map(Arc::as_ref));
        let resume_branches = ResumeBranchIndex::scanned(input.work_known_branch_refs.as_ref());
        let previous_diagnoses = Arc::clone(&lock_recover(&input.completed_diagnoses));
        let completed_diagnoses =
            capture_manifest
                .as_deref()
                .map(|manifest| CompletedWorkDiagnosisReuse {
                    previous: &previous_diagnoses,
                    next: Default::default(),
                    worktree_digests: &manifest.worktree_digests,
                    sessions_dir: &input.sessions_dir,
                    now: Instant::now(),
                });
        // The per-Work views are the longest phase of a build; an overtaken
        // run leaves it at the next Work.
        let Some(workspaces) = work_items
            .work_items
            .iter()
            .map(|item| {
                (!input.overtaken()).then(|| {
                    workspace_work_item_view_from_item_with_owner_ledgers(
                        item,
                        &session_index,
                        resume_branches,
                        Some(&owner_ledgers),
                        completed_diagnoses.as_ref(),
                    )
                })
            })
            .collect::<Option<Vec<_>>>()
        else {
            return Ok(None);
        };
        // Rows this build did not produce are dropped with their Works.
        *lock_recover(&input.completed_diagnoses) = Arc::new(
            completed_diagnoses.map_or_else(Default::default, |reuse| reuse.next.into_inner()),
        );
        let mut view = active_work_projection_from_saved_with_journal(
            projection,
            journal_entries,
            workspaces,
            cleanup_candidate,
        );
        #[cfg(test)]
        ACTIVE_WORK_PROJECTION_HOOK_SNAPSHOT_LOADS.with(|count| count.set(count.get() + 1));
        let hook_failures = ManagedHookFailureSnapshot::read();
        view.managed_hook_health = managed_hook_health_view_for_project(
            &input.project_root,
            &input.sessions_dir,
            &sessions,
            &hook_failures,
        );
        assign_and_merge_workspace_groups_impl(
            &mut view.active_works,
            &input.project_root,
            Some(&session_index),
            Some(&owner_ledgers),
        );
        attach_registry_sessions_to_active_works(
            &mut view.active_works,
            agent_sessions.iter().map(Arc::as_ref),
            gwt_core::repo_hash::detect_repo_hash(&input.project_root),
            &session_index,
            resume_branches,
        );
        attach_managed_hook_health_to_active_works(
            &mut view.active_works,
            &input.sessions_dir,
            &sessions,
            &hook_failures,
        );
        let dirty_branches = input.work_dirty_branches.as_ref();
        mark_merged_active_works(
            &mut view.active_works,
            input.work_merged_branches.as_ref(),
            dirty_branches,
        );
        apply_work_summary_external_sources(
            &mut view.active_works,
            input.work_pr_titles.as_ref(),
            input.work_ai_summaries.as_ref(),
            input.work_tip_subjects.as_ref(),
        );
        mark_remote_only_active_works(
            &mut view.active_works,
            input.local_worktree_branches.as_ref(),
        );
        let cleanup_ready_branches = input.work_cleanup_ready_branches.as_ref();
        let live_process_branches = input.work_live_process_branches.as_ref();
        if view.cleanup_candidate.as_ref().is_some_and(|candidate| {
            cleanup_candidate_has_live_process(candidate, live_process_branches)
        }) {
            view.cleanup_candidate = None;
        }
        mark_workspace_cleanup_candidates(
            &mut view.active_works,
            cleanup_ready_branches,
            dirty_branches,
            &sessions,
            live_process_branches,
        );
        view
    } else {
        #[cfg(test)]
        ACTIVE_WORK_PROJECTION_HOOK_SNAPSHOT_LOADS.with(|count| count.set(count.get() + 1));
        let hook_failures = ManagedHookFailureSnapshot::read();
        let mut view = active_work_projection_from_live_sessions(
            &input.tab_id,
            &input.tab.title,
            &sessions,
            managed_hook_health_view_for_project(
                &input.project_root,
                &input.sessions_dir,
                &sessions,
                &hook_failures,
            ),
        );
        if let Some(view) = view.as_mut() {
            attach_managed_hook_health_to_active_works(
                &mut view.active_works,
                &input.sessions_dir,
                &sessions,
                &hook_failures,
            );
        }
        view.unwrap_or_else(|| empty_active_work_projection_view(&input.tab_id, &input.tab.title))
    };
    drop_pm_works(&mut view);
    view.board_predecessors = board_predecessors(&work_items.work_items);
    attach_active_work_issue_numbers(
        &mut view.active_works,
        &work_items.work_items,
        agent_sessions.iter().map(Arc::as_ref),
        gwt_core::repo_hash::detect_repo_hash(&input.project_root),
        &super::knowledge::load_issue_branch_links(
            &input.project_root,
            &input.issue_link_cache_dir,
        ),
    );
    attach_agent_names(&mut view, &agent_names_for_tab(&input.tab));
    view.local_agent_activity = local_activity.clone();
    if input.overtaken() {
        return Ok(None);
    }
    let projection_ms = projection_started.elapsed().as_millis() as u64;
    let event = BackendEvent::ActiveWorkProjection {
        projection: Box::new(view),
    };
    let (payload, serialization_ms) =
        serialize_active_work_projection_event_with(&event, |event| {
            serde_json::to_string(event).map_err(|error| error.to_string())
        })
        .map_err(gwt_core::error::GwtError::Other)?;
    let BackendEvent::ActiveWorkProjection { projection } = event else {
        unreachable!("serialized an Active Work projection");
    };
    let context = input
        .profile_context
        .unwrap_or(RuntimeHookProjectionProfileContext {
            source_event: "other",
            composed_state: "other",
        });
    Ok(Some(PreparedActiveWorkProjection {
        // A concurrent writer may have changed a dependency while we built.
        // Keep the normal refresh behavior, but never memoize that mixed read.
        memo: dependencies
            .filter(|(fingerprint, directories)| {
                fingerprint.tells_sessions_apart(&input.sessions_dir, sessions_looked_at)
                    && work_items_stamp.is_some()
                    && work_items_stamp == projection_work_items_stamp(&input.project_root)
                    && projection_dependencies_unchanged(directories, || input.overtaken())
                    && projection_dependencies_unchanged(&fingerprint.files, || input.overtaken())
                    && repo_identities.dependencies_unchanged()
                    && owner_ledgers.dependencies_unchanged()
                    // A hook audit can discover paths outside the original
                    // manifest. Re-enumerate only when that list may have changed.
                    && (hook_dependencies
                        == gwt::cli::hook::health::managed_hook_health_dependency_revision()
                        || ActiveWorkProjectionFingerprint::capture(
                            &input,
                            &work_items,
                            local_activity.as_ref(),
                        )
                        .is_some_and(|(after, _)| after == *fingerprint))
            })
            .and_then(|(fingerprint, _)| {
                Some(Arc::new(ActiveWorkProjectionMemo {
                    fingerprint,
                    diagnosis_dependencies: owner_ledgers.diagnosis_dependencies()?,
                    computed_at: Instant::now(),
                }))
            }),
        projection: *projection,
        dispatch: PreparedActiveWorkDispatch {
            context: input.context.clone(),
            payload,
            profile: ActiveWorkProjectionProfile {
                source_event: context.source_event,
                composed_state: context.composed_state,
                cache_hit: load_profile.cache_hit,
                lock_wait_ms: load_profile.lock_wait_micros / 1_000,
                parse_ms: load_profile.parse_micros / 1_000,
                clone_ms: 0,
                serialization_ms,
                projection_ms,
            },
        },
    }))
}

pub(super) fn serialize_active_work_projection_event_with<F>(
    event: &BackendEvent,
    serializer: F,
) -> Result<(Arc<str>, u64), String>
where
    F: FnOnce(&BackendEvent) -> Result<String, String>,
{
    let started = Instant::now();
    let payload = Arc::from(serializer(event)?);
    Ok((payload, started.elapsed().as_millis() as u64))
}

#[cfg(debug_assertions)]
fn complete_active_work_projection_playwright_rendezvous(project_root: &Path) {
    if gwt_core::env::var("GWT_PLAYWRIGHT_ACTIVE_WORK_RENDEZVOUS").as_deref() != Ok("1") {
        return;
    }
    let directory = gwt_core::paths::gwt_home().join("issue-3777-active-work-rendezvous");
    if !directory.join("started").is_file() {
        return;
    }
    let Ok(requested_path) = std::fs::read_to_string(directory.join("work-items-path")) else {
        return;
    };
    let requested_path = PathBuf::from(requested_path.trim());
    let requested_path = dunce::canonicalize(&requested_path).unwrap_or(requested_path);
    let actual_path = gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(project_root);
    let actual_path = dunce::canonicalize(&actual_path).unwrap_or(actual_path);
    if requested_path == actual_path {
        let _ = std::fs::write(directory.join("completed"), b"completed\n");
    }
}

/// Build the lifecycle-event payload without copying the unbounded historical
/// Work and journal vectors. The cache remains the owner of those vectors; a
/// later background materialization sends the complete projection.
fn bounded_active_work_agent_snapshot(
    cached: &gwt::ActiveWorkAgentView,
) -> gwt::ActiveWorkAgentView {
    gwt::ActiveWorkAgentView {
        stuck: cached.stuck.clone(),
        session_id: cached.session_id.clone(),
        window_id: cached.window_id.clone(),
        agent_id: cached.agent_id.clone(),
        agent_color: cached.agent_color,
        agent_name: cached.agent_name.clone(),
        display_name: cached.display_name.clone(),
        affiliation_status: cached.affiliation_status.clone(),
        workspace_id: cached.workspace_id.clone(),
        status_category: cached.status_category.clone(),
        current_focus: cached.current_focus.clone(),
        title_summary: cached.title_summary.clone(),
        branch: cached.branch.clone(),
        worktree_path: cached.worktree_path.clone(),
        last_board_entry_id: cached.last_board_entry_id.clone(),
        last_board_entry_kind: cached.last_board_entry_kind.clone(),
        coordination_scope: cached.coordination_scope.clone(),
        updated_at: cached.updated_at.clone(),
        sessions: Vec::new(),
    }
}

fn bounded_active_workspace_work_snapshot(
    cached: &gwt::ActiveWorkspaceWorkView,
) -> gwt::ActiveWorkspaceWorkView {
    gwt::ActiveWorkspaceWorkView {
        id: cached.id.clone(),
        title: cached.title.clone(),
        work_summary: cached.work_summary.clone(),
        status_category: cached.status_category.clone(),
        status_text: cached.status_text.clone(),
        owner: cached.owner.clone(),
        lifecycle_state: cached.lifecycle_state.clone(),
        closed_at: cached.closed_at.clone(),
        manual_close_allowed: cached.manual_close_allowed,
        close_blocked_reason: cached.close_blocked_reason.clone(),
        agents: cached
            .agents
            .iter()
            .map(bounded_active_work_agent_snapshot)
            .collect(),
        execution_diagnosis: cached.execution_diagnosis.clone(),
        updated_at: cached.updated_at.clone(),
    }
}

fn bounded_active_work_item_snapshot(cached: &gwt::ActiveWorkItemView) -> gwt::ActiveWorkItemView {
    gwt::ActiveWorkItemView {
        linked_issue_numbers: cached.linked_issue_numbers.clone(),
        id: cached.id.clone(),
        title: cached.title.clone(),
        status_category: cached.status_category.clone(),
        status_text: cached.status_text.clone(),
        summary: cached.summary.clone(),
        progress_summary: cached.progress_summary.clone(),
        work_summary: cached.work_summary.clone(),
        owner: cached.owner.clone(),
        next_action: cached.next_action.clone(),
        active_agents: cached.active_agents,
        blocked_agents: cached.blocked_agents,
        branch: cached.branch.clone(),
        worktree_path: cached.worktree_path.clone(),
        managed_hook_health: cached.managed_hook_health.clone(),
        pr_number: cached.pr_number,
        pr_url: cached.pr_url.clone(),
        pr_state: cached.pr_state.clone(),
        board_refs: cached.board_refs.clone(),
        agents: cached
            .agents
            .iter()
            .map(bounded_active_work_agent_snapshot)
            .collect(),
        works: cached
            .works
            .iter()
            .map(bounded_active_workspace_work_snapshot)
            .collect(),
        lifecycle_state: cached.lifecycle_state.clone(),
        closed_at: cached.closed_at.clone(),
        session_agent_total: cached.session_agent_total,
        updated_at: cached.updated_at.clone(),
        merged_into_base: cached.merged_into_base,
        workspace_key: cached.workspace_key.clone(),
        remote_only: cached.remote_only,
        done_equivalent: cached.done_equivalent,
        cleanup_candidate: cached.cleanup_candidate.clone(),
        cleanup_blocked_reason: cached.cleanup_blocked_reason.clone(),
    }
}

fn bounded_active_work_projection_snapshot(
    cached: &gwt::ActiveWorkProjectionView,
    board_refs: Vec<String>,
) -> gwt::ActiveWorkProjectionView {
    // A session that just started adds its work to what is cached.
    let active_works: Vec<_> = cached
        .active_works
        .iter()
        // This runs on the event loop: the shape of the path has to do.
        .filter(|work| {
            let path = work.worktree_path.as_deref();
            !path.is_some_and(|path| gwt::pm_registry::is_pm_worktree(Path::new(path)))
        })
        .map(bounded_active_work_item_snapshot)
        .collect();
    gwt::ActiveWorkProjectionView {
        board_predecessors: cached.board_predecessors.clone(),
        id: cached.id.clone(),
        title: cached.title.clone(),
        status_category: cached.status_category.clone(),
        status_text: cached.status_text.clone(),
        summary: cached.summary.clone(),
        progress_summary: cached.progress_summary.clone(),
        owner: cached.owner.clone(),
        next_action: cached.next_action.clone(),
        active_agents: cached.active_agents,
        blocked_agents: cached.blocked_agents,
        branch: cached.branch.clone(),
        worktree_path: cached.worktree_path.clone(),
        pr_number: cached.pr_number,
        pr_url: cached.pr_url.clone(),
        pr_state: cached.pr_state.clone(),
        pr_created_at: cached.pr_created_at.clone(),
        board_refs,
        journal_entries: Vec::new(),
        works: Vec::new(),
        cleanup_candidate: cached.cleanup_candidate.clone(),
        managed_hook_health: cached.managed_hook_health.clone(),
        local_agent_activity: cached.local_agent_activity.clone(),
        active_work_count: active_works.len(),
        active_works,
        agents: cached
            .agents
            .iter()
            .map(bounded_active_work_agent_snapshot)
            .collect(),
        unassigned_agents: cached
            .unassigned_agents
            .iter()
            .map(bounded_active_work_agent_snapshot)
            .collect(),
    }
}

type CachedAgentPool = HashMap<String, VecDeque<gwt::ActiveWorkAgentView>>;

fn take_cached_agents(agents: &mut Vec<gwt::ActiveWorkAgentView>, pool: &mut CachedAgentPool) {
    for agent in std::mem::take(agents) {
        pool.entry(agent.session_id.clone())
            .or_default()
            .push_back(agent);
    }
}

fn take_replaced_cached_agents(
    agents: &mut Vec<gwt::ActiveWorkAgentView>,
    replaced_session_ids: &HashSet<String>,
    pool: &mut CachedAgentPool,
) {
    let mut retained = Vec::with_capacity(agents.len());
    for agent in std::mem::take(agents) {
        if replaced_session_ids.contains(&agent.session_id) {
            pool.entry(agent.session_id.clone())
                .or_default()
                .push_back(agent);
        } else {
            retained.push(agent);
        }
    }
    *agents = retained;
}

fn move_cached_agents_into_fresh(
    fresh: &mut Vec<gwt::ActiveWorkAgentView>,
    pool: &mut CachedAgentPool,
) {
    let mut reconciled = Vec::with_capacity(fresh.len());
    for fresh_agent in std::mem::take(fresh) {
        let cached_agent = pool
            .get_mut(&fresh_agent.session_id)
            .and_then(|agents| agents.pop_front());
        if let Some(mut cached_agent) = cached_agent {
            let sessions = std::mem::take(&mut cached_agent.sessions);
            cached_agent = fresh_agent;
            cached_agent.sessions = sessions;
            reconciled.push(cached_agent);
        } else {
            reconciled.push(fresh_agent);
        }
    }
    *fresh = reconciled;
}

fn append_fresh_agents(
    retained: &mut Vec<gwt::ActiveWorkAgentView>,
    mut fresh: Vec<gwt::ActiveWorkAgentView>,
) {
    let fresh_session_ids = fresh
        .iter()
        .map(|agent| agent.session_id.as_str())
        .collect::<HashSet<_>>();
    retained.retain(|agent| !fresh_session_ids.contains(agent.session_id.as_str()));
    retained.append(&mut fresh);
}

fn cached_workspace_group_key(work: &gwt::ActiveWorkItemView, project_root: &Path) -> String {
    work.workspace_key
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .map(str::to_string)
        .or_else(|| {
            gwt_core::workspace_projection::canonical_work_id(
                project_root,
                work.branch.as_deref(),
                None,
            )
        })
        .or_else(|| {
            gwt_core::workspace_projection::canonical_work_id(
                project_root,
                None,
                work.worktree_path.as_deref().map(Path::new),
            )
        })
        .unwrap_or_else(|| work.id.clone())
}

fn refresh_cached_workspace_runtime_state(work: &mut gwt::ActiveWorkItemView) {
    for child in &mut work.works {
        let active = child
            .agents
            .iter()
            .filter(|agent| matches!(agent.status_category.as_str(), "active" | "running"))
            .count();
        let blocked = child
            .agents
            .iter()
            .filter(|agent| agent.status_category == "blocked")
            .count();
        if blocked > 0 {
            child.lifecycle_state = "active".to_string();
            child.status_category = "blocked".to_string();
            child.status_text = if blocked == 1 {
                "1 blocked agent".to_string()
            } else {
                format!("{blocked} blocked agents")
            };
            (child.manual_close_allowed, child.close_blocked_reason) =
                gwt::project_runtime::agent_dispatch::manual_work_close_policy(
                    &child.lifecycle_state,
                    active + blocked,
                    false,
                );
        } else if active > 0 {
            child.lifecycle_state = "active".to_string();
            child.status_category = "active".to_string();
            child.status_text = if active == 1 {
                "1 active agent".to_string()
            } else {
                format!("{active} active agents")
            };
            (child.manual_close_allowed, child.close_blocked_reason) =
                gwt::project_runtime::agent_dispatch::manual_work_close_policy(
                    &child.lifecycle_state,
                    active + blocked,
                    false,
                );
        } else if child.lifecycle_state == "active" {
            child.lifecycle_state = "paused".to_string();
            child.status_category = "idle".to_string();
            child.status_text = "Paused".to_string();
            (child.manual_close_allowed, child.close_blocked_reason) =
                gwt::project_runtime::agent_dispatch::manual_work_close_policy(
                    &child.lifecycle_state,
                    0,
                    child.close_blocked_reason.as_deref() == Some("remote_environment_unknown"),
                );
        }
    }

    recompute_active_work_agent_counters(work);
    if work.blocked_agents > 0 {
        work.lifecycle_state = "active".to_string();
        work.status_category = "blocked".to_string();
        work.status_text = if work.blocked_agents == 1 {
            "1 blocked agent".to_string()
        } else {
            format!("{} blocked agents", work.blocked_agents)
        };
    } else if work.active_agents > 0 {
        work.lifecycle_state = "active".to_string();
        work.status_category = "active".to_string();
        work.status_text = if work.active_agents == 1 {
            "1 active agent".to_string()
        } else {
            format!("{} active agents", work.active_agents)
        };
    } else if work.lifecycle_state == "active" {
        work.lifecycle_state = "paused".to_string();
        work.status_category = "idle".to_string();
        work.status_text = "Paused".to_string();
        work.next_action = None;
    }
}

fn merge_fresh_cached_child(
    target: &mut gwt::ActiveWorkspaceWorkView,
    mut fresh: gwt::ActiveWorkspaceWorkView,
) {
    let retained_work_summary = target.work_summary.take();
    let retained_owner = target.owner.take();
    let retained_diagnosis = target.execution_diagnosis.take();
    let retained_remote_guard =
        if target.close_blocked_reason.as_deref() == Some("remote_environment_unknown") {
            target.close_blocked_reason.clone()
        } else {
            None
        };

    append_fresh_agents(&mut target.agents, std::mem::take(&mut fresh.agents));
    target.status_category = fresh.status_category;
    target.status_text = fresh.status_text;
    target.work_summary = fresh.work_summary.or(retained_work_summary);
    target.owner = fresh.owner.or(retained_owner);
    target.lifecycle_state = fresh.lifecycle_state;
    target.closed_at = fresh.closed_at;
    target.manual_close_allowed = fresh.manual_close_allowed;
    target.close_blocked_reason = fresh.close_blocked_reason;
    target.execution_diagnosis = retained_diagnosis.or(fresh.execution_diagnosis);
    target.updated_at = fresh.updated_at;
    (target.manual_close_allowed, target.close_blocked_reason) =
        gwt::project_runtime::agent_dispatch::retain_remote_work_close_guard(
            target.manual_close_allowed,
            target.close_blocked_reason.take(),
            retained_remote_guard.is_some(),
        );
}

fn merge_fresh_cached_root(
    target: &mut gwt::ActiveWorkItemView,
    mut fresh: gwt::ActiveWorkItemView,
    previous_child_by_session: &HashMap<String, String>,
    cached_child_ids: &HashSet<String>,
) {
    target
        .linked_issue_numbers
        .extend(&fresh.linked_issue_numbers);
    target.linked_issue_numbers.sort_unstable();
    target.linked_issue_numbers.dedup();
    let retained_summary = target.summary.take();
    let retained_progress_summary = target.progress_summary.take();
    let retained_work_summary = target.work_summary.take();
    let retained_owner = target.owner.take();
    let retained_branch = target.branch.take();
    let retained_worktree_path = target.worktree_path.take();
    let retained_pr_url = target.pr_url.take();
    let retained_pr_state = target.pr_state.take();
    let retained_board_refs = std::mem::take(&mut target.board_refs);

    append_fresh_agents(&mut target.agents, std::mem::take(&mut fresh.agents));
    let mut target_child_index = target
        .works
        .iter()
        .enumerate()
        .map(|(index, child)| (child.id.clone(), index))
        .collect::<HashMap<_, _>>();
    for mut fresh_child in std::mem::take(&mut fresh.works) {
        let routed_child_id = fresh_child.agents.iter().find_map(|agent| {
            previous_child_by_session
                .get(&agent.session_id)
                .or_else(|| {
                    agent
                        .workspace_id
                        .as_ref()
                        .filter(|workspace_id| cached_child_ids.contains(workspace_id.as_str()))
                })
                .cloned()
        });
        let target_index = routed_child_id
            .as_deref()
            .and_then(|id| target_child_index.get(id).copied())
            .or_else(|| target_child_index.get(&fresh_child.id).copied());
        if let Some(index) = target_index {
            merge_fresh_cached_child(&mut target.works[index], fresh_child);
        } else {
            if let Some(routed_child_id) = routed_child_id {
                fresh_child.id = routed_child_id;
            }
            target_child_index.insert(fresh_child.id.clone(), target.works.len());
            target.works.push(fresh_child);
        }
    }

    target.status_category = fresh.status_category;
    target.status_text = fresh.status_text;
    target.summary = fresh.summary.or(retained_summary);
    target.progress_summary = fresh.progress_summary.or(retained_progress_summary);
    target.work_summary = fresh.work_summary.or(retained_work_summary);
    target.owner = fresh.owner.or(retained_owner);
    target.next_action = fresh.next_action;
    target.branch = fresh.branch.or(retained_branch);
    target.worktree_path = fresh.worktree_path.or(retained_worktree_path);
    target.pr_number = fresh.pr_number.or(target.pr_number);
    target.pr_url = fresh.pr_url.or(retained_pr_url);
    target.pr_state = fresh.pr_state.or(retained_pr_state);
    if fresh.board_refs.is_empty() {
        target.board_refs = retained_board_refs;
    } else {
        target.board_refs = fresh.board_refs;
    }
    target.lifecycle_state = fresh.lifecycle_state;
    target.closed_at = fresh.closed_at;
    target.session_agent_total = target.session_agent_total.max(fresh.session_agent_total);
    target.updated_at = fresh.updated_at;
}

/// Reconcile only the authoritative agent membership carried by `fresh`.
/// Historical Works/journal remain owned by the cached projection and are
/// neither cloned nor fed back through the full projection builder.
fn merge_workspace_projection_membership_cache_only(
    cached: &mut gwt::ActiveWorkProjectionView,
    project_root: &Path,
    fresh: gwt_core::workspace_projection::WorkspaceProjection,
) {
    let previous_authoritative_session_ids = cached
        .agents
        .iter()
        .chain(cached.unassigned_agents.iter())
        .map(|agent| agent.session_id.clone())
        .collect::<HashSet<_>>();
    let fresh_session_ids = fresh
        .agents
        .iter()
        .map(|agent| agent.session_id.clone())
        .collect::<HashSet<_>>();
    let replaced_session_ids = previous_authoritative_session_ids
        .union(&fresh_session_ids)
        .cloned()
        .collect::<HashSet<_>>();

    let mut previous_child_by_session = HashMap::new();
    let mut cached_child_ids = HashSet::new();
    for work in &cached.active_works {
        for child in &work.works {
            cached_child_ids.insert(child.id.clone());
            for agent in &child.agents {
                if fresh_session_ids.contains(&agent.session_id) {
                    previous_child_by_session
                        .entry(agent.session_id.clone())
                        .or_insert_with(|| child.id.clone());
                }
            }
        }
    }

    let mut top_level_agents = CachedAgentPool::new();
    take_cached_agents(&mut cached.agents, &mut top_level_agents);
    take_cached_agents(&mut cached.unassigned_agents, &mut top_level_agents);

    let mut nested_agents = CachedAgentPool::new();
    for work in &mut cached.active_works {
        take_replaced_cached_agents(&mut work.agents, &replaced_session_ids, &mut nested_agents);
        for child in &mut work.works {
            take_replaced_cached_agents(
                &mut child.agents,
                &replaced_session_ids,
                &mut nested_agents,
            );
        }
    }

    let mut fresh_view =
        active_work_projection_from_saved_with_journal(fresh, Vec::new(), Vec::new(), None);
    // The fresh view knows no history: its words for a closed Work are the ones
    // the shared record kept from before the close (Issue #9839).
    for row in &mut fresh_view.active_works {
        // Without history a row can be named after its branch.
        let assigned = row
            .agents
            .iter()
            .find_map(|agent| agent.workspace_id.as_deref())
            .unwrap_or(&row.id);
        let closed = cached
            .works
            .iter()
            .find(|work| work.id == assigned && work_is_closed(&work.status_category));
        if let Some(work) = closed {
            row.status_text = workspace_history_status_text(work);
            row.summary = workspace_history_words(work);
            row.progress_summary = work.progress_summary.clone();
            row.next_action = None;
        }
    }
    assign_and_merge_workspace_groups_cache_only(&mut fresh_view.active_works, project_root);
    move_cached_agents_into_fresh(&mut fresh_view.agents, &mut top_level_agents);
    move_cached_agents_into_fresh(&mut fresh_view.unassigned_agents, &mut top_level_agents);
    for work in &mut fresh_view.active_works {
        move_cached_agents_into_fresh(&mut work.agents, &mut nested_agents);
        for child in &mut work.works {
            move_cached_agents_into_fresh(&mut child.agents, &mut nested_agents);
        }
    }

    cached.id = fresh_view.id;
    cached.title = fresh_view.title;
    cached.status_category = fresh_view.status_category;
    cached.status_text = fresh_view.status_text;
    cached.summary = fresh_view.summary;
    cached.progress_summary = fresh_view.progress_summary;
    cached.owner = fresh_view.owner;
    cached.next_action = fresh_view.next_action;
    cached.active_agents = fresh_view.active_agents;
    cached.blocked_agents = fresh_view.blocked_agents;
    cached.branch = fresh_view.branch;
    cached.worktree_path = fresh_view.worktree_path;
    cached.pr_number = fresh_view.pr_number;
    cached.pr_url = fresh_view.pr_url;
    cached.pr_state = fresh_view.pr_state;
    cached.pr_created_at = fresh_view.pr_created_at;
    cached.board_refs = fresh_view.board_refs;
    cached.agents = fresh_view.agents;
    cached.unassigned_agents = fresh_view.unassigned_agents;

    let mut root_index = cached
        .active_works
        .iter()
        .enumerate()
        .map(|(index, work)| (cached_workspace_group_key(work, project_root), index))
        .collect::<HashMap<_, _>>();
    for fresh_root in fresh_view.active_works {
        let key = cached_workspace_group_key(&fresh_root, project_root);
        if let Some(&index) = root_index.get(&key) {
            merge_fresh_cached_root(
                &mut cached.active_works[index],
                fresh_root,
                &previous_child_by_session,
                &cached_child_ids,
            );
        } else {
            root_index.insert(key, cached.active_works.len());
            cached.active_works.push(fresh_root);
        }
    }
    for work in &mut cached.active_works {
        refresh_cached_workspace_runtime_state(work);
    }
    cached.active_work_count = cached.active_works.len();
}

fn saved_manual_profile_revision(profile: &gwt::SchedulerLaunchProfile) -> String {
    use sha2::{Digest, Sha256};
    let mut tuning = serde_json::to_value(profile).expect("saved profile serializes");
    // Routing belongs to pool policy, independent of this person's tuning.
    tuning
        .as_object_mut()
        .expect("profile object")
        .remove("prefer_for");
    let bytes = serde_json::to_vec(&tuning).expect("saved tuning serializes");
    format!("manual-profile-v1:{:x}", Sha256::digest(bytes))
}

type RosterSessions = Vec<Arc<gwt_agent::Session>>;

struct RosterSweep {
    directory: PathBuf,
    requested_before: u64,
    sessions: std::sync::Weak<RosterSessions>,
}

/// One host's background roster readers. Each worker takes a ticket before
/// waiting. A sweep can serve only tickets issued before its first read, so
/// a notification arriving mid-sweep causes another read. The worker lock
/// never covers Board, registry, or project-specific filtering.
#[derive(Default)]
pub(crate) struct RosterLedgerReads {
    requested: std::sync::atomic::AtomicU64,
    last: Mutex<Option<RosterSweep>>,
}

impl RosterLedgerReads {
    fn request(&self) -> u64 {
        self.requested
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    }

    fn load(
        &self,
        ticket: u64,
        dir: &Path,
        read: impl FnOnce(&Path) -> std::io::Result<RosterSessions>,
    ) -> std::io::Result<Arc<RosterSessions>> {
        let mut last = lock_recover(&self.last);
        if let Some(sweep) = last.as_ref() {
            if ticket < sweep.requested_before && sweep.directory.as_os_str() == dir.as_os_str() {
                if let Some(sessions) = sweep.sessions.upgrade() {
                    return Ok(sessions);
                }
            }
        }
        *last = None;
        let requested_before = self.requested.load(std::sync::atomic::Ordering::Relaxed);
        let sessions = Arc::new(read(dir)?);
        *last = Some(RosterSweep {
            directory: dir.to_owned(),
            requested_before,
            sessions: Arc::downgrade(&sessions),
        });
        Ok(sessions)
    }
}

fn agent_roster_view(
    context: &ProjectContext,
    sessions: &[Arc<gwt_agent::Session>],
    entries: &[gwt_core::coordination::BoardEntry],
    past_complete: bool,
    sessions_dir: &Path,
) -> std::io::Result<gwt::AgentRosterView> {
    let snapshot = gwt::agent_registry::SessionMemberSnapshot::load()?;
    // Assignments, profiles and the roster must all describe one generation.
    let prefs = snapshot.project_snapshot(&context.project_key)?;
    agent_roster_view_from_snapshot(
        context,
        &prefs,
        sessions,
        entries,
        past_complete,
        sessions_dir,
        Some(&snapshot),
        true,
    )
}

fn registered_member(member: gwt::agent_registry::SessionMember) -> Option<String> {
    match member {
        gwt::agent_registry::SessionMember::Registered(id) => Some(id),
        _ => None,
    }
}

/// What one contributor's sessions have in common: the member, or the id an
/// old record names although it is not registered any more.
fn past_key<'a>(session: &'a gwt_agent::Session, member_id: Option<&'a str>) -> &'a str {
    member_id
        .or(session.agent_member_id.as_deref())
        .unwrap_or(&session.id)
}

fn roster_project_name(root: Option<&Path>) -> String {
    root.map_or_else(
        || "Unknown project".to_owned(),
        gwt::project_title_from_worktree,
    )
}

fn agent_roster_assignment_view(
    context: &ProjectContext,
    member_id: &str,
    assignment: &gwt::agent_names::AgentMemberAssignment,
    sessions: &[Arc<gwt_agent::Session>],
    snapshot: Option<&gwt::agent_registry::SessionMemberSnapshot>,
) -> std::io::Result<gwt::protocol::AgentRosterAssignmentView> {
    let project_key = assignment
        .project_key
        .as_deref()
        .ok_or_else(|| std::io::Error::other("Agent assignment has no project identity"))?;
    let session = match sessions
        .iter()
        .find(|session| Some(session.id.as_str()) == assignment.session_id.as_deref())
    {
        Some(session) => {
            let root = session
                .project_state_root
                .as_deref()
                .unwrap_or(&session.worktree_path);
            let source = session
                .repo_hash
                .clone()
                .unwrap_or_else(|| gwt_core::paths::project_scope_hash(root).to_string());
            let member = match snapshot {
                Some(snapshot) => registered_member(snapshot.session_member(session)?),
                None => session.agent_member_id.clone(),
            };
            (source == project_key && member.as_deref() == Some(member_id))
                .then_some(session.as_ref())
        }
        None => None,
    };
    let root = session
        .map(|session| {
            session
                .project_state_root
                .as_deref()
                .unwrap_or(&session.worktree_path)
        })
        .or_else(|| {
            (project_key == context.project_key.as_str()).then_some(context.project_root.as_path())
        });
    let project_name = roster_project_name(root);
    let state = match session.map(|session| session.status) {
        Some(gwt_agent::AgentStatus::Running) => "Running",
        Some(gwt_agent::AgentStatus::Idle) => "Idle",
        Some(gwt_agent::AgentStatus::WaitingInput) => "Waiting",
        Some(gwt_agent::AgentStatus::Stopped) => "Stopped",
        Some(gwt_agent::AgentStatus::Interrupted) => "Interrupted",
        _ if assignment.session_id.is_none() => "Reserved",
        _ => "Unknown",
    };
    Ok(gwt::protocol::AgentRosterAssignmentView {
        project_key: project_key.into(),
        project_name,
        session_id: assignment.session_id.clone(),
        issue_number: assignment.issue_number,
        state: state.into(),
    })
}

#[cfg(test)]
thread_local! {
    static ROSTER_BOARD_HISTORY_LOADS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Length and modification time of every file the Board history is read
/// from: the segment manifest, the legacy single log and each segment.
/// `None` when a store cannot be listed, so nothing is reused on its account.
fn roster_board_history_stamp(project_root: &Path) -> Option<RosterBoardHistoryStamp> {
    let file = |path: PathBuf| match std::fs::metadata(&path) {
        Ok(metadata) => Some((path, Some((metadata.len(), metadata.modified().ok())))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some((path, None)),
        Err(_) => None,
    };
    let mut stamp = vec![
        file(gwt_core::coordination::coordination_events_manifest_path(
            project_root,
        ))?,
        file(gwt_core::coordination::coordination_events_path(
            project_root,
        ))?,
    ];
    match std::fs::read_dir(gwt_core::coordination::coordination_events_segments_dir(
        project_root,
    )) {
        Ok(segments) => {
            let mut segments = segments
                .map(|segment| file(segment.ok()?.path()))
                .collect::<Option<Vec<_>>>()?;
            segments.sort();
            stamp.extend(segments);
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return None,
    }
    Some(stamp)
}

type RosterBoardHistoryStamp = Vec<(PathBuf, Option<(u64, Option<std::time::SystemTime>)>)>;
type RosterBoardHistory = Arc<Vec<gwt_core::coordination::BoardEntry>>;

/// The whole Board history the roster attributes posts from.
///
/// Issue #8121: every roster refresh decoded the complete Board event log.
/// The decoded history is kept per project and reused while the files it was
/// read from are unchanged. They are stamped before the read: a post that
/// lands during it is decoded by this call and once more by the next.
fn roster_board_entries(project_root: &Path) -> gwt_core::error::Result<RosterBoardHistory> {
    static HISTORIES: std::sync::OnceLock<
        Mutex<HashMap<PathBuf, (RosterBoardHistoryStamp, RosterBoardHistory)>>,
    > = std::sync::OnceLock::new();
    let histories = HISTORIES.get_or_init(Default::default);
    let stamp = roster_board_history_stamp(project_root);
    if let Some(stamp) = &stamp {
        if let Some((held, history)) = lock_recover(histories).get(project_root) {
            if held == stamp {
                return Ok(Arc::clone(history));
            }
        }
    }
    #[cfg(test)]
    ROSTER_BOARD_HISTORY_LOADS.with(|loads| loads.set(loads.get() + 1));
    let history = Arc::new(gwt_core::coordination::load_entries_since(
        project_root,
        gwt_core::timestamp::UtcTimestamp::MIN,
    )?);
    if let Some(stamp) = stamp {
        lock_recover(histories).insert(project_root.to_owned(), (stamp, Arc::clone(&history)));
    }
    Ok(history)
}

/// Where the folders that Session records name lead, for the rosters of all
/// projects. `None` is a folder that cannot be resolved.
#[derive(Default)]
struct RosterFolders {
    since: Option<std::time::Instant>,
    resolved: HashMap<PathBuf, Option<PathBuf>>,
}

/// Issue #8121: each open project compares every record on the machine, and most
/// records name one of a few folders. A folder is resolved once for all of them
/// and stands as long as the comparison it is for. The file system is asked
/// without the lock, so that no project waits for another.
fn roster_folder_is(root: &Path, path: &Path, folders: &Mutex<RosterFolders>) -> bool {
    let known = {
        let mut folders = lock_recover(folders);
        if folders
            .since
            .is_none_or(|since| since.elapsed() >= ROSTER_SESSION_MATCHES_KEPT)
        {
            folders.since = Some(std::time::Instant::now());
            folders.resolved.clear();
        }
        folders.resolved.get(path).cloned()
    };
    let resolved = known.unwrap_or_else(|| {
        #[cfg(test)]
        ROSTER_FOLDERS_RESOLVED.with(|count| count.set(count.get() + 1));
        let resolved = dunce::canonicalize(path).ok();
        lock_recover(folders)
            .resolved
            .insert(path.to_owned(), resolved.clone());
        resolved
    });
    resolved.as_deref().unwrap_or(path) == root
}

#[cfg(test)]
thread_local! {
    static ROSTER_SESSIONS_COMPARED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static ROSTER_FOLDERS_RESOLVED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Which records one project's roster found to be its own.
struct RosterSessionMatches {
    repo_hash: Option<String>,
    compared_at: std::time::Instant,
    /// Keyed by the snapshot's address. The snapshot is kept, so that no other
    /// record can get the same address.
    known: HashMap<usize, (Arc<gwt_agent::Session>, bool)>,
}

/// A folder can be moved or linked elsewhere without a change to the records.
const ROSTER_SESSION_MATCHES_KEPT: std::time::Duration = std::time::Duration::from_secs(60);

/// The Sessions that belong to the project at `normalized_root`.
///
/// Issue #8121: each refresh compared every record on the machine with the
/// project, which asks the file system about the folder of each. The answer for
/// a record that has not changed is kept for a minute.
fn roster_project_sessions<'a>(
    normalized_root: &Path,
    repo_hash: Option<&str>,
    sessions: &'a [Arc<gwt_agent::Session>],
) -> Vec<&'a Arc<gwt_agent::Session>> {
    static MATCHES: std::sync::OnceLock<Mutex<HashMap<PathBuf, RosterSessionMatches>>> =
        std::sync::OnceLock::new();
    let matches = MATCHES.get_or_init(Default::default);
    let is_current =
        |kept: &RosterSessionMatches| kept.compared_at.elapsed() < ROSTER_SESSION_MATCHES_KEPT;
    // Taken out for the comparison: another project's refresh never waits.
    let mut kept = {
        let mut matches = lock_recover(matches);
        matches.retain(|_, kept| is_current(kept));
        matches
            .remove(normalized_root)
            .filter(|kept| kept.repo_hash.as_deref() == repo_hash)
    };
    static FOLDERS: std::sync::OnceLock<Mutex<RosterFolders>> = std::sync::OnceLock::new();
    let folders = FOLDERS.get_or_init(Default::default);
    let mut known = HashMap::with_capacity(sessions.len());
    let mut own = Vec::new();
    for session in sessions {
        let address = Arc::as_ptr(session) as usize;
        let matched = kept
            .as_mut()
            .and_then(|kept| kept.known.remove(&address))
            .map_or_else(
                || {
                    #[cfg(test)]
                    ROSTER_SESSIONS_COMPARED.with(|count| count.set(count.get() + 1));
                    repo_hash.is_some_and(|hash| session.repo_hash.as_deref() == Some(hash))
                        || roster_folder_is(
                            normalized_root,
                            session
                                .project_state_root
                                .as_deref()
                                .unwrap_or(&session.worktree_path),
                            folders,
                        )
                },
                |(_, matched)| matched,
            );
        known.insert(address, (Arc::clone(session), matched));
        if matched {
            own.push(session);
        }
    }
    let compared_at = kept.map_or_else(std::time::Instant::now, |kept| kept.compared_at);
    lock_recover(matches).insert(
        normalized_root.to_owned(),
        RosterSessionMatches {
            repo_hash: repo_hash.map(str::to_owned),
            compared_at,
            known,
        },
    );
    own
}

/// Every refresh carries these.
const EARLIER_HISTORY_LISTED: usize = 200;

/// The titles of the tasks a history names, as the Issue cache holds them.
/// Each refresh asks for the same ones, so an answer is kept for a minute.
fn roster_issue_titles(
    project_root: &Path,
    numbers: impl Iterator<Item = u64>,
) -> HashMap<u64, String> {
    type Kept = HashMap<PathBuf, (std::time::Instant, HashMap<u64, Option<String>>)>;
    static TITLES: std::sync::OnceLock<Mutex<Kept>> = std::sync::OnceLock::new();
    let kept = TITLES.get_or_init(Default::default);
    let fresh = |at: &std::time::Instant| at.elapsed() < ROSTER_SESSION_MATCHES_KEPT;
    // Taken out while files are read: another project never waits.
    let (since, mut titles) = {
        let mut kept = lock_recover(kept);
        kept.retain(|_, (at, _)| fresh(at));
        kept.remove(project_root)
            .unwrap_or_else(|| (std::time::Instant::now(), HashMap::new()))
    };
    let cache = std::cell::LazyCell::new(|| {
        gwt::issue_cache::issue_cache_root_for_repo_path_or_detached(project_root)
    });
    let mut found = HashMap::new();
    for number in numbers {
        let title = titles
            .entry(number)
            .or_insert_with(|| gwt::issue_cache::load_issue_title_from_cache(&cache, number));
        if let Some(title) = title {
            found.entry(number).or_insert_with(|| title.clone());
        }
    }
    lock_recover(kept).insert(project_root.to_owned(), (since, titles));
    found
}

#[allow(clippy::too_many_arguments)]
fn agent_roster_view_from_snapshot(
    context: &ProjectContext,
    prefs: &gwt::SchedulerPrefs,
    sessions: &[Arc<gwt_agent::Session>],
    entries: &[gwt_core::coordination::BoardEntry],
    past_complete: bool,
    sessions_dir: &Path,
    member_snapshot: Option<&gwt::agent_registry::SessionMemberSnapshot>,
    strict: bool,
) -> std::io::Result<gwt::AgentRosterView> {
    use std::collections::{BTreeMap, BTreeSet};
    let roster = prefs.agent_roster.as_ref().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Agent roster is not initialized; reload the current roster and retry",
        )
    })?;
    let normalized_root =
        dunce::canonicalize(&context.project_root).unwrap_or_else(|_| context.project_root.clone());
    let repo_hash = gwt_core::repo_hash::detect_repo_hash(&context.project_root);
    let all_sessions = sessions;
    let sessions = roster_project_sessions(
        &normalized_root,
        repo_hash
            .as_ref()
            .map(gwt_core::repo_hash::RepoHash::as_str),
        sessions,
    );
    // The member of each of `sessions`.
    let member_ids: Vec<Option<String>> = sessions
        .iter()
        .map(|session| {
            let resolved = match member_snapshot {
                // An id that is not registered any more is an old record, not a
                // reason to show no history at all (work-slots FR-020).
                Some(snapshot) if strict => registered_member(snapshot.session_member(session)?),
                Some(snapshot) => snapshot.resolve_session(session).ok().flatten(),
                None => None,
            };
            Ok(resolved)
        })
        .collect::<std::io::Result<_>>()?;
    let project_key = context.project_key.as_str();
    // Issue #4777 AC-HO2: a folder whose remote changed keeps the Sessions
    // recorded before, whose issue numbers belong to the earlier repository.
    let other_repository = |session: &gwt_agent::Session| {
        session.repo_hash.as_deref().is_some_and(|recorded| {
            recorded != project_key
                && repo_hash
                    .as_ref()
                    .map(gwt_core::repo_hash::RepoHash::as_str)
                    != Some(recorded)
        })
    };
    let member_of = |index: usize| member_ids[index].as_deref();
    let sessions_by_id: HashMap<_, _> = sessions
        .iter()
        .enumerate()
        .map(|(index, session)| (session.id.as_str(), index))
        .collect();
    // One pass for all members: a project can have tens of thousands of
    // Sessions (Issue #8121).
    let mut sessions_by_member: HashMap<&str, Vec<&Arc<gwt_agent::Session>>> = HashMap::new();
    for (index, &session) in sessions.iter().enumerate() {
        if let Some(member) = member_of(index) {
            sessions_by_member.entry(member).or_default().push(session);
        }
    }
    let mut posts_by_session: HashMap<_, Vec<_>> = HashMap::new();
    for entry in entries {
        if let Some(session_id) = entry.origin_session_id.as_deref() {
            posts_by_session.entry(session_id).or_default().push(entry);
        }
    }
    let posts_for = |session_id: &str| {
        posts_by_session
            .get(session_id)
            .map_or(&[][..], Vec::as_slice)
    };
    let registered_pm = gwt::pm_registry::load_pm_prefs(
        &gwt::pm_registry::pm_prefs_path_for_repo_path(&context.project_root),
    )
    .ok()
    .and_then(|prefs| prefs.registration)
    .map(|registration| registration.session_id);
    let is_pm = |session_id: &str, worktree: Option<&Path>| {
        worktree.is_some_and(gwt::pm_registry::is_canonical_pm_worktree)
            || (!session_id.is_empty() && registered_pm.as_deref() == Some(session_id))
    };
    // Issue #7649: history names the execution environment a row's tool runs
    // on. Unreadable definitions leave it unknown without failing the roster.
    let environments = gwt::execution_environments::load().ok();
    let project_environments = environments
        .as_ref()
        .map(|store| gwt::execution_environments::project_list(store, prefs).1)
        .unwrap_or_default();
    let environment_for = |session: &gwt_agent::Session| {
        environments.as_ref().and_then(|store| {
            gwt::execution_environments::environment_for_candidate(
                store,
                &project_environments,
                session.agent_id.command(),
            )
        })
    };
    // A tool may have more accounts than the one its environment was made with.
    let account_name = |session: &gwt_agent::Session| {
        let environment = environment_for(session);
        let other = session.execution_account.as_ref().and_then(|used| {
            let account = environments.as_ref()?.account(&used.account_id)?;
            environment
                .is_none_or(|environment| environment.account_id != account.id)
                .then(|| account.name.clone())
        });
        other.or_else(|| environment.map(|environment| environment.name.clone()))
    };
    let titles = roster_issue_titles(
        &context.project_root,
        (sessions.iter())
            .filter(|session| !other_repository(session))
            .filter_map(|session| session.linked_issue_number),
    );
    let history_for = |session: &gwt_agent::Session| {
        let posts = posts_for(&session.id);
        let title = posts
            .iter()
            .filter(|entry| entry.title_summary.is_some())
            .max_by_key(|entry| entry.created_at)
            .and_then(|entry| entry.title_summary.clone());
        gwt::AgentAssignmentHistoryView {
            session_id: session.id.clone(),
            name: session.agent_name.clone(),
            provider: Some(session.agent_id.command().to_string()),
            // Only Sessions resolved to this member reach history_for. This
            // includes proven legacy aliases without an embedded member ID.
            role: Some(
                if is_pm(&session.id, Some(&session.worktree_path)) {
                    "pm"
                } else if session.review_dispatch {
                    "review"
                } else {
                    "implementation"
                }
                .to_string(),
            ),
            model: match &session.model_substitution {
                Some(substitution) => Some(format!(
                    "{} (instead of {})",
                    substitution.used.as_deref().unwrap_or("Tool default"),
                    substitution.requested
                )),
                None => session.model.clone(),
            },
            reasoning: session.reasoning_level.clone(),
            environment: account_name(session),
            account_choice: session.account_choice(),
            issue_number: session.linked_issue_number,
            other_repository: other_repository(session),
            title: session
                .linked_issue_number
                .filter(|_| !other_repository(session))
                .and_then(|number| titles.get(&number).cloned())
                .or(title),
            result: Some(format!("{:?}", session.status)),
            started_at: session.created_at.to_rfc3339(),
            ended_at: matches!(
                session.status,
                gwt_agent::AgentStatus::Stopped | gwt_agent::AgentStatus::Interrupted
            )
            .then(|| session.last_exited_at.map(|exited| exited.to_rfc3339()))
            .flatten(),
        }
    };
    let members = roster
        .members
        .iter()
        .filter(|member| !member.belongs_to_another_project(project_key))
        .map(|member| {
            let mut assigned = sessions_by_member
                .get(member.agent_member_id.as_str())
                .cloned()
                .unwrap_or_default();
            if member.place && member.assignment.is_none() && assigned.is_empty() {
                // Nobody registered it and nothing ran in it (work-slots FR-027).
                return Ok(None);
            }
            assigned.sort_by_key(|session| std::cmp::Reverse(session.created_at));
            let latest = assigned.first();
            let issues: BTreeSet<_> = assigned
                .iter()
                .filter_map(|session| {
                    let recorded = session
                        .repo_hash
                        .as_deref()
                        .filter(|_| other_repository(session));
                    Some((recorded, session.linked_issue_number?))
                })
                .collect();
            let saved_manual_profile =
                gwt::agent_registry::member_profile(prefs, &member.agent_member_id);
            let active_assignments = member_snapshot
                .map(|snapshot| snapshot.assignments_for_member(&member.agent_member_id))
                .transpose()?
                .unwrap_or_default()
                .iter()
                .map(|assignment| {
                    agent_roster_assignment_view(
                        context,
                        &member.agent_member_id,
                        assignment,
                        all_sessions,
                        member_snapshot,
                    )
                })
                .collect::<std::io::Result<Vec<_>>>()?;
            let mut member = member.clone();
            // No screen draws a face of an agent any more (work-slots FR-003).
            member.avatar = Default::default();
            if !member.only_projects.is_empty() {
                // An agent of this project alone has no other values to show.
                member.traits = prefs.project_crew.traits(&member);
            }
            Ok(Some(gwt::AgentRosterMemberView {
                member: member.clone(),
                provider: member.agent_id.clone(),
                model: latest.and_then(|session| session.model.clone()),
                active_assignments,
                saved_manual_revision: saved_manual_profile
                    .as_ref()
                    .map(saved_manual_profile_revision),
                saved_manual_profile,
                saved_implementation_core: member_snapshot
                    .and_then(|snapshot| snapshot.implementation_core(&member.agent_member_id))
                    .map(|(core, _)| core),
                saved_implementation_core_revision: member_snapshot
                    .and_then(|snapshot| snapshot.implementation_core(&member.agent_member_id))
                    .map(|(_, revision)| revision),
                history: assigned
                    .iter()
                    .map(|session| history_for(session))
                    .collect(),
                issue_count: Some(issues.len()),
                landed_count: None,
                active_seconds: None,
                tokens: None,
            }))
        })
        .filter_map(std::io::Result::transpose)
        .collect::<std::io::Result<Vec<_>>>()?;
    let listed: HashSet<&str> = members
        .iter()
        .map(|member| member.member.agent_member_id.as_str())
        .collect();
    let mut earlier: Vec<_> = (sessions.iter().enumerate())
        .filter(|(index, _)| member_of(*index).is_none_or(|member| !listed.contains(member)))
        .map(|(_, session)| session)
        .collect();
    earlier.sort_by_key(|session| std::cmp::Reverse(session.created_at));
    let earlier_unlisted = earlier.len().saturating_sub(EARLIER_HISTORY_LISTED);
    let earlier_history = (earlier.iter().take(EARLIER_HISTORY_LISTED))
        .map(|session| history_for(session))
        .collect();
    let mut past: BTreeMap<&str, gwt::AgentPastContributorView> = BTreeMap::new();
    for entry in entries {
        let (Some(session_id), Some(name)) = (&entry.origin_session_id, &entry.origin_agent_name)
        else {
            continue;
        };
        let index = sessions_by_id.get(session_id.as_str()).copied();
        let session = index.map(|index| sessions[index]);
        if is_pm(
            session_id,
            session.map(|session| session.worktree_path.as_path()),
        ) {
            continue;
        }
        let key = index.map_or(session_id.as_str(), |index| {
            past_key(sessions[index], member_of(index))
        });
        let kind = session
            .map(|session| {
                if session.review_dispatch {
                    "review"
                } else {
                    "implementation"
                }
            })
            .unwrap_or("unknown");
        let contributor = past
            .entry(key)
            .or_insert_with(|| gwt::AgentPastContributorView {
                session_id: session_id.clone(),
                name: name.clone(),
                kind: kind.to_string(),
                issue_numbers: Vec::new(),
                other_repository_issue_numbers: Vec::new(),
                first_posted_at: Some(entry.created_at.to_rfc3339()),
                last_posted_at: Some(entry.created_at.to_rfc3339()),
                post_count: past_complete.then_some(0),
                recorded: index.is_some(),
            });
        if let Some(count) = &mut contributor.post_count {
            *count += 1;
        }
        let stamp = entry.created_at.to_rfc3339();
        if contributor
            .first_posted_at
            .as_ref()
            .is_none_or(|first| stamp < *first)
        {
            contributor.first_posted_at = Some(stamp.clone());
        }
        if contributor
            .last_posted_at
            .as_ref()
            .is_none_or(|last| stamp > *last)
        {
            contributor.last_posted_at = Some(stamp);
        }
        let numbers = if session.is_some_and(|session| other_repository(session)) {
            &mut contributor.other_repository_issue_numbers
        } else {
            &mut contributor.issue_numbers
        };
        for issue in entry
            .related_owners
            .iter()
            .filter_map(|owner| owner.parse::<u64>().ok())
            .chain(session.and_then(|session| session.linked_issue_number))
        {
            if !numbers.contains(&issue) {
                numbers.push(issue);
            }
        }
        numbers.sort_unstable();
    }
    // The Session ledger also proves contributions that never posted to Board.
    // Stable member ids aggregate current records; legacy Sessions stay separate.
    for (index, session) in sessions.iter().enumerate() {
        let Some(name) = session.agent_name.as_ref() else {
            continue;
        };
        if is_pm(&session.id, Some(&session.worktree_path)) {
            continue;
        }
        let key = past_key(session, member_of(index));
        let contributor = past
            .entry(key)
            .or_insert_with(|| gwt::AgentPastContributorView {
                session_id: session.id.clone(),
                name: name.clone(),
                kind: if session.review_dispatch {
                    "review"
                } else {
                    "implementation"
                }
                .into(),
                issue_numbers: Vec::new(),
                other_repository_issue_numbers: Vec::new(),
                first_posted_at: Some(session.created_at.to_rfc3339()),
                last_posted_at: Some(session.updated_at.to_rfc3339()),
                post_count: past_complete.then_some(0),
                recorded: true,
            });
        if let Some(issue) = session.linked_issue_number {
            let numbers = if other_repository(session) {
                &mut contributor.other_repository_issue_numbers
            } else {
                &mut contributor.issue_numbers
            };
            if !numbers.contains(&issue) {
                numbers.push(issue);
                numbers.sort_unstable();
            }
        }
    }
    let inventory = gwt::session_inventory::observe_sessions(&context.project_root, sessions_dir);
    let mut by_session = BTreeMap::new();
    // One answer for the project, asked for only when there is a session.
    let base = std::cell::OnceCell::new();
    for observed in inventory.sessions {
        let Some(&index) = sessions_by_id.get(observed.session_id.as_str()) else {
            continue;
        };
        let session = sessions[index];
        let posts = posts_for(&session.id);
        let last = posts.iter().max_by_key(|entry| entry.created_at);
        let base_branch = base
            .get_or_init(|| gwt_git::known_integration_base_branch(&context.project_root))
            .clone();
        by_session.insert(
            session.id.clone(),
            gwt::AgentWorkFactsView {
                branch: current_git_branch(&session.worktree_path).ok(),
                ahead_of_base: base_branch.as_ref().and_then(|base| {
                    gwt_git::git_divergence(
                        &session.worktree_path,
                        "HEAD",
                        &format!("refs/remotes/origin/{base}"),
                    )
                    .ok()
                    .map(|divergence| divergence.ahead)
                }),
                base_branch,
                model: session.model.clone(),
                provider: session.agent_id.command().to_string(),
                last_action: last.map(|entry| {
                    format!(
                        "{} · {}",
                        entry.kind.as_str(),
                        entry.created_at.to_rfc3339()
                    )
                }),
                elapsed_seconds: gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(
                    &observed.started_at,
                )
                .ok()
                .map(|started| {
                    (gwt_core::timestamp::UtcTimestamp::now() - started)
                        .whole_seconds()
                        .max(0) as u64
                }),
                warning_count: None,
                environment: account_name(session),
                account_choice: session.account_choice(),
                started_at: session.created_at.to_rfc3339(),
            },
        );
    }
    let capacity =
        gwt::agent_capacity::project_capacity(&context.project_root, &BTreeSet::new(), 0);
    Ok(gwt::AgentRosterView {
        tuning_choices: None,
        project_key: context.project_key.to_string(),
        project_name: roster_project_name(Some(&context.project_root)),
        repository: gwt::scheduler_worker::configured_github_owner_and_repo(&context.project_root)
            .map(|(owner, repo)| format!("{owner}/{repo}")),
        revision: roster.revision,
        revision_decimal: roster.revision.to_string(),
        members,
        capacity: roster.implementation_enabled_count(),
        total_enabled: roster.enabled_count(),
        recommended_capacity: capacity
            .measurement_complete
            .then_some(capacity.recommended_implementation_count),
        earlier_history,
        earlier_unlisted,
        past_contributors: past.into_values().collect(),
        past_complete,
        by_session,
        error: None,
    })
}

impl AppRuntime {
    pub(crate) fn invalidate_agent_roster_refreshes(&mut self, context: &ProjectContext) {
        if !self.project_context_is_current(context) {
            return;
        }
        if let Some(state) = self.project_state_mut(context) {
            state.agent_roster_foreground = Arc::new(());
        }
    }

    pub(crate) fn agent_roster_dispatch_prepared_events(
        &mut self,
        context: &ProjectContext,
        pm_status_epoch: Option<(ProjectContext, u64)>,
        mut events: Vec<OutboundEvent>,
    ) -> Vec<OutboundEvent> {
        if !self.project_context_is_current(context) {
            return Vec::new();
        }
        let current_epoch = self.project_state_for_tab(&context.tab_id).map(|state| {
            (
                state.context.clone(),
                state
                    .pm_status_epoch
                    .load(std::sync::atomic::Ordering::SeqCst),
            )
        });
        if !pm_status_epoch
            .as_ref()
            .zip(current_epoch.as_ref())
            .is_some_and(|(captured, current)| captured == current)
        {
            // Issue #8639 AC-3: say when a reply is dropped, so a late first
            // status can be told apart from a slow read in the log.
            for event in &events {
                if let (BackendEvent::PmStatus { .. }, super::DispatchTarget::Client(client_id)) =
                    (&event.event, &event.target)
                {
                    tracing::info!(
                        client_id = %client_id,
                        captured_epoch = ?pm_status_epoch.as_ref().map(|(_, epoch)| *epoch),
                        current_epoch = ?current_epoch.as_ref().map(|(_, epoch)| *epoch),
                        "PM status reply dropped for a newer broadcast"
                    );
                }
            }
            // Only a proven current owner and publication may refresh PM
            // settings. The roster receipt remains valid independently.
            events.retain(|event| !matches!(event.event, BackendEvent::PmStatus { .. }));
        }
        for event in &mut events {
            self.project_pm_starting(context, &mut event.event);
        }
        self.note_agent_roster_response(context, &events);
        events
    }

    pub(crate) fn note_agent_roster_response(
        &mut self,
        context: &ProjectContext,
        events: &[OutboundEvent],
    ) {
        for event in events {
            self.keep_commits(context, &event.event);
        }
        if events.iter().any(|event| match &event.event {
            BackendEvent::AgentRoster { roster, .. } => {
                roster.project_key == context.project_key.as_str()
            }
            BackendEvent::AgentRosterError { project_key, .. } => {
                project_key == context.project_key.as_str()
            }
            _ => false,
        }) {
            self.invalidate_agent_roster_refreshes(context);
        }
    }

    pub(crate) fn agent_roster_refresh_is_current(
        &self,
        context: &ProjectContext,
        foreground: &Arc<()>,
    ) -> bool {
        self.project_context_is_current(context)
            && self
                .project_state(context)
                .is_some_and(|state| Arc::ptr_eq(&state.agent_roster_foreground, foreground))
    }

    pub(crate) fn refresh_agent_roster_for_project(&mut self, context: &ProjectContext) {
        let Some(foreground) = self
            .project_state(context)
            .map(|state| Arc::clone(&state.agent_roster_foreground))
        else {
            return;
        };
        let worker_foreground = Arc::clone(&foreground);
        let context_owned = context.clone();
        let sessions_dir = self.sessions_dir.clone();
        let reads = Arc::clone(&self.roster_ledger_reads);
        // Asked for here, a read that starts once this returns can serve every
        // project that refreshes together with this one.
        let ticket = reads.request();
        let choices = self.member_tuning_choices(&context.project_root);
        let proxy = self.proxy.clone();
        let spawn = self.blocking_tasks.try_spawn_reading(move || {
            let started = std::time::Instant::now();
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let sessions = reads.load(
                    ticket,
                    &sessions_dir,
                    gwt_agent::session_ledger::load_sessions_shared,
                )?;
                let entries = roster_board_entries(&context_owned.project_root);
                let complete = entries.is_ok();
                agent_roster_view(
                    &context_owned,
                    &sessions,
                    &entries.unwrap_or_default(),
                    complete,
                    &sessions_dir,
                )
            }))
            .unwrap_or_else(|_| Err(std::io::Error::other("Agent roster refresh interrupted")));
            let event = match result {
                Ok(mut roster) => {
                    roster.tuning_choices = Some(choices);
                    BackendEvent::AgentRoster {
                        roster,
                        request_id: None,
                    }
                }
                Err(error) => BackendEvent::AgentRosterError {
                    project_key: context_owned.project_key.to_string(),
                    message: format!("Agent roster unavailable; refresh and retry: {error}"),
                    request_id: None,
                },
            };
            proxy.send(UserEvent::AgentRosterRefreshed {
                context: context_owned,
                foreground: worker_foreground,
                event: Box::new(event),
                took: started.elapsed(),
            });
        });
        if let Err(message) = spawn {
            self.proxy.send(UserEvent::AgentRosterRefreshed {
                context: context.clone(),
                foreground,
                event: Box::new(BackendEvent::AgentRosterError {
                    project_key: context.project_key.to_string(),
                    message,
                    request_id: None,
                }),
                took: Default::default(),
            });
        }
    }

    /// The Sessions of the seats that are open now, in any project.
    pub(crate) fn open_seat_session_ids(&self) -> std::collections::BTreeSet<String> {
        self.active_agent_sessions
            .values()
            .map(|seat| seat.session_id.clone())
            .collect()
    }

    pub(crate) fn agent_roster_refreshed_events(
        &mut self,
        context: &ProjectContext,
        foreground: &Arc<()>,
        event: BackendEvent,
    ) -> Vec<OutboundEvent> {
        if !self.agent_roster_refresh_is_current(context, foreground) {
            return Vec::new();
        }
        self.keep_commits(context, &event);
        vec![OutboundEvent::project(context.project_key.clone(), event)]
    }

    pub(crate) fn agent_schedule_events(
        &mut self,
        context: &ProjectContext,
        client_id: &ClientId,
        action: gwt::scheduler::AgentScheduleAction,
    ) -> Vec<OutboundEvent> {
        let context_owned = context.clone();
        let reply_to = client_id.clone();
        let proxy = self.proxy.clone();
        let sessions_dir = self.sessions_dir.clone();
        let spawn = self.blocking_tasks.try_spawn(move || {
            let event = match gwt::scheduler::mutate_project_agent_schedule(
                &context_owned.project_root,
                &sessions_dir,
                action,
            ) {
                Ok(schedule) => BackendEvent::AgentSchedule { schedule },
                Err(message) => BackendEvent::AgentScheduleError {
                    project_key: context_owned.project_key.to_string(),
                    message,
                },
            };
            proxy.send(UserEvent::ProjectDispatch {
                context: context_owned,
                events: vec![OutboundEvent::reply(&reply_to, event)],
            });
        });
        match spawn {
            Ok(()) => Vec::new(),
            Err(message) => vec![OutboundEvent::reply(
                client_id,
                BackendEvent::AgentScheduleError {
                    project_key: context.project_key.to_string(),
                    message,
                },
            )],
        }
    }

    pub(crate) fn agent_roster_events(
        &mut self,
        context: &ProjectContext,
        client_id: &ClientId,
        action: gwt::agent_names::AgentRosterAction,
        expected_revision: Option<u64>,
        request_id: Option<String>,
    ) -> Vec<OutboundEvent> {
        self.invalidate_agent_roster_refreshes(context);
        let tuning = matches!(action, gwt::agent_names::AgentRosterAction::SetTuning(_));
        if tuning && request_id.as_deref().is_none_or(|id| id.trim().is_empty()) {
            return vec![OutboundEvent::reply(
                client_id,
                BackendEvent::AgentRosterError {
                    project_key: context.project_key.to_string(),
                    message: "A tuning request id is required; reload and retry".into(),
                    request_id,
                },
            )];
        }
        if !matches!(action, gwt::agent_names::AgentRosterAction::Read)
            && !tuning
            && expected_revision.is_none()
        {
            return vec![OutboundEvent::reply(
                client_id,
                BackendEvent::AgentRosterError {
                    project_key: context.project_key.to_string(),
                    message: "Load the Agent roster before changing members".into(),
                    request_id,
                },
            )];
        }
        let pm_status_epoch = if self.project_context_is_current(context) {
            self.project_state_for_tab(&context.tab_id).map(|state| {
                (
                    state.context.clone(),
                    state
                        .pm_status_epoch
                        .load(std::sync::atomic::Ordering::SeqCst),
                )
            })
        } else {
            None
        };
        let read = matches!(action, gwt::agent_names::AgentRosterAction::Read);
        let select_pm = matches!(action, gwt::agent_names::AgentRosterAction::SelectPm { .. });
        let pm_capture = (read || select_pm)
            .then(|| self.pm_status_read_capture(context))
            .flatten();
        let pm_unavailable =
            ((read || select_pm) && pm_capture.is_none()).then(|| self.pm_status_event(context));
        let choices = self.member_tuning_choices(&context.project_root);
        let context_owned = context.clone();
        let reply_to = client_id.clone();
        let proxy = self.proxy.clone();
        let sessions_dir = self.sessions_dir.clone();
        let reply_request_id = request_id.clone();
        let spawn = self.blocking_tasks.try_spawn(move || {
            let mut immutable_snapshot = None;
            let (prefs, error) =
                if let gwt::agent_names::AgentRosterAction::SetTuning(request) = action {
                    let outcome = gwt::agent_registry::set_member_tuning(&request);
                    let prefs = outcome.snapshot.as_ref().and_then(|snapshot| {
                        snapshot.project_snapshot(&context_owned.project_key).ok()
                    });
                    immutable_snapshot = outcome.snapshot;
                    (prefs, outcome.error)
                } else {
                    let result = gwt::agent_names::mutate_project_roster_snapshot(
                        &context_owned.project_root,
                        &sessions_dir,
                        action,
                        expected_revision,
                    );
                    let (prefs, error) = match result {
                        Ok(prefs) => (Some(prefs), None),
                        Err(error) => (
                            gwt::agent_names::mutate_project_roster_snapshot(
                                &context_owned.project_root,
                                &sessions_dir,
                                gwt::agent_names::AgentRosterAction::Read,
                                None,
                            )
                            .ok(),
                            Some(error),
                        ),
                    };
                    (prefs, error)
                };
            let event = if let Some(prefs) = prefs {
                match gwt_agent::session_ledger::load_sessions_shared(&sessions_dir) {
                    Ok(sessions) => {
                        let entries = roster_board_entries(&context_owned.project_root);
                        let complete = entries.is_ok();
                        let view = if tuning {
                            agent_roster_view_from_snapshot(
                                &context_owned,
                                &prefs,
                                &sessions,
                                &entries.unwrap_or_default(),
                                complete,
                                &sessions_dir,
                                immutable_snapshot.as_ref(),
                                false,
                            )
                        } else {
                            agent_roster_view(
                                &context_owned,
                                &sessions,
                                &entries.unwrap_or_default(),
                                complete,
                                &sessions_dir,
                            )
                        };
                        match view {
                            Ok(mut view) => {
                                view.tuning_choices = Some(choices);
                                view.error = error;
                                BackendEvent::AgentRoster {
                                    roster: view,
                                    request_id: reply_request_id,
                                }
                            }
                            Err(error) => BackendEvent::AgentRosterError {
                                project_key: context_owned.project_key.to_string(),
                                message: format!(
                                    "Agent roster unavailable; refresh and retry: {error}"
                                ),
                                request_id: reply_request_id,
                            },
                        }
                    }
                    Err(error) => BackendEvent::AgentRosterError {
                        project_key: context_owned.project_key.to_string(),
                        message: error.to_string(),
                        request_id: reply_request_id,
                    },
                }
            } else {
                BackendEvent::AgentRosterError {
                    project_key: context_owned.project_key.to_string(),
                    message: error
                        .unwrap_or_else(|| "Agent roster unavailable; refresh and retry".into()),
                    request_id: reply_request_id,
                }
            };
            let selected_pm = select_pm
                && matches!(&event, BackendEvent::AgentRoster { roster, .. } if roster.error.is_none());
            let mut events = vec![OutboundEvent::reply(&reply_to, event)];
            if read || selected_pm {
                let status = if let Some((root, running)) = pm_capture {
                    gwt::project_runtime::pm_delivery::pm_status_from_launch_prefs(
                        &sessions_dir,
                        &root,
                        &gwt::pm_registry::PmPrefs::default(),
                        running.as_ref(),
                    )
                } else {
                    pm_unavailable.expect("unavailable project status captured before roster request")
                };
                events.push(OutboundEvent::reply(&reply_to, status));
            }
            proxy.send(UserEvent::AgentRosterDispatchPrepared {
                context: context_owned,
                pm_status_epoch,
                events,
            });
        });
        match spawn {
            Ok(()) => Vec::new(),
            Err(message) => vec![OutboundEvent::reply(
                client_id,
                BackendEvent::AgentRosterError {
                    project_key: context.project_key.to_string(),
                    message,
                    request_id,
                },
            )],
        }
    }

    /// Capture process-local identity only; process/Session I/O belongs to the
    /// blocking observer. PM is an agent here and Shell is deliberately absent.
    fn local_agent_activity_candidates(&self, tab_id: &str) -> Vec<LocalAgentActivityCandidate> {
        let Some(project_key) = self.project_key_for_tab(tab_id) else {
            return Vec::new();
        };
        let mut candidates = Vec::new();
        for tab in self
            .tabs
            .iter()
            .filter(|tab| self.project_key_for_tab(&tab.id) == Some(project_key))
        {
            for window in &tab.workspace.persisted().windows {
                if !window.preset.is_agent_terminal() {
                    continue;
                }
                let window_id = super::combined_window_id(&tab.id, &window.id);
                let Some(active) = self.active_agent_sessions.get(&window_id) else {
                    continue;
                };
                let Some(runtime) = self.runtimes.get(&window_id) else {
                    continue;
                };
                if active.window_id != window_id
                    || active.tab_id != tab.id
                    || window.session_id.as_deref() != Some(active.session_id.as_str())
                    || runtime.exit_confirmed
                {
                    continue;
                }
                let Some(child_pid) = runtime.child_pid else {
                    continue;
                };
                candidates.push(LocalAgentActivityCandidate {
                    owner: runtime.owner_identity.clone(),
                    window_id,
                    session_id: active.session_id.clone(),
                    runtime_incarnation: runtime.incarnation,
                    child_pid,
                    worktree_path: active.worktree_path.clone(),
                    is_pm: self
                        .pm_session_for_root(&tab.project_root)
                        .is_some_and(|pm| active.session_id == *pm),
                });
            }
        }
        candidates.sort_by(|left, right| left.window_id.cmp(&right.window_id));
        candidates
    }

    fn local_agent_activity_owner(
        &self,
        tab_id: &str,
    ) -> Option<gwt::daemon_subscriber::ProjectOwnerIdentity> {
        self.project_state_for_tab(tab_id)
            .and_then(|state| state.project_owner_identity.clone())
            .or_else(|| {
                self.local_agent_activity_candidates(tab_id)
                    .first()
                    .map(|candidate| candidate.owner.clone())
            })
    }

    /// Issue #8121: the identity half of
    /// `retain_current_local_agent_activity`'s validation — the project key
    /// plus the owner host id. An observation whose owner start time could
    /// not be read carries a `<pid>:unknown` host id and can never satisfy
    /// this while that owner stays registered, so a rejection on identity
    /// grounds repeats identically on every recapture.
    fn local_agent_activity_identity_is_current(
        &self,
        tab_id: &str,
        activity: &gwt::LocalAgentActivityView,
    ) -> bool {
        self.project_key_for_tab(tab_id)
            .is_some_and(|key| key.as_str() == activity.project_key)
            && self.local_agent_activity_owner(tab_id).map_or_else(
                || {
                    activity
                        .host_id
                        .starts_with(&format!("{}:", std::process::id()))
                },
                |owner| activity.host_id == format!("{}:{}", owner.pid, owner.host_started_at),
            )
    }

    /// Cache replay may subtract retired/replaced runtimes, but must never
    /// promote a candidate or refresh the timestamp of earlier process proof.
    pub(crate) fn retain_current_local_agent_activity(
        &self,
        tab_id: &str,
        activity: Option<gwt::LocalAgentActivityView>,
    ) -> Option<gwt::LocalAgentActivityView> {
        let mut activity = activity?;
        if self.project_key_for_tab(tab_id)?.as_str() != activity.project_key
            || self.local_agent_activity_owner(tab_id).map_or_else(
                || {
                    !activity
                        .host_id
                        .starts_with(&format!("{}:", std::process::id()))
                },
                |owner| activity.host_id != format!("{}:{}", owner.pid, owner.host_started_at),
            )
        {
            return None;
        }
        // Unknown and changed membership supersede cached proof, while a
        // timestamp-only refresh must not invalidate a long-running Work build.
        let superseded = self.tab(tab_id).is_some_and(|tab| {
            self.active_work_projection_refresh
                .borrow()
                .projects
                .get(&tab.project_root)
                .is_some_and(|project| {
                    lock_recover(&project.local_activity_refresh)
                        .latest
                        .as_ref()
                        .is_some_and(|latest| latest.agents != activity.agents)
                })
        });
        if superseded {
            return None;
        }
        if let Some(agents) = activity.agents.as_mut() {
            let candidates = self.local_agent_activity_candidates(tab_id);
            agents.retain(|agent| {
                candidates.iter().any(|candidate| {
                    candidate.window_id == agent.window_id
                        && candidate.session_id == agent.session_id
                        && candidate.runtime_incarnation == agent.runtime_incarnation
                        && candidate.is_pm == agent.is_pm
                })
            });
        }
        Some(activity)
    }

    fn cached_local_agent_activity(&self, tab_id: &str) -> Option<gwt::LocalAgentActivityView> {
        let observed = self.tab(tab_id).and_then(|tab| {
            self.active_work_projection_refresh
                .borrow()
                .projects
                .get(&tab.project_root)
                .and_then(|project| lock_recover(&project.local_activity_refresh).latest.clone())
        });
        let activity = observed.or_else(|| {
            self.project_state_for_tab(tab_id).and_then(|state| {
                state
                    .active_work_projection_cache
                    .borrow()
                    .get(tab_id)
                    .and_then(|view| view.local_agent_activity.clone())
            })
        });
        self.retain_current_local_agent_activity(tab_id, activity)
    }

    /// A Background-lane cache replay can be overtaken by a foreground close.
    /// Fence its exact immutable payload again at final GUI dispatch, using
    /// process-local data only. A stale replay never replaces newer cache data.
    pub(crate) fn prepared_active_work_dispatch_is_current(
        &self,
        tab_id: &str,
        payload: &Arc<str>,
    ) -> bool {
        let Some(state) = self.project_state_for_tab(tab_id) else {
            return false;
        };
        let same_payload = state
            .active_work_projection_payload_cache
            .borrow()
            .get(tab_id)
            .is_some_and(|current| Arc::ptr_eq(current, payload));
        let activity = state
            .active_work_projection_cache
            .borrow()
            .get(tab_id)
            .map(|view| view.local_agent_activity.clone());
        let same_runtime = activity.is_some_and(|activity| {
            self.retain_current_local_agent_activity(tab_id, activity.clone()) == activity
        });
        if same_payload && same_runtime {
            return true;
        }
        if same_payload {
            state
                .active_work_projection_payload_cache
                .borrow_mut()
                .remove(tab_id);
        }
        if let Some(tab) = self.tab(tab_id) {
            self.schedule_active_work_projection_refresh(&tab.project_root, None);
        }
        false
    }

    pub(super) fn landed_metric_events(
        &self,
        context: &ProjectContext,
        request_id: String,
    ) -> Vec<OutboundEvent> {
        if uuid::Uuid::parse_str(&request_id).is_err() {
            return Vec::new();
        }
        let root = context.project_root.clone();
        let key = context.project_key.clone();
        let response_key = key.clone();
        let response_id = request_id.clone();
        let proxy = self.proxy.for_project(context.clone());
        match self.blocking_tasks.try_spawn_reading(move || {
            let measurement = gwt::usage_collection::landed_metric_for_project(&root);
            let event = BackendEvent::LandedMetric {
                project_key: response_key.to_string(),
                request_id: response_id,
                count: measurement.map(|(count, _)| count),
                valid_for_ms: measurement.map_or(0, |(_, remaining)| remaining),
            };
            proxy.send(UserEvent::Dispatch(vec![OutboundEvent::project(
                response_key,
                event,
            )]));
        }) {
            Ok(()) => Vec::new(),
            Err(_) => vec![OutboundEvent::project(
                key.clone(),
                BackendEvent::LandedMetric {
                    project_key: key.to_string(),
                    request_id,
                    count: None,
                    valid_for_ms: 0,
                },
            )],
        }
    }

    pub(super) fn active_work_projection_reply(
        &self,
        client_id: &str,
        tab_id: &str,
    ) -> Option<OutboundEvent> {
        let tab = self.tab(tab_id)?;
        if self.dispatch_cached_active_work_projection(
            tab_id,
            super::DispatchTarget::Client(client_id.to_string()),
        ) {
            return None;
        }
        if self.project_state_for_tab(tab_id).is_some_and(|state| {
            state
                .active_work_projection_cache
                .borrow()
                .contains_key(tab_id)
        }) {
            // A watcher patch invalidates the serialized payload, not the
            // materialized Work. Rebuild the wire snapshot off-thread instead
            // of replying with an empty live-session fallback on reconnect.
            if let Some(project) = self
                .active_work_projection_refresh
                .borrow_mut()
                .projects
                .get_mut(&tab.project_root)
            {
                project.memo = None;
            }
            self.schedule_active_work_projection_refresh(&tab.project_root, None);
            return None;
        }
        self.schedule_active_work_projection_refresh(&tab.project_root, None);
        let projection = self.in_memory_active_work_projection_for_tab(tab_id, tab);
        Some(OutboundEvent::reply(
            client_id,
            BackendEvent::ActiveWorkProjection {
                projection: Box::new(projection),
            },
        ))
    }

    pub(super) fn in_memory_active_work_projection_for_tab(
        &self,
        tab_id: &str,
        tab: &ProjectTabRuntime,
    ) -> gwt::ActiveWorkProjectionView {
        let sessions = self
            .active_agent_sessions
            .values()
            .filter(|session| session.tab_id == tab_id)
            .collect::<Vec<_>>();
        let mut view = if sessions.is_empty() {
            empty_active_work_projection_view(tab_id, &tab.title)
        } else {
            active_work_projection_from_live_sessions(tab_id, &tab.title, &sessions, None)
                .unwrap_or_else(|| empty_active_work_projection_view(tab_id, &tab.title))
        };
        attach_agent_names(&mut view, &agent_names_for_tab(tab));
        view.local_agent_activity = self.cached_local_agent_activity(tab_id);
        view
    }

    fn dispatch_cached_active_work_projection(
        &self,
        tab_id: &str,
        target: super::DispatchTarget,
    ) -> bool {
        let Some(state) = self.project_state_for_tab(tab_id) else {
            return false;
        };
        let payload = state
            .active_work_projection_payload_cache
            .borrow()
            .get(tab_id)
            .cloned();
        let Some(payload) = payload else {
            return false;
        };
        let cached_activity = state
            .active_work_projection_cache
            .borrow()
            .get(tab_id)
            .map(|view| view.local_agent_activity.clone());
        if let Some(activity) = &cached_activity {
            if self.retain_current_local_agent_activity(tab_id, activity.clone()) != *activity {
                state
                    .active_work_projection_payload_cache
                    .borrow_mut()
                    .remove(tab_id);
                return false;
            }
            // Replaying serialized Work does not remeasure its children.
            // Schedule that measurement on the existing blocking worker.
            if let Some(tab) = self.tab(tab_id) {
                self.schedule_active_work_projection_refresh(&tab.project_root, None);
            }
        }
        let Some(context) = self.project_context(tab_id) else {
            return false;
        };
        self.proxy.send(UserEvent::PreparedActiveWorkDispatch {
            context,
            tab_id: tab_id.to_string(),
            target,
            payload,
        });
        true
    }

    fn running_projection_windows(&self) -> HashSet<String> {
        let mut running = HashSet::new();
        for (id, status) in &self.window_pty_statuses {
            if *status == WindowProcessStatus::Running {
                running.insert(id.clone());
                // Shell Works carry the owner's pane ID. A GUI tab can attach
                // that pane under a different local window ID.
                if let Some(runtime) = self.runtimes.get(id) {
                    if !runtime.owner_pane_id.is_empty() {
                        running.insert(runtime.owner_pane_id.clone());
                    }
                }
            }
        }
        running
    }

    fn active_work_projection_prepare_input(
        &self,
        tab: &ProjectTabRuntime,
        profile_context: Option<RuntimeHookProjectionProfileContext>,
    ) -> ActiveWorkProjectionPrepareInput {
        let project_root = tab.project_root.clone();
        let (local_activity_refresh, dependency_manifest, completed_diagnoses, latest_generation) = {
            let mut broker = self.active_work_projection_refresh.borrow_mut();
            let project = broker.projects.entry(project_root.clone()).or_default();
            (
                project.local_activity_refresh.clone(),
                project.dependency_manifest.clone(),
                project.completed_diagnoses.clone(),
                project.latest_generation_signal.clone(),
            )
        };
        ActiveWorkProjectionPrepareInput {
            context: self.project_context(&tab.id).expect("open project context"),
            project_root: project_root.clone(),
            tab_id: tab.id.clone(),
            tab: tab.clone(),
            sessions: self
                .active_agent_sessions
                .values()
                .filter(|session| session.tab_id == tab.id)
                .cloned()
                .collect(),
            running_windows: self.running_projection_windows(),
            local_agent_candidates: self.local_agent_activity_candidates(&tab.id),
            local_agent_owner: self.local_agent_activity_owner(&tab.id),
            local_activity_refresh,
            dependency_manifest,
            completed_diagnoses,
            latest_generation,
            run_generation: None,
            sessions_dir: self.sessions_dir.clone(),
            issue_link_cache_dir: self.issue_link_cache_dir.clone(),
            session_ledger_cache: self.active_work_session_ledger_cache.clone(),
            work_items_cache: self
                .project_state_for_tab(&tab.id)
                .expect("open project state")
                .work_items_cache
                .clone(),
            work_known_branch_refs: self.work_known_branch_refs.get(&project_root).cloned(),
            work_merged_branches: self
                .project_state_for_tab(&tab.id)
                .expect("open project state")
                .work_merged_branches
                .get(&project_root)
                .cloned(),
            work_dirty_branches: self.work_dirty_branches.get(&project_root).cloned(),
            work_live_process_branches: self.work_live_process_branches.get(&project_root).cloned(),
            work_cleanup_ready_branches: self
                .work_cleanup_ready_branches
                .get(&project_root)
                .cloned(),
            work_tip_subjects: self.work_tip_subjects.get(&project_root).cloned(),
            work_pr_titles: self.work_pr_titles.get(&project_root).cloned(),
            work_ai_summaries: self.work_ai_summaries.get(&project_root).cloned(),
            local_worktree_branches: self
                .local_worktree_branches
                .borrow()
                .get(&project_root)
                .cloned(),
            profile_context,
            memo: self
                .active_work_projection_refresh
                .borrow()
                .projects
                .get(&project_root)
                .and_then(|project| project.memo.clone()),
        }
    }

    /// Census requests coalesce independently of Work history. The queue holds
    /// only one observer and the latest pending capture, even during hook bursts.
    fn schedule_local_agent_activity_refresh(&self, input: &ActiveWorkProjectionPrepareInput) {
        let refresh = input.local_activity_refresh.clone();
        {
            let mut state = lock_recover(&refresh);
            state.pending = Some(LocalAgentActivityRequest {
                context: input.context.clone(),
                candidates: input.local_agent_candidates.clone(),
                sessions_dir: input.sessions_dir.clone(),
                owner: input.local_agent_owner.clone(),
            });
            if state.running {
                return;
            }
            state.running = true;
        }
        let worker_refresh = refresh.clone();
        let proxy = self.proxy.clone();
        if let Err(error) = self.blocking_tasks.try_spawn_reading(move || loop {
            let request = {
                let mut state = lock_recover(&worker_refresh);
                let Some(request) = state.pending.take() else {
                    state.running = false;
                    state.settled.notify_all();
                    return;
                };
                request
            };
            if let Some(activity) = observe_local_agent_activity(
                &request.context,
                &request.candidates,
                &request.sessions_dir,
                request.owner.as_ref(),
            ) {
                lock_recover(&worker_refresh).latest = Some(activity.clone());
                proxy.send(UserEvent::ProjectDispatch {
                    context: request.context.clone(),
                    events: vec![OutboundEvent::project(
                        request.context.project_key,
                        BackendEvent::LocalAgentActivity { activity },
                    )],
                });
            }
        }) {
            let mut state = lock_recover(&refresh);
            state.running = false;
            state.settled.notify_all();
            drop(state);
            tracing::warn!(%error, "local agent activity observer could not be scheduled");
        }
    }

    fn spawn_active_work_projection_prepare(
        &self,
        generation: u64,
        mut input: ActiveWorkProjectionPrepareInput,
    ) {
        input.run_generation = Some(generation);
        let latest_generation = Arc::clone(&input.latest_generation);
        let project_root = input.project_root.clone();
        let tab_id = input.tab_id.clone();
        let proxy = self.proxy.clone();
        let task_proxy = proxy.clone();
        let task_project_root = project_root.clone();
        let task_tab_id = tab_id.clone();
        let context = input.context.clone();
        let task_context = context.clone();
        let fallback_profile = input
            .profile_context
            .map(|context| ActiveWorkProjectionProfile {
                source_event: context.source_event,
                composed_state: context.composed_state,
                ..ActiveWorkProjectionProfile::default()
            })
            .unwrap_or_default();
        if let Err(error) = self.blocking_tasks.try_spawn_reading(move || {
            let local_activity = settled_local_agent_activity(
                &input.local_activity_refresh,
                LOCAL_AGENT_ACTIVITY_SETTLE_TIMEOUT,
            );
            let mut load_error = None;
            let result =
                prepare_active_work_projection(input, local_activity.clone()).map_err(|error| {
                    let message = error.to_string();
                    if let gwt_core::error::GwtError::WorkspaceStateLoad(error) = error {
                        load_error = Some(error);
                    }
                    message
                });
            #[cfg(debug_assertions)]
            complete_active_work_projection_playwright_rendezvous(&task_project_root);
            let profile = result.as_ref().ok().and_then(Option::as_ref).map_or_else(
                || ActiveWorkProjectionProfile {
                    // A run that stopped because it was overtaken reused nothing.
                    cache_hit: matches!(result, Ok(None))
                        && latest_generation.load(std::sync::atomic::Ordering::Relaxed)
                            == generation,
                    ..fallback_profile
                },
                |prepared| prepared.dispatch.profile,
            );
            task_proxy.send(UserEvent::ActiveWorkProjectionPrepared(Box::new(
                ActiveWorkProjectionPrepared {
                    context: task_context,
                    project_root: task_project_root,
                    tab_id: task_tab_id,
                    generation,
                    profile,
                    local_activity,
                    result,
                    load_error,
                },
            )));
        }) {
            proxy.send(UserEvent::ActiveWorkProjectionPrepared(Box::new(
                ActiveWorkProjectionPrepared {
                    context,
                    project_root,
                    tab_id,
                    generation,
                    profile: fallback_profile,
                    local_activity: None,
                    result: Err(error),
                    load_error: None,
                },
            )));
        }
    }

    fn schedule_active_work_projection_refresh(
        &self,
        project_root: &Path,
        profile_context: Option<RuntimeHookProjectionProfileContext>,
    ) {
        let Some(tab) = self
            .tabs
            .iter()
            .find(|tab| projection_worktree_paths_match(&tab.project_root, project_root))
        else {
            return;
        };
        self.active_work_projection_refresh
            .borrow_mut()
            .pending_cache_evictions
            .retain(|root| !projection_worktree_paths_match(root, project_root));
        let mut input = self.active_work_projection_prepare_input(tab, profile_context);
        self.schedule_local_agent_activity_refresh(&input);
        let key = input.project_root.clone();
        let next = {
            let mut broker = self.active_work_projection_refresh.borrow_mut();
            broker.next_generation = broker.next_generation.wrapping_add(1).max(1);
            let generation = broker.next_generation;
            let project = broker.projects.entry(key).or_default();
            project.close_cache_current = false;
            if input.profile_context.is_none() {
                // A normal refresh may supersede a pending RuntimeHook build,
                // but it must not erase the profile attribution before that
                // latest-wins build gets a chance to run.
                input.profile_context = project
                    .pending
                    .as_ref()
                    .and_then(|(_, pending)| pending.profile_context);
            }
            project.latest_generation = generation;
            project
                .latest_generation_signal
                .store(generation, std::sync::atomic::Ordering::Relaxed);
            project.pending = Some((generation, input));
            if project.running_generation.is_some() {
                None
            } else {
                let next = project.pending.take();
                project.running_generation = next.as_ref().map(|(generation, _)| *generation);
                next
            }
        };
        if let Some((generation, input)) = next {
            self.spawn_active_work_projection_prepare(generation, input);
        }
    }

    /// Issue #8121: whether the last requested build is running, or finished
    /// with its result still in place. A failed or invalidated build answers
    /// false, so the next scan result asks again even when nothing changed.
    pub(crate) fn active_work_projection_covers_inputs(&self, project_root: &Path) -> bool {
        self.active_work_projection_refresh
            .borrow()
            .projects
            .iter()
            .any(|(key, project)| {
                projection_worktree_paths_match(key, project_root)
                    && (project.running_generation.is_some() || project.close_cache_current)
            })
    }

    /// Issue #8121: whether the PM status file holds a write no PM-driven
    /// rebuild was requested for yet, recording it as requested.
    ///
    /// A PM notification carries no payload. It follows both a PM status write
    /// and every PM title-activity record, but Active Work shows only the
    /// status file's current task; the title activity reaches the window list
    /// through the owner census. The status watcher reports the same write a
    /// second time. Only the first report of a write rebuilds the projection.
    pub(crate) fn pm_status_write_needs_active_work_refresh(&self, project_root: &Path) -> bool {
        let Some(tab) = self
            .tabs
            .iter()
            .find(|tab| projection_worktree_paths_match(&tab.project_root, project_root))
        else {
            return false;
        };
        let stamp: PmStatusFileStamp =
            std::fs::metadata(gwt::pm_current::status_path(&tab.project_root))
                .ok()
                .map(|metadata| (metadata.len(), metadata.modified().ok()));
        let mut broker = self.active_work_projection_refresh.borrow_mut();
        let project = broker.projects.entry(tab.project_root.clone()).or_default();
        if project.pm_status_stamp == Some(stamp) {
            return false;
        }
        project.pm_status_stamp = Some(stamp);
        true
    }

    #[cfg(test)]
    pub(crate) fn active_work_projection_requested_generation(&self, project_root: &Path) -> u64 {
        self.active_work_projection_refresh
            .borrow()
            .projects
            .get(project_root)
            .map_or(0, |project| project.latest_generation)
    }

    /// The PM status watcher's entry point: rebuild unless the PM's own
    /// notification already requested this write.
    pub(crate) fn refresh_active_work_projection_for_pm_status_file(&self, project_root: &Path) {
        if self.pm_status_write_needs_active_work_refresh(project_root) {
            self.schedule_active_work_projection_refresh(project_root, None);
        }
    }

    pub(crate) fn schedule_runtime_hook_active_work_projection_refresh(
        &self,
        project_root: &Path,
        source_event: &'static str,
        composed_state: &'static str,
    ) {
        self.schedule_active_work_projection_refresh(
            project_root,
            Some(RuntimeHookProjectionProfileContext {
                source_event,
                composed_state,
            }),
        );
    }

    pub(crate) fn handle_active_work_projection_prepared(
        &mut self,
        prepared: ActiveWorkProjectionPrepared,
    ) -> ActiveWorkProjectionCommit {
        self.drain_pending_work_items_cache_evictions();
        let mut commit = ActiveWorkProjectionCommit {
            prepared_dispatch: None,
            local_activity: None,
            profile: Some(prepared.profile),
        };
        let key = prepared.project_root.clone();
        let (accept, next) = {
            let mut broker = self.active_work_projection_refresh.borrow_mut();
            let Some(project) = broker.projects.get_mut(&key) else {
                return commit;
            };
            if project.running_generation != Some(prepared.generation) {
                // A closed project may be reopened before its prior worker
                // reports completion. That old generation owns no state in
                // the new broker entry and must not clear or advance it.
                return commit;
            }
            let accept = project.latest_generation == prepared.generation
                && self.project_context_is_current(&prepared.context)
                && self.tabs.iter().any(|tab| {
                    tab.id == prepared.tab_id
                        && projection_worktree_paths_match(
                            &tab.project_root,
                            &prepared.project_root,
                        )
                });
            // Issue #8121: a run a newer request overtook is thrown away
            // whole, whatever it built. Count those and what they cost
            // before deciding whether to stop such a run early.
            tracing::info!(
                target: "gwt.frontend.timing",
                superseded = project.latest_generation != prepared.generation,
                built = matches!(prepared.result, Ok(Some(_))),
                projection_ms = prepared.profile.projection_ms,
                serialization_ms = prepared.profile.serialization_ms,
                "Active Work projection run finished"
            );
            project.running_generation = None;
            let next = project.pending.take();
            project.running_generation = next.as_ref().map(|(generation, _)| *generation);
            (accept, next)
        };

        if prepared.tab_id == prepared.context.tab_id
            && self.project_context_is_current(&prepared.context)
        {
            if let Some(activity) = prepared.local_activity.filter(|activity| {
                self.retain_current_local_agent_activity(&prepared.tab_id, Some(activity.clone()))
                    .as_ref()
                    == Some(activity)
            }) {
                commit.local_activity = Some(OutboundEvent::project(
                    prepared.context.project_key.clone(),
                    BackendEvent::LocalAgentActivity { activity },
                ));
            }
        }

        if accept {
            let mut close_cache_current = prepared.load_error.is_none() && prepared.result.is_ok();
            if let Some(error) = prepared.load_error {
                self.proxy.for_project(prepared.context.clone()).send(
                    UserEvent::WorkspaceStateLoadFailed {
                        project_root: prepared.project_root.clone(),
                        error,
                    },
                );
            } else if prepared.result.is_ok() {
                self.recheck_workspace_state_after_projection(&prepared.project_root);
            }
            match prepared.result {
                Ok(Some(prepared_projection)) => {
                    self.invalidate_workspace_projection_patch(&prepared.tab_id);
                    if self.retain_current_local_agent_activity(
                        &prepared.tab_id,
                        prepared_projection.projection.local_agent_activity.clone(),
                    ) != prepared_projection.projection.local_agent_activity
                    {
                        // A child retired while its worker was observing it.
                        // Reject the serialized predecessor and recapture on
                        // the worker, keeping process I/O off the GUI thread.
                        close_cache_current = false;
                        if prepared_projection
                            .projection
                            .local_agent_activity
                            .as_ref()
                            .is_some_and(|activity| {
                                !self.local_agent_activity_identity_is_current(
                                    &prepared.tab_id,
                                    activity,
                                )
                            })
                        {
                            // Issue #8121: the observation's owner identity
                            // cannot be verified (its host id carries
                            // `unknown` for the owner start time). The same
                            // observation would be rejected identically
                            // forever, so neither publish it nor chain an
                            // immediate full rebuild; it is recaptured on
                            // the next owner/pane state change or by the
                            // interval observation path instead.
                            tracing::debug!(
                                tab_id = %prepared.tab_id,
                                "Active Work projection activity identity unverifiable; preserving last-good cache without immediate recapture"
                            );
                        } else {
                            self.schedule_active_work_projection_refresh(&key, None);
                        }
                    } else {
                        if let Some(project) = self
                            .active_work_projection_refresh
                            .borrow_mut()
                            .projects
                            .get_mut(&key)
                        {
                            project.memo = prepared_projection.memo;
                        }
                        self.project_state_for_tab(&prepared.tab_id)
                            .expect("open project state")
                            .active_work_projection_payload_cache
                            .borrow_mut()
                            .insert(
                                prepared.tab_id.clone(),
                                prepared_projection.dispatch.payload.clone(),
                            );
                        self.project_state_for_tab(&prepared.tab_id)
                            .expect("open project state")
                            .active_work_projection_cache
                            .borrow_mut()
                            .insert(prepared.tab_id.clone(), prepared_projection.projection);
                        commit.prepared_dispatch = Some(prepared_projection.dispatch);
                    }
                }
                Ok(None) => {
                    tracing::debug!(
                        tab_id = %prepared.tab_id,
                        "background Active Work projection unchanged; preserving last-good cache"
                    );
                }
                Err(error) => {
                    tracing::warn!(
                        target: "gwt.frontend.timing",
                        error = %error,
                        "background Active Work projection preparation failed; preserving last-good cache"
                    );
                }
            }
            if let Some(project) = self
                .active_work_projection_refresh
                .borrow_mut()
                .projects
                .get_mut(&key)
            {
                project.close_cache_current = close_cache_current;
            }
        }

        if let Some((generation, mut input)) = next {
            input.memo = self
                .active_work_projection_refresh
                .borrow()
                .projects
                .get(&key)
                .and_then(|project| project.memo.clone());
            self.spawn_active_work_projection_prepare(generation, input);
        }
        commit
    }

    #[cfg(test)]
    pub(super) fn build_active_work_projection_for_tab_for_test(
        &self,
        _tab_id: &str,
        tab: &ProjectTabRuntime,
    ) -> Option<gwt::ActiveWorkProjectionView> {
        let input = self.active_work_projection_prepare_input(tab, None);
        let local_activity = observe_local_agent_activity(
            &input.context,
            &input.local_agent_candidates,
            &input.sessions_dir,
            input.local_agent_owner.as_ref(),
        );
        let prepared = prepare_active_work_projection(input, local_activity)
            .ok()
            .flatten()?;
        let view = prepared.projection;
        self.invalidate_workspace_projection_patch(&tab.id);
        {
            let mut broker = self.active_work_projection_refresh.borrow_mut();
            let project = broker.projects.entry(tab.project_root.clone()).or_default();
            project.close_cache_current = prepared.memo.is_some();
            project.memo = prepared.memo;
        }
        self.project_state_for_tab(&tab.id)
            .expect("open project state")
            .active_work_projection_payload_cache
            .borrow_mut()
            .insert(tab.id.clone(), prepared.dispatch.payload);
        self.project_state_for_tab(&tab.id)
            .expect("open project state")
            .active_work_projection_cache
            .borrow_mut()
            .insert(tab.id.clone(), view.clone());
        Some(view)
    }

    /// Apply the accepted in-memory stop to the already materialized Work view
    /// without touching disk. Durable WorkItems/Session reconciliation follows
    /// on the background close finalizer, but the immediate cache replay must
    /// never advertise the detached agent as still active.
    #[cfg(test)]
    pub(crate) fn mark_cached_active_work_session_stopped(
        &self,
        tab_id: &str,
        session_id: &str,
        window_id: &str,
    ) {
        fn mark_agent_stopped(
            agent: &mut gwt::ActiveWorkAgentView,
            session_id: &str,
            window_id: &str,
        ) {
            if agent.session_id != session_id && agent.window_id.as_deref() != Some(window_id) {
                return;
            }
            agent.window_id = None;
            agent.status_category = "idle".to_string();
            for session in &mut agent.sessions {
                session.is_active = false;
            }
        }

        let Some(state) = self.project_state_for_tab(tab_id) else {
            return;
        };
        self.invalidate_workspace_projection_patch(tab_id);
        let mut cache = state.active_work_projection_cache.borrow_mut();
        let Some(projection) = cache.get_mut(tab_id) else {
            return;
        };
        for agent in projection
            .agents
            .iter_mut()
            .chain(projection.unassigned_agents.iter_mut())
        {
            mark_agent_stopped(agent, session_id, window_id);
        }
        for work in &mut projection.active_works {
            for agent in &mut work.agents {
                mark_agent_stopped(agent, session_id, window_id);
            }
            for child in &mut work.works {
                for agent in &mut child.agents {
                    mark_agent_stopped(agent, session_id, window_id);
                }
                let child_active_agents = child
                    .agents
                    .iter()
                    .filter(|agent| agent.status_category == "active")
                    .count();
                let child_blocked_agents = child
                    .agents
                    .iter()
                    .filter(|agent| agent.status_category == "blocked")
                    .count();
                if child_blocked_agents > 0 {
                    child.lifecycle_state = "active".to_string();
                    child.status_category = "blocked".to_string();
                    child.manual_close_allowed = false;
                    child.close_blocked_reason = Some("live_agent".to_string());
                    child.status_text = if child_blocked_agents == 1 {
                        "1 blocked agent".to_string()
                    } else {
                        format!("{child_blocked_agents} blocked agents")
                    };
                } else if child_active_agents == 0 && child.lifecycle_state == "active" {
                    child.lifecycle_state = "paused".to_string();
                    child.status_category = "idle".to_string();
                    if child.status_text.trim().is_empty() {
                        child.status_text = "Paused".to_string();
                    }
                    if child.close_blocked_reason.as_deref() != Some("remote_environment_unknown") {
                        child.manual_close_allowed = true;
                        child.close_blocked_reason = None;
                    }
                }
            }
            work.active_agents = work
                .agents
                .iter()
                .filter(|agent| agent.status_category == "active")
                .count();
            work.blocked_agents = work
                .agents
                .iter()
                .filter(|agent| agent.status_category == "blocked")
                .count();
            if work.blocked_agents > 0 {
                work.lifecycle_state = "active".to_string();
                work.status_category = "blocked".to_string();
                work.status_text = if work.blocked_agents == 1 {
                    "1 blocked agent".to_string()
                } else {
                    format!("{} blocked agents", work.blocked_agents)
                };
            } else if work.active_agents == 0 && work.lifecycle_state == "active" {
                work.lifecycle_state = "paused".to_string();
                work.status_category = "idle".to_string();
                if work.status_text.trim().is_empty()
                    || work.status_text.ends_with(" active agent")
                    || work.status_text.ends_with(" active agents")
                {
                    work.status_text = "Paused".to_string();
                }
                work.next_action = None;
            }
        }
        projection.active_agents = projection
            .agents
            .iter()
            .filter(|agent| agent.status_category == "active")
            .count();
        projection.blocked_agents = projection
            .agents
            .iter()
            .filter(|agent| agent.status_category == "blocked")
            .count();
        if projection.blocked_agents > 0 {
            projection.status_category = "blocked".to_string();
            projection.status_text = if projection.blocked_agents == 1 {
                "1 blocked agent".to_string()
            } else {
                format!("{} blocked agents", projection.blocked_agents)
            };
        } else if projection.active_agents == 0 {
            projection.status_category = "idle".to_string();
            projection.status_text = "Paused".to_string();
            projection.next_action = None;
        } else {
            projection.status_text = if projection.active_agents == 1 {
                "1 active agent".to_string()
            } else {
                format!("{} active agents", projection.active_agents)
            };
        }
        drop(cache);
        state
            .active_work_projection_payload_cache
            .borrow_mut()
            .remove(tab_id);
    }

    /// Merge one disk-watcher payload into the already materialized Active
    /// Work cache without touching Session, WorkItems, journal, Git, or hook
    /// health stores. The watcher has already paid to load `current.json`, so
    /// its per-agent state is fresh; the cache retains the expensive history
    /// and enrichment assembled by the background projection builder.
    #[cfg(test)]
    pub(crate) fn merge_workspace_projection_into_cached_active_work(
        &self,
        project_root: &Path,
        fresh: &gwt_core::workspace_projection::WorkspaceProjection,
    ) {
        let Some(tab_id) = self
            .tabs
            .iter()
            .find(|tab| projection_worktree_paths_match(&tab.project_root, project_root))
            .map(|tab| tab.id.clone())
        else {
            return;
        };
        let mut cache = self
            .project_state_for_tab(&tab_id)
            .expect("open project state")
            .active_work_projection_cache
            .borrow_mut();
        self.invalidate_workspace_projection_patch(&tab_id);
        if let Some(projection) = cache.get_mut(&tab_id) {
            merge_workspace_projection_membership_cache_only(
                projection,
                project_root,
                fresh.clone(),
            );
        } else {
            // A watcher can win the race with the first full background
            // materialization. Seed the cache from its authoritative current-state
            // membership instead of falling back to possibly stale live-session
            // bookkeeping. `WorkspaceProjection` contains no historical Session,
            // Work, or journal vectors, so this cold-cache construction is bounded
            // by visible membership.
            let mut projection = active_work_projection_from_saved_with_journal(
                fresh.clone(),
                Vec::new(),
                Vec::new(),
                None,
            );
            assign_and_merge_workspace_groups_cache_only(
                &mut projection.active_works,
                project_root,
            );
            cache.insert(tab_id.clone(), projection);
        }
        if let (Some(view), Some(tab)) = (cache.get_mut(&tab_id), self.tab(&tab_id)) {
            attach_agent_names(view, &agent_names_for_tab(tab));
        }
        drop(cache);
        // The prepared payload is an immutable serialization of the previous
        // structured snapshot. Keep the two caches coherent: until the latest
        // background generation commits, FrontendReady/tab-change must use the
        // bounded structured fallback instead of replaying pre-patch bytes.
        self.project_state_for_tab(&tab_id)
            .expect("open project state")
            .active_work_projection_payload_cache
            .borrow_mut()
            .remove(&tab_id);
    }

    /// Rebuild the cache for the project whose background completion just
    /// arrived. Completion events can belong to an inactive tab; rebuilding
    /// only the active tab leaves the target cache stale, while tab-change is
    /// intentionally cache-only to keep the GUI event path process-free.
    ///
    /// Issue #4406 AC-3: the rebuild itself reads the home works.json, every
    /// session ledger TOML and one execution diagnosis per Work row, so it runs
    /// off the GUI event loop. This only asks for it; the result arrives as
    /// [`crate::UserEvent::ActiveWorkProjectionRefreshed`].
    pub(crate) fn refresh_active_work_projection_for_project_root(
        &self,
        project_root: &Path,
    ) -> Vec<OutboundEvent> {
        self.schedule_active_work_projection_refresh(project_root, None);
        Vec::new()
    }

    /// Release projection state owned by a closed tab. A duplicate tab keeps
    /// the shared parsed Work cache, but pending work captured from the closed
    /// tab is discarded. Closing the final tab releases the repository-scale
    /// decoded projection and its prepared wire payload immediately.
    pub(crate) fn discard_active_work_projection_for_closed_tab(
        &self,
        tab_id: &str,
        project_root: &Path,
        project_still_open: bool,
    ) {
        if let Some(state) = self
            .project_states
            .values()
            .find(|state| state.context.tab_id == tab_id)
        {
            state
                .active_work_projection_cache
                .borrow_mut()
                .remove(tab_id);
            state
                .active_work_projection_payload_cache
                .borrow_mut()
                .remove(tab_id);
        }

        let mut broker = self.active_work_projection_refresh.borrow_mut();
        if project_still_open {
            for (key, project) in &mut broker.projects {
                if projection_worktree_paths_match(key, project_root)
                    && project
                        .pending
                        .as_ref()
                        .is_some_and(|(_, input)| input.tab_id == tab_id)
                {
                    project.pending = None;
                }
            }
            return;
        }
        broker
            .projects
            .retain(|key, _| !projection_worktree_paths_match(key, project_root));
        broker
            .pending_cache_evictions
            .insert(project_root.to_path_buf());
        drop(broker);
        self.drain_pending_work_items_cache_evictions();
    }

    /// Eviction is deliberately `try_lock`-only because a repository-scale
    /// Work parse owns this mutex on a background worker. If it is busy, the
    /// close request remains in the broker and the worker completion retries
    /// after releasing the cache lock.
    fn drain_pending_work_items_cache_evictions(&self) {
        use std::sync::TryLockError;

        let mut broker = self.active_work_projection_refresh.borrow_mut();
        broker.pending_cache_evictions.retain(|root| {
            let Some(state) = self
                .project_states
                .values()
                .find(|state| projection_worktree_paths_match(&state.context.project_root, root))
            else {
                return false;
            };
            let mut cache = match state.work_items_cache.try_lock() {
                Ok(cache) => cache,
                Err(TryLockError::Poisoned(error)) => error.into_inner(),
                Err(TryLockError::WouldBlock) => return true,
            };
            cache.evict(root);
            false
        });
    }

    /// Capture what rebuilding `project_root`'s Active Work projection needs.
    /// `None` when no open tab owns the project — nothing to refresh.
    pub(crate) fn active_work_projection_refresh_job(
        &self,
        project_root: &Path,
    ) -> Option<ActiveWorkProjectionJob> {
        let tab = self
            .tabs
            .iter()
            .find(|tab| projection_worktree_paths_match(&tab.project_root, project_root))?;
        Some(self.active_work_projection_job(&tab.id, tab))
    }

    /// Issue #4406: install a projection rebuilt off the GUI event loop and
    /// dispatch it to the owning project if its captured generation is still open. Pure bookkeeping — the
    /// disk work already happened in [`run_active_work_projection_refresh`].
    pub(crate) fn apply_active_work_projection_refresh(
        &mut self,
        refreshed: ActiveWorkProjectionRefreshed,
    ) -> Vec<OutboundEvent> {
        let ActiveWorkProjectionRefreshed {
            context,
            tab_id,
            view,
            completed,
            load_error,
        } = refreshed;
        if !completed || !self.project_context_is_current(&context) {
            return Vec::new();
        }
        if let Some(error) = load_error {
            return self.handle_workspace_state_load_failed(&context.project_root, error);
        }
        let mut view = view;
        if let (Some(view), Some(tab)) = (view.as_mut(), self.tab(&tab_id)) {
            attach_agent_names(view, &agent_names_for_tab(tab));
            view.local_agent_activity =
                self.retain_current_local_agent_activity(&tab_id, view.local_agent_activity.take());
        }
        self.recheck_workspace_state_after_projection(&context.project_root);
        let mut events = Vec::new();
        {
            self.invalidate_workspace_projection_patch(&tab_id);
            self.project_state_for_tab(&tab_id)
                .expect("open project state")
                .active_work_projection_payload_cache
                .borrow_mut()
                .remove(&tab_id);
            let mut cache = self
                .project_state_for_tab(&tab_id)
                .expect("open project state")
                .active_work_projection_cache
                .borrow_mut();
            match view.as_ref() {
                Some(view) => {
                    cache.insert(tab_id.clone(), view.clone());
                }
                None => {
                    cache.remove(&tab_id);
                }
            }
        }
        if let Some(view) = view {
            events.push(OutboundEvent::project(
                context.project_key,
                BackendEvent::ActiveWorkProjection {
                    projection: Box::new(view),
                },
            ));
        }
        events
    }

    pub(crate) fn active_work_projection_broadcast_for_tab(
        &self,
        tab_id: &str,
    ) -> Option<OutboundEvent> {
        let project_root = self.tab(tab_id)?.project_root.clone();
        self.schedule_active_work_projection_refresh(&project_root, None);
        None
    }

    /// Issue #3783: lifecycle acknowledgements must not enter the disk-backed
    /// projection builder. The authoritative Work/Session files are updated by
    /// the close finalizer and their normal background refresh replaces this
    /// cache snapshot after the acknowledgement is already on the wire.
    pub(crate) fn cached_active_work_projection_broadcast_for_tab(
        &self,
        tab_id: &str,
    ) -> Option<OutboundEvent> {
        let tab = self.tab(tab_id)?;
        let has_cached_projection = self.project_state_for_tab(tab_id).is_some_and(|state| {
            state
                .active_work_projection_cache
                .borrow()
                .contains_key(tab_id)
        });
        let has_live_session = self
            .active_agent_sessions
            .values()
            .any(|session| session.tab_id == tab_id);
        if !has_cached_projection && !has_live_session {
            return None;
        }
        let cached_projection = self.project_state_for_tab(tab_id).and_then(|state| {
            state
                .active_work_projection_cache
                .borrow()
                .get(tab_id)
                .map(|cached| {
                    bounded_active_work_projection_snapshot(cached, cached.board_refs.clone())
                })
        });
        let mut projection = cached_projection
            .unwrap_or_else(|| self.in_memory_active_work_projection_for_tab(tab_id, tab));
        projection.local_agent_activity = self
            .retain_current_local_agent_activity(tab_id, projection.local_agent_activity.take());
        Some(OutboundEvent::project(
            self.project_key_for_tab(tab_id)?.clone(),
            BackendEvent::ActiveWorkProjectionPatch {
                projection: Box::new(projection),
            },
        ))
    }

    /// Hydrate the explicitly selected project, including an empty projection
    /// when it has neither saved state nor live agent sessions.
    pub(super) fn active_work_projection_broadcast_on_tab_change(
        &self,
        tab_id: &str,
    ) -> Option<OutboundEvent> {
        let tab = self.tab(tab_id)?;
        if self.dispatch_cached_active_work_projection(
            tab_id,
            super::DispatchTarget::Project(self.project_key_for_tab(tab_id)?.clone()),
        ) {
            return None;
        }
        self.schedule_active_work_projection_refresh(&tab.project_root, None);
        let projection = self.in_memory_active_work_projection_for_tab(tab_id, tab);
        Some(OutboundEvent::project(
            self.project_key_for_tab(tab_id)?.clone(),
            BackendEvent::ActiveWorkProjection {
                projection: Box::new(projection),
            },
        ))
    }

    /// Issue #4406: capture everything [`build_active_work_projection`] reads
    /// out of the GUI runtime, so the disk-bound build can run on a blocking
    /// thread instead of the event loop.
    pub(crate) fn active_work_projection_job(
        &self,
        tab_id: &str,
        tab: &ProjectTabRuntime,
    ) -> ActiveWorkProjectionJob {
        ActiveWorkProjectionJob {
            context: self.project_context(tab_id).expect("open project context"),
            tab_id: tab_id.to_string(),
            tab_title: tab.title.clone(),
            agent_names: agent_names_for_tab(tab),
            project_root: tab.project_root.clone(),
            sessions: self
                .active_agent_sessions
                .values()
                .filter(|session| session.tab_id == tab_id)
                .cloned()
                .collect(),
            local_agent_candidates: self.local_agent_activity_candidates(tab_id),
            local_agent_owner: self.local_agent_activity_owner(tab_id),
            running_windows: self.running_projection_windows(),
            sessions_dir: self.sessions_dir.clone(),
            issue_link_cache_dir: self.issue_link_cache_dir.clone(),
            known_branch_refs: self.work_known_branch_refs.get(&tab.project_root).cloned(),
            merged_branches: self
                .project_state_for_tab(tab_id)
                .expect("open project state")
                .work_merged_branches
                .get(&tab.project_root)
                .cloned(),
            cleanup_ready_branches: self
                .work_cleanup_ready_branches
                .get(&tab.project_root)
                .cloned(),
            dirty_branches: self.work_dirty_branches.get(&tab.project_root).cloned(),
            live_process_branches: self
                .work_live_process_branches
                .get(&tab.project_root)
                .cloned(),
            pr_titles: self.work_pr_titles.get(&tab.project_root).cloned(),
            ai_summaries: self.work_ai_summaries.get(&tab.project_root).cloned(),
            tip_subjects: self.work_tip_subjects.get(&tab.project_root).cloned(),
            local_worktree_branches: self
                .local_worktree_branches
                .borrow()
                .get(&tab.project_root)
                .cloned(),
            work_items_cache: Arc::clone(
                &self
                    .project_state_for_tab(tab_id)
                    .expect("open project state")
                    .work_items_cache,
            ),
            session_ledger_cache: Arc::clone(&self.session_ledger_cache),
        }
    }

    #[cfg(test)]
    pub(crate) fn handle_workspace_projection_changed_events(
        &mut self,
        project_root: &Path,
        projection: &gwt_core::workspace_projection::WorkspaceProjection,
    ) -> Vec<OutboundEvent> {
        self.queue_workspace_projection_patch(project_root, Box::new(projection.clone()));
        Vec::new()
    }

    pub(crate) fn queue_workspace_projection_patch(
        &self,
        project_root: &Path,
        projection: Box<gwt_core::workspace_projection::WorkspaceProjection>,
    ) {
        let Some(context) = self.project_context_for_root(project_root) else {
            return;
        };
        self.invalidate_workspace_projection_patch(&context.tab_id);
        let state = self.project_state(&context).expect("current project");
        state
            .workspace_projection_requested_revision
            .set(state.workspace_projection_revision.get());
        if state.workspace_patch_running.get().is_some() {
            // The disk watcher supplies complete current membership. Only the
            // newest waiting snapshot can pass this project's revision fence.
            state.workspace_patch_pending.replace(Some(projection));
            return;
        }
        self.spawn_workspace_projection_patch(context, state, projection);
    }

    pub(crate) fn finish_workspace_projection_patch(
        &self,
        context: &ProjectContext,
        revision: u64,
    ) {
        let Some(state) = self.project_state(context) else {
            return;
        };
        if state.workspace_patch_running.get() != Some(revision) {
            return;
        }
        state.workspace_patch_running.set(None);
        let Some(pending) = state.workspace_patch_pending.take() else {
            return;
        };
        if state.workspace_projection_requested_revision.get()
            == state.workspace_projection_revision.get()
        {
            self.spawn_workspace_projection_patch(context.clone(), state, pending);
        } else {
            // A close or another accepted update superseded even the newest
            // queued membership. Re-read canonical state as the stale fence does.
            crate::spawn_workspace_projection_reload(
                &self.blocking_tasks,
                self.proxy.clone(),
                context.clone(),
            );
        }
    }

    fn spawn_workspace_projection_patch(
        &self,
        context: ProjectContext,
        state: &super::ProjectRuntimeState,
        projection: Box<gwt_core::workspace_projection::WorkspaceProjection>,
    ) {
        let revision = state.workspace_projection_revision.get();
        state.workspace_patch_running.set(Some(revision));
        let mut cached = state
            .active_work_projection_cache
            .borrow()
            .get(&context.tab_id)
            // The incoming projection replaces the root Board refs.
            .map(watcher::WatcherCachedProjection::capture);
        if let Some(cached) = cached.as_mut() {
            cached.projection.local_agent_activity = self.retain_current_local_agent_activity(
                &context.tab_id,
                cached.projection.local_agent_activity.take(),
            );
        }
        let windows = self.workspace_projection_title_windows();
        let input = watcher::WorkspaceProjectionPatchInput {
            revision,
            context: context.clone(),
            cached,
            fresh: projection,
            sessions: self.active_agent_sessions.values().cloned().collect(),
            windows,
            running_windows: self.running_projection_windows(),
            agent_names: self
                .tab(&context.tab_id)
                .map(agent_names_for_tab)
                .unwrap_or_default(),
            window_generations: self
                .window_lifecycle_generations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
        };
        let proxy = self.proxy.clone().for_project(context.clone());
        self.blocking_tasks.spawn_reading(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                watcher::prepare_workspace_projection_patch(input)
            }))
            .unwrap_or_else(|_| Err("workspace watcher preparation panicked".into()));
            match result {
                Ok(prepared) => proxy.send(UserEvent::WorkspaceProjectionPatchPrepared(Box::new(
                    prepared,
                ))),
                Err(error) => {
                    tracing::warn!(%error, "workspace watcher patch preparation failed");
                    proxy.send(UserEvent::WorkspaceProjectionPatchFailed { context, revision });
                }
            }
        });
    }

    pub(crate) fn invalidate_workspace_projection_patch(&self, tab_id: &str) {
        if let Some(tab) = self.tab(tab_id) {
            if let Some(project) = self
                .active_work_projection_refresh
                .borrow_mut()
                .projects
                .get_mut(&tab.project_root)
            {
                project.memo = None;
                project.close_cache_current = false;
            }
        }
        if let Some(state) = self.project_state_for_tab(tab_id) {
            state
                .workspace_projection_revision
                .set(state.workspace_projection_revision.get().wrapping_add(1));
        }
    }

    pub(crate) fn apply_workspace_projection_patch(
        &mut self,
        mut prepared: WorkspaceProjectionPatchPrepared,
    ) -> Option<PreparedActiveWorkDispatch> {
        if !self.project_context_is_current(&prepared.context) {
            return None;
        }
        self.finish_workspace_projection_patch(&prepared.context, prepared.revision);
        let state = self.project_state(&prepared.context)?;
        if state.workspace_projection_revision.get() != prepared.revision {
            // Another accepted producer owns the current cache. Reload from the
            // canonical files instead of replaying a stale watcher snapshot.
            if state.workspace_projection_requested_revision.get() == prepared.revision {
                crate::spawn_workspace_projection_reload(
                    &self.blocking_tasks,
                    self.proxy.clone(),
                    prepared.context.clone(),
                );
            }
            return None;
        }
        if self.retain_current_local_agent_activity(
            &prepared.context.tab_id,
            prepared.projection.local_agent_activity.clone(),
        ) != prepared.projection.local_agent_activity
        {
            // Revision fences Work membership; runtime identity can retire
            // independently while this already serialized watcher is queued.
            self.schedule_active_work_projection_refresh(&prepared.context.project_root, None);
            return None;
        }
        let tab_id = prepared.context.tab_id.clone();
        let mut cache = state.active_work_projection_cache.borrow_mut();
        if let Some(cached) = cache.get_mut(&tab_id) {
            prepared.restore_histories(cached);
        }
        let replaced = cache.insert(tab_id.clone(), prepared.projection);
        drop(cache);
        // The outgoing snapshot can own a large Board ref history.
        if let Some(replaced) = replaced {
            self.blocking_tasks.spawn(move || drop(replaced));
        }
        state
            .active_work_projection_payload_cache
            .borrow_mut()
            .remove(&tab_id);
        self.invalidate_workspace_projection_patch(&tab_id);
        let mut titles_changed = false;
        for (id, title, detail) in prepared.title_updates {
            let generation = self
                .window_lifecycle_generations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&id)
                .copied();
            if generation != prepared.window_generations.get(&id).copied() {
                continue;
            }
            let Some(address) = self.window_lookup.get(&id).cloned() else {
                continue;
            };
            let Some(tab) = self.tab_mut(&address.tab_id) else {
                continue;
            };
            let Some(window) = tab.workspace.window(&address.raw_id) else {
                continue;
            };
            if prepared.title_baselines.get(&id)
                != Some(&(
                    window.dynamic_title.clone(),
                    window.dynamic_title_detail.clone(),
                ))
            {
                continue;
            }
            if tab
                .workspace
                .set_dynamic_title_with_detail(&address.raw_id, title, detail)
            {
                titles_changed = true;
                self.invalidate_workspace_projection_patch(&address.tab_id);
            }
        }
        if titles_changed {
            self.proxy.send(UserEvent::ProjectDispatch {
                context: prepared.context.clone(),
                events: vec![self.workspace_state_broadcast(&prepared.context)],
            });
        }
        Some(PreparedActiveWorkDispatch {
            context: prepared.context,
            payload: prepared.payload,
            profile: ActiveWorkProjectionProfile::default(),
        })
    }
}

/// Issue #4406: a GUI-runtime snapshot the Active Work projection is rebuilt
/// from, off the event loop.
pub(crate) struct ActiveWorkProjectionJob {
    pub(crate) context: ProjectContext,
    pub(crate) tab_id: String,
    pub(crate) project_root: PathBuf,
    tab_title: String,
    agent_names: HashMap<String, String>,
    sessions: Vec<ActiveAgentSession>,
    local_agent_candidates: Vec<LocalAgentActivityCandidate>,
    local_agent_owner: Option<gwt::daemon_subscriber::ProjectOwnerIdentity>,
    /// Window ids whose PTY is running — the Shell Work status derivation
    /// (SPEC-2359 US-80) that used to read `window_pty_statuses` directly.
    running_windows: HashSet<String>,
    sessions_dir: PathBuf,
    issue_link_cache_dir: PathBuf,
    known_branch_refs: Option<HashSet<String>>,
    merged_branches: Option<HashMap<String, gwt_core::timestamp::UtcTimestamp>>,
    cleanup_ready_branches: Option<HashMap<String, String>>,
    dirty_branches: Option<HashSet<String>>,
    live_process_branches: Option<HashSet<String>>,
    pr_titles: Option<HashMap<String, String>>,
    ai_summaries: Option<HashMap<String, String>>,
    tip_subjects: Option<HashMap<String, String>>,
    local_worktree_branches: Option<HashSet<String>>,
    work_items_cache: Arc<Mutex<gwt_core::workspace_projection::WorkItemsCache>>,
    session_ledger_cache: Arc<Mutex<crate::session_ledger_cache::SessionLedgerCache>>,
}

/// The outcome of [`run_active_work_projection_refresh`], installed on the GUI
/// event loop by [`AppRuntime::apply_active_work_projection_refresh`].
#[derive(Debug, Clone)]
pub(crate) struct ActiveWorkProjectionRefreshed {
    pub(crate) context: ProjectContext,
    pub(crate) tab_id: String,
    pub(crate) view: Option<gwt::ActiveWorkProjectionView>,
    /// False when the rebuild never finished (it panicked off-thread). The
    /// cached projection then stands instead of the rail going blank.
    pub(crate) completed: bool,
    pub(crate) load_error: Option<gwt_core::WorkspaceStateLoadError>,
}

/// Rebuild one tab's Active Work projection. Runs off the GUI event loop.
pub(crate) fn run_active_work_projection_refresh(
    job: ActiveWorkProjectionJob,
) -> ActiveWorkProjectionRefreshed {
    let (view, load_error) = match build_active_work_projection(&job) {
        Ok(view) => (view, None),
        Err(error) => (
            None,
            Some(crate::workspace_state_load_error(&job.project_root, error)),
        ),
    };
    ActiveWorkProjectionRefreshed {
        context: job.context.clone(),
        tab_id: job.tab_id.clone(),
        view,
        completed: true,
        load_error,
    }
}

/// A poisoned projection cache still holds a usable snapshot: the build only
/// ever reads through it, so recovering beats losing the whole Workspace rail.
pub(super) fn lock_recover<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// SPEC-2359 / SPEC-3170: materialize the Workspace rail for one tab from the
/// captured runtime state plus the home projection files.
fn build_active_work_projection(
    job: &ActiveWorkProjectionJob,
) -> gwt_core::error::Result<Option<gwt::ActiveWorkProjectionView>> {
    #[cfg(test)]
    FULL_ACTIVE_WORK_PROJECTION_BUILDS.with(|count| count.set(count.get() + 1));
    let sessions = job.sessions.iter().collect::<Vec<_>>();
    let local_activity = observe_local_agent_activity(
        &job.context,
        &job.local_agent_candidates,
        &job.sessions_dir,
        job.local_agent_owner.as_ref(),
    );
    let saved_projection =
        gwt_core::workspace_projection::load_workspace_projection(&job.project_root)?;
    let work_items =
        lock_recover(&job.work_items_cache).load_or_synthesize_shared(&job.project_root)?;
    // SPEC-2359 Phase W-15 (FR-379/FR-382): the Workspace list is the
    // union of existing worktrees and unclosed records, independent of
    // live agents and of whether the project was ever launched here. When
    // no projection has been saved yet (fresh home / never-launched
    // project) but Work records exist (e.g. worktree backfill), synthesize
    // a default projection so the records still surface.
    // Issue #4234: borrow the cache's `Arc` instead of taking an owned deep
    // copy. A repository-scale works.json costs megabytes per copy, and this
    // build runs on every rail refresh for the life of the process.
    let loaded_projection = saved_projection.or_else(|| {
        (!work_items.0.work_items.is_empty()).then(|| {
            gwt_core::workspace_projection::WorkspaceProjection::default_for_project(
                &job.project_root,
            )
        })
    });
    if let Some(projection) = loaded_projection {
        let mut projection = projection;
        let had_saved_agents = !projection.agents.is_empty();
        let cleanup_candidate = workspace_cleanup_candidate_for_projection(&projection, &sessions);
        merge_active_sessions_into_projection(
            &mut projection,
            sessions.iter().copied(),
            gwt_core::timestamp::UtcTimestamp::now(),
        );
        let updated_at = gwt_core::timestamp::UtcTimestamp::now();
        retain_live_workspace_agents(&mut projection, &sessions, updated_at);
        // SPEC-2359 US-80 (FR-428): derive each Shell Work's status from its
        // live PTY — running → Active, otherwise (exited or post-restart) →
        // Idle — so the rail never shows a dead shell as Active.
        projection
            .reconcile_shell_status(|window_id| job.running_windows.contains(window_id), None);
        if had_saved_agents && !projection.has_current_agents() {
            projection.reset_idle_identity(&job.tab_title, updated_at);
        }
        #[cfg(test)]
        ACTIVE_WORK_PROJECTION_JOURNAL_LOADS.with(|count| count.set(count.get() + 1));
        let journal_entries =
            gwt_core::workspace_projection::load_recent_workspace_journal_entries(
                &job.project_root,
                WORKSPACE_OVERVIEW_JOURNAL_LIMIT,
            )
            .unwrap_or_default()
            .iter()
            .map(workspace_journal_entry_view_from_entry)
            .collect::<Vec<_>>();
        #[cfg(test)]
        ACTIVE_WORK_PROJECTION_SESSION_LEDGER_LOADS.with(|count| count.set(count.get() + 1));
        let agent_sessions = lock_recover(&job.session_ledger_cache).load_shared(&job.sessions_dir);
        let session_index = work_session_index(agent_sessions.iter().map(Arc::as_ref));
        // Issue #3611: resumability is answered from the background merge
        // scan's branch snapshot. Probing branches here would spawn Git
        // once per Session on the event-loop thread.
        let resume_branches = ResumeBranchIndex::scanned(job.known_branch_refs.as_ref());
        // Issue #8121: one decode of the owner ledger store for every row
        // diagnosed by this build. Dropped with the build, never reused.
        let owner_ledgers = gwt::cli::execution_state::ProjectionOwnerLedgerCache::default();
        // Current and WorkItems share the stable Project State identity.
        // The exact worktree is an event destination, never a second
        // WorkItems discovery root.
        // The `Arc` handle keeps this projection alive for the whole read even
        // if a later refresh replaces the cache entry, so the borrow never
        // outlives what it points at (Issue #4234).
        let workspaces = work_items
            .0
            .work_items
            .iter()
            .map(|item| {
                workspace_work_item_view_from_item_with_owner_ledgers(
                    item,
                    &session_index,
                    resume_branches,
                    Some(&owner_ledgers),
                    None,
                )
            })
            .collect::<Vec<_>>();
        let mut view = active_work_projection_from_saved_with_journal(
            projection,
            journal_entries,
            workspaces,
            cleanup_candidate,
        );
        // Issue #4172: one ledger read for the whole projection instead of
        // one per Work row, so hook health stops scaling with Work count.
        #[cfg(test)]
        ACTIVE_WORK_PROJECTION_HOOK_SNAPSHOT_LOADS.with(|count| count.set(count.get() + 1));
        let hook_failures = ManagedHookFailureSnapshot::read();
        view.managed_hook_health = managed_hook_health_view_for_project(
            &job.project_root,
            &job.sessions_dir,
            &sessions,
            &hook_failures,
        );
        // SPEC-2359 W16-2 (FR-389): group Works sharing a canonical
        // branch into one Workspace row before the ledger attach, so the
        // attach / identity-collapse / cap run once per Workspace.
        assign_and_merge_workspace_groups_impl(
            &mut view.active_works,
            &job.project_root,
            Some(&session_index),
            Some(&owner_ledgers),
        );
        // SPEC-2359 Phase W-16 (FR-402): attach the machine-local session
        // ledger to each Workspace (branch) row so sessions surface even
        // when works.json never recorded an agent for the branch.
        attach_registry_sessions_to_active_works(
            &mut view.active_works,
            agent_sessions.iter().map(Arc::as_ref),
            gwt_core::repo_hash::detect_repo_hash(&job.project_root),
            &session_index,
            resume_branches,
        );
        attach_managed_hook_health_to_active_works(
            &mut view.active_works,
            &job.sessions_dir,
            &sessions,
            &hook_failures,
        );
        // SPEC-2359 W-15 (FR-386): "safe to delete" badge inputs — the
        // background merge-scan cache plus the recorded PR state.
        let dirty_branches = job.dirty_branches.as_ref();
        mark_merged_active_works(
            &mut view.active_works,
            job.merged_branches.as_ref(),
            dirty_branches,
        );
        // SPEC-3075: fill the rail summary — PR title (top), then the
        // AI-polished summary (FR-006), then the raw branch tip commit
        // subject for Works with no recorded purpose (all from background
        // scan caches).
        apply_work_summary_external_sources(
            &mut view.active_works,
            job.pr_titles.as_ref(),
            job.ai_summaries.as_ref(),
            job.tip_subjects.as_ref(),
        );
        // SPEC-2359 W16-3 (FR-390): "Remote" rows — branch known only
        // from fetched refs, no local worktree (cache lookup only).
        mark_remote_only_active_works(&mut view.active_works, job.local_worktree_branches.as_ref());
        let cleanup_ready_branches = job.cleanup_ready_branches.as_ref();
        let live_process_branches = job.live_process_branches.as_ref();
        if view.cleanup_candidate.as_ref().is_some_and(|candidate| {
            cleanup_candidate_has_live_process(candidate, live_process_branches)
        }) {
            view.cleanup_candidate = None;
        }
        mark_workspace_cleanup_candidates(
            &mut view.active_works,
            cleanup_ready_branches,
            dirty_branches,
            &sessions,
            live_process_branches,
        );
        drop_pm_works(&mut view);
        view.board_predecessors = board_predecessors(&work_items.0.work_items);
        attach_active_work_issue_numbers(
            &mut view.active_works,
            &work_items.0.work_items,
            agent_sessions.iter().map(Arc::as_ref),
            gwt_core::repo_hash::detect_repo_hash(&job.project_root),
            &super::knowledge::load_issue_branch_links(
                &job.project_root,
                &job.issue_link_cache_dir,
            ),
        );
        attach_agent_names(&mut view, &job.agent_names);
        view.local_agent_activity = local_activity;
        return Ok(Some(view));
    }

    // Issue #4172: same single ledger read for the live-session projection.
    #[cfg(test)]
    ACTIVE_WORK_PROJECTION_HOOK_SNAPSHOT_LOADS.with(|count| count.set(count.get() + 1));
    let hook_failures = ManagedHookFailureSnapshot::read();
    let mut view = Some(
        active_work_projection_from_live_sessions(
            &job.tab_id,
            &job.tab_title,
            &sessions,
            managed_hook_health_view_for_project(
                &job.project_root,
                &job.sessions_dir,
                &sessions,
                &hook_failures,
            ),
        )
        .unwrap_or_else(|| empty_active_work_projection_view(&job.tab_id, &job.tab_title)),
    );
    if let Some(view) = view.as_mut() {
        #[cfg(test)]
        ACTIVE_WORK_PROJECTION_SESSION_LEDGER_LOADS.with(|count| count.set(count.get() + 1));
        let agent_sessions = lock_recover(&job.session_ledger_cache).load_shared(&job.sessions_dir);
        attach_active_work_issue_numbers(
            &mut view.active_works,
            &[],
            agent_sessions.iter().map(Arc::as_ref),
            gwt_core::repo_hash::detect_repo_hash(&job.project_root),
            &super::knowledge::load_issue_branch_links(
                &job.project_root,
                &job.issue_link_cache_dir,
            ),
        );
        attach_managed_hook_health_to_active_works(
            &mut view.active_works,
            &job.sessions_dir,
            &sessions,
            &hook_failures,
        );
    }
    if let Some(view) = view.as_mut() {
        attach_agent_names(view, &job.agent_names);
        view.local_agent_activity = local_activity;
    }
    Ok(view)
}

#[cfg(test)]
thread_local! {
    static FULL_ACTIVE_WORK_PROJECTION_BUILDS: std::cell::Cell<usize> =
        const { std::cell::Cell::new(0) };
    static ACTIVE_WORK_PROJECTION_HOOK_SNAPSHOT_LOADS: std::cell::Cell<usize> =
        const { std::cell::Cell::new(0) };
    static ACTIVE_WORK_PROJECTION_JOURNAL_LOADS: std::cell::Cell<usize> =
        const { std::cell::Cell::new(0) };
    static ACTIVE_WORK_PROJECTION_SESSION_LEDGER_LOADS: std::cell::Cell<usize> =
        const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(super) fn reset_full_active_work_projection_builds() {
    FULL_ACTIVE_WORK_PROJECTION_BUILDS.with(|count| count.set(0));
}

#[cfg(test)]
pub(super) fn full_active_work_projection_builds() -> usize {
    FULL_ACTIVE_WORK_PROJECTION_BUILDS.with(std::cell::Cell::get)
}

#[cfg(test)]
pub(super) fn local_agent_activity_refresh_is_running(
    runtime: &super::AppRuntime,
    project_root: &Path,
) -> bool {
    runtime
        .active_work_projection_refresh
        .borrow()
        .projects
        .get(project_root)
        .is_some_and(|project| lock_recover(&project.local_activity_refresh).running)
}

// Logical loader invocations, in hook snapshot / journal / Session ledger order.
// The hook snapshot includes the shared error ledger; these are not OS read counts.
#[cfg(test)]
pub(super) fn active_work_projection_shared_loads() -> [usize; 3] {
    [
        ACTIVE_WORK_PROJECTION_HOOK_SNAPSHOT_LOADS.with(std::cell::Cell::get),
        ACTIVE_WORK_PROJECTION_JOURNAL_LOADS.with(std::cell::Cell::get),
        ACTIVE_WORK_PROJECTION_SESSION_LEDGER_LOADS.with(std::cell::Cell::get),
    ]
}

/// Project the Window-owned identity without changing provider or Work grouping.
pub(super) fn attach_agent_names(
    view: &mut gwt::ActiveWorkProjectionView,
    names: &HashMap<String, String>,
) {
    for agent in view
        .agents
        .iter_mut()
        .chain(view.unassigned_agents.iter_mut())
    {
        agent.agent_name = names.get(&agent.session_id).cloned();
    }
    for work in &mut view.active_works {
        for agent in work.agents.iter_mut().chain(
            work.works
                .iter_mut()
                .flat_map(|child| child.agents.iter_mut()),
        ) {
            agent.agent_name = names.get(&agent.session_id).cloned();
        }
    }
}

fn agent_names_for_tab(tab: &ProjectTabRuntime) -> HashMap<String, String> {
    tab.workspace
        .persisted()
        .windows
        .iter()
        .filter_map(|window| Some((window.session_id.clone()?, window.agent_name.clone()?)))
        .collect()
}

pub(super) use gwt::project_runtime::workspace::non_empty_workspace_text;
#[cfg(test)]
pub(super) use gwt::project_runtime::workspace::{
    save_resumed_workspace_projection, save_start_work_workspace_projection,
};

#[cfg(test)]
mod bounded_cache_merge_tests {
    use super::*;

    #[test]
    fn roster_sweep_shares_only_requests_pending_before_the_read() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let dir = temp.path().join("ledger");
        let reads = RosterLedgerReads::default();
        let first = reads.request();
        let second = reads.request();
        let foreign = reads.request();
        let mut later = None;
        let initial = reads
            .load(first, &dir, |_| {
                later = Some(reads.request());
                Ok(Vec::new())
            })
            .unwrap();
        let shared = reads
            .load(second, &dir, |_| panic!("duplicate sweep"))
            .unwrap();
        assert!(Arc::ptr_eq(&initial, &shared));
        let current = reads
            .load(later.unwrap(), &dir, |_| Ok(Vec::new()))
            .unwrap();
        assert!(!Arc::ptr_eq(&current, &initial));
        let other = reads
            .load(foreign, temp.path(), |_| Ok(Vec::new()))
            .unwrap();
        assert!(!Arc::ptr_eq(&other, &current));
    }

    #[test]
    fn roster_sweep_retries_failures_and_releases_unused_results() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let reads = RosterLedgerReads::default();
        let first = reads.request();
        let second = reads.request();
        assert!(reads
            .load(first, temp.path(), |_| Err(
                std::io::ErrorKind::PermissionDenied.into()
            ))
            .is_err());
        let retry = reads.load(second, temp.path(), |_| Ok(Vec::new())).unwrap();
        let weak = Arc::downgrade(&retry);
        drop(retry);
        assert!(weak.upgrade().is_none());
    }

    /// Issue #8121: each project resolved the folder of every record again.
    #[cfg(unix)]
    #[test]
    fn roster_folders_are_resolved_once_for_all_projects() {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let base = dunce::canonicalize(temp.path()).unwrap();
        let [own, other, link] = ["own", "other", "alias"].map(|name| base.join(name));
        std::fs::create_dir(&own).unwrap();
        std::fs::create_dir(&other).unwrap();
        symlink(&own, &link).unwrap();
        let folders = Mutex::default();
        let is = |root: &Path, path: &Path| {
            let before = ROSTER_FOLDERS_RESOLVED.with(std::cell::Cell::get);
            let matched = roster_folder_is(root, path, &folders);
            let resolved = ROSTER_FOLDERS_RESOLVED.with(std::cell::Cell::get) - before;
            (matched, resolved)
        };
        assert_eq!(is(&own, &link), (true, 1));
        assert_eq!(is(&other, &link), (false, 0));
        assert_eq!(is(&own, &own), (true, 1));
        let gone = base.join("gone");
        assert_eq!(is(&own, &gone), (false, 1));
        assert_eq!(
            is(&gone, &gone),
            (true, 0),
            "a folder that is gone is itself"
        );

        // A folder that leads elsewhere is seen with the next comparison.
        std::fs::remove_file(&link).unwrap();
        symlink(&other, &link).unwrap();
        lock_recover(&folders).since = None;
        assert_eq!(is(&own, &link), (false, 1));
        assert_eq!(is(&other, &link), (true, 0));
    }

    #[test]
    fn roster_compares_only_changed_sessions_with_the_project() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let root = dunce::canonicalize(temp.path()).unwrap().join("own");
        std::fs::create_dir(&root).unwrap();
        let session = |path: &Path| {
            Arc::new(gwt_agent::Session::new(
                path,
                "work",
                gwt_agent::AgentId::Codex,
            ))
        };
        let mut sessions = vec![session(&root), session(temp.path()), session(&root)];
        let compare = |hash, sessions: &[Arc<gwt_agent::Session>]| {
            let before = ROSTER_SESSIONS_COMPARED.with(std::cell::Cell::get);
            let own = roster_project_sessions(&root, hash, sessions)
                .into_iter()
                .map(|session| session.id.clone())
                .collect::<Vec<_>>();
            let compared = ROSTER_SESSIONS_COMPARED.with(std::cell::Cell::get) - before;
            (own, compared)
        };
        let own = vec![sessions[0].id.clone(), sessions[2].id.clone()];
        assert_eq!(compare(None, &sessions), (own.clone(), 3));
        assert_eq!(compare(None, &sessions), (own, 0));

        // A record that was read again is compared again, and so is every
        // record once the project has another repository.
        sessions[0] = session(temp.path());
        let own = vec![sessions[2].id.clone()];
        assert_eq!(compare(None, &sessions), (own.clone(), 1));
        assert_eq!(compare(Some("moved"), &sessions), (own, 3));
    }

    #[test]
    fn roster_assignment_summaries_keep_both_projects_without_claiming_liveness() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let roots = [temp.path().join("Alpha"), temp.path().join("Beta")];
        for root in &roots {
            std::fs::create_dir_all(root).unwrap();
        }
        let context = ProjectContext {
            tab_id: "alpha".into(),
            project_key: gwt_core::paths::project_scope_hash(&roots[0]),
            generation: 1,
            project_root: roots[0].clone(),
        };
        let sessions: Vec<_> = roots
            .iter()
            .enumerate()
            .map(|(index, root)| {
                let mut session = gwt_agent::Session::new(root, "work", gwt_agent::AgentId::Codex);
                session.id = format!("session-{index}");
                session.agent_member_id = Some("same-member".into());
                session.project_state_root = Some(root.clone());
                session.repo_hash = Some(gwt_core::paths::project_scope_hash(root).to_string());
                session.status = gwt_agent::AgentStatus::Running;
                Arc::new(session)
            })
            .collect();
        let assignments: Vec<gwt::agent_names::AgentMemberAssignment> = roots
            .iter()
            .enumerate()
            .map(|(index, root)| {
                serde_json::from_value(serde_json::json!({
                    "project_key": gwt_core::paths::project_scope_hash(root).to_string(),
                    "reservation_id": format!("reservation-{index}"),
                    "session_id": format!("session-{index}"),
                    "issue_number": if index == 0 { Some(4777) } else { None },
                    "spec_number": null, "delivery_id": null,
                    "host_pid": 1, "host_started_at": 1,
                }))
                .unwrap()
            })
            .collect();
        let views = assignments
            .iter()
            .map(|assignment| {
                agent_roster_assignment_view(&context, "same-member", assignment, &sessions, None)
            })
            .collect::<std::io::Result<Vec<_>>>()
            .unwrap();
        let views = serde_json::to_value(views).unwrap();
        assert_eq!(views[0]["project_name"], "Alpha");
        assert_eq!(views[1]["project_name"], "Beta");
        assert_eq!(views[0]["issue_number"], 4777);
        assert!(views[1]["issue_number"].is_null());
        assert_eq!(views[1]["state"], "Running");
        let unknown = agent_roster_assignment_view(
            &context,
            "different-member",
            &assignments[1],
            &sessions,
            None,
        )
        .unwrap();
        let unknown = serde_json::to_value(unknown).unwrap();
        assert_eq!(unknown["project_name"], "Unknown project");
        assert_eq!(unknown["state"], "Unknown");
    }

    #[test]
    fn roster_view_uses_current_project_records_without_legacy_files() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let root = temp.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        let context = ProjectContext {
            tab_id: "project".into(),
            project_key: gwt_core::paths::project_scope_hash(&root),
            generation: 1,
            project_root: root.clone(),
        };
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let initial = gwt::agent_names::read_project_roster(&root, &sessions).unwrap();
        let read = || agent_roster_view(&context, &[], &[], true, &sessions).unwrap();
        assert_eq!(read().revision, initial.revision);
        let saved = gwt::agent_names::mutate_project_roster(
            &root,
            &sessions,
            gwt::agent_names::AgentRosterAction::Rename {
                member_id: initial.members[0].agent_member_id.clone(),
                name: "Updated member".into(),
            },
            Some(initial.revision),
        )
        .unwrap();
        let fresh = read();
        assert_eq!(fresh.revision, saved.revision);
        assert_eq!(fresh.members[0].member.name, "Updated member");
        let machine = gwt::agent_registry::path();
        let state = gwt::pm_registry::pm_prefs_path_for_repo_path(&root);
        assert!(machine.is_file() && state.is_file());
        assert!(!machine.with_file_name("agent-registry.json").exists());
        assert!(!state.with_file_name("pm.json").exists());
        // work-slots FR-027: places gwt makes are not shown as agents.
        gwt::agent_names::ensure_places(3).unwrap();
        let roster = gwt::agent_names::read_project_roster(&root, &sessions).unwrap();
        let places = roster.members.iter().filter(|member| member.place);
        assert_eq!((roster.enabled_count(), places.count()), (3, 2));
        assert_eq!(read().members.len(), 1);
        // Fewer: the ones that never held work go, the registered one stays.
        gwt::agent_names::ensure_places(20).unwrap();
        let before = std::fs::read(&machine).unwrap();
        gwt::agent_names::ensure_places(2).unwrap();
        let roster = gwt::agent_names::read_project_roster(&root, &sessions).unwrap();
        let places = roster.members.iter().filter(|member| member.place);
        assert_eq!((roster.enabled_count(), places.count()), (2, 1));
        assert_eq!(roster.members[0].name, "Updated member");
        // The file from before puts every place back.
        std::fs::write(&machine, before).unwrap();
        let roster = gwt::agent_names::read_project_roster(&root, &sessions).unwrap();
        assert_eq!(roster.enabled_count(), 20);
        gwt::agent_names::ensure_places(1).unwrap();
        gwt::agent_names::ensure_places(1).unwrap();
        let roster = gwt::agent_names::read_project_roster(&root, &sessions).unwrap();
        assert_eq!(roster.enabled_count(), 1);
        assert_eq!(roster.members[0].name, "Updated member");
    }

    /// work-slots FR-007: a place that only held a conversation without an
    /// Issue is named by that conversation's record and by nothing else.
    #[test]
    fn a_place_that_a_conversation_names_is_not_taken_back() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let root = temp.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        gwt::agent_names::read_project_roster(&root, &sessions).unwrap();
        gwt::agent_names::ensure_places(6).unwrap();
        let ids = || {
            gwt::agent_names::read_project_roster(&root, &sessions)
                .unwrap()
                .members
                .into_iter()
                .map(|member| member.agent_member_id)
                .collect::<Vec<_>>()
        };
        let all = ids();
        // While the records cannot be read, nothing goes.
        assert!(!sessions.exists());
        std::fs::create_dir_all(sessions.parent().unwrap()).unwrap();
        std::fs::write(&sessions, "").unwrap();
        assert!(gwt::agent_names::ensure_places(2).is_err());
        std::fs::remove_file(&sessions).unwrap();
        assert_eq!(ids(), all);

        let mut talk = gwt_agent::Session::new(&root, "work", gwt_agent::AgentId::Codex);
        talk.agent_member_id = all.last().cloned();
        talk.save(&sessions).unwrap();
        gwt::agent_names::ensure_places(2).unwrap();
        assert_eq!(ids(), [all[0].clone(), all[5].clone()]);
    }

    #[test]
    fn roster_view_rejects_unreadable_registry_instead_of_fabricating_history() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let root = temp.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        let context = ProjectContext {
            tab_id: "project".into(),
            project_key: gwt_core::repo_hash::compute_path_hash(&root),
            generation: 1,
            project_root: root,
        };
        let path = gwt::agent_registry::path();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"invalid registry").unwrap();
        let result = agent_roster_view(
            &context,
            &[],
            &[],
            true,
            &gwt_core::paths::gwt_sessions_dir(),
        );
        assert!(
            result.is_err(),
            "unreadable registry must refuse the entire roster"
        );
        std::fs::write(gwt::agent_registry::path(), br#"{"schema_version":2,"phase":"prepared","revision":1,"roster":null,"profiles":{},"sources":{},"pm_projects":{}}"#).unwrap();
        gwt::agent_registry::SessionMemberSnapshot::load().expect("valid Prepared registry");
        let result = agent_roster_view(
            &context,
            &[],
            &[],
            true,
            &gwt_core::paths::gwt_sessions_dir(),
        );
        assert!(
            result.is_err(),
            "Prepared registry must refuse even with no Sessions"
        );
        std::fs::write(gwt::agent_registry::path(), br#"{"schema_version":2,"phase":"active","revision":1,"roster":null,"profiles":{},"sources":{},"pm_projects":{}}"#).unwrap();
        let snapshot = gwt::agent_registry::SessionMemberSnapshot::load().unwrap();
        let uninitialized = snapshot.project_snapshot(&context.project_key).unwrap();
        assert!(uninitialized.agent_roster.is_none());
        let error = agent_roster_view_from_snapshot(
            &context,
            &uninitialized,
            &[],
            &[],
            true,
            &gwt_core::paths::gwt_sessions_dir(),
            Some(&snapshot),
            true,
        )
        .expect_err("a valid but uninitialized snapshot must return an error without panicking");
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("not initialized"));
    }

    // History-only fixtures supply synthetic profiles directly to the projector.
    fn fixture_roster_view(
        context: &ProjectContext,
        prefs: &gwt::SchedulerPrefs,
        sessions: &[Arc<gwt_agent::Session>],
        entries: &[gwt_core::coordination::BoardEntry],
        past_complete: bool,
        sessions_dir: &Path,
    ) -> std::io::Result<gwt::AgentRosterView> {
        let snapshot = gwt::agent_registry::SessionMemberSnapshot::load()?;
        agent_roster_view_from_snapshot(
            context,
            prefs,
            sessions,
            entries,
            past_complete,
            sessions_dir,
            Some(&snapshot),
            true,
        )
    }

    // Issue #7649 AC-1: a history row names the reasoning the session was
    // launched with and the execution environment its tool runs on.
    #[test]
    fn roster_history_records_reasoning_and_execution_environment() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let root = temp.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        let context = ProjectContext {
            tab_id: "project-tab".into(),
            project_key: gwt_core::repo_hash::compute_path_hash(&root),
            generation: 1,
            project_root: root.clone(),
        };
        gwt::execution_environments::mutate(|store| {
            store.register_account("codex");
            store.environments[0].name = "Codex pool".into();
            store.environments[0].runtime.model = Some("environment-model".into());
            Ok(())
        })
        .unwrap();
        let roster: gwt::agent_names::AgentRoster = serde_json::from_value(serde_json::json!({"schema_version":1,"revision":1,"members":[{
            "agent_member_id":"member-1","agent_id":"codex","name":"One","enabled":true,"created_at":"2026-10-25T00:00:00Z"
        }]})).unwrap();
        let prefs = gwt::SchedulerPrefs {
            agent_roster: Some(roster),
            ..Default::default()
        };
        let mut codex = gwt_agent::Session::new(&root, "own", gwt_agent::AgentId::Codex);
        codex.agent_member_id = Some("member-1".into());
        codex.reasoning_level = Some("high".into());
        let mut unregistered = codex.clone();
        unregistered.id = "unregistered-tool".into();
        unregistered.agent_id = gwt_agent::AgentId::ClaudeCode;
        unregistered.reasoning_level = None;
        let history = |session: gwt_agent::Session| {
            serde_json::to_value(
                fixture_roster_view(
                    &context,
                    &prefs,
                    &[Arc::new(session)],
                    &[],
                    true,
                    &gwt_core::paths::gwt_sessions_dir(),
                )
                .unwrap()
                .members
                .remove(0)
                .history
                .remove(0),
            )
            .unwrap()
        };
        let recorded = history(codex);
        assert_eq!(recorded["reasoning"], "high");
        assert_eq!(recorded["environment"], "Codex pool");
        // The reason beside it is about the account the Session runs on.
        let (_, second) =
            gwt::execution_environments::mutate(|store| store.add_pool_account("codex")).unwrap();
        let mut on_second = unregistered.clone();
        on_second.agent_id = gwt_agent::AgentId::Codex;
        on_second.execution_account = Some(gwt_agent::session::ExecutionAccount {
            account_id: second.id.clone(),
            env_key: "CODEX_HOME".into(),
            credential_home: second.credential_home.clone(),
            owner_identity: None,
        });
        assert_eq!(history(on_second.clone())["environment"], second.name);
        on_second.execution_account.as_mut().unwrap().account_id = "codex".into();
        assert_eq!(history(on_second)["environment"], "Codex pool");
        assert!(
            recorded["model"].is_null() && !recorded.to_string().contains("environment-model"),
            "Issue #4777 AC-HIST1: a model saved on the environment is not the session's own"
        );
        // Issue #9052: a model that stood in is named with the requested one.
        let mut substituted = unregistered.clone();
        substituted.model = Some("fable".into());
        for (used, shown) in [
            (
                Some("claude-opus-5-6"),
                "claude-opus-5-6 (instead of fable)",
            ),
            (None, "Tool default (instead of fable)"),
        ] {
            substituted.model_substitution = Some(gwt_agent::ModelSubstitution {
                requested: "fable".into(),
                used: used.map(str::to_string),
            });
            assert_eq!(history(substituted.clone())["model"], shown);
        }
        // A tool with no registered environment stays unknown.
        let unknown = history(unregistered);
        assert!(unknown["reasoning"].is_null());
        assert!(unknown["environment"].is_null());
    }

    // Issue #4777 AC-HO1/AC-HO2: a history belongs to a named project and
    // repository. A folder whose remote changed keeps its earlier sessions,
    // whose issue numbers are not this repository's.
    #[test]
    fn roster_history_names_its_repository_and_separates_another_ones_issues() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let root = temp.path().join("Alpha");
        std::fs::create_dir_all(&root).unwrap();
        let context = || ProjectContext {
            tab_id: "project-tab".into(),
            project_key: gwt_core::paths::project_scope_hash(&root),
            generation: 1,
            project_root: root.clone(),
        };
        let roster: gwt::agent_names::AgentRoster = serde_json::from_value(serde_json::json!({"schema_version":1,"revision":1,"members":[{
            "agent_member_id":"member-1","agent_id":"codex","name":"One","enabled":true,"created_at":"2026-10-25T00:00:00Z"
        }]})).unwrap();
        let prefs = gwt::SchedulerPrefs {
            agent_roster: Some(roster),
            ..Default::default()
        };
        let view = |sessions: &[Arc<gwt_agent::Session>]| {
            serde_json::to_value(
                fixture_roster_view(
                    &context(),
                    &prefs,
                    sessions,
                    &[],
                    true,
                    &gwt_core::paths::gwt_sessions_dir(),
                )
                .unwrap(),
            )
            .unwrap()
        };
        // Without a readable GitHub remote the repository stays unknown.
        let unknown = view(&[]);
        assert_eq!(unknown["project_name"], "Alpha");
        assert!(unknown["repository"].is_null());

        for args in [
            vec!["init", "-q"],
            vec![
                "remote",
                "add",
                "origin",
                "https://github.com/acme/alpha.git",
            ],
        ] {
            assert!(gwt_core::process::hidden_command("git")
                .args(args)
                .current_dir(&root)
                .status()
                .unwrap()
                .success());
        }
        let cached = gwt::issue_cache::issue_cache_root_for_repo_path_or_detached(&root).join("42");
        std::fs::create_dir_all(&cached).unwrap();
        std::fs::write(cached.join("meta.json"), r#"{"title":"Fix the list"}"#).unwrap();
        let mut own = gwt_agent::Session::new(&root, "own", gwt_agent::AgentId::Codex);
        own.id = "own".into();
        own.agent_member_id = Some("member-1".into());
        own.agent_name = Some("One".into());
        own.linked_issue_number = Some(42);
        let mut earlier = own.clone();
        earlier.id = "earlier".into();
        earlier.repo_hash = Some(
            gwt_core::repo_hash::compute_repo_hash("https://github.com/acme/before.git")
                .to_string(),
        );
        let view = view(&[Arc::new(own), Arc::new(earlier)]);
        assert_eq!(view["repository"], "acme/alpha");
        let member = &view["members"][0];
        assert_eq!(member["issue_count"], 2, "#42 in each repository");
        let other = |id: &str| {
            member["history"]
                .as_array()
                .unwrap()
                .iter()
                .find(|item| item["session_id"] == id)
                .unwrap()["other_repository"]
                .clone()
        };
        assert_eq!(other("own"), false);
        assert_eq!(other("earlier"), true);
        let titles: std::collections::HashMap<_, _> =
            (member["history"].as_array().unwrap().iter())
                .map(|item| (item["session_id"].as_str().unwrap(), &item["title"]))
                .collect();
        assert_eq!(titles["own"], "Fix the list", "a task is told by its title");
        assert_ne!(
            titles["earlier"], "Fix the list",
            "not another repository's"
        );
        let past = &view["past_contributors"][0];
        assert_eq!(past["issue_numbers"], serde_json::json!([42]));
        assert_eq!(
            past["other_repository_issue_numbers"],
            serde_json::json!([42])
        );
    }

    #[test]
    fn roster_history_uses_proven_legacy_session_alias_for_implementation_role() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let root = temp.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        let context = ProjectContext {
            tab_id: "project".into(),
            project_key: gwt_core::paths::project_scope_hash(&root),
            generation: 1,
            project_root: root.clone(),
        };
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let mut legacy = gwt_agent::Session::new(&root, "work/legacy", gwt_agent::AgentId::Codex);
        legacy.agent_name = Some("Maple".into());
        legacy.linked_issue_number = Some(4777);
        legacy.update_status(gwt_agent::AgentStatus::Stopped);
        legacy.save(&sessions).unwrap();
        let mut prefs = serde_json::to_value(gwt::SchedulerPrefs::default()).unwrap();
        prefs["agent_roster"] = serde_json::json!({"schema_version":1,"revision":1,"members":[{
            "agent_member_id":legacy.id,"origin_session_id":legacy.id,"agent_id":"codex","name":"Maple",
            "created_at":legacy.created_at.to_rfc3339()
        }]});
        gwt::save_scheduler_prefs(
            &gwt::scheduler_prefs_path_for_repo_path(&root),
            &serde_json::from_value(prefs).unwrap(),
        )
        .unwrap();
        gwt::agent_names::read_project_roster(&root, &sessions).unwrap();
        let mut unrelated = legacy.clone();
        unrelated.id = "unresolved".into();
        // work-slots AC-011: two sessions of an agent that is not registered
        // any more. The list still opens, and the old name stays on one row.
        let gone = |id: &str, issue: u64| {
            let mut session = legacy.clone();
            session.id = id.into();
            session.agent_member_id = Some("gone".into());
            session.agent_name = Some("Old name".into());
            session.linked_issue_number = Some(issue);
            Arc::new(session)
        };
        let gone = [gone("gone-1", 11), gone("gone-2", 12)];
        let view = agent_roster_view(
            &context,
            &[
                Arc::new(legacy),
                Arc::new(unrelated),
                gone[0].clone(),
                gone[1].clone(),
            ],
            &[],
            true,
            &sessions,
        )
        .unwrap();
        let history = &view.members[0].history;
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].role.as_deref(), Some("implementation"));
        let old: Vec<_> = view
            .past_contributors
            .iter()
            .filter(|past| past.name == "Old name")
            .collect();
        assert_eq!(old.len(), 1);
        assert_eq!(old[0].issue_numbers, [11, 12]);
        // FR-020: the history lists each of those sessions by its task.
        let earlier: Vec<_> = (view.earlier_history.iter())
            .map(|item| (item.session_id.as_str(), item.issue_number))
            .collect();
        assert_eq!(earlier.len(), 3);
        for expected in [
            ("gone-1", Some(11)),
            ("gone-2", Some(12)),
            ("unresolved", Some(4777)),
        ] {
            assert!(earlier.contains(&expected), "{earlier:?}");
        }
        assert_eq!(view.earlier_unlisted, 0);
    }

    // work-slots FR-020: a project with thousands of sessions lists the newest
    // ones and tells how many more it holds.
    #[test]
    fn a_long_history_lists_the_newest_sessions_and_counts_the_rest() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let root = temp.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        let context = ProjectContext {
            tab_id: "project".into(),
            project_key: gwt_core::paths::project_scope_hash(&root),
            generation: 1,
            project_root: root.clone(),
        };
        let roster = serde_json::from_value(serde_json::json!({
            "schema_version": 1, "revision": 1, "members": [],
        }))
        .unwrap();
        let prefs = gwt::SchedulerPrefs {
            agent_roster: Some(roster),
            ..Default::default()
        };
        let first = gwt_agent::Session::new(&root, "work/one", gwt_agent::AgentId::Codex);
        let sessions: Vec<_> = (0..EARLIER_HISTORY_LISTED + 3)
            .map(|index| {
                let mut session = first.clone();
                session.id = format!("session-{index}");
                session.created_at = first.created_at + time::Duration::minutes(index as i64);
                session.agent_name = Some("Sample Worker".into());
                Arc::new(session)
            })
            .collect();
        let view = fixture_roster_view(
            &context,
            &prefs,
            &sessions,
            &[],
            true,
            &gwt_core::paths::gwt_sessions_dir(),
        )
        .unwrap();
        assert_eq!(view.earlier_history.len(), EARLIER_HISTORY_LISTED);
        assert_eq!(
            view.earlier_history[0].session_id,
            sessions.last().unwrap().id
        );
        assert_eq!(view.earlier_unlisted, 3);
        // What the old names still say is about sessions told already.
        assert!(!view.past_contributors.is_empty());
        assert!(view.past_contributors.iter().all(|item| item.recorded));
    }

    #[test]
    fn roster_history_uses_project_and_member_identity_and_retains_legacy_contributors_without_posts(
    ) {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let root = temp.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        let context = ProjectContext {
            tab_id: "project-tab".into(),
            project_key: gwt_core::repo_hash::compute_path_hash(&root),
            generation: 1,
            project_root: root.clone(),
        };
        let roster: gwt::agent_names::AgentRoster = serde_json::from_value(serde_json::json!({"schema_version":1,"revision":1,"members":[{
            "agent_member_id":"member-1","agent_id":"claude","name":"Current name","enabled":true,"created_at":"2026-10-25T00:00:00Z"
        }]})).unwrap();
        let mut own = gwt_agent::Session::new(&root, "own", gwt_agent::AgentId::Codex);
        own.agent_member_id = Some("member-1".into());
        own.agent_name = Some("Recorded name".into());
        own.model = Some("recorded-model".into());
        own.linked_issue_number = Some(4777);
        let own_id = own.id.clone();
        let mut other = own.clone();
        other.id = "other-member".into();
        other.agent_member_id = Some("member-2".into());
        other.linked_issue_number = Some(5016);
        let mut foreign = own.clone();
        foreign.id = "foreign".into();
        foreign.project_state_root = Some(temp.path().join("other-project"));
        foreign.worktree_path = temp.path().join("other-project");
        foreign.linked_issue_number = Some(9999);
        let mut legacy = own.clone();
        legacy.id = "legacy".into();
        legacy.agent_member_id = None;
        legacy.agent_name = Some("Legacy".into());
        legacy.linked_issue_number = Some(4499);
        let sessions = [own, other, foreign, legacy]
            .into_iter()
            .map(Arc::new)
            .collect::<Vec<_>>();
        let mut prefs = gwt::SchedulerPrefs {
            agent_roster: Some(roster.clone()),
            ..Default::default()
        };
        let saved: gwt::SchedulerLaunchProfile = serde_json::from_value(serde_json::json!({
            "agent_id":"claude", "agent_member_id":"member-1", "model":"saved-model",
            "reasoning":"high", "runtime_target":"Docker", "docker_service":"worker",
            "skip_permissions":false
        }))
        .unwrap();
        prefs.set_launch_profile_pool(vec![saved.clone()]);
        let view = fixture_roster_view(
            &context,
            &prefs,
            &sessions,
            &[],
            true,
            &gwt_core::paths::gwt_sessions_dir(),
        )
        .unwrap();
        assert_eq!(view.members[0].issue_count, Some(1));
        assert_eq!(view.members[0].history.len(), 1);
        assert_eq!(view.members[0].history[0].session_id, own_id);
        let history = serde_json::to_value(&view.members[0].history[0]).unwrap();
        assert_eq!(history["name"], "Recorded name");
        assert_eq!(history["provider"], "codex");
        assert_eq!(history["model"], "recorded-model");
        assert_eq!(history["role"], "implementation");
        let mut legacy_payload = history.clone();
        for key in ["name", "provider", "model", "role"] {
            legacy_payload.as_object_mut().unwrap().remove(key);
        }
        let legacy_payload: gwt::AgentAssignmentHistoryView =
            serde_json::from_value(legacy_payload).unwrap();
        assert!(
            legacy_payload.name.is_none()
                && legacy_payload.provider.is_none()
                && legacy_payload.model.is_none()
                && legacy_payload.role.is_none()
        );
        assert_eq!(view.members[0].member.name, "Current name");
        assert_eq!(view.members[0].provider.as_deref(), Some("claude"));
        let mut member_payload = serde_json::to_value(&view.members[0]).unwrap();
        assert_eq!(
            member_payload["saved_manual_profile"],
            serde_json::to_value(&saved).unwrap()
        );
        let revision = member_payload["saved_manual_revision"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(revision.starts_with("manual-profile-v1:"));
        assert_eq!(revision.len(), "manual-profile-v1:".len() + 64);
        let mut changed = prefs.clone();
        let member = &mut changed.agent_roster.as_mut().unwrap().members[0];
        member.name = "Renamed".into();
        changed.agent_roster.as_mut().unwrap().revision += 1;
        changed.launch_profiles[0].prefer_for = vec!["bug".into()];
        let projected_revision = |prefs: &gwt::SchedulerPrefs| {
            serde_json::to_value(
                fixture_roster_view(
                    &context,
                    prefs,
                    &sessions,
                    &[],
                    true,
                    &gwt_core::paths::gwt_sessions_dir(),
                )
                .unwrap()
                .members
                .remove(0),
            )
            .unwrap()["saved_manual_revision"]
                .clone()
        };
        assert_eq!(projected_revision(&changed), revision);
        changed.launch_profiles[0].reasoning = Some("medium".into());
        assert_ne!(projected_revision(&changed), revision);
        changed.launch_profiles[0].reasoning = saved.reasoning.clone();
        assert_eq!(
            projected_revision(&changed),
            revision,
            "content identity, not chronological order"
        );
        member_payload
            .as_object_mut()
            .unwrap()
            .remove("saved_manual_revision");
        member_payload
            .as_object_mut()
            .unwrap()
            .remove("saved_manual_profile");
        let legacy_member: gwt::AgentRosterMemberView =
            serde_json::from_value(member_payload).unwrap();
        assert!(legacy_member.saved_manual_profile.is_none());
        assert!(serde_json::to_value(legacy_member).unwrap()["saved_manual_revision"].is_null());
        // Missing legacy facts stay unknown, never borrow the current member.
        let mut unknown = sessions[0].as_ref().clone();
        unknown.agent_name = None;
        unknown.model = None;
        prefs.launch_profiles[0].agent_member_id = Some("another-member".into());
        let unknown_view = fixture_roster_view(
            &context,
            &prefs,
            &[Arc::new(unknown)],
            &[],
            true,
            &gwt_core::paths::gwt_sessions_dir(),
        )
        .unwrap();
        let history = serde_json::to_value(&unknown_view.members[0].history[0]).unwrap();
        assert!(history["name"].is_null());
        assert!(history["model"].is_null());
        assert!(unknown_view.members[0].saved_manual_profile.is_none());
        assert!(
            serde_json::to_value(&unknown_view.members[0]).unwrap()["saved_manual_revision"]
                .is_null()
        );
        let legacy = view
            .past_contributors
            .iter()
            .find(|entry| entry.session_id == "legacy")
            .expect("exact ledger contributor remains visible without Board posts");
        assert_eq!(legacy.issue_numbers, [4499]);
        assert_eq!(legacy.post_count, Some(0));
        assert!(!view
            .past_contributors
            .iter()
            .any(|entry| entry.session_id == "foreign"));

        // History uses the Session's recorded role and exit receipt, not its
        // current member settings or a later Session update timestamp.
        let projected_history = |session: gwt_agent::Session| {
            serde_json::to_value(
                fixture_roster_view(
                    &context,
                    &prefs,
                    &[Arc::new(session)],
                    &[],
                    true,
                    &gwt_core::paths::gwt_sessions_dir(),
                )
                .unwrap()
                .members
                .remove(0)
                .history
                .remove(0),
            )
            .unwrap()
        };
        let mut recorded = sessions[0].as_ref().clone();
        recorded.status = gwt_agent::AgentStatus::Stopped;
        let exited_at = recorded.created_at + time::Duration::seconds(60);
        recorded.last_exited_at = Some(exited_at);
        recorded.updated_at = exited_at + time::Duration::seconds(60);
        let stopped = projected_history(recorded.clone());
        assert_eq!(stopped["role"], "implementation");
        assert_eq!(stopped["started_at"], recorded.created_at.to_rfc3339());
        assert_eq!(stopped["ended_at"], exited_at.to_rfc3339());
        assert_eq!(stopped["result"], "Stopped");
        recorded.status = gwt_agent::AgentStatus::Interrupted;
        assert_eq!(
            projected_history(recorded.clone())["ended_at"],
            exited_at.to_rfc3339()
        );
        recorded.last_exited_at = None;
        assert!(projected_history(recorded.clone())["ended_at"].is_null());
        recorded.status = gwt_agent::AgentStatus::Running;
        recorded.last_exited_at = Some(exited_at);
        assert!(projected_history(recorded.clone())["ended_at"].is_null());
        recorded.review_dispatch = true;
        assert_eq!(projected_history(recorded.clone())["role"], "review");
        recorded.project_state_root = Some(root);
        recorded.worktree_path =
            gwt_core::paths::gwt_project_dir(&context.project_key).join("pm/worktree");
        assert_eq!(projected_history(recorded)["role"], "pm");
    }

    fn retired_activity_fixture(
        temp_root: &Path,
    ) -> (
        AppRuntime,
        ProjectContext,
        gwt::ActiveWorkProjectionView,
        Arc<str>,
    ) {
        let root = temp_root.join("project");
        std::fs::create_dir_all(&root).unwrap();
        let tab = ProjectTabRuntime {
            id: "tab-1".into(),
            title: "Repo".into(),
            project_root: root,
            kind: gwt::ProjectKind::Git,
            workspace: gwt::WindowRegistry::from_persisted(gwt::empty_workspace_state()),
            migration_pending: false,
            main_worktree_root_cache: Arc::new(std::sync::OnceLock::new()),
        };
        let runtime = super::super::tests::sample_runtime(temp_root, vec![tab], Some("tab-1"));
        let context = runtime.project_context("tab-1").unwrap();
        let mut view = empty_active_work_projection_view("tab-1", "Repo");
        view.local_agent_activity = Some(gwt::LocalAgentActivityView {
            project_key: context.project_key.to_string(),
            host_id: format!("{}:old-runtime", std::process::id()),
            observed_at: "2026-10-24T00:00:00Z".into(),
            agents: Some(vec![gwt::LocalAgentActivityAgentView {
                window_id: "tab-1::retired".into(),
                session_id: "retired-session".into(),
                runtime_incarnation: 7,
                issue_number: Some(4777),
                is_pm: false,
                current_task: None,
                next_trigger: None,
                user_action: None,
                review_dispatch: false,
                agent_name: None,
                verification: None,
            }]),
        });
        let payload: Arc<str> = Arc::from(
            serde_json::to_string(&BackendEvent::ActiveWorkProjection {
                projection: Box::new(view.clone()),
            })
            .unwrap(),
        );
        let state = runtime.project_state_for_tab("tab-1").unwrap();
        state
            .active_work_projection_cache
            .borrow_mut()
            .insert("tab-1".into(), view.clone());
        state
            .active_work_projection_payload_cache
            .borrow_mut()
            .insert("tab-1".into(), payload.clone());
        (runtime, context, view, payload)
    }

    #[test]
    fn local_agent_activity_replay_preserves_unknown_without_requiring_a_new_timestamp() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (mut runtime, context, mut view, _) = retired_activity_fixture(temp.path());
        runtime.blocking_tasks = super::super::BlockingTaskSpawner::queued().0;
        let mut known = view.local_agent_activity.take().unwrap();
        known.agents = Some(Vec::new());
        view.local_agent_activity = Some(known.clone());
        let payload: Arc<str> = Arc::from(
            serde_json::to_string(&BackendEvent::ActiveWorkProjection {
                projection: Box::new(view.clone()),
            })
            .unwrap(),
        );
        let state = runtime.project_state_for_tab("tab-1").unwrap();
        state
            .active_work_projection_cache
            .borrow_mut()
            .insert("tab-1".into(), view);
        state
            .active_work_projection_payload_cache
            .borrow_mut()
            .insert("tab-1".into(), payload.clone());
        let refresh = runtime
            .active_work_projection_refresh
            .borrow_mut()
            .projects
            .entry(context.project_root)
            .or_default()
            .local_activity_refresh
            .clone();
        let unknown = gwt::LocalAgentActivityView {
            agents: None,
            ..known.clone()
        };
        lock_recover(&refresh).latest = Some(unknown.clone());

        assert!(
            runtime
                .retain_current_local_agent_activity("tab-1", Some(known.clone()))
                .is_none(),
            "a cached measurement cannot replace Unknown, including a timestamp tie"
        );
        assert_eq!(
            runtime.retain_current_local_agent_activity("tab-1", Some(unknown.clone())),
            Some(unknown)
        );
        assert!(
            !runtime.prepared_active_work_dispatch_is_current("tab-1", &payload),
            "a reconnect cannot replay the earlier measured census"
        );

        let newer = gwt::LocalAgentActivityView {
            observed_at: "2026-10-24T00:00:01Z".into(),
            ..known.clone()
        };
        lock_recover(&refresh).latest = Some(newer);
        assert_eq!(
            runtime.retain_current_local_agent_activity("tab-1", Some(known.clone())),
            Some(known),
            "unchanged membership stays usable without redating its measurement"
        );
    }

    #[test]
    fn a_work_build_embeds_the_census_requested_with_it() {
        fn activity(observed_at: &str) -> gwt::LocalAgentActivityView {
            gwt::LocalAgentActivityView {
                project_key: "project".into(),
                host_id: "1:1".into(),
                observed_at: observed_at.into(),
                agents: Some(Vec::new()),
            }
        }
        let refresh = Arc::new(Mutex::new(LocalAgentActivityRefresh {
            running: true,
            latest: Some(activity("previous")),
            ..LocalAgentActivityRefresh::default()
        }));
        // The observer still owns a request: a bounded wait keeps the census
        // the build already has.
        assert_eq!(
            settled_local_agent_activity(&refresh, Duration::from_millis(100)),
            Some(activity("previous"))
        );
        let (reading, build_is_reading) = std::sync::mpsc::channel::<()>();
        let observer = {
            let refresh = Arc::clone(&refresh);
            std::thread::spawn(move || {
                let _ = build_is_reading.recv();
                let mut state = lock_recover(&refresh);
                state.latest = Some(activity("requested"));
                state.running = false;
                state.settled.notify_all();
            })
        };
        let build = std::thread::spawn(move || {
            let _ = reading.send(());
            settled_local_agent_activity(&refresh, Duration::from_secs(120))
        });
        observer.join().unwrap();
        assert_eq!(build.join().unwrap(), Some(activity("requested")));
    }

    #[test]
    fn local_agent_activity_late_prepared_completion_cannot_revive_a_retired_window() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (mut runtime, context, view, payload) = retired_activity_fixture(temp.path());
        let (spawner, tasks) = super::super::BlockingTaskSpawner::queued();
        runtime.blocking_tasks = spawner;
        {
            let mut broker = runtime.active_work_projection_refresh.borrow_mut();
            broker.next_generation = 1;
            let project = broker
                .projects
                .entry(context.project_root.clone())
                .or_default();
            project.latest_generation = 1;
            project.running_generation = Some(1);
        }
        let completion = ActiveWorkProjectionPrepared {
            context: context.clone(),
            project_root: context.project_root.clone(),
            tab_id: "tab-1".into(),
            generation: 1,
            profile: ActiveWorkProjectionProfile::default(),
            local_activity: view.local_agent_activity.clone(),
            result: Ok(Some(PreparedActiveWorkProjection {
                projection: view,
                dispatch: PreparedActiveWorkDispatch {
                    context,
                    payload,
                    profile: ActiveWorkProjectionProfile::default(),
                },
                memo: None,
            })),
            load_error: None,
        };
        let commit = runtime.handle_active_work_projection_prepared(completion);
        assert!(
            commit.prepared_dispatch.is_none(),
            "do not publish the old positive census"
        );
        assert!(
            commit.local_activity.is_none(),
            "retired children stay retired"
        );
        assert_eq!(
            tasks.lock().unwrap().len(),
            2,
            "recapture census independently of the existing Work worker"
        );
    }

    #[test]
    fn local_agent_activity_late_cached_relay_cannot_revive_a_retired_window() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (mut runtime, _, _, payload) = retired_activity_fixture(temp.path());
        let (spawner, tasks) = super::super::BlockingTaskSpawner::queued();
        runtime.blocking_tasks = spawner;
        assert!(!runtime.prepared_active_work_dispatch_is_current("tab-1", &payload));
        assert_eq!(tasks.lock().unwrap().len(), 2);
        assert!(!runtime
            .project_state_for_tab("tab-1")
            .unwrap()
            .active_work_projection_payload_cache
            .borrow()
            .contains_key("tab-1"));
    }

    #[test]
    fn local_agent_activity_current_revision_watcher_cannot_revive_a_retired_window() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (mut runtime, context, view, _) = retired_activity_fixture(temp.path());
        let (spawner, tasks) = super::super::BlockingTaskSpawner::queued();
        runtime.blocking_tasks = spawner;
        let revision = runtime
            .project_state_for_tab("tab-1")
            .unwrap()
            .workspace_projection_revision
            .get();
        let prepared =
            watcher::prepare_workspace_projection_patch(watcher::WorkspaceProjectionPatchInput {
                context: context.clone(),
                revision,
                cached: Some(watcher::WatcherCachedProjection::capture(&view)),
                fresh: Box::new(
                    gwt_core::workspace_projection::WorkspaceProjection::default_for_project(
                        &context.project_root,
                    ),
                ),
                sessions: Vec::new(),
                windows: HashMap::new(),
                running_windows: HashSet::new(),
                agent_names: HashMap::new(),
                window_generations: HashMap::new(),
            })
            .unwrap();
        assert_eq!(
            prepared
                .projection
                .local_agent_activity
                .as_ref()
                .unwrap()
                .agents
                .as_ref()
                .unwrap()
                .len(),
            1
        );
        assert!(
            runtime.apply_workspace_projection_patch(prepared).is_none(),
            "a current-revision watcher must not republish the retired child's positive census"
        );
        assert_eq!(
            tasks.lock().unwrap().len(),
            2,
            "recapture census independently of the existing Work worker"
        );
    }

    #[test]
    fn local_agent_activity_watcher_capture_subtracts_retired_members_without_redating_proof() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (mut runtime, context, view, _) = retired_activity_fixture(temp.path());
        let observed_at = view.local_agent_activity.unwrap().observed_at;
        let (proxy, events) = super::super::AppEventProxy::stub();
        runtime.proxy = proxy;
        let (spawner, tasks) = super::super::BlockingTaskSpawner::queued();
        runtime.blocking_tasks = spawner;
        let fresh = gwt_core::workspace_projection::WorkspaceProjection::default_for_project(
            &context.project_root,
        );
        runtime.handle_workspace_projection_changed_events(&context.project_root, &fresh);
        let task = tasks.lock().unwrap().remove(0);
        task();
        let event = events.lock().unwrap().pop().unwrap();
        let event = match event {
            UserEvent::ProjectCompletion { event, .. } => *event,
            event => event,
        };
        let UserEvent::WorkspaceProjectionPatchPrepared(prepared) = event else {
            panic!("expected a prepared watcher patch");
        };
        let activity = prepared.projection.local_agent_activity.as_ref().unwrap();
        assert!(activity.agents.as_ref().unwrap().is_empty());
        assert_eq!(activity.observed_at, observed_at);
        let dispatch = runtime.apply_workspace_projection_patch(*prepared).unwrap();
        let wire: serde_json::Value = serde_json::from_str(&dispatch.payload).unwrap();
        assert_eq!(
            wire["projection"]["local_agent_activity"]["agents"],
            serde_json::json!([])
        );
        assert_eq!(
            wire["projection"]["local_agent_activity"]["observed_at"],
            observed_at
        );
        let dispose_previous_snapshot = {
            let mut tasks = tasks.lock().unwrap();
            assert_eq!(
                tasks.len(),
                1,
                "an accepted patch only queues disposal of the previous snapshot"
            );
            tasks.pop().unwrap()
        };
        dispose_previous_snapshot();
        assert!(events.lock().unwrap().is_empty());
    }

    #[test]
    fn local_agent_activity_candidate_uses_registered_pm_instead_of_wire_flag() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (mut runtime, context, _, _) = retired_activity_fixture(temp.path());
        let window = runtime
            .tab_mut("tab-1")
            .unwrap()
            .workspace
            .add_window(gwt::WindowPreset::Agent);
        assert!(!window.is_pm, "the stored PM flag is wire-only");
        let window_id = format!("tab-1::{}", window.id);
        runtime.register_window("tab-1", &window.id);
        super::super::tests::init_repo_with_initial_commit(&context.project_root);
        runtime.blocking_tasks = super::super::BlockingTaskSpawner::queued().0;
        let _pane = super::super::tests::attach_live_pm_pane(&mut runtime, &window_id);
        assert!(runtime.active_agent_sessions.contains_key(&window_id));
        assert!(!runtime.tab("tab-1").unwrap().workspace.persisted().windows[0].is_pm);

        let candidates = runtime.local_agent_activity_candidates("tab-1");
        assert_eq!(candidates.len(), 1);
        assert!(
            candidates[0].is_pm,
            "the registered PM must retain its role"
        );

        runtime.sync_pm_session_cache(&context.project_root, None);
        let old_candidates = runtime.local_agent_activity_candidates("tab-1");
        let old =
            observe_local_agent_activity(&context, &old_candidates, &runtime.sessions_dir, None)
                .unwrap();
        assert!(!old.agents.as_ref().unwrap()[0].is_pm);
        // Hold the old census while PM registration reaches the GUI cache.
        runtime
            .active_work_projection_refresh
            .borrow_mut()
            .projects
            .clear();
        let (spawner, tasks) = super::super::BlockingTaskSpawner::queued();
        runtime.blocking_tasks = spawner;
        let prefs = gwt::pm_registry::load_pm_prefs(
            &gwt::pm_registry::pm_prefs_path_for_repo_path(&context.project_root),
        )
        .unwrap();
        let refresh = runtime
            .active_work_projection_refresh
            .borrow_mut()
            .projects
            .entry(context.project_root.clone())
            .or_default()
            .local_activity_refresh
            .clone();
        lock_recover(&refresh).latest = Some(old.clone());
        let identity = runtime.runtimes[&window_id].owner_identity.clone();
        assert!(runtime.refresh_pm_session_cache_for_current_owner(&context, &window_id, &identity));
        let owner = runtime.local_agent_activity_owner("tab-1").unwrap();
        assert_eq!(
            old.host_id,
            format!("{}:{}", owner.pid, owner.host_started_at)
        );
        assert_eq!(
            lock_recover(&refresh).latest.as_ref().unwrap().agents,
            old.agents
        );
        let retained = runtime
            .retain_current_local_agent_activity("tab-1", Some(old.clone()))
            .unwrap();
        assert!(
            retained.agents.as_ref().unwrap().is_empty(),
            "old-role observation must be subtracted"
        );
        assert!(!old.agents.as_ref().unwrap()[0].is_pm);
        assert!(lock_recover(&refresh).pending.as_ref().unwrap().candidates[0].is_pm);
        let scheduled = tasks.lock().unwrap().len();
        assert!(scheduled > 0, "PM identity changes must recapture activity");
        runtime.sync_pm_session_cache(&context.project_root, prefs.registration.as_ref());
        assert_eq!(
            tasks.lock().unwrap().len(),
            scheduled,
            "unchanged PM identity must not enqueue another refresh"
        );
        let current = observe_local_agent_activity(
            &context,
            &runtime.local_agent_activity_candidates("tab-1"),
            &runtime.sessions_dir,
            None,
        )
        .unwrap();
        assert!(current.agents.as_ref().unwrap()[0].is_pm);
        lock_recover(&refresh).latest = Some(current.clone());
        assert_eq!(
            runtime.retain_current_local_agent_activity("tab-1", Some(current.clone())),
            Some(current)
        );
    }

    #[test]
    fn registered_pm_cache_rejects_foreign_owner_projection() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (mut runtime, context, _, _) = retired_activity_fixture(temp.path());
        let window = runtime
            .tab_mut("tab-1")
            .unwrap()
            .workspace
            .add_window(gwt::WindowPreset::Agent);
        let window_id = format!("tab-1::{}", window.id);
        runtime.register_window("tab-1", &window.id);
        super::super::tests::init_repo_with_initial_commit(&context.project_root);
        runtime.blocking_tasks = super::super::BlockingTaskSpawner::queued().0;
        let _pane = super::super::tests::attach_live_pm_pane(&mut runtime, &window_id);
        let owner = runtime.test_project_owners[&context.project_root].clone();
        let current = &runtime.runtimes[&window_id];
        let snapshot = super::super::tests::owner_fixture_block_on(owner.command(
            gwt::project_runtime::events::OwnerCommand::Snapshot {
                id: current.owner_pane_id.clone(),
                incarnation: current.incarnation,
            },
        ))
        .unwrap();
        let snapshot: super::super::RemoteRuntimeSnapshot =
            serde_json::from_value(snapshot).unwrap();
        let client = current.client.clone();
        let foreign_root = temp.path().join("foreign");
        std::fs::create_dir_all(&foreign_root).unwrap();
        let foreign = super::super::tests::owner_fixture_block_on(
            gwt::project_runtime::test_support::ProjectOwnerHarness::start(&foreign_root),
        )
        .unwrap();
        runtime.sync_pm_session_cache(&context.project_root, None);
        assert!(runtime
            .install_remote_owner_projection(
                &context,
                &window_id,
                foreign.client(),
                snapshot.clone(),
                None
            )
            .is_empty());
        assert!(runtime.pm_session_for_root(&context.project_root).is_none());
        assert!(!runtime.local_agent_activity_candidates("tab-1")[0].is_pm);
        runtime.install_remote_owner_projection(&context, &window_id, client, snapshot, None);
        assert!(runtime.local_agent_activity_candidates("tab-1")[0].is_pm);
    }

    #[test]
    fn local_agent_activity_requires_current_child_host_and_incarnation() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let root = temp.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        for args in [
            vec!["init", "-q", "-b", "pm/resident"],
            vec![
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "--allow-empty",
                "-qm",
                "initial",
            ],
            vec!["update-ref", "refs/remotes/origin/trunk", "HEAD"],
            vec![
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/trunk",
            ],
        ] {
            let output = gwt_core::process::hidden_command("git")
                .args(args)
                .current_dir(&root)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        let sessions_dir = temp.path().join("sessions");
        let mut session =
            gwt_agent::Session::new(&root, "work/issue-4777", gwt_agent::AgentId::Codex);
        session.id = "local-activity-session".into();
        session.project_state_root = Some(root.clone());
        session.linked_issue_number = Some(4777);
        session.save(&sessions_dir).unwrap();
        let host_pid = std::process::id();
        let started_at = gwt::process::host_process_start_time(host_pid).unwrap();
        // A host-controlled runtime double uses this test's real process.
        // Historical status is deliberately not evidence of child liveness.
        let mut sidecar = gwt_agent::SessionRuntimeState::new(gwt_agent::AgentStatus::Stopped);
        sidecar.runtime_incarnation = Some(7);
        sidecar.host_started_at = Some(started_at);
        sidecar.child_pid = Some(host_pid);
        sidecar.child_started_at = Some(started_at);
        let path = gwt_agent::runtime_state_path_for_pid(&sessions_dir, host_pid, &session.id);
        sidecar.save(&path).unwrap();
        let context = ProjectContext {
            tab_id: "tab-1".into(),
            project_key: gwt_core::repo_hash::compute_path_hash(&root),
            generation: 1,
            project_root: root,
        };
        let source_session = Arc::new(session.clone());
        let work_facts = || {
            let roster = serde_json::from_value(serde_json::json!({
                "schema_version": 1, "revision": 1, "members": []
            }))
            .unwrap();
            let view = fixture_roster_view(
                &context,
                &gwt::SchedulerPrefs {
                    agent_roster: Some(roster),
                    ..Default::default()
                },
                std::slice::from_ref(&source_session),
                &[],
                true,
                &sessions_dir,
            )
            .unwrap();
            serde_json::to_value(&view.by_session[&source_session.id]).unwrap()
        };
        let facts = work_facts();
        assert_eq!(
            facts["branch"], "pm/resident",
            "read the branch from the same worktree as divergence"
        );
        assert_eq!(
            (&facts["ahead_of_base"], &facts["base_branch"]),
            (&serde_json::json!(0), &serde_json::json!("trunk")),
            "a repository without develop is measured against its default branch"
        );
        assert_eq!(facts["started_at"], source_session.created_at.to_rfc3339());
        assert!(facts.get("environment").is_none(), "none is registered");
        std::fs::remove_dir_all(context.project_root.join(".git")).unwrap();
        let unavailable = work_facts();
        assert!(
            unavailable["branch"].is_null(),
            "unknown Git state must not use the stale Session branch"
        );
        assert!(unavailable["ahead_of_base"].is_null());
        let mut candidate = LocalAgentActivityCandidate {
            owner: gwt::daemon_subscriber::ProjectOwnerIdentity {
                pid: host_pid,
                host_started_at: started_at,
                host_instance_id: "read-only-census-fixture".into(),
            },
            window_id: "tab-1::pm".into(),
            session_id: session.id,
            runtime_incarnation: 7,
            child_pid: host_pid,
            worktree_path: session.worktree_path,
            is_pm: true,
        };
        let observe = |candidate: &LocalAgentActivityCandidate| {
            observe_local_agent_activity(
                &context,
                std::slice::from_ref(candidate),
                &sessions_dir,
                None,
            )
            .unwrap()
        };
        let measured = observe(&candidate);
        assert_eq!(
            measured.agents.as_ref().unwrap().len(),
            1,
            "an unbound PM is a live agent"
        );
        assert!(measured.agents.as_ref().unwrap()[0].is_pm);
        assert_eq!(
            measured.agents.as_ref().unwrap()[0].issue_number,
            Some(4777)
        );
        assert!(measured.agents.as_ref().unwrap()[0].current_task.is_none());
        let now = gwt_core::timestamp::UtcTimestamp::now();
        let mut status = gwt_core::pm_status::PmCurrentStatus {
            items: vec![gwt_core::pm_status::PmStatusItem {
                kind: gwt_core::pm_status::PmStatusItemKind::Working,
                text: "Inspect the queue".into(),
                started_at: now,
            }],
            next_trigger: "Next scan".into(),
            user_action: Some("Confirm scope".into()),
            stale_after_minutes: 15,
            updated_at: now,
            monitor_fingerprint: None,
        };
        let status_path = gwt_core::pm_status::status_path(&context.project_root);
        std::fs::create_dir_all(status_path.parent().unwrap()).unwrap();
        std::fs::write(
            &status_path,
            format!("{}\n", serde_json::to_string(&status).unwrap()),
        )
        .unwrap();
        let fresh = serde_json::to_value(&observe(&candidate).agents.unwrap()[0]).unwrap();
        assert_eq!(fresh["current_task"], "Inspect the queue");
        assert_eq!(fresh["next_trigger"], "Next scan");
        assert_eq!(fresh["user_action"], "Confirm scope");
        assert!(
            fresh.get("verification").is_none(),
            "it never ran a check, so none is claimed"
        );
        status.updated_at = now - time::Duration::minutes(16);
        std::fs::write(
            status_path,
            format!("{}\n", serde_json::to_string(&status).unwrap()),
        )
        .unwrap();
        let stale = observe(&candidate).agents.unwrap().remove(0);
        assert!(stale.current_task.is_none());
        assert!(stale.next_trigger.is_none());
        assert!(stale.user_action.is_none());
        candidate.runtime_incarnation = 8;
        assert!(
            observe(&candidate).agents.as_ref().unwrap().is_empty(),
            "stale incarnation"
        );
        candidate.runtime_incarnation = 7;
        sidecar.host_started_at = Some(started_at + 1);
        sidecar.save(&path).unwrap();
        assert!(
            observe(&candidate).agents.as_ref().unwrap().is_empty(),
            "another host incarnation"
        );
        sidecar.host_started_at = Some(started_at);
        sidecar.child_started_at = Some(started_at + 1);
        sidecar.save(&path).unwrap();
        assert!(
            observe(&candidate).agents.as_ref().unwrap().is_empty(),
            "a recycled child PID"
        );
        std::fs::remove_file(path).unwrap();
        assert!(
            observe(&candidate).agents.as_ref().unwrap().is_empty(),
            "restored metadata alone"
        );
        // A census-wide read failure is Unknown, never an observed zero or an
        // omitted update that would leave a previous positive measurement live.
        std::fs::remove_dir_all(sessions_dir.join("runtime")).unwrap();
        std::fs::write(
            sessions_dir.join("runtime"),
            b"unreadable runtime inventory",
        )
        .unwrap();
        let unknown = observe(&candidate);
        assert!(unknown.agents.is_none());
        assert_eq!(unknown.project_key, context.project_key.to_string());
        assert!(!unknown.host_id.is_empty());
        assert!(
            gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(&unknown.observed_at).is_ok()
        );
        let (runtime, _, _, _) = retired_activity_fixture(temp.path());
        assert_eq!(
            runtime.retain_current_local_agent_activity("tab-1", Some(unknown.clone())),
            Some(unknown),
            "retention must preserve Unknown rather than fabricate zero"
        );
    }

    fn agent(
        session_id: &str,
        branch: &str,
        status: gwt_core::workspace_projection::WorkspaceStatusCategory,
    ) -> gwt_core::workspace_projection::WorkspaceAgentSummary {
        gwt_core::workspace_projection::WorkspaceAgentSummary {
            session_id: session_id.to_string(),
            window_id: Some(format!("tab-1::{session_id}")),
            agent_id: "codex".to_string(),
            display_name: "Codex".to_string(),
            status_category: status,
            current_focus: None,
            title_summary: None,
            worktree_path: Some(PathBuf::from(format!("/repo/{branch}"))),
            branch: Some(branch.to_string()),
            last_board_entry_id: None,
            last_board_entry_kind: None,
            coordination_scope: None,
            affiliation_status:
                gwt_core::workspace_projection::WorkspaceAgentAffiliationStatus::Assigned,
            workspace_id: None,
            updated_at: gwt_core::timestamp::UtcTimestamp::now(),
        }
    }

    fn projection(
        project_root: &Path,
        agents: Vec<gwt_core::workspace_projection::WorkspaceAgentSummary>,
    ) -> gwt_core::workspace_projection::WorkspaceProjection {
        let mut projection =
            gwt_core::workspace_projection::WorkspaceProjection::default_for_project(project_root);
        projection.agents = agents;
        projection.status_category =
            gwt_core::workspace_projection::WorkspaceStatusCategory::Active;
        projection
    }

    fn history(session_id: &str) -> gwt::WorkspaceHistorySessionView {
        gwt::WorkspaceHistorySessionView {
            agent_session_id: format!("conversation-{session_id}"),
            started_at: "2026-08-29T00:00:00Z".to_string(),
            is_active: true,
            resumable: true,
        }
    }

    fn install_history(
        view: &mut gwt::ActiveWorkProjectionView,
        session_id: &str,
        sessions: &[gwt::WorkspaceHistorySessionView],
    ) {
        for agent in view
            .agents
            .iter_mut()
            .chain(view.unassigned_agents.iter_mut())
        {
            if agent.session_id == session_id {
                agent.sessions = sessions.to_vec();
            }
        }
        for work in &mut view.active_works {
            for agent in &mut work.agents {
                if agent.session_id == session_id {
                    agent.sessions = sessions.to_vec();
                }
            }
            for child in &mut work.works {
                for agent in &mut child.agents {
                    if agent.session_id == session_id {
                        agent.sessions = sessions.to_vec();
                    }
                }
            }
        }
    }

    fn all_agents(
        view: &gwt::ActiveWorkProjectionView,
    ) -> impl Iterator<Item = &gwt::ActiveWorkAgentView> {
        view.agents
            .iter()
            .chain(view.unassigned_agents.iter())
            .chain(view.active_works.iter().flat_map(|work| work.agents.iter()))
            .chain(
                view.active_works
                    .iter()
                    .flat_map(|work| work.works.iter())
                    .flat_map(|work| work.agents.iter()),
            )
    }

    fn session_history_allocations(
        view: &gwt::ActiveWorkProjectionView,
        session_id: &str,
    ) -> Vec<usize> {
        let mut allocations = all_agents(view)
            .filter(|agent| agent.session_id == session_id && !agent.sessions.is_empty())
            .map(|agent| agent.sessions.as_ptr() as usize)
            .collect::<Vec<_>>();
        allocations.sort_unstable();
        allocations
    }

    #[test]
    fn cache_broadcast_snapshot_omits_unbounded_history_vectors() {
        let root = Path::new("/repo");
        let mut cached = active_work_projection_from_saved(projection(
            root,
            vec![agent(
                "session-live",
                "work/live",
                gwt_core::workspace_projection::WorkspaceStatusCategory::Active,
            )],
        ));
        assign_and_merge_workspace_groups_cache_only(&mut cached.active_works, root);
        let retained_history = vec![history("session-live")];
        install_history(&mut cached, "session-live", &retained_history);
        cached.journal_entries.push(gwt::WorkspaceJournalEntryView {
            id: "journal-sentinel".to_string(),
            updated_at: "2026-08-29T00:00:00Z".to_string(),
            title: None,
            status_category: None,
            status_text: None,
            summary: None,
            progress_summary: None,
            owner: None,
            next_action: None,
            agent_session_id: None,
            agent_current_focus: None,
            agent_title_summary: None,
        });
        cached.works.push(gwt::WorkspaceHistoryView {
            id: "history-sentinel".to_string(),
            title: "History sentinel".to_string(),
            intent: None,
            summary: None,
            progress_summary: None,
            status_category: "done".to_string(),
            owner: None,
            created_at: "2026-08-29T00:00:00Z".to_string(),
            updated_at: "2026-08-29T00:00:00Z".to_string(),
            completed_at: Some("2026-08-29T00:00:00Z".to_string()),
            agents: Vec::new(),
            execution_containers: Vec::new(),
            board_refs: Vec::new(),
            related_workspace_ids: Vec::new(),
            events: Vec::new(),
        });

        cached.active_works[0].linked_issue_numbers = vec![3885, 4556];
        let outbound = bounded_active_work_projection_snapshot(&cached, Vec::new());
        assert_eq!(
            outbound.active_works[0].linked_issue_numbers,
            vec![3885, 4556]
        );

        assert!(outbound.works.is_empty());
        assert!(outbound.journal_entries.is_empty());
        assert!(all_agents(&outbound).all(|agent| agent.sessions.is_empty()));
        assert!(all_agents(&cached)
            .filter(|agent| agent.session_id == "session-live")
            .all(|agent| agent.sessions == retained_history));
        let outbound_session_ids = all_agents(&outbound)
            .map(|agent| agent.session_id.as_str())
            .collect::<HashSet<_>>();
        let cached_session_ids = all_agents(&cached)
            .map(|agent| agent.session_id.as_str())
            .collect::<HashSet<_>>();
        assert_eq!(outbound_session_ids, cached_session_ids);
        assert_eq!(cached.works[0].id, "history-sentinel");
        assert_eq!(cached.journal_entries[0].id, "journal-sentinel");
    }

    #[test]
    fn watcher_cache_snapshot_is_bounded_and_leaves_history_in_cache() {
        let root = Path::new("/repo");
        let mut cached = active_work_projection_from_saved(projection(
            root,
            vec![agent(
                "session-live",
                "work/live",
                gwt_core::workspace_projection::WorkspaceStatusCategory::Active,
            )],
        ));
        assign_and_merge_workspace_groups_cache_only(&mut cached.active_works, root);
        let retained_history = vec![history("session-live")];
        install_history(&mut cached, "session-live", &retained_history);
        cached.journal_entries.push(gwt::WorkspaceJournalEntryView {
            id: "journal-sentinel".to_string(),
            updated_at: "2026-08-29T00:00:00Z".to_string(),
            title: None,
            status_category: None,
            status_text: None,
            summary: None,
            progress_summary: None,
            owner: None,
            next_action: None,
            agent_session_id: None,
            agent_current_focus: None,
            agent_title_summary: None,
        });
        cached.works.push(gwt::WorkspaceHistoryView {
            id: "history-sentinel".to_string(),
            title: "History sentinel".to_string(),
            intent: None,
            summary: None,
            progress_summary: None,
            status_category: "done".to_string(),
            owner: None,
            created_at: "2026-08-29T00:00:00Z".to_string(),
            updated_at: "2026-08-29T00:00:00Z".to_string(),
            completed_at: Some("2026-08-29T00:00:00Z".to_string()),
            agents: Vec::new(),
            execution_containers: Vec::new(),
            board_refs: Vec::new(),
            related_workspace_ids: Vec::new(),
            events: Vec::new(),
        });

        cached.active_works[0].linked_issue_numbers = vec![3885, 4556];
        let outbound = bounded_active_work_projection_snapshot(&cached, Vec::new());
        assert_eq!(
            outbound.active_works[0].linked_issue_numbers,
            vec![3885, 4556]
        );

        assert!(outbound.works.is_empty());
        assert!(outbound.journal_entries.is_empty());
        assert!(all_agents(&outbound).all(|agent| agent.sessions.is_empty()));
        assert!(all_agents(&cached)
            .filter(|agent| agent.session_id == "session-live")
            .all(|agent| agent.sessions == retained_history));
        assert_eq!(cached.works[0].id, "history-sentinel");
        assert_eq!(cached.journal_entries[0].id, "journal-sentinel");

        // issue-window-sole-work-surface FR-082: a PM that just started.
        let gwt_home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(gwt_home.path());
        let pm = gwt_core::paths::gwt_projects_dir().join("0a1b/pm/worktree");
        std::fs::create_dir_all(&pm).unwrap();
        let listed = cached.active_works.len();
        let mut work = cached.active_works[0].clone();
        work.worktree_path = Some(pm.display().to_string());
        cached.active_works.push(work);
        let outbound = bounded_active_work_projection_snapshot(&cached, Vec::new());
        assert_eq!(
            (outbound.active_work_count, outbound.active_works.len()),
            (listed, listed)
        );
    }

    #[test]
    fn cache_membership_merge_is_authoritative_without_rebuilding_history() {
        let root = Path::new("/repo");
        let mut cached = active_work_projection_from_saved(projection(
            root,
            vec![
                agent(
                    "session-keep",
                    "work/existing",
                    gwt_core::workspace_projection::WorkspaceStatusCategory::Active,
                ),
                agent(
                    "session-remove",
                    "work/existing",
                    gwt_core::workspace_projection::WorkspaceStatusCategory::Active,
                ),
            ],
        ));
        assign_and_merge_workspace_groups_cache_only(&mut cached.active_works, root);
        let retained_history = vec![history("session-keep")];
        install_history(&mut cached, "session-keep", &retained_history);
        let history_allocations_before = session_history_allocations(&cached, "session-keep");
        let existing = cached
            .active_works
            .iter_mut()
            .find(|work| work.branch.as_deref() == Some("work/existing"))
            .expect("existing grouped Work");
        existing.linked_issue_numbers = vec![4556];
        existing.work_summary = Some("cached enrichment".to_string());
        existing.merged_into_base = true;
        let mut historical_agent = existing.agents[0].clone();
        historical_agent.session_id = "session-history-only".to_string();
        historical_agent.status_category = "idle".to_string();
        historical_agent.sessions = vec![history("session-history-only")];
        existing.agents.push(historical_agent);
        cached.works.push(gwt::WorkspaceHistoryView {
            id: "history-must-not-be-consumed".to_string(),
            title: "History".to_string(),
            intent: None,
            summary: None,
            progress_summary: None,
            status_category: "done".to_string(),
            owner: None,
            created_at: "2026-08-29T00:00:00Z".to_string(),
            updated_at: "2026-08-29T00:00:00Z".to_string(),
            completed_at: Some("2026-08-29T00:00:00Z".to_string()),
            agents: Vec::new(),
            execution_containers: Vec::new(),
            board_refs: Vec::new(),
            related_workspace_ids: Vec::new(),
            events: Vec::new(),
        });
        let history_before = cached.works.clone();
        let fresh = projection(
            root,
            vec![
                agent(
                    "session-keep",
                    "work/existing",
                    gwt_core::workspace_projection::WorkspaceStatusCategory::Blocked,
                ),
                agent(
                    "session-add",
                    "work/new",
                    gwt_core::workspace_projection::WorkspaceStatusCategory::Active,
                ),
            ],
        );

        reset_history_git_identity_conflict_checks();
        merge_workspace_projection_membership_cache_only(&mut cached, root, fresh.clone());

        let session_ids = all_agents(&cached)
            .map(|agent| agent.session_id.as_str())
            .collect::<HashSet<_>>();
        assert!(session_ids.contains("session-keep"));
        assert!(session_ids.contains("session-add"));
        assert!(session_ids.contains("session-history-only"));
        assert!(!session_ids.contains("session-remove"));
        assert!(all_agents(&cached)
            .filter(|agent| agent.session_id == "session-keep")
            .all(|agent| agent.sessions == retained_history));
        assert_eq!(
            session_history_allocations(&cached, "session-keep"),
            history_allocations_before,
            "cache reconciliation must move each existing Session history Vec without cloning it"
        );
        let existing = cached
            .active_works
            .iter()
            .find(|work| work.branch.as_deref() == Some("work/existing"))
            .expect("existing root group remains");
        assert_eq!(existing.linked_issue_numbers, vec![4556]);
        assert_eq!(existing.work_summary.as_deref(), Some("cached enrichment"));
        assert!(existing.merged_into_base);
        assert!(cached
            .active_works
            .iter()
            .any(|work| work.branch.as_deref() == Some("work/new")
                && work
                    .agents
                    .iter()
                    .any(|agent| agent.session_id == "session-add")));
        assert_eq!(cached.works, history_before);
        assert_eq!(history_git_identity_conflict_checks(), 0);
    }
}

#[cfg(test)]
mod projection_fingerprint_manifest_tests {
    use super::*;

    fn prepare_input(temp: &Path) -> ActiveWorkProjectionPrepareInput {
        let project_root = temp.join("project");
        std::fs::create_dir_all(&project_root).unwrap();
        let sessions_dir = temp.join("sessions");
        std::fs::create_dir_all(&sessions_dir).unwrap();
        ActiveWorkProjectionPrepareInput {
            context: ProjectContext {
                tab_id: "tab-1".into(),
                project_key: gwt_core::paths::project_scope_hash(&project_root),
                generation: 1,
                project_root: project_root.clone(),
            },
            project_root: project_root.clone(),
            tab_id: "tab-1".into(),
            tab: ProjectTabRuntime {
                id: "tab-1".into(),
                title: "Repo".into(),
                project_root,
                kind: gwt::ProjectKind::Git,
                workspace: gwt::WindowRegistry::from_persisted(gwt::empty_workspace_state()),
                migration_pending: false,
                main_worktree_root_cache: Arc::new(std::sync::OnceLock::new()),
            },
            sessions: Vec::new(),
            running_windows: HashSet::new(),
            local_agent_candidates: Vec::new(),
            local_agent_owner: None,
            local_activity_refresh: Arc::new(Mutex::new(LocalAgentActivityRefresh::default())),
            sessions_dir,
            issue_link_cache_dir: temp.join("issue-cache"),
            session_ledger_cache: Arc::new(Mutex::new(
                crate::session_ledger_cache::SessionLedgerCache::new(),
            )),
            work_items_cache: Arc::new(Mutex::new(
                gwt_core::workspace_projection::WorkItemsCache::default(),
            )),
            work_known_branch_refs: None,
            work_merged_branches: None,
            work_dirty_branches: None,
            work_live_process_branches: None,
            work_cleanup_ready_branches: None,
            work_tip_subjects: None,
            work_pr_titles: None,
            work_ai_summaries: None,
            local_worktree_branches: None,
            profile_context: None,
            memo: None,
            dependency_manifest: Arc::new(Mutex::new(None)),
            completed_diagnoses: Arc::default(),
            latest_generation: Arc::default(),
            run_generation: None,
        }
    }

    fn enumerations() -> usize {
        PROJECTION_DEPENDENCY_ENUMERATIONS.with(std::cell::Cell::get)
    }

    fn reset_enumerations() {
        PROJECTION_DEPENDENCY_ENUMERATIONS.with(|count| count.set(0));
    }

    #[test]
    fn a_superseded_directory_walk_cannot_cache_a_partial_unit() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let dir = temp.path().join("entries");
        std::fs::create_dir(&dir).unwrap();
        for file in ["a.toml", "b.toml", "c.json"] {
            std::fs::write(dir.join(file), "").unwrap();
        }
        let checks = std::cell::Cell::new(0);
        let mut scan = ProjectionDependencyScan::new(None, false);
        let stale = scan.scan(&dir, 0, || {
            checks.set(checks.get() + 1);
            checks.get() > 2
        });
        assert_eq!(stale.unwrap_err().kind(), std::io::ErrorKind::Interrupted);
        assert!(scan.built.values().all(HashMap::is_empty));
        let (files, _) = scan.scan(&dir, 0, || false).unwrap();
        assert_eq!(files.len(), 3);
    }

    #[test]
    fn a_superseded_final_recheck_cannot_certify_the_memo() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let files = ["a", "b", "c"].map(|name| (temp.path().join(name), None));
        let checks = std::cell::Cell::new(0);
        assert!(!projection_dependencies_unchanged(&files, || {
            checks.set(checks.get() + 1);
            checks.get() == 2
        }));
        assert_eq!(checks.get(), 2);
        assert!(projection_dependencies_unchanged(&files, || false));
        std::fs::write(&files[2].0, "changed").unwrap();
        assert!(!projection_dependencies_unchanged(&files, || false));
    }

    #[test]
    fn capture_abandons_a_generation_overtaken_during_work_load() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let mut input = prepare_input(temp.path());
        let items = gwt_core::workspace_projection::WorkItemsProjection {
            updated_at: gwt_core::timestamp::UtcTimestamp::now(),
            work_items: Vec::new(),
        };
        input.run_generation = Some(1);
        input
            .latest_generation
            .store(2, std::sync::atomic::Ordering::Relaxed);
        reset_enumerations();
        let stale =
            ActiveWorkProjectionFingerprint::capture_with_manifest(&input, &items, None, None);
        assert_eq!(
            enumerations(),
            0,
            "obsolete requests must skip dependency scans"
        );
        assert!(stale.is_none());

        input.run_generation = Some(2);
        assert!(
            ActiveWorkProjectionFingerprint::capture_with_manifest(&input, &items, None, None)
                .is_some()
        );
        assert!(enumerations() > 0);
    }

    /// Issue #8121: a capture leaves a dependency manifest behind; the next
    /// capture reuses every tree whose directory stamps stand, and a new
    /// dependency file re-enumerates only the tree that holds it.
    #[test]
    fn dependency_manifest_reuse_skips_enumeration_until_a_dependency_appears() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let input = prepare_input(temp.path());
        let links = input.issue_link_cache_dir.join("issue-links");
        std::fs::create_dir_all(&links).unwrap();
        std::fs::write(links.join("one.json"), "{}").unwrap();
        let items = gwt_core::workspace_projection::WorkItemsProjection {
            updated_at: gwt_core::timestamp::UtcTimestamp::now(),
            work_items: Vec::new(),
        };

        reset_enumerations();
        let (first, _, manifest) =
            ActiveWorkProjectionFingerprint::capture_with_manifest(&input, &items, None, None)
                .expect("first capture");
        assert!(enumerations() > 0, "the first capture enumerates");

        // Another test's hook audit may bump the global dependency revision
        // and legitimately force a full re-enumeration; the strict counts
        // below only hold while the revision stands.
        let revision_stable = gwt::cli::hook::health::managed_hook_health_dependency_revision()
            == manifest.hook_revision;
        reset_enumerations();
        let (second, _, _) = ActiveWorkProjectionFingerprint::capture_with_manifest(
            &input,
            &items,
            None,
            Some(&manifest),
        )
        .expect("second capture");
        assert_eq!(second, first, "reuse must not change the fingerprint");
        if revision_stable {
            assert_eq!(
                enumerations(),
                0,
                "unchanged trees must be reused, not re-enumerated"
            );
        }

        std::fs::write(links.join("two.json"), "{}").unwrap();
        let revision_stable = gwt::cli::hook::health::managed_hook_health_dependency_revision()
            == manifest.hook_revision;
        reset_enumerations();
        let (third, _, _) = ActiveWorkProjectionFingerprint::capture_with_manifest(
            &input,
            &items,
            None,
            Some(&manifest),
        )
        .expect("third capture");
        assert_ne!(
            third, first,
            "a new dependency file changes the fingerprint"
        );
        if revision_stable {
            assert_eq!(enumerations(), 1, "only the issue links changed");
        }
    }

    /// Issue #8631: a build asked the disk about every session record of the
    /// computer, twice. The directory stands for all of them.
    #[cfg(unix)]
    #[test]
    fn a_replaced_session_record_is_seen_without_a_look_at_the_others() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let input = prepare_input(temp.path());
        let save = |id: &str, name: &str| {
            let mut session = gwt_agent::Session::new(
                temp.path(),
                "work/session",
                gwt_agent::AgentId::ClaudeCode,
            );
            session.id = id.to_owned();
            session.display_name = name.to_owned();
            session.save(&input.sessions_dir).unwrap();
        };
        let items = gwt_core::workspace_projection::WorkItemsProjection {
            updated_at: gwt_core::timestamp::UtcTimestamp::now(),
            work_items: Vec::new(),
        };
        let capture = || {
            ActiveWorkProjectionFingerprint::capture(&input, &items, None)
                .expect("capture")
                .0
        };
        for id in ["one", "two", "three"] {
            save(id, "Before");
        }
        await_sessions_directory_time(&input.sessions_dir);
        let before = capture();
        let mut looked_at = before.files.iter().map(|(path, _)| path);
        assert!(looked_at.clone().any(|path| *path == input.sessions_dir));
        assert!(looked_at.all(|path| path.extension().is_none_or(|ext| ext != "toml")));
        assert_eq!(capture(), before);

        // Two of them within one step of the directory's time look like one. So
        // a build waits for the step to pass, and keeps nothing when the
        // directory moved again meanwhile.
        let now = SystemTime::now();
        assert!(before.tells_sessions_apart(&input.sessions_dir, now));
        save("two", "Later!");
        save("two", "Once more");
        let after = capture();
        assert_ne!(after, before);
        assert!(!after.tells_sessions_apart(&input.sessions_dir, now));
        let looked_at = await_sessions_directory_time(&input.sessions_dir);
        assert!(capture().tells_sessions_apart(&input.sessions_dir, looked_at));

        let whole = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
        for (age, passed) in [(1, false), (3, true)] {
            let looked_at = whole + Duration::from_secs(age);
            assert_eq!(
                directory_time_has_passed(Some((whole, 0)), looked_at),
                passed
            );
        }
    }

    /// Issue #8121: a worktree that no longer exists is one dependency, the
    /// root itself, plus whatever it depends on outside the root. Creating
    /// the worktree brings its own paths back.
    #[test]
    fn an_absent_worktree_root_is_stamped_once_until_it_appears() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let input = prepare_input(temp.path());
        let gone = temp.path().join("gone-worktree");
        let items: gwt_core::workspace_projection::WorkItemsProjection =
            serde_json::from_value(serde_json::json!({
                "updated_at": "2026-11-11T01:58:19.711197Z",
                "work_items": [{
                    "id": "work-1",
                    "title": "Gone",
                    "status_category": "done",
                    "created_at": "2026-11-11T01:58:19.711197Z",
                    "updated_at": "2026-11-11T01:58:19.711197Z",
                    "execution_containers": [{
                        "branch": "work/gone",
                        "worktree_path": gone,
                    }],
                }],
            }))
            .expect("work items fixture");
        let under_gone = |fingerprint: &ActiveWorkProjectionFingerprint| {
            fingerprint
                .files
                .iter()
                .filter(|(path, _)| path.starts_with(&gone))
                .cloned()
                .collect::<Vec<_>>()
        };

        let (absent, directories, manifest) =
            ActiveWorkProjectionFingerprint::capture_with_manifest(&input, &items, None, None)
                .expect("capture with an absent root");
        assert_eq!(under_gone(&absent), vec![(gone.clone(), None)]);
        assert!(directories.contains(&(gone.clone(), None)));
        let scope_hash = gwt_core::repo_hash::compute_path_hash(&gone);
        for outside in
            gwt::cli::hook::health::managed_hook_health_dependency_paths(&gone, &scope_hash)
                .into_iter()
                .filter(|path| !path.starts_with(&gone))
        {
            assert!(
                absent.files.iter().any(|(path, _)| *path == outside),
                "a dependency outside the absent root stays stamped: {}",
                outside.display()
            );
        }
        assert_eq!(
            manifest
                .roots
                .iter()
                .find(|(root, _)| *root == gone)
                .map(|(_, scope)| scope),
            Some(&gwt_core::paths::resolve_project_scope(&gone)),
            "the absent root keeps the scope a full resolution gives it"
        );

        std::fs::create_dir_all(gone.join(".claude")).unwrap();
        let (present, _, _) = ActiveWorkProjectionFingerprint::capture_with_manifest(
            &input,
            &items,
            None,
            Some(&manifest),
        )
        .expect("capture once the root exists");
        assert_ne!(
            present, absent,
            "the worktree appearing changes the fingerprint"
        );
        assert!(
            under_gone(&present)
                .iter()
                .any(|(path, stamp)| *path == gone.join(".claude") && stamp.is_some()),
            "an existing root is stamped path by path"
        );
    }

    /// Issue #8121: a completed Work's diagnosis is judged by the files under
    /// its own worktree and by its own Session record, never by another
    /// worktree's or another Session's.
    #[test]
    fn completed_work_diagnosis_is_carried_until_its_own_files_change() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let input = prepare_input(temp.path());
        let worktree = |name: &str| {
            let root = temp.path().join(name);
            std::fs::create_dir_all(root.join(".gwt/skill-state")).unwrap();
            root
        };
        let (mine, other) = (worktree("mine"), worktree("other"));
        let items: gwt_core::workspace_projection::WorkItemsProjection =
            serde_json::from_value(serde_json::json!({
                "updated_at": "2026-11-11T01:58:19.711197Z",
                "work_items": [{
                    "id": "work-1",
                    "title": "Done",
                    "status_category": "done",
                    "created_at": "2026-11-11T01:58:19.711197Z",
                    "updated_at": "2026-11-11T01:58:19.711197Z",
                    "execution_containers": [
                        { "branch": "work/mine", "worktree_path": mine },
                        { "branch": "work/other", "worktree_path": other },
                    ],
                }],
            }))
            .expect("work items fixture");
        let session_record = |id: &str| input.sessions_dir.join(format!("{id}.toml"));
        std::fs::write(session_record("session-mine"), "a = 1\n").unwrap();
        std::fs::write(session_record("session-other"), "a = 1\n").unwrap();

        let capture = || {
            ActiveWorkProjectionFingerprint::capture_with_manifest(&input, &items, None, None)
                .expect("capture")
                .2
        };
        let view = |cause: &str| {
            let mut view = workspace_execution_diagnosis_view(
                gwt::cli::execution_state::diagnose_for_projection_with_owner_ledgers(
                    &temp.path().join("nowhere"),
                    None,
                    None,
                    None,
                ),
            );
            view.binding_cause = cause.to_string();
            view
        };
        // One build over `previous`: the diagnosis it reports for the row and
        // the diagnoses it leaves for the next build.
        let build = |previous: &CompletedWorkDiagnoses, now: Instant, fresh: &str| {
            let manifest = capture();
            let reuse = CompletedWorkDiagnosisReuse {
                previous,
                next: Default::default(),
                worktree_digests: &manifest.worktree_digests,
                sessions_dir: &input.sessions_dir,
                now,
            };
            let reported = reuse
                .diagnosis(&mine, Some(" session-mine "), || view(fresh))
                .binding_cause;
            (reported, reuse.next.into_inner())
        };
        let start = Instant::now();

        let (reported, carried) = build(&Default::default(), start, "first");
        assert_eq!(reported, "first");

        // Another worktree's files and another Session's record are not this row's.
        std::fs::write(other.join(".gwt/skill-state/execution-control.json"), "{}").unwrap();
        std::fs::write(session_record("session-other"), "a = 22\n").unwrap();
        let (reported, carried) = build(&carried, start, "second");
        assert_eq!(reported, "first", "unrelated changes keep the diagnosis");

        std::fs::write(mine.join(".gwt/skill-state/execution-control.json"), "{}").unwrap();
        let (reported, carried) = build(&carried, start, "third");
        assert_eq!(reported, "third", "the worktree's own record changed");

        std::fs::write(session_record("session-mine"), "a = 22\n").unwrap();
        let (reported, carried) = build(&carried, start, "fourth");
        assert_eq!(reported, "fourth", "the row's own Session record changed");

        let (reported, carried) = build(
            &carried,
            start + COMPLETED_WORK_DIAGNOSIS_CARRY_MAX_AGE - Duration::from_secs(1),
            "fifth",
        );
        assert_eq!(reported, "fourth", "still inside the carry lifetime");
        let (reported, _) = build(
            &carried,
            start + COMPLETED_WORK_DIAGNOSIS_CARRY_MAX_AGE,
            "sixth",
        );
        assert_eq!(reported, "sixth", "a carried diagnosis expires");

        // A worktree the capture never stamped is diagnosed every time.
        let manifest = capture();
        let reuse = CompletedWorkDiagnosisReuse {
            previous: &Default::default(),
            next: Default::default(),
            worktree_digests: &manifest.worktree_digests,
            sessions_dir: &input.sessions_dir,
            now: start,
        };
        let unknown = temp.path().join("unstamped");
        assert_eq!(
            reuse
                .diagnosis(&unknown, None, || view("live"))
                .binding_cause,
            "live"
        );
        assert!(reuse.next.into_inner().is_empty());
    }

    /// Issue #8121: only a completed Work's row is carried; an open Work is
    /// diagnosed by every build.
    #[test]
    fn only_completed_works_carry_their_diagnosis() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let input = prepare_input(temp.path());
        let root = temp.path().join("worktree");
        std::fs::create_dir_all(&root).unwrap();
        let items: gwt_core::workspace_projection::WorkItemsProjection =
            serde_json::from_value(serde_json::json!({
                "updated_at": "2026-11-11T01:58:19.711197Z",
                "work_items": [{
                    "id": "work-done",
                    "title": "Done",
                    "status_category": "done",
                    "created_at": "2026-11-11T01:58:19.711197Z",
                    "updated_at": "2026-11-11T01:58:19.711197Z",
                    "completed_at": "2026-11-11T01:58:19.711197Z",
                    "execution_containers": [{ "branch": "work/a", "worktree_path": root }],
                }, {
                    "id": "work-open",
                    "title": "Open",
                    "status_category": "active",
                    "created_at": "2026-11-11T01:58:19.711197Z",
                    "updated_at": "2026-11-11T01:58:19.711197Z",
                    "execution_containers": [{ "branch": "work/a", "worktree_path": root }],
                }],
            }))
            .expect("work items fixture");
        let (_, _, manifest) =
            ActiveWorkProjectionFingerprint::capture_with_manifest(&input, &items, None, None)
                .expect("capture");
        let computed = || COMPLETED_WORK_DIAGNOSES_COMPUTED.with(std::cell::Cell::get);
        let sessions = std::collections::HashMap::new();
        let mut previous = CompletedWorkDiagnoses::default();
        for round in 0..2 {
            let reuse = CompletedWorkDiagnosisReuse {
                previous: &previous,
                next: Default::default(),
                worktree_digests: &manifest.worktree_digests,
                sessions_dir: &input.sessions_dir,
                now: Instant::now(),
            };
            let before = computed();
            for item in &items.work_items {
                let view = workspace_work_item_view_from_item_with_owner_ledgers(
                    item,
                    &sessions,
                    ResumeBranchIndex::scanned(None),
                    None,
                    Some(&reuse),
                );
                assert!(view.execution_containers[0].diagnosis.is_some());
            }
            assert_eq!(
                computed() - before,
                usize::from(round == 0),
                "the completed row is diagnosed through the carry once; the open row never is"
            );
            let next = reuse.next.into_inner();
            assert_eq!(next.len(), 1, "only the completed row is carried");
            previous = next;
        }
    }
}

#[cfg(test)]
mod roster_board_history_tests {
    use super::*;
    use gwt_core::coordination::{post_entry, AuthorKind, BoardEntry, BoardEntryKind};

    fn loads() -> usize {
        ROSTER_BOARD_HISTORY_LOADS.with(std::cell::Cell::get)
    }

    /// Issue #8121: a roster refresh attributes posts from the whole Board
    /// history. The history is decoded again only after the Board changed.
    #[test]
    fn roster_decodes_the_board_history_only_after_a_post() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let repo = temp.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        let post = |body: &str| {
            post_entry(
                &repo,
                BoardEntry::new(
                    AuthorKind::Agent,
                    "agent",
                    BoardEntryKind::Status,
                    body,
                    None,
                    None,
                    Vec::new(),
                    Vec::new(),
                ),
            )
            .unwrap();
        };
        post("first");

        let first = roster_board_entries(&repo).unwrap();
        assert_eq!(first.len(), 1);
        let before = loads();
        let again = roster_board_entries(&repo).unwrap();
        assert_eq!(again, first);
        assert_eq!(loads(), before, "an unchanged Board is not decoded again");

        post("second");
        let changed = roster_board_entries(&repo).unwrap();
        assert_eq!(
            changed
                .iter()
                .map(|entry| entry.body.as_str())
                .collect::<Vec<_>>(),
            ["first", "second"],
        );
        assert_eq!(loads(), before + 1, "a new post is decoded");
    }
}

#[cfg(test)]
mod finished_work_words_tests {
    use super::*;
    use gwt_core::{
        timestamp::UtcTimestamp,
        workspace_projection::{
            WorkEvent, WorkEventKind, WorkItemsProjection, WorkspaceAgentSummary,
            WorkspaceExecutionContainerRef, WorkspaceProjection, WorkspaceStatusCategory,
        },
    };

    const WAITING: &str = "The check waits for its turn";

    fn work(worktree: &Path, result: Option<&str>) -> WorkItemsProjection {
        let at = |second| UtcTimestamp::from_unix_seconds(second).unwrap();
        let mut works = WorkItemsProjection::empty(at(1));
        let mut start = WorkEvent::new(WorkEventKind::Start, "work-one", at(1));
        start.title = Some("Fix the queue".into());
        start.agent_session_id = Some("session-one".into());
        start.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("work/issue-9839".into()),
            worktree_path: Some(worktree.to_path_buf()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        works.apply_event(start);
        let mut waiting = WorkEvent::new(WorkEventKind::Update, "work-one", at(2));
        waiting.intent = Some(WAITING.into());
        waiting.summary = Some(WAITING.into());
        waiting.progress_summary = result.map(str::to_owned);
        works.apply_event(waiting);
        works
    }

    fn shared_record(
        folder: &Path,
        agent_status: Option<WorkspaceStatusCategory>,
    ) -> WorkspaceProjection {
        let mut projection = WorkspaceProjection::default_for_project(folder);
        projection.id = "work-one".into();
        projection.status_text = WAITING.into();
        projection.summary = Some(WAITING.into());
        projection.progress_summary = Some(WAITING.into());
        projection.next_action = Some(WAITING.into());
        if let Some(status) = agent_status {
            let mut agent: WorkspaceAgentSummary = serde_json::from_value(serde_json::json!({
                "session_id": "session-one", "agent_id": "codex", "display_name": "Codex",
                "status_category": "idle", "affiliation_status": "assigned",
                "workspace_id": "work-one", "updated_at": "2026-12-20T00:00:00Z",
                "branch": "work/issue-9839", "worktree_path": folder,
            }))
            .unwrap();
            agent.status_category = status;
            projection.agents.push(agent);
        }
        projection
    }

    fn view(
        record: &WorkspaceProjection,
        works: &WorkItemsProjection,
    ) -> gwt::ActiveWorkProjectionView {
        let works = works
            .work_items
            .iter()
            .map(|item| {
                workspace_work_item_view_from_item(
                    item,
                    &HashMap::new(),
                    ResumeBranchIndex::scanned(None),
                )
            })
            .collect::<Vec<_>>();
        active_work_projection_from_saved_with_journal(record.clone(), Vec::new(), works, None)
    }

    /// Issue #9839: what a Work waited for is no state of it once it is done.
    #[test]
    fn a_finished_work_shows_its_result_and_an_open_one_what_it_waits_for() {
        let folder = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(folder.path());
        for agent in [
            Some(WorkspaceStatusCategory::Idle),
            Some(WorkspaceStatusCategory::Active),
            None,
        ] {
            for result in [None, Some("Delivered in PR 8805")] {
                let mut works = work(folder.path(), result);
                let record = shared_record(folder.path(), agent);
                let row = |view: &gwt::ActiveWorkProjectionView| match view.active_works.as_slice()
                {
                    [row] => row.clone(),
                    rows => panic!("one row: {rows:?}"),
                };
                let open = row(&view(&record, &works));
                assert_eq!(open.status_text, WAITING, "agent {agent:?}");
                assert_eq!(open.summary.as_deref(), Some(WAITING));

                let mut done = WorkEvent::new(
                    WorkEventKind::Done,
                    "work-one",
                    UtcTimestamp::from_unix_seconds(3).unwrap(),
                );
                done.status_category = Some(WorkspaceStatusCategory::Done);
                works.apply_event(done);
                let mut cached = view(&record, &works);
                assert_eq!(row(&cached).status_text, result.unwrap_or("Done"));
                // Refreshes between two readings of the history know only the
                // shared record.
                for refresh in 0..3 {
                    if refresh > 0 {
                        merge_workspace_projection_membership_cache_only(
                            &mut cached,
                            folder.path(),
                            record.clone(),
                        );
                    }
                    let finished = row(&cached);
                    assert_eq!(
                        finished.summary.as_deref(),
                        result,
                        "agent {agent:?}, {refresh}"
                    );
                    assert_eq!(finished.progress_summary.as_deref(), result);
                    assert_ne!(finished.status_text, WAITING);
                    assert_eq!(finished.next_action, None);
                }
            }
        }
    }
}
