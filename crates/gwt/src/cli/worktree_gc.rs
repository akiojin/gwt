//! `worktree.*` JSON operations (Issue #4009).
//!
//! `worktree.gc_build_artifacts` reclaims the `target/` directories that
//! merged, idle worktrees leave behind. Build output is a cache — deleting it
//! costs a rebuild, never work — but deleting it under a running agent breaks
//! that agent's build, so the sweep keeps every worktree that still has a
//! process or a tracked launch, and by default every worktree whose HEAD is
//! not yet merged into `origin/<base>`. An unqualified call is a dry run: it
//! reports the candidates, the kept worktrees with their reasons, and the
//! bytes that would be freed.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use gwt_github::SpecOpsError;
use serde::{Deserialize, Serialize};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

use super::verification_lease::admission::attribute_worktree;
use super::CliEnv;
use crate::worktree::removal;

/// Command model for the `worktree.*` family.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorktreeCommand {
    /// `worktree.gc_build_artifacts` — remove `target/` from merged, idle
    /// worktrees.
    GcBuildArtifacts {
        /// Report only. Defaults to `true` so an exploratory call never
        /// deletes (AC-1).
        dry_run: bool,
        /// Base branch the merge check runs against (`origin/<base>`).
        base: Option<String>,
        /// Also reclaim worktrees whose HEAD is not merged (AC-3). Never
        /// overrides the running-process exclusion.
        include_unmerged: bool,
        /// Also reclaim the shared base-branch workspaces (`develop`,
        /// `main`, …). Off by default: those are shared surfaces, and the
        /// rebuild is a cost paid by whoever touches them next rather than by
        /// the operator running the sweep. Never overrides the
        /// running-process, tracked-launch or current-worktree exclusions.
        include_protected_workspaces: bool,
    },
    /// `worktree.remove_merged` — remove merged, idle, clean `work/*`
    /// worktrees and their local branches (Issue #7324).
    RemoveMerged {
        /// Report only. Defaults to `true` so an exploratory call never
        /// deletes.
        dry_run: bool,
        /// Base branch the merge check runs against (`origin/<base>`).
        base: Option<String>,
        /// Restrict the sweep to these branches; empty means every worktree.
        branches: Vec<String>,
        /// Why the PM asks for it, for the card the user approves.
        reason: Option<String>,
    },
    /// `worktree.saved_work` — list the uncommitted work that was set aside
    /// before a worktree was removed (Issue #8069).
    SavedWork {
        /// Only the copies of this branch.
        branch: Option<String>,
        limit: usize,
    },
}

/// How many saved copies `worktree.saved_work` describes by default.
pub const SAVED_WORK_LIMIT: usize = 20;

/// Directory whose removal frees the build cache.
pub const BUILD_ARTIFACT_DIR: &str = "target";

/// Everything the sweep knows about one worktree before judging it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WorktreeProbe {
    pub root: PathBuf,
    pub branch: Option<String>,
    /// The repository's main worktree; never a candidate.
    pub is_main: bool,
    /// The worktree holds a shared base branch (`develop`, `main`, …) rather
    /// than a per-launch branch.
    pub is_base_branch_workspace: bool,
    /// `<root>/target` exists.
    pub has_build_artifacts: bool,
    /// Processes whose cwd or executable lies under `root` (`name (pid N)`).
    pub active_processes: Vec<String>,
    /// Launches still live under `root`: `<session id> (<evidence>)`.
    pub tracked_sessions: Vec<String>,
    /// Whether HEAD is an ancestor of `origin/<base>`; `Err` when the check
    /// itself failed.
    pub merged: Result<bool, String>,
}

/// A worktree root the sweep must never touch, with the reason it reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProtectedRoot {
    pub root: PathBuf,
    pub reason: String,
}

/// A worktree whose `target/` will be (or was) removed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct GcCandidate {
    pub worktree: PathBuf,
    pub branch: Option<String>,
    pub target: PathBuf,
    /// Best-effort measured cache size, also used for pressure priority.
    pub bytes: u64,
}

/// A worktree the sweep keeps, with the reason shown to the operator (AC-2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GcKept {
    pub worktree: PathBuf,
    pub branch: Option<String>,
    pub reason: String,
    pub bytes: u64,
}

/// Retained or failed cache bytes, ranked largest first in GC results.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GcUnreclaimedReason {
    pub reason: String,
    pub bytes: u64,
    pub worktrees: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub(crate) struct GcPlan {
    pub candidates: Vec<GcCandidate>,
    pub kept: Vec<GcKept>,
}

/// The two opt-ins that widen the sweep. Both are off by default and neither
/// can reach a worktree something is using.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct GcOptions {
    pub include_unmerged: bool,
    pub include_protected_workspaces: bool,
}

/// Judge every probed worktree. Pure, so each exclusion branch is a unit
/// test (AC-5).
pub(crate) fn plan(
    probes: Vec<WorktreeProbe>,
    base: &str,
    options: GcOptions,
    protected: &[ProtectedRoot],
) -> GcPlan {
    let mut plan = GcPlan::default();
    for probe in probes {
        match keep_reason(&probe, base, options, protected) {
            Some(reason) => plan.kept.push(GcKept {
                worktree: probe.root,
                branch: probe.branch,
                reason,
                bytes: 0,
            }),
            None => plan.candidates.push(GcCandidate {
                target: probe.root.join(BUILD_ARTIFACT_DIR),
                worktree: probe.root,
                branch: probe.branch,
                bytes: 0,
            }),
        }
    }
    plan
}

/// Why a worktree is kept, or `None` when its `target/` may go. The
/// running-process reasons come first: they are the ones an operator must
/// not miss, whatever else is true of the worktree (AC-2).
fn keep_reason(
    probe: &WorktreeProbe,
    base: &str,
    options: GcOptions,
    protected: &[ProtectedRoot],
) -> Option<String> {
    if let Some(reason) = in_use_reason(probe, protected) {
        return Some(reason);
    }
    // A base-branch workspace is an ancestor of the base by definition, so
    // the merge rule alone would always select it — and on this host that is
    // the single largest `target/` there is. It is shared, so the rebuild
    // lands on whoever opens it next rather than on the operator sweeping.
    // Reclaimable, but only when somebody asks for it by name.
    if !options.include_protected_workspaces && probe.is_base_branch_workspace {
        return Some(
            "shared base-branch workspace (pass include_protected_workspaces:true to reclaim)"
                .to_string(),
        );
    }
    if !probe.has_build_artifacts {
        return Some(format!("no {BUILD_ARTIFACT_DIR}/ directory"));
    }
    match &probe.merged {
        Err(error) => Some(format!("merge state unknown: {error}")),
        Ok(false) if !options.include_unmerged => Some(format!(
            "not merged into origin/{base} (pass include_unmerged:true to reclaim)"
        )),
        Ok(_) => None,
    }
}

/// Why a worktree may not be removed at all (Issue #7324), or `None` when it
/// is merged, idle and a gwt work branch. Its content is judged by the caller,
/// which only reads the worktrees that pass this filter.
pub(crate) fn removal_keep_reason(
    probe: &WorktreeProbe,
    base: &str,
    protected: &[ProtectedRoot],
) -> Option<String> {
    if let Some(reason) = in_use_reason(probe, protected) {
        return Some(reason);
    }
    if probe.is_base_branch_workspace {
        return Some("shared base-branch workspace".to_string());
    }
    if !probe
        .branch
        .as_deref()
        .is_some_and(|branch| branch.starts_with("work/"))
    {
        return Some("not a gwt work/ branch".to_string());
    }
    match &probe.merged {
        Err(error) => Some(format!("merge state unknown: {error}")),
        Ok(false) => Some(format!("not merged into origin/{base}")),
        Ok(true) => None,
    }
}

/// The exclusions no option can override: the main worktree, the caller's
/// own worktrees, and anything with a process or a live launch under it. The
/// running-process reasons come first among the live ones: they are the ones
/// an operator must not miss (AC-2).
fn in_use_reason(probe: &WorktreeProbe, protected: &[ProtectedRoot]) -> Option<String> {
    if probe.is_main {
        return Some("main worktree".to_string());
    }
    if let Some(guard) = protected.iter().find(|guard| guard.root == probe.root) {
        return Some(guard.reason.clone());
    }
    if !probe.active_processes.is_empty() {
        return Some(format!(
            "active process: {}",
            probe.active_processes.join(", ")
        ));
    }
    if !probe.tracked_sessions.is_empty() {
        return Some(format!(
            "tracked launch: {}",
            probe.tracked_sessions.join(", ")
        ));
    }
    None
}

pub(super) fn run<E: CliEnv>(
    env: &mut E,
    command: WorktreeCommand,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    match command {
        WorktreeCommand::GcBuildArtifacts {
            dry_run,
            base,
            include_unmerged,
            include_protected_workspaces,
        } => {
            let repo_path = env.repo_path().to_path_buf();
            let base = base.unwrap_or_else(|| gwt_git::integration_base_branch(&repo_path));
            let report = run_gc(
                &repo_path,
                &base,
                GcOptions {
                    include_unmerged,
                    include_protected_workspaces,
                },
                dry_run,
            )?;
            out.push_str(
                &serde_json::to_string_pretty(&report).map_err(super::serde_as_api_error)?,
            );
            out.push('\n');
            Ok(0)
        }
        WorktreeCommand::RemoveMerged {
            dry_run,
            base,
            branches,
            reason,
        } => {
            let repo_path = env.repo_path().to_path_buf();
            let base = base.unwrap_or_else(|| gwt_git::integration_base_branch(&repo_path));
            let report = if dry_run || !super::deletion_approval::needed() {
                serde_json::to_value(run_remove_merged(&repo_path, &base, &branches, dry_run)?)
                    .map_err(super::serde_as_api_error)?
            } else {
                remove_approved(&repo_path, &base, branches, reason.as_deref())?
            };
            out.push_str(
                &serde_json::to_string_pretty(&report).map_err(super::serde_as_api_error)?,
            );
            out.push('\n');
            Ok(0)
        }
        WorktreeCommand::SavedWork { branch, limit } => {
            let (saved_work, total) =
                gwt_git::saved_work::list_saved_work(env.repo_path(), branch.as_deref(), limit)
                    .map_err(|error| {
                        super::io_as_api_error(std::io::Error::other(error.to_string()))
                    })?;
            let report = serde_json::json!({
                "total": total,
                "shown": saved_work.len(),
                "saved_work": saved_work,
            });
            out.push_str(
                &serde_json::to_string_pretty(&report).map_err(super::serde_as_api_error)?,
            );
            out.push('\n');
            Ok(0)
        }
    }
}

/// One worktree named in a `worktree.remove_merged` report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct RemovalEntry {
    pub worktree: PathBuf,
    pub branch: Option<String>,
    /// Local records (`tasks/`, `.gwt/`) a removal copies out first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub local_records: Vec<PathBuf>,
    /// Where a removal copied them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archive: Option<PathBuf>,
}

/// A worktree `worktree.remove_merged` keeps or failed to remove, with why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct RemovalKept {
    pub worktree: PathBuf,
    pub branch: Option<String>,
    pub reason: String,
}

#[derive(Debug, Serialize)]
pub(crate) struct RemoveMergedReport {
    pub dry_run: bool,
    pub base: String,
    pub candidates: Vec<RemovalEntry>,
    pub kept: Vec<RemovalKept>,
    pub removed: Vec<RemovalEntry>,
    pub failed: Vec<RemovalKept>,
    /// Requested branches that no listed worktree holds.
    pub not_found: Vec<String>,
}

/// Remove what the caller may remove: a PM asks the user first, with every
/// folder and branch on one card.
fn remove_approved(
    repo_path: &Path,
    base: &str,
    mut branches: Vec<String>,
    reason: Option<&str>,
) -> Result<serde_json::Value, SpecOpsError> {
    use super::deletion_approval::{self, Approval, Doomed};

    branches.sort();
    branches.dedup();
    let json = |report: &RemoveMergedReport| {
        serde_json::to_value(report).map_err(super::serde_as_api_error)
    };
    let mut plan = run_remove_merged(repo_path, base, &branches, true)?;
    let doomed: Vec<Doomed> = plan
        .candidates
        .iter()
        .filter_map(|entry| {
            Some(Doomed {
                folder: Some(entry.worktree.clone()),
                branch: entry.branch.clone()?,
                head: git_stdout(&entry.worktree, &["rev-parse", "HEAD"])
                    .ok()
                    .map(|head| head.trim().to_string()),
            })
        })
        .collect();
    if doomed.is_empty() {
        plan.dry_run = false;
        return json(&plan);
    }
    let approval = deletion_approval::ask(
        repo_path,
        &deletion_approval::Request {
            operation: "worktree.remove_merged",
            params: serde_json::json!({ "base": base, "branches": branches }),
            reason,
            doomed: &doomed,
            effect: format!(
                "gwt deletes {} on this computer. All changes in them are merged, and nothing in them is in use or unsaved. The agents' own notes are copied first.",
                match doomed.len() {
                    1 => "1 folder and its branch".to_string(),
                    count => format!("{count} folders and their branches"),
                }
            ),
        },
    )?;
    match approval {
        Approval::Withheld(answer) => {
            let mut report = json(&plan)?;
            report["approval"] = answer;
            Ok(report)
        }
        Approval::Granted(attempt) => {
            let named: Vec<String> = doomed.into_iter().map(|one| one.branch).collect();
            let run = run_remove_merged(repo_path, base, &named, false)
                .and_then(|done| Ok((done.removed.len() == named.len(), json(&done)?)));
            deletion_approval::finish(repo_path, &attempt, run)
        }
    }
}

/// Remove merged, idle, clean `work/*` worktrees (Issue #7324). What keeps a
/// worktree and how one is removed is [`removal`]'s, shared with the removal
/// that follows a completed task.
pub(crate) fn run_remove_merged(
    repo_path: &Path,
    base: &str,
    branches: &[String],
    dry_run: bool,
) -> Result<RemoveMergedReport, SpecOpsError> {
    let survey = survey_worktrees(repo_path, base)?;
    let mut report = RemoveMergedReport {
        dry_run,
        base: base.to_string(),
        candidates: Vec::new(),
        kept: Vec::new(),
        removed: Vec::new(),
        failed: Vec::new(),
        not_found: branches
            .iter()
            .filter(|wanted| {
                !survey
                    .probes
                    .iter()
                    .any(|probe| probe.branch.as_deref() == Some(wanted.as_str()))
            })
            .cloned()
            .collect(),
    };
    for probe in survey.probes {
        if !branches.is_empty()
            && !probe
                .branch
                .as_ref()
                .is_some_and(|branch| branches.contains(branch))
        {
            continue;
        }
        let mut entry = RemovalEntry {
            worktree: probe.root.clone(),
            branch: probe.branch.clone(),
            local_records: Vec::new(),
            archive: None,
        };
        let keep = |entry: RemovalEntry, reason: String| RemovalKept {
            worktree: entry.worktree,
            branch: entry.branch,
            reason,
        };
        if let Some(reason) = removal_keep_reason(&probe, base, &survey.protected) {
            report.kept.push(keep(entry, reason));
            continue;
        }
        let target = removal::Target {
            project_root: repo_path,
            git_root: &survey.git_root,
            root: &probe.root,
            listed_path: survey
                .listed_paths
                .get(&probe.root)
                .map_or(probe.root.as_path(), PathBuf::as_path),
            branch: probe.branch.as_deref().expect("work/ branch checked"),
            base,
            force_filesystem_delete: false,
        };
        match removal::judge_content(&target) {
            Ok(records) => entry.local_records = records.into_iter().collect(),
            Err(reason) => {
                report.kept.push(keep(entry, reason));
                continue;
            }
        }
        if !dry_run {
            match removal::remove(&target, &|| Ok(())) {
                removal::Outcome::Removed { archive } => {
                    entry.archive = archive;
                    report.removed.push(entry.clone());
                }
                removal::Outcome::Kept(reason) => {
                    report.kept.push(keep(entry, reason));
                    continue;
                }
                removal::Outcome::Failed(reason) => {
                    report.failed.push(keep(entry, reason));
                    continue;
                }
            }
        }
        report.candidates.push(entry);
    }
    Ok(report)
}

/// What is using the worktree at `root` right now: a process under it or a
/// live launch. Reads the host afresh.
pub(crate) fn live_use(root: &Path) -> Result<Option<String>, String> {
    Ok(live_uses(&[root.to_path_buf()])?.remove(root))
}

/// The same for several worktrees, from one reading of the host. A worktree
/// nothing uses is not in the answer.
pub(crate) fn live_uses(roots: &[PathBuf]) -> Result<BTreeMap<PathBuf, String>, String> {
    if roots.is_empty() {
        return Ok(BTreeMap::new());
    }
    let system = process_table()?;
    let hosts = live_gwt_hosts(&system);
    let tracked = scan_tracked_launches(&gwt_core::paths::gwt_sessions_dir(), &hosts);
    let mut uses: BTreeMap<PathBuf, String> = tracked
        .into_iter()
        .filter(|(root, _)| roots.contains(root))
        .map(|(root, sessions)| (root, format!("tracked launch: {}", sessions.join(", "))))
        .collect();
    // A process is the plainer evidence, so it is the one that is told.
    uses.extend(
        scan_processes(&system, roots)
            .into_iter()
            .map(|(root, names)| (root, format!("active process: {}", names.join(", ")))),
    );
    Ok(uses)
}

/// Every listed worktree probed against the same process snapshot.
struct WorktreeSurvey {
    repo_path: PathBuf,
    git_root: PathBuf,
    probes: Vec<WorktreeProbe>,
    protected: Vec<ProtectedRoot>,
    /// Canonical root → the path `git worktree list` reports, which is what
    /// the git cleanup compares against.
    listed_paths: BTreeMap<PathBuf, PathBuf>,
}

fn survey_worktrees(repo_path: &Path, base: &str) -> Result<WorktreeSurvey, SpecOpsError> {
    let repo_path = dunce::canonicalize(repo_path).unwrap_or_else(|_| repo_path.to_path_buf());
    let git_root = git_root_for(&repo_path);
    let worktrees = gwt_git::worktree::WorktreeManager::new(&git_root)
        .list()
        .map_err(|error| unexpected(format!("git worktree list failed: {error}")))?;
    let mut listed_paths = BTreeMap::new();
    let roots: Vec<(PathBuf, Option<String>)> = worktrees
        .iter()
        .filter(|info| !info.prunable)
        .map(|info| {
            let root = dunce::canonicalize(&info.path).unwrap_or_else(|_| info.path.clone());
            listed_paths.insert(root.clone(), info.path.clone());
            (root, info.branch.clone())
        })
        .collect();
    let root_paths: Vec<PathBuf> = roots.iter().map(|(root, _)| root.clone()).collect();
    let system = process_table().map_err(unexpected)?;
    let processes = scan_processes(&system, &root_paths);
    let hosts = live_gwt_hosts(&system);
    let tracked = scan_tracked_launches(&gwt_core::paths::gwt_sessions_dir(), &hosts);
    let probes: Vec<WorktreeProbe> = roots
        .iter()
        .enumerate()
        .map(|(index, (root, branch))| WorktreeProbe {
            root: root.clone(),
            is_base_branch_workspace: branch
                .as_deref()
                .is_some_and(|branch| branch == base || gwt_git::is_protected_branch(branch)),
            branch: branch.clone(),
            is_main: index == 0,
            has_build_artifacts: root.join(BUILD_ARTIFACT_DIR).is_dir(),
            active_processes: processes.get(root).cloned().unwrap_or_default(),
            tracked_sessions: tracked.get(root).cloned().unwrap_or_default(),
            merged: head_is_merged_into(&git_root, root, base),
        })
        .collect();
    let protected = protected_roots(&repo_path, &root_paths);
    Ok(WorktreeSurvey {
        repo_path,
        git_root,
        probes,
        protected,
        listed_paths,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GcRemoval {
    pub worktree: PathBuf,
    pub target: PathBuf,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GcFailure {
    pub worktree: PathBuf,
    pub target: PathBuf,
    pub reason: String,
    #[serde(default)]
    pub bytes: u64,
}

#[derive(Debug, Serialize)]
pub(crate) struct GcReport {
    pub dry_run: bool,
    pub base: String,
    pub include_unmerged: bool,
    pub include_protected_workspaces: bool,
    pub candidates: Vec<GcCandidate>,
    pub kept: Vec<GcKept>,
    pub reclaimable_bytes: u64,
    pub removed: Vec<GcRemoval>,
    pub failed: Vec<GcFailure>,
    pub reclaimed_bytes: u64,
    pub unreclaimed_bytes: u64,
    pub unreclaimed_by_reason: Vec<GcUnreclaimedReason>,
    pub pressure_volumes: BTreeSet<String>,
    pub reclaimed_volumes: BTreeMap<String, u64>,
    pub disk_space: crate::disk_space::DiskSpaceStatus,
}

pub(crate) fn run_gc(
    repo_path: &Path,
    base: &str,
    options: GcOptions,
    dry_run: bool,
) -> Result<GcReport, SpecOpsError> {
    run_gc_with_pressure(repo_path, base, options, dry_run, None)
}

/// Automatic GC gives unmerged caches lower priority, rather than permanent
/// protection. The probe is shared with the trigger, including its configured
/// thresholds. Every target must belong to a volume still under pressure.
pub(crate) fn run_gc_with_pressure(
    repo_path: &Path,
    base: &str,
    mut options: GcOptions,
    dry_run: bool,
    pressure_probe: Option<&dyn Fn() -> crate::disk_space::DiskSpaceStatus>,
) -> Result<GcReport, SpecOpsError> {
    let WorktreeSurvey {
        repo_path,
        probes,
        protected,
        ..
    } = survey_worktrees(repo_path, base)?;
    let unmerged: BTreeSet<_> = probes
        .iter()
        .filter(|probe| probe.merged == Ok(false))
        .map(|probe| probe.root.clone())
        .collect();
    if pressure_probe.is_some() {
        options.include_unmerged = true;
    }
    let mut plan = plan(probes, base, options, &protected);
    for candidate in &mut plan.candidates {
        candidate.bytes = directory_size(&candidate.target);
    }
    let initially_kept = plan.kept.len();
    if pressure_probe.is_some() {
        plan.candidates.sort_by_key(|candidate| {
            (
                unmerged.contains(&candidate.worktree),
                std::cmp::Reverse(candidate.bytes),
            )
        });
    }
    let mut candidates = Vec::new();
    let mut removed = Vec::new();
    let mut failed = Vec::new();
    let mut pressure_volumes = BTreeSet::new();
    let mut reclaimed_volumes = BTreeMap::new();
    for candidate in plan.candidates {
        let target_volume = crate::disk_space::volume_id(&candidate.target);
        if let Some(probe) = pressure_probe {
            let low_volumes = probe().low_volume_ids();
            pressure_volumes.extend(low_volumes.iter().cloned());
            let reason = match &target_volume {
                Err(error) => Some(format!("target volume unknown: {error}")),
                Ok(volume) if !low_volumes.contains(volume) => Some(format!(
                    "target volume is not under disk pressure: {volume}"
                )),
                Ok(_) => None,
            };
            if let Some(reason) = reason {
                plan.kept.push(GcKept {
                    worktree: candidate.worktree,
                    branch: candidate.branch,
                    reason,
                    bytes: candidate.bytes,
                });
                continue;
            }
        }
        // Dry runs use the same kernel evidence as deletion. Marker files
        // alone never make a cache busy. Hold both guards through deletion.
        let _artifacts_guard = match try_lock_gc_build_artifacts(&candidate.target) {
            Ok(GcArtifactAccess::Available(guard)) => guard,
            Ok(GcArtifactAccess::Busy(reason)) => {
                plan.kept.push(GcKept {
                    worktree: candidate.worktree,
                    branch: candidate.branch,
                    reason,
                    bytes: candidate.bytes,
                });
                continue;
            }
            Err(error) => {
                failed.push(GcFailure {
                    worktree: candidate.worktree.clone(),
                    target: candidate.target.clone(),
                    reason: format!("build artifact coordination unavailable: {error}"),
                    bytes: candidate.bytes,
                });
                continue;
            }
        };
        if !dry_run {
            // A sweep can take many minutes. Re-read physical processes and
            // live pane/launch sidecars while holding the deletion boundary;
            // enumeration's snapshot cannot authorize a later deletion.
            let system = process_table().map_err(unexpected)?;
            let roots = std::slice::from_ref(&candidate.worktree);
            let processes = scan_processes(&system, roots);
            let hosts = live_gwt_hosts(&system);
            let tracked = scan_tracked_launches(&gwt_core::paths::gwt_sessions_dir(), &hosts);
            let reason = processes
                .get(&candidate.worktree)
                .map(|names| format!("active process: {}", names.join(", ")))
                .or_else(|| {
                    tracked
                        .get(&candidate.worktree)
                        .map(|sessions| format!("tracked launch: {}", sessions.join(", ")))
                });
            if let Some(reason) = reason {
                plan.kept.push(GcKept {
                    worktree: candidate.worktree,
                    branch: candidate.branch,
                    reason,
                    bytes: candidate.bytes,
                });
                continue;
            }
            // Only ever `<worktree>/target` of a listed worktree; the plan
            // cannot name anything else.
            debug_assert_eq!(
                candidate.target,
                candidate.worktree.join(BUILD_ARTIFACT_DIR)
            );
            match std::fs::remove_dir_all(&candidate.target) {
                Ok(()) => {
                    if let Ok(volume) = target_volume {
                        *reclaimed_volumes.entry(volume).or_default() += candidate.bytes;
                    }
                    removed.push(GcRemoval {
                        worktree: candidate.worktree.clone(),
                        target: candidate.target.clone(),
                        bytes: candidate.bytes,
                    });
                }
                Err(error) => failed.push(GcFailure {
                    worktree: candidate.worktree.clone(),
                    target: candidate.target.clone(),
                    reason: error.to_string(),
                    // remove_dir_all may already have removed part of it.
                    bytes: directory_size(&candidate.target),
                }),
            }
        }
        candidates.push(candidate);
    }
    let reclaimable_bytes = candidates.iter().map(|c| c.bytes).sum();
    let reclaimed_bytes = removed.iter().map(|r| r.bytes).sum();
    // Relieve pressure before walking caches that cannot be reclaimed.
    for kept in &mut plan.kept[..initially_kept] {
        kept.bytes = directory_size(&kept.worktree.join(BUILD_ARTIFACT_DIR));
    }
    let unreclaimed_by_reason = unreclaimed_reasons(&plan.kept, &failed);
    let unreclaimed_bytes = unreclaimed_by_reason.iter().map(|entry| entry.bytes).sum();
    let coordinator_root = gwt_core::index_coordinator::coordinator_root();
    let disk_space = pressure_probe.map_or_else(
        || crate::disk_space::probe(&[repo_path.as_path(), coordinator_root.as_path()]),
        |probe| probe(),
    );
    if pressure_probe.is_some() {
        pressure_volumes.extend(disk_space.low_volume_ids());
    }
    Ok(GcReport {
        dry_run,
        base: base.to_string(),
        include_unmerged: options.include_unmerged,
        include_protected_workspaces: options.include_protected_workspaces,
        candidates,
        kept: plan.kept,
        reclaimable_bytes,
        removed,
        failed,
        reclaimed_bytes,
        unreclaimed_bytes,
        unreclaimed_by_reason,
        pressure_volumes,
        reclaimed_volumes,
        disk_space,
    })
}

pub(crate) fn kept_reason_category(reason: &str) -> String {
    reason
        .split([':', '('])
        .next()
        .unwrap_or(reason)
        .trim()
        .to_string()
}

pub(crate) fn unreclaimed_reasons(
    kept: &[GcKept],
    failed: &[GcFailure],
) -> Vec<GcUnreclaimedReason> {
    let mut totals = BTreeMap::<String, (u64, usize)>::new();
    for (reason, bytes) in kept
        .iter()
        .map(|entry| (kept_reason_category(&entry.reason), entry.bytes))
        .chain(
            failed
                .iter()
                .map(|entry| ("removal failed".to_string(), entry.bytes)),
        )
    {
        let total = totals.entry(reason).or_default();
        total.0 += bytes;
        total.1 += 1;
    }
    let mut reasons: Vec<_> = totals
        .into_iter()
        .map(|(reason, (bytes, worktrees))| GcUnreclaimedReason {
            reason,
            bytes,
            worktrees,
        })
        .collect();
    reasons.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.reason.cmp(&b.reason)));
    reasons
}

pub(crate) struct GcArtifactGuard {
    _barrier: std::fs::File,
    _target: super::verification_lease::BuildArtifactGuard,
}

pub(crate) enum GcArtifactAccess {
    Available(GcArtifactGuard),
    Busy(String),
}

/// Legacy/unknown verification owns the root exclusively; pooled verification
/// owns its exact target. Neither may overlap the target deletion interval.
pub(crate) fn try_lock_gc_build_artifacts(target: &Path) -> std::io::Result<GcArtifactAccess> {
    let root = gwt_core::index_coordinator::verification_coordinator_root();
    std::fs::create_dir_all(&root)?;
    let barrier = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(root.join("heavy.lock"))?;
    match fs2::FileExt::try_lock_shared(&barrier) {
        Ok(()) => {}
        Err(error)
            if error.kind() == std::io::ErrorKind::WouldBlock
                || error.raw_os_error() == fs2::lock_contended_error().raw_os_error() =>
        {
            // A live exclusive holder blocks the entire host, not 171
            // independent target owners. Keep metadata as diagnostics only:
            // even a stale ticket cannot authorize bypassing a physical lock.
            let ticket_path = root.join("heavy.ticket.json");
            let ticket = std::fs::read(&ticket_path).ok().and_then(|raw| {
                serde_json::from_slice::<gwt_core::index_coordinator::Ticket>(&raw).ok()
            });
            let holder = ticket.map_or_else(
                || "lease/PID unavailable (missing or unreadable ticket)".to_string(),
                |ticket| {
                    let alive = match crate::process::host_process_liveness(ticket.owner.pid) {
                        Some(true) => "true",
                        Some(false) => "false",
                        None => "unknown",
                    };
                    format!(
                        "lease_id={}; target={}; owner_pid={}; owner_start_id={}; owner_pid_alive={alive}",
                        ticket.lease_id.as_deref().unwrap_or("unknown"),
                        ticket.target,
                        ticket.owner.pid,
                        ticket.owner.start_id,
                    )
                },
            );
            return Ok(GcArtifactAccess::Busy(format!(
                "build artifacts in use by legacy global verification barrier: kernel_lock=contended; lock={}; ticket={}; {holder}",
                root.join("heavy.lock").display(), ticket_path.display()
            )));
        }
        Err(error) => return Err(error),
    }
    Ok(match super::verification_lease::try_lock_build_artifacts(target)? {
        Some(target_guard) => GcArtifactAccess::Available(GcArtifactGuard {
            _barrier: barrier, _target: target_guard,
        }),
        None => GcArtifactAccess::Busy(format!(
            "build artifacts in use by canonical verification or GC: target_lock=contended (kernel or process-local claim); target lock={}; target={}; owner_pid=unrecorded",
            super::verification_lease::build_artifact_lock_path(target)?.display(), target.display()
        )),
    })
}

/// The directory every `git` call in the sweep runs from (Issue #4566 AC-1).
///
/// `run_gc` is handed a worktree by the CLI and the *project root* by the
/// Issues scan. In the Nested Bare + Worktree layout that project root
/// is the container holding `<repo>.git` next to `work/`, `develop/`, … — not
/// a repository at all — so `git worktree list` there failed with `not a git
/// repository` and the automatic sweep reported zero candidates while the CLI
/// listed dozens. Resolving the repository here makes the enumeration depend
/// on the repository rather than on which directory the caller started in, so
/// both callers see the same worktrees.
///
/// A path that already is a repository is used unchanged: that is the CLI's
/// working path, and redirecting it to the shared git directory would change
/// nothing but the ways it can go wrong.
pub(crate) fn git_root_for(repo_path: &Path) -> PathBuf {
    if is_repository(repo_path) {
        return repo_path.to_path_buf();
    }
    gwt_core::repo_hash::resolve_repository_common_dir(repo_path)
        .unwrap_or_else(|| repo_path.to_path_buf())
}

/// A working tree (`.git` directory or worktree link file) or a git directory
/// itself (bare repositories included).
fn is_repository(path: &Path) -> bool {
    path.join(".git").exists() || (path.join("HEAD").is_file() && path.join("objects").is_dir())
}

/// The calling worktree and the worktree whose `target/` hosts the running
/// `gwtd`: deleting either would pull the floor from under this very call.
pub(crate) fn protected_roots(repo_path: &Path, roots: &[PathBuf]) -> Vec<ProtectedRoot> {
    let mut protected = vec![ProtectedRoot {
        root: repo_path.to_path_buf(),
        reason: "current worktree".to_string(),
    }];
    if let Some(owner) = std::env::current_exe()
        .ok()
        .and_then(|exe| gwt_skills::build_output_owner_root(&exe))
    {
        let owner = dunce::canonicalize(&owner).unwrap_or_else(|_| PathBuf::from(&owner));
        if let Some(root) = roots.iter().find(|root| **root == owner) {
            protected.push(ProtectedRoot {
                root: root.clone(),
                reason: "hosts the running gwtd binary".to_string(),
            });
        }
    }
    protected
}

/// `git merge-base --is-ancestor <worktree HEAD> origin/<base>`, run in the
/// main repository so every worktree is judged against the same refs. No
/// fetch: a stale `origin/<base>` can only under-report merges, which keeps
/// a worktree rather than deleting one.
pub(crate) fn head_is_merged_into(
    repo_path: &Path,
    worktree: &Path,
    base: &str,
) -> Result<bool, String> {
    let head = git_stdout(worktree, &["rev-parse", "--verify", "HEAD"])?;
    commit_is_merged_into(repo_path, head.trim(), base)
}

/// Whether `commit` is an ancestor of `origin/<base>`.
pub(crate) fn commit_is_merged_into(
    repo_path: &Path,
    commit: &str,
    base: &str,
) -> Result<bool, String> {
    let mut command = gwt_core::process::hidden_command("git");
    command
        .args([
            "merge-base",
            "--is-ancestor",
            commit,
            // In full: a local branch or a tag may be named `origin/<base>`.
            &format!("refs/remotes/origin/{base}"),
        ])
        .current_dir(repo_path);
    gwt_core::process::scrub_git_env(&mut command);
    let output = command
        .output()
        .map_err(|error| format!("git merge-base failed to start: {error}"))?;
    match output.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(format!(
            "git merge-base --is-ancestor failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )),
    }
}

pub(crate) fn git_stdout(cwd: &Path, args: &[&str]) -> Result<String, String> {
    let mut command = gwt_core::process::hidden_command("git");
    command.args(args).current_dir(cwd);
    gwt_core::process::scrub_git_env(&mut command);
    let output = command
        .output()
        .map_err(|error| format!("git {} failed to start: {error}", args.join(" ")))?;
    if !output.status.success() {
        return Err(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// One snapshot of the host's processes with their executables and working
/// directories. Both the worktree attribution and the launch-liveness check
/// read it, so the sweep judges every worktree against the same instant.
fn process_table() -> Result<System, String> {
    let mut system =
        System::new().map_err(|error| format!("process census unavailable: {error}"))?;
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing()
            .with_exe(UpdateKind::Always)
            .with_cwd(UpdateKind::Always),
    );
    Ok(system)
}

/// The gwt Host executable. It is the only process that creates a runtime
/// namespace directory, so it is the only process whose PID can legitimately
/// name one.
const HOST_BINARY_STEM: &str = "gwt";

/// Live gwt Host processes by PID, with the OS start time that separates a
/// Host from a process that merely inherited its PID (Issue #4594).
///
/// `gwtd` and the agent processes are deliberately absent: they never own a
/// runtime namespace.
fn live_gwt_hosts(system: &System) -> BTreeMap<u32, u64> {
    system
        .processes()
        .iter()
        .filter(|(_, process)| {
            let stem = process
                .exe()
                .and_then(Path::file_stem)
                .map(std::ffi::OsStr::to_string_lossy)
                .unwrap_or_else(|| Path::new(process.name()).to_string_lossy());
            stem.eq_ignore_ascii_case(HOST_BINARY_STEM)
        })
        .map(|(pid, process)| {
            (
                pid.as_u32(),
                crate::process::snapshot_process_start_identity(pid.as_u32(), process),
            )
        })
        .collect()
}

/// Whether the PID naming a runtime namespace still belongs to the gwt Host
/// that wrote it (Issue #4594).
///
/// `hosts` holds only live gwt Hosts, so a PID the OS has handed to something
/// else is simply absent — which is the case that mattered in production:
/// 4016 namespaces outlived their Hosts, and the 39 live PIDs among them had
/// become `bluetoothuserd`, `loginwindow`, `photoanalysisd` and friends,
/// processes that never exit. When the sidecar recorded its writer's start
/// time (Issue #3964), that must match too: one gwt Host can inherit an
/// earlier one's PID. A Host whose start time the OS will not report keeps the
/// launch — the sweep deletes, so an unreadable process table must not widen
/// it.
fn namespace_host_is_live(
    hosts: &BTreeMap<u32, u64>,
    host_pid: u32,
    recorded_start: Option<u64>,
) -> bool {
    let Some(started_at) = hosts.get(&host_pid) else {
        return false;
    };
    match recorded_start.filter(|value| *value > 0) {
        Some(recorded) => *started_at == 0 || *started_at == recorded,
        None => true,
    }
}

/// Every process on the host whose cwd or executable lies under one of
/// `roots`, keyed by root (`name (pid N)`). Any process counts, not only
/// heavy ones: an agent shell idling in the worktree still owns its build.
fn scan_processes(system: &System, roots: &[PathBuf]) -> BTreeMap<PathBuf, Vec<String>> {
    let mut found: BTreeMap<PathBuf, Vec<String>> = BTreeMap::new();
    if roots.is_empty() {
        return found;
    }
    // Roots are canonical; Windows can report a process cwd through its
    // short-name alias, which must still protect the same physical worktree.
    let normalize = |path: &Path| dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let own_pid = std::process::id();
    for (pid, process) in system.processes() {
        let pid = pid.as_u32();
        if pid == own_pid {
            continue;
        }
        let exe = process.exe();
        let cwd = process.cwd();
        let normalized_exe = exe.map(normalize);
        let normalized_cwd = cwd.map(normalize);
        let Some(root) =
            attribute_worktree(normalized_cwd.as_deref(), normalized_exe.as_deref(), roots)
        else {
            continue;
        };
        let name = exe
            .and_then(Path::file_name)
            .map(|file| file.to_string_lossy().into_owned())
            .unwrap_or_else(|| process.name().to_string_lossy().into_owned());
        found
            .entry(root.to_path_buf())
            .or_default()
            .push(format!("{name} (pid {pid})"));
    }
    for names in found.values_mut() {
        names.sort();
    }
    found
}

/// Live launches, keyed by the worktree their Session record names, each
/// described as `<session id> (<the evidence that kept it>)` (Issue #4643
/// AC-5). A launch is live while the gwt Host process that wrote its runtime
/// sidecar is still that Host, the sidecar is not terminal, and the PTY child
/// it names is alive. Session status alone is not evidence: hundreds of
/// `Running` records outlive their panes, and a live Host alone is not either
/// — it outlives every pane it closes (Issue #4643).
fn scan_tracked_launches(
    sessions_dir: &Path,
    hosts: &BTreeMap<u32, u64>,
) -> BTreeMap<PathBuf, Vec<String>> {
    let mut found: BTreeMap<PathBuf, Vec<String>> = BTreeMap::new();
    let Ok(namespaces) = std::fs::read_dir(sessions_dir.join("runtime")) else {
        return found;
    };
    for namespace in namespaces.flatten() {
        let Some(host_pid) = namespace
            .file_name()
            .to_str()
            .and_then(|value| value.parse::<u32>().ok())
        else {
            continue;
        };
        if !hosts.contains_key(&host_pid) {
            continue;
        }
        let Ok(sidecars) = std::fs::read_dir(namespace.path()) else {
            continue;
        };
        for sidecar in sidecars.flatten() {
            let path = sidecar.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            let Some(session_id) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            let Ok(state) = std::fs::read_to_string(&path)
                .map_err(|_| ())
                .and_then(|text| {
                    serde_json::from_str::<gwt_agent::session::SessionRuntimeState>(&text)
                        .map_err(|_| ())
                })
            else {
                continue;
            };
            if !namespace_host_is_live(hosts, host_pid, state.host_started_at) {
                continue;
            }
            if matches!(
                state.status,
                gwt_agent::AgentStatus::Stopped | gwt_agent::AgentStatus::Interrupted
            ) {
                continue;
            }
            let Some(child_pid) = pty_child_is_alive(&state) else {
                continue;
            };
            let Ok(session) = gwt_agent::Session::load_and_migrate(
                &sessions_dir.join(format!("{session_id}.toml")),
            ) else {
                continue;
            };
            let root = dunce::canonicalize(&session.worktree_path)
                .unwrap_or_else(|_| session.worktree_path.clone());
            found.entry(root).or_default().push(format!(
                "{session_id} (gwt Host pid {host_pid}, PTY child pid {child_pid} alive, status {:?})",
                state.status
            ));
        }
    }
    for ids in found.values_mut() {
        ids.sort();
        ids.dedup();
    }
    found
}

/// The PTY child the sidecar names, when it is still that process.
///
/// A sidecar that names no child is not a live launch (Issue #4643 AC-3): a
/// closed pane's sidecar stays `Running` or `Idle` whenever the close could
/// not prove the child exited, and without a child there is nothing left to
/// tell it from a live one. A running agent is still kept by the process
/// scan, whose cwd attribution sees it in its worktree. When the start time
/// was recorded it must match too, so a recycled PID keeps nothing.
fn pty_child_is_alive(state: &gwt_agent::session::SessionRuntimeState) -> Option<u32> {
    let child_pid = state.child_pid.filter(|pid| *pid > 0)?;
    let alive = match state.child_started_at.filter(|started| *started > 0) {
        Some(started_at) => crate::process::exact_pty_process_tree_is_alive(child_pid, started_at),
        None => crate::process::is_process_alive(child_pid),
    };
    alive.then_some(child_pid)
}

/// Sum of file sizes under `dir`, following no symlinks. Unreadable entries
/// count as zero: the size is an estimate for the operator, not a ledger.
pub(crate) fn directory_size(dir: &Path) -> u64 {
    let mut total = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if metadata.is_dir() {
                stack.push(entry.path());
            } else if metadata.is_file() {
                total += metadata.len();
            }
        }
    }
    total
}

fn unexpected(message: String) -> SpecOpsError {
    SpecOpsError::Api(gwt_github::client::ApiError::Unexpected(message))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both opt-ins on, for the tests that assert an exclusion no option can
    /// override.
    fn both_opt_ins() -> GcOptions {
        GcOptions {
            include_unmerged: true,
            include_protected_workspaces: true,
        }
    }

    fn probe(root: &str) -> WorktreeProbe {
        WorktreeProbe {
            root: PathBuf::from(root),
            branch: Some(format!("work/{}", root.rsplit('/').next().unwrap_or(root))),
            is_main: false,
            is_base_branch_workspace: false,
            has_build_artifacts: true,
            active_processes: Vec::new(),
            tracked_sessions: Vec::new(),
            merged: Ok(true),
        }
    }

    fn kept_reason<'a>(plan: &'a GcPlan, root: &str) -> &'a str {
        plan.kept
            .iter()
            .find(|kept| kept.worktree == Path::new(root))
            .map(|kept| kept.reason.as_str())
            .unwrap_or_else(|| panic!("{root} not kept: {plan:?}"))
    }

    /// AC-1: a merged worktree with no process and a `target/` is reclaimed.
    #[test]
    fn merged_idle_worktree_with_build_artifacts_is_a_candidate() {
        let plan = plan(
            vec![probe("/work/issue-1")],
            "develop",
            GcOptions::default(),
            &[],
        );
        assert_eq!(plan.candidates.len(), 1, "{plan:?}");
        assert_eq!(plan.candidates[0].worktree, Path::new("/work/issue-1"));
        assert_eq!(
            plan.candidates[0].target,
            Path::new("/work/issue-1").join(BUILD_ARTIFACT_DIR)
        );
        assert_eq!(plan.candidates[0].branch.as_deref(), Some("work/issue-1"));
        assert!(plan.kept.is_empty());
    }

    /// AC-2: a worktree with a process under it is kept and the process is
    /// named, even when it is merged and `include_unmerged` is set.
    #[test]
    fn worktree_with_an_active_process_is_kept_with_the_process_named() {
        let mut busy = probe("/work/issue-2");
        busy.active_processes = vec!["claude.exe (pid 4242)".to_string()];
        let plan = plan(vec![busy], "develop", both_opt_ins(), &[]);
        assert!(plan.candidates.is_empty(), "{plan:?}");
        let reason = kept_reason(&plan, "/work/issue-2");
        assert!(reason.starts_with("active process"), "{reason}");
        assert!(reason.contains("claude.exe (pid 4242)"), "{reason}");
    }

    /// AC-2: a live tracked launch keeps the worktree even with no visible
    /// process (a docker runtime target runs elsewhere).
    #[test]
    fn worktree_with_a_tracked_launch_is_kept_with_the_session_named() {
        let mut launched = probe("/work/issue-3");
        launched.tracked_sessions = vec!["session-abc".to_string()];
        let plan = plan(vec![launched], "develop", GcOptions::default(), &[]);
        assert!(plan.candidates.is_empty(), "{plan:?}");
        let reason = kept_reason(&plan, "/work/issue-3");
        assert!(reason.starts_with("tracked launch"), "{reason}");
        assert!(reason.contains("session-abc"), "{reason}");
    }

    /// AC-3: an unmerged worktree is kept by default and the reason names
    /// the base and the flag that would include it.
    #[test]
    fn unmerged_worktree_is_kept_by_default() {
        let mut unmerged = probe("/work/issue-4");
        unmerged.merged = Ok(false);
        let plan = plan(vec![unmerged], "develop", GcOptions::default(), &[]);
        assert!(plan.candidates.is_empty(), "{plan:?}");
        let reason = kept_reason(&plan, "/work/issue-4");
        assert!(reason.contains("origin/develop"), "{reason}");
        assert!(reason.contains("include_unmerged"), "{reason}");
    }

    /// AC-3: `include_unmerged:true` makes the unmerged idle worktree a
    /// candidate.
    #[test]
    fn include_unmerged_reclaims_an_unmerged_idle_worktree() {
        let mut unmerged = probe("/work/issue-5");
        unmerged.merged = Ok(false);
        let plan = plan(vec![unmerged], "develop", both_opt_ins(), &[]);
        assert_eq!(plan.candidates.len(), 1, "{plan:?}");
    }

    /// AC-3: when the merge check itself failed the worktree is kept even
    /// with `include_unmerged`; an unreadable state is not "unmerged".
    #[test]
    fn unknown_merge_state_is_kept_with_the_error() {
        let mut unknown = probe("/work/issue-6");
        unknown.merged = Err("git rev-parse HEAD failed".to_string());
        let plan = plan(vec![unknown], "develop", both_opt_ins(), &[]);
        assert!(plan.candidates.is_empty(), "{plan:?}");
        let reason = kept_reason(&plan, "/work/issue-6");
        assert!(reason.contains("git rev-parse HEAD failed"), "{reason}");
    }

    /// The main worktree and protected roots (the calling worktree, the one
    /// hosting the running gwtd) are never candidates.
    #[test]
    fn main_and_protected_worktrees_are_kept() {
        let mut main = probe("/repo");
        main.is_main = true;
        let current = probe("/work/issue-7");
        let protected = vec![ProtectedRoot {
            root: PathBuf::from("/work/issue-7"),
            reason: "current worktree".to_string(),
        }];
        let plan = plan(vec![main, current], "develop", both_opt_ins(), &protected);
        assert!(plan.candidates.is_empty(), "{plan:?}");
        assert_eq!(kept_reason(&plan, "/repo"), "main worktree");
        assert_eq!(kept_reason(&plan, "/work/issue-7"), "current worktree");
    }

    /// A worktree without `target/` has nothing to reclaim and says so.
    #[test]
    fn worktree_without_build_artifacts_is_kept() {
        let mut clean = probe("/work/issue-8");
        clean.has_build_artifacts = false;
        let plan = plan(vec![clean], "develop", GcOptions::default(), &[]);
        assert!(plan.candidates.is_empty(), "{plan:?}");
        assert!(kept_reason(&plan, "/work/issue-8").contains("no target/"));
    }

    /// Issue #4594: a runtime namespace is named by the gwt Host's PID, and
    /// the OS recycles PIDs. On the reporting host 4016 namespaces outlived
    /// their Hosts; of the 40 whose PID was still alive, 39 had been inherited
    /// by unrelated processes that never exit (`bluetoothuserd`,
    /// `loginwindow`, `photoanalysisd`, …), so 186 of 242 `tracked launch`
    /// keeps were permanent and held 445 GiB of build cache for launches that
    /// had ended days earlier. `kill(pid, 0)` cannot tell an inherited PID
    /// from its writer; the process table can.
    #[test]
    fn a_namespace_whose_pid_was_inherited_is_not_a_live_launch() {
        let hosts = BTreeMap::from([(4242u32, 1000u64)]);

        assert!(namespace_host_is_live(&hosts, 4242, None));
        assert!(!namespace_host_is_live(&hosts, 909, None));
    }

    /// The other half of the same rule: one gwt Host can inherit an earlier
    /// gwt Host's PID, which the executable alone would not catch. A sidecar
    /// that recorded its writer's start time (Issue #3964) is judged by it.
    #[test]
    fn a_namespace_from_an_earlier_host_with_the_same_pid_is_not_live() {
        let hosts = BTreeMap::from([(4242u32, 1000u64)]);

        assert!(namespace_host_is_live(&hosts, 4242, Some(1000)));
        assert!(!namespace_host_is_live(&hosts, 4242, Some(17)));
    }

    /// A Host whose start time the OS will not report stays live: the sweep
    /// deletes build caches, so an unreadable process table keeps rather than
    /// reclaims.
    #[test]
    fn an_unreadable_host_start_time_keeps_the_launch() {
        let hosts = BTreeMap::from([(4242u32, 0u64)]);

        assert!(namespace_host_is_live(&hosts, 4242, Some(1000)));
    }

    /// End to end over the sidecar tree: a namespace held by a live gwt Host
    /// tracks its worktree, and the identical namespace of a PID something
    /// else inherited tracks nothing (Issue #4594).
    #[test]
    fn scan_tracked_launches_skips_namespaces_whose_pid_was_inherited() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let sessions = tmp.path().join("sessions");
        let live_worktree = tmp.path().join("work").join("live");
        let dead_worktree = tmp.path().join("work").join("dead");
        let live = write_tracked_launch(&sessions, 4242, &live_worktree);
        let dead = write_tracked_launch(&sessions, 909, &dead_worktree);
        let canonical = |path: &Path| dunce::canonicalize(path).expect("canonicalize");

        let hosts = BTreeMap::from([(4242u32, 1000u64)]);
        let tracked = scan_tracked_launches(&sessions, &hosts);

        let evidence = tracked
            .get(&canonical(&live_worktree))
            .unwrap_or_else(|| panic!("live launch not tracked: {tracked:?}"));
        assert_eq!(evidence.len(), 1, "{tracked:?}");
        assert!(evidence[0].starts_with(&live), "{evidence:?}");
        assert_eq!(
            tracked.get(&canonical(&dead_worktree)),
            None,
            "{tracked:?} ({dead})"
        );
    }

    /// Write `runtime` as the sidecar under `runtime/<host_pid>/` plus the
    /// Session it names, and return the session id.
    fn write_tracked_launch_with(
        sessions: &Path,
        host_pid: u32,
        worktree: &Path,
        runtime: gwt_agent::SessionRuntimeState,
    ) -> String {
        std::fs::create_dir_all(worktree).expect("worktree");
        let session = gwt_agent::Session::new(
            worktree.to_path_buf(),
            "work/issue-1",
            gwt_agent::AgentId::ClaudeCode,
        );
        std::fs::create_dir_all(sessions).expect("sessions dir");
        session.save(sessions).expect("session");
        let path = gwt_agent::runtime_state_path_for_pid(sessions, host_pid, &session.id);
        std::fs::create_dir_all(path.parent().expect("namespace")).expect("namespace dir");
        runtime.save(&path).expect("sidecar");
        session.id
    }

    /// A launch whose PTY child is this very test process: alive for as long
    /// as the assertion runs.
    fn write_tracked_launch(sessions: &Path, host_pid: u32, worktree: &Path) -> String {
        write_tracked_launch_with(
            sessions,
            host_pid,
            worktree,
            runtime_with_child(gwt_agent::AgentStatus::Running, Some(live_child())),
        )
    }

    fn runtime_with_child(
        status: gwt_agent::AgentStatus,
        child: Option<(u32, u64)>,
    ) -> gwt_agent::SessionRuntimeState {
        let mut runtime = gwt_agent::SessionRuntimeState::new(status);
        runtime.child_pid = child.map(|(pid, _)| pid);
        runtime.child_started_at = child.map(|(_, started_at)| started_at);
        runtime
    }

    fn live_child() -> (u32, u64) {
        let pid = std::process::id();
        let started_at = crate::process::host_process_start_time(pid).expect("own start time");
        (pid, started_at)
    }

    /// A PTY child that has exited: a PID no process on the host holds, with
    /// a start time nothing can match.
    fn exited_child() -> (u32, u64) {
        (i32::MAX as u32, 1)
    }

    /// Issue #4643 AC-6: the four sidecar shapes under one live gwt Host.
    /// Only the launch whose exact PTY child is alive keeps its worktree;
    /// a surviving Host alone never does.
    #[test]
    fn scan_tracked_launches_keeps_only_launches_whose_pty_child_is_alive() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let sessions = tmp.path().join("sessions");
        let worktree = |name: &str| tmp.path().join("work").join(name);
        let canonical = |path: &Path| dunce::canonicalize(path).expect("canonicalize");
        let running = gwt_agent::AgentStatus::Running;

        // (a) live pane
        let live = write_tracked_launch(&sessions, 4242, &worktree("live"));
        // (b) closed pane: the hook left it Idle, its PTY child is gone
        write_tracked_launch_with(
            &sessions,
            4242,
            &worktree("closed"),
            runtime_with_child(gwt_agent::AgentStatus::Idle, Some(exited_child())),
        );
        // (c) no child evidence at all
        write_tracked_launch_with(
            &sessions,
            4242,
            &worktree("no-child"),
            runtime_with_child(running, None),
        );
        // (d) terminal status, even with a live child recorded
        write_tracked_launch_with(
            &sessions,
            4242,
            &worktree("stopped"),
            runtime_with_child(gwt_agent::AgentStatus::Stopped, Some(live_child())),
        );

        let hosts = BTreeMap::from([(4242u32, 1000u64)]);
        let tracked = scan_tracked_launches(&sessions, &hosts);

        let evidence = tracked
            .get(&canonical(&worktree("live")))
            .unwrap_or_else(|| panic!("live launch not tracked: {tracked:?}"));
        assert_eq!(evidence.len(), 1, "{tracked:?}");
        assert!(evidence[0].starts_with(&live), "{evidence:?}");
        for name in ["closed", "no-child", "stopped"] {
            assert_eq!(
                tracked.get(&canonical(&worktree(name))),
                None,
                "{name}: {tracked:?}"
            );
        }
    }

    /// Issue #4643 AC-5: the kept reason names the evidence that kept it, so
    /// an operator no longer has to read the sidecar by hand.
    #[test]
    fn tracked_launch_evidence_names_the_host_the_child_and_the_status() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let sessions = tmp.path().join("sessions");
        let worktree = tmp.path().join("work").join("live");
        write_tracked_launch(&sessions, 4242, &worktree);

        let hosts = BTreeMap::from([(4242u32, 1000u64)]);
        let tracked = scan_tracked_launches(&sessions, &hosts);
        let evidence = &tracked[&dunce::canonicalize(&worktree).expect("canonicalize")][0];

        assert!(evidence.contains("gwt Host pid 4242"), "{evidence}");
        assert!(
            evidence.contains(&format!("PTY child pid {} alive", std::process::id())),
            "{evidence}"
        );
        assert!(evidence.contains("status Running"), "{evidence}");
    }

    /// The shared `develop` workspace is merged into the base by definition,
    /// so nothing but this rule keeps the largest `target/` on the host out
    /// of an unqualified sweep.
    #[test]
    fn shared_base_branch_workspace_is_kept_by_default() {
        let mut shared = probe("/work/develop");
        shared.branch = Some("develop".to_string());
        shared.is_base_branch_workspace = true;

        let plan = plan(vec![shared], "develop", GcOptions::default(), &[]);

        assert!(plan.candidates.is_empty(), "{plan:?}");
        let reason = kept_reason(&plan, "/work/develop");
        assert!(reason.contains("shared base-branch workspace"), "{reason}");
        assert!(reason.contains("include_protected_workspaces"), "{reason}");
    }

    /// ...and an operator who understands the rebuild cost can still ask for
    /// it by name.
    #[test]
    fn include_protected_workspaces_reclaims_the_shared_workspace() {
        let mut shared = probe("/work/develop");
        shared.branch = Some("develop".to_string());
        shared.is_base_branch_workspace = true;

        let plan = plan(
            vec![shared],
            "develop",
            GcOptions {
                include_protected_workspaces: true,
                ..GcOptions::default()
            },
            &[],
        );

        assert_eq!(plan.candidates.len(), 1, "{plan:?}");
    }

    /// The opt-in widens exactly one rule: a shared workspace something is
    /// running in stays kept, with the process reason.
    #[test]
    fn include_protected_workspaces_never_overrides_a_running_process() {
        let mut shared = probe("/work/develop");
        shared.branch = Some("develop".to_string());
        shared.is_base_branch_workspace = true;
        shared.active_processes = vec!["cargo (pid 1)".to_string()];

        let plan = plan(vec![shared], "develop", both_opt_ins(), &[]);

        assert!(plan.candidates.is_empty(), "{plan:?}");
        assert!(kept_reason(&plan, "/work/develop").starts_with("active process"));
    }

    /// The process exclusion wins over every other reason: the operator must
    /// see why a merged worktree was not touched.
    #[test]
    fn active_process_reason_wins_over_unmerged() {
        let mut both = probe("/work/issue-9");
        both.active_processes = vec!["cargo.exe (pid 1)".to_string()];
        both.merged = Ok(false);
        let plan = plan(vec![both], "develop", GcOptions::default(), &[]);
        assert!(kept_reason(&plan, "/work/issue-9").starts_with("active process"));
    }

    /// AC-1 end to end on a real repository: a merged sibling worktree's
    /// `target/` is listed with its size by the dry run and removed by the
    /// apply run, while the calling (main) worktree keeps its own.
    #[test]
    fn gc_reports_then_removes_a_merged_sibling_worktree_target() {
        check_gc_verification_boundary(false);
    }

    #[test]
    fn gc_keeps_target_when_legacy_verification_starts_after_snapshot() {
        check_gc_verification_boundary(true);
    }

    fn check_gc_verification_boundary(legacy_exclusive: bool) {
        // ScopedGwtHome is thread-local; Git still inherits the process PATH.
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let _home = gwt_core::test_support::ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let git = |cwd: &Path, args: &[&str]| {
            let output = gwt_core::process::hidden_command("git")
                .args(args)
                .current_dir(cwd)
                .output()
                .expect("git");
            assert!(
                output.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&repo, &["init", "-q", "-b", "develop"]);
        // Fixture commits must not leave detached Git maintenance in the process census.
        git(&repo, &["config", "maintenance.auto", "false"]);
        git(&repo, &["config", "gc.auto", "0"]);
        git(&repo, &["config", "user.email", "t@example.com"]);
        git(&repo, &["config", "user.name", "t"]);
        std::fs::write(repo.join("README.md"), "x").expect("write");
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "init"]);
        // `origin/develop` is what the sweep judges against; point it at the
        // same commit so the sibling worktree counts as merged.
        git(
            &repo,
            &["update-ref", "refs/remotes/origin/develop", "HEAD"],
        );
        let sibling = tmp.path().join("work").join("issue-1");
        git(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "work/issue-1",
                sibling.to_str().expect("utf8"),
            ],
        );
        let sibling_target = sibling.join(BUILD_ARTIFACT_DIR).join("debug");
        std::fs::create_dir_all(&sibling_target).expect("target dir");
        std::fs::write(sibling_target.join("blob.bin"), vec![7u8; 4096]).expect("blob");
        std::fs::create_dir_all(repo.join(BUILD_ARTIFACT_DIR)).expect("main target");

        let mut env = crate::cli::TestEnv::new(repo.clone());
        let mut out = String::new();
        run(
            &mut env,
            WorktreeCommand::GcBuildArtifacts {
                dry_run: true,
                base: None,
                include_unmerged: false,
                include_protected_workspaces: false,
            },
            &mut out,
        )
        .expect("dry run");
        let report: serde_json::Value = serde_json::from_str(&out).expect("json: {out}");
        assert_eq!(report["dry_run"], true);
        assert_eq!(
            report["candidates"].as_array().map(Vec::len),
            Some(1),
            "{out}"
        );
        assert_eq!(report["candidates"][0]["bytes"], 4096, "{out}");
        assert_eq!(report["reclaimable_bytes"], 4096, "{out}");
        assert!(report["removed"].as_array().is_some_and(Vec::is_empty));
        assert!(
            report["kept"]
                .as_array()
                .is_some_and(|kept| kept.iter().any(|k| k["reason"] == "main worktree")),
            "{out}"
        );
        assert!(report["disk_space"]["volumes"].is_array(), "{out}");
        assert!(sibling_target.join("blob.bin").is_file());

        // A coordination I/O error makes the cache unavailable on this run.
        let barrier =
            gwt_core::index_coordinator::verification_coordinator_root().join("heavy.lock");
        std::fs::remove_file(&barrier).expect("remove idle barrier");
        std::fs::create_dir(&barrier).expect("unopenable barrier");
        let failed =
            run_gc(&repo, "develop", both_opt_ins(), true).expect("coordination error report");
        assert_eq!(failed.failed.len(), 1, "{failed:?}");
        assert_eq!(failed.unreclaimed_bytes, 4096, "{failed:?}");
        assert_eq!(failed.reclaimable_bytes, 0, "{failed:?}");
        std::fs::remove_dir(&barrier).expect("restore idle barrier path");

        // #5082: the pressure probe runs after the process snapshot and plan.
        // Start canonical verification there to exercise the deletion race
        // without sleeps or a second planning implementation.
        git(
            &sibling,
            &["commit", "-q", "--allow-empty", "-m", "unmerged"],
        );
        let verification = std::cell::RefCell::new(None);
        let stale_ticket = serde_json::to_vec(&serde_json::json!({
            "schema_version": 1,
            "target": "abandoned-verification",
            "priority": gwt_core::index_coordinator::JobPriority::ManualRebuild,
            "owner": { "pid": u32::MAX, "start_id": "dead-runner" },
            "acquired_at_ms": 0,
            "expires_at_ms": 1,
            "lease_id": "expired-lease"
        }))
        .expect("stale ticket");
        let pressure = || {
            if verification.borrow().is_none() {
                let guard = if legacy_exclusive {
                    let coordinator =
                        gwt_core::index_coordinator::IndexCoordinator::open_default_verification()
                            .expect("legacy coordinator");
                    let file = std::fs::OpenOptions::new()
                        .create(true)
                        .truncate(false)
                        .read(true)
                        .write(true)
                        .open(coordinator.heavy_lock_path())
                        .expect("legacy artifact barrier");
                    fs2::FileExt::try_lock_exclusive(&file).expect("idle legacy lease");
                    // A stale ticket must not override a physically held barrier.
                    std::fs::write(coordinator.heavy_ticket_path(), &stale_ticket)
                        .expect("stale marker under live kernel lock");
                    (Some(file), None)
                } else {
                    (
                        None,
                        Some(
                            crate::cli::verification_lease::try_lock_build_artifacts(
                                &sibling.join(BUILD_ARTIFACT_DIR),
                            )
                            .expect("canonical artifact lock")
                            .expect("idle target"),
                        ),
                    )
                };
                verification.replace(Some(guard));
            }
            crate::disk_space::probe_with(
                &[sibling.as_path()],
                crate::disk_space::DiskThresholds {
                    below_bytes: u64::MAX,
                    below_percent: 100,
                },
            )
        };
        let held = run_gc_with_pressure(
            &repo,
            "develop",
            GcOptions::default(),
            false,
            Some(&pressure),
        )
        .expect("GC while canonical verification starts");
        assert!(sibling_target.join("blob.bin").is_file(), "{held:?}");
        assert!(held.candidates.is_empty(), "{held:?}");
        assert!(held.removed.is_empty(), "{held:?}");
        let held_json = serde_json::to_value(&held).expect("held report");
        assert_eq!(held_json["unreclaimed_bytes"], 4096, "{held_json}");
        assert!(
            held_json["kept"]
                .as_array()
                .unwrap()
                .iter()
                .find(|entry| entry["bytes"] == 4096)
                .unwrap()["reason"]
                .as_str()
                .unwrap()
                .contains(if legacy_exclusive {
                    "legacy global verification barrier"
                } else {
                    "target lock"
                }),
            "{held_json}"
        );
        let unrelated_target = tmp.path().join("unrelated-target");
        std::fs::create_dir_all(&unrelated_target).expect("unrelated target");
        assert_eq!(
            matches!(
                try_lock_gc_build_artifacts(&unrelated_target).expect("unrelated lock"),
                GcArtifactAccess::Available(_)
            ),
            !legacy_exclusive,
            "target locks must not pin unrelated caches; the legacy barrier stays global"
        );
        if legacy_exclusive {
            assert!(held
                .kept
                .iter()
                .any(|entry| entry.reason.contains("owner_pid_alive=false")));
        }
        let canonical_sibling = dunce::canonicalize(&sibling).expect("canonical sibling");
        assert!(
            held.kept.iter().any(|kept| {
                kept.worktree == canonical_sibling && kept.reason.contains("build artifacts in use")
            }),
            "{held:?}"
        );

        let dry = run_gc(&repo, "develop", both_opt_ins(), true).expect("held-target dry run");
        assert!(dry.candidates.is_empty(), "{dry:?}");
        assert_eq!(dry.reclaimable_bytes, 0, "{dry:?}");
        assert!(dry.removed.is_empty(), "{dry:?}");
        assert!(sibling_target.join("blob.bin").is_file());
        // Explicit unlock also releases Unix fork/exec duplicates of this FD.
        let guard = verification
            .borrow_mut()
            .take()
            .expect("verification guard");
        if let Some(legacy) = &guard.0 {
            fs2::FileExt::unlock(legacy).expect("release verification lock");
        }
        drop(guard);
        // Marker/ticket residue without a kernel owner must not pin the cache.
        let coordinator =
            gwt_core::index_coordinator::IndexCoordinator::open_default_verification()
                .expect("coordinator");
        std::fs::write(coordinator.heavy_ticket_path(), &stale_ticket).expect("stale marker");
        git(
            &sibling,
            &["update-ref", "refs/remotes/origin/develop", "HEAD"],
        );

        let mut out = String::new();
        run(
            &mut env,
            WorktreeCommand::GcBuildArtifacts {
                dry_run: false,
                base: Some("develop".to_string()),
                include_unmerged: false,
                include_protected_workspaces: false,
            },
            &mut out,
        )
        .expect("apply");
        let report: serde_json::Value = serde_json::from_str(&out).expect("json: {out}");
        assert_eq!(report["removed"].as_array().map(Vec::len), Some(1), "{out}");
        assert_eq!(report["reclaimed_bytes"], 4096, "{out}");
        assert!(!sibling.join(BUILD_ARTIFACT_DIR).exists());
        assert!(repo.join(BUILD_ARTIFACT_DIR).is_dir());
    }

    /// Issue #7324: the PM can remove merged, idle, clean worktrees on a user
    /// instruction without a raw `git worktree remove`. A dry run reports and
    /// deletes nothing; the apply removes only the merged clean worktree and
    /// its local branch, keeping the dirty and the unmerged ones with reasons.
    #[test]
    fn remove_merged_removes_only_merged_idle_clean_worktrees() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _person = gwt_core::test_support::ScopedEnvOverride::unset(
            gwt_agent::session::GWT_SESSION_ID_ENV,
        );
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let _home = gwt_core::test_support::ScopedGwtHome::set(tmp.path().join("home"));
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let git = |cwd: &Path, args: &[&str]| {
            let output = gwt_core::process::hidden_command("git")
                .args(args)
                .current_dir(cwd)
                .output()
                .expect("git");
            assert!(
                output.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8_lossy(&output.stdout).into_owned()
        };
        git(&repo, &["init", "-q", "-b", "develop"]);
        git(&repo, &["config", "maintenance.auto", "false"]);
        git(&repo, &["config", "gc.auto", "0"]);
        git(&repo, &["config", "user.email", "t@example.com"]);
        git(&repo, &["config", "user.name", "t"]);
        std::fs::write(repo.join("README.md"), "x").expect("write");
        std::fs::write(repo.join(".gitignore"), "*.local\n").expect("write");
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "init"]);
        git(
            &repo,
            &["update-ref", "refs/remotes/origin/develop", "HEAD"],
        );
        let add = |name: &str| {
            let path = tmp.path().join("work").join(name);
            git(
                &repo,
                &[
                    "worktree",
                    "add",
                    "-q",
                    "-b",
                    &format!("work/{name}"),
                    path.to_str().expect("utf8"),
                ],
            );
            path
        };
        let merged = add("issue-1");
        let dirty = add("issue-2");
        std::fs::write(dirty.join("notes.txt"), "unsaved").expect("dirty file");
        let unmerged = add("issue-3");
        std::fs::write(unmerged.join("feature.txt"), "y").expect("write");
        git(&unmerged, &["add", "."]);
        git(&unmerged, &["commit", "-q", "-m", "feature"]);
        // Issue #5767: `git status` alone does not show an ignored file.
        let ignored = add("issue-4");
        std::fs::write(ignored.join("results.local"), "only here").expect("ignored file");

        let mut env = crate::cli::TestEnv::new(repo.clone());
        let mut out = String::new();
        run(
            &mut env,
            WorktreeCommand::RemoveMerged {
                dry_run: true,
                base: None,
                branches: Vec::new(),
                reason: None,
            },
            &mut out,
        )
        .expect("dry run");
        let report: serde_json::Value = serde_json::from_str(&out).expect("json");
        assert_eq!(report["dry_run"], true, "{out}");
        let candidates = report["candidates"].as_array().expect("candidates");
        assert_eq!(candidates.len(), 1, "{out}");
        assert_eq!(candidates[0]["branch"], "work/issue-1", "{out}");
        assert!(report["removed"].as_array().is_some_and(Vec::is_empty));
        let reason = |branch: &str| {
            report["kept"]
                .as_array()
                .and_then(|kept| kept.iter().find(|k| k["branch"] == branch))
                .and_then(|k| k["reason"].as_str())
                .unwrap_or_else(|| panic!("{branch} not kept: {out}"))
                .to_string()
        };
        assert!(
            reason("work/issue-2").contains("uncommitted changes"),
            "{out}"
        );
        assert!(reason("work/issue-3").contains("not merged"), "{out}");
        assert!(reason("work/issue-4").contains("results.local"), "{out}");
        assert!(merged.is_dir(), "dry run must not delete");

        // Scoping to a branch that is not a candidate removes nothing.
        let mut out = String::new();
        run(
            &mut env,
            WorktreeCommand::RemoveMerged {
                dry_run: false,
                base: None,
                branches: vec!["work/issue-2".to_string()],
                reason: None,
            },
            &mut out,
        )
        .expect("scoped apply");
        let scoped: serde_json::Value = serde_json::from_str(&out).expect("json");
        assert!(
            scoped["removed"].as_array().is_some_and(Vec::is_empty),
            "{out}"
        );
        assert!(merged.is_dir() && dirty.is_dir(), "{out}");

        let mut out = String::new();
        run(
            &mut env,
            WorktreeCommand::RemoveMerged {
                dry_run: false,
                base: None,
                branches: Vec::new(),
                reason: None,
            },
            &mut out,
        )
        .expect("apply");
        let applied: serde_json::Value = serde_json::from_str(&out).expect("json");
        assert_eq!(applied["removed"][0]["branch"], "work/issue-1", "{out}");
        assert!(
            applied["failed"].as_array().is_some_and(Vec::is_empty),
            "{out}"
        );
        assert!(!merged.exists(), "{out}");
        assert!(dirty.join("notes.txt").is_file());
        assert!(unmerged.is_dir());
        assert!(ignored.join("results.local").is_file());
        let branches = git(&repo, &["branch", "--list", "work/*"]);
        assert!(!branches.contains("work/issue-1"), "{branches}");
        assert!(branches.contains("work/issue-2") && branches.contains("work/issue-3"));
    }

    /// Issue #4566 AC-1 / AC-3: Issues hands the sweep the project
    /// root — the Nested Bare + Worktree container that holds `<repo>.git`
    /// next to `work/`, `develop/`, … — which is not itself a repository.
    /// Enumerating from there used to fail with `not a git repository` and
    /// report zero candidates while the CLI, given a real worktree, listed
    /// dozens. The sweep now resolves the repository itself, so both callers
    /// see the same worktrees.
    #[test]
    fn gc_enumerates_from_a_project_root_that_is_not_a_repository() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let _home = gwt_core::test_support::ScopedGwtHome::set(tmp.path().join("home"));
        let git = |cwd: &Path, args: &[&str]| {
            let output = gwt_core::process::hidden_command("git")
                .args(args)
                .current_dir(cwd)
                .output()
                .expect("git");
            assert!(
                output.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        };

        // A seed checkout only exists to give the bare repository a commit.
        let seed = tmp.path().join("seed");
        std::fs::create_dir_all(&seed).expect("seed dir");
        git(&seed, &["init", "-q", "-b", "develop"]);
        git(&seed, &["config", "user.email", "t@example.com"]);
        git(&seed, &["config", "user.name", "t"]);
        std::fs::write(seed.join("README.md"), "x").expect("write");
        git(&seed, &["add", "."]);
        git(&seed, &["commit", "-q", "-m", "init"]);

        // The layout the daemon actually points at: a container directory with
        // no `.git` of its own, holding the bare repository and the worktrees.
        let project_root = tmp.path().join("project");
        std::fs::create_dir_all(&project_root).expect("project dir");
        let bare = project_root.join("repo.git");
        git(
            &project_root,
            &[
                "clone",
                "-q",
                "--bare",
                seed.to_str().expect("utf8"),
                bare.to_str().expect("utf8"),
            ],
        );
        // The container is identified through the bare child's `origin`.
        git(
            &bare,
            &["remote", "set-url", "origin", "https://example.com/gwt.git"],
        );
        git(
            &bare,
            &["update-ref", "refs/remotes/origin/develop", "HEAD"],
        );
        assert!(
            !project_root.join(".git").exists(),
            "the container must not be a repository, or the test proves nothing"
        );

        let worktree = project_root.join("work").join("issue-1");
        git(
            &bare,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "work/issue-1",
                worktree.to_str().expect("utf8"),
            ],
        );
        let artifacts = worktree.join(BUILD_ARTIFACT_DIR).join("debug");
        std::fs::create_dir_all(&artifacts).expect("target dir");
        std::fs::write(artifacts.join("blob.bin"), vec![7u8; 4096]).expect("blob");

        let report = run_gc(&project_root, "develop", GcOptions::default(), true)
            .expect("enumeration from a non-repository project root");

        let candidates: Vec<&PathBuf> = report.candidates.iter().map(|c| &c.worktree).collect();
        assert_eq!(candidates.len(), 1, "{report:?}");
        assert!(
            candidates[0].ends_with("issue-1"),
            "{:?}",
            report.candidates
        );
        assert_eq!(report.reclaimable_bytes, 4096, "{report:?}");
        // The merge check runs against the same repository, so a merged
        // worktree is not kept for an unreadable merge state.
        assert!(
            !report
                .kept
                .iter()
                .any(|kept| kept.reason.contains("merge state")),
            "{:?}",
            report.kept
        );
    }
}
