//! Removing the worktree of a completed task (Issue #5767).
//!
//! A task is complete once its Issue is closed. The Issues scan already keeps
//! every close as a durable fact, so `maybe_spawn` only compares those facts
//! with the Issues already handled: no worktree is listed and no `git` runs
//! until a task completed. The work happens on a thread of its own, one
//! completed task at a time, never over all worktrees of the host.
//!
//! Off by default (`[worktree_cleanup]`). Tasks that were already complete
//! when the cleanup is switched on are left alone; `worktree.remove_merged`
//! is the operation for those. What keeps a worktree is
//! `super::removal`'s to say.

use std::collections::{BTreeSet, HashMap};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use gwt_config::{WorktreeCleanupConfig, WorktreeCleanupMode};
use serde::{Deserialize, Serialize};

use super::removal::{self, Outcome, Target};
use crate::cli::worktree_gc;
use crate::scheduler::{IssueClosureEvidence, IssueClosureRecord, IssueClosureState};

/// Append-only history under the project data directory.
pub const RECORD_FILE_NAME: &str = "worktree-cleanup.jsonl";
/// The completed Issues that need nothing more.
const STATE_FILE_NAME: &str = "worktree-cleanup-state.json";
const LOCK_FILE_NAME: &str = "worktree-cleanup.lock";
/// How many entries `issue.monitor.status` shows.
const RECENT_ENTRIES: usize = 20;

/// How long this process has seen the task complete before each attempt. The
/// first wait lets the agent's pane close, the panes of a restarted gwt come
/// back and `origin/<base>` catch up with the merge. A worktree still kept at
/// the last attempt stays for good.
const ATTEMPT_AFTER: [Duration; 4] = [
    Duration::from_secs(10 * 60),
    Duration::from_secs(40 * 60),
    Duration::from_secs(3 * 60 * 60),
    Duration::from_secs(12 * 60 * 60),
];

/// One sweep at a time per process.
static RUNNING: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Copy)]
struct Waiting {
    since: Instant,
    attempts: usize,
}

/// What this process remembers of one project between scans.
#[derive(Debug, Default)]
struct Observed {
    on: bool,
    waiting: HashMap<u64, Waiting>,
}

static OBSERVED: Mutex<Option<HashMap<PathBuf, Observed>>> = Mutex::new(None);

fn with_observed<T>(project_root: &Path, read: impl FnOnce(&mut Observed) -> T) -> T {
    let mut observed = OBSERVED.lock().unwrap_or_else(PoisonError::into_inner);
    read(
        observed
            .get_or_insert_with(HashMap::new)
            .entry(project_root.to_path_buf())
            .or_default(),
    )
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct State {
    handled: BTreeSet<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CleanupOutcome {
    Removed,
    /// `propose` mode: every check passed, nothing was removed.
    Proposed,
    /// Kept at the last attempt; `reason` says why.
    Kept,
    Failed,
}

/// One worktree of a completed task, as written to [`RECORD_FILE_NAME`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CleanupEntry {
    pub at: String,
    pub issue: u64,
    pub worktree: PathBuf,
    pub branch: String,
    pub outcome: CleanupOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Where the local records of a removed worktree were copied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive: Option<PathBuf>,
}

fn project_file(project_root: &Path, name: &str) -> PathBuf {
    gwt_core::paths::gwt_project_dir_for_repo_path(project_root).join(name)
}

/// The latest entries, oldest first. Read-only.
pub fn recent_entries(project_root: &Path) -> Vec<CleanupEntry> {
    let Ok(text) = std::fs::read_to_string(project_file(project_root, RECORD_FILE_NAME)) else {
        return Vec::new();
    };
    let mut entries: Vec<CleanupEntry> = text
        .lines()
        .rev()
        .filter_map(|line| serde_json::from_str(line).ok())
        .take(RECENT_ENTRIES)
        .collect();
    entries.reverse();
    entries
}

fn load_state(path: &Path) -> Option<State> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

fn save_state(path: &Path, state: &State) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let bytes = serde_json::to_vec(state).map_err(std::io::Error::other)?;
    gwt_core::atomic_file::write_atomic(path, &bytes)
}

/// `owner/repository` of the project's `origin`.
fn repository_name(project_root: &Path) -> Option<String> {
    let url = gwt_core::repo_hash::configured_origin_url(&worktree_gc::git_root_for(project_root))?;
    let normalized = gwt_core::repo_hash::normalize_origin_url(&url);
    let mut parts = normalized.rsplitn(3, '/');
    let (repository, owner) = (parts.next()?, parts.next()?);
    Some(format!("{owner}/{repository}"))
}

/// What the Branches screen shows and changes of `[worktree_cleanup]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoCleanup {
    /// The mode of this computer, which a project without its own follows.
    pub device: WorktreeCleanupMode,
    /// The mode chosen for this project.
    pub project: Option<WorktreeCleanupMode>,
    /// Whether this project can have its own: it is keyed by its repository.
    pub repository_known: bool,
    /// The latest results, oldest first.
    pub recent: Vec<CleanupEntry>,
}

pub fn auto_cleanup(project_root: &Path) -> AutoCleanup {
    let config = super::current_settings().worktree_cleanup;
    let repository = repository_name(project_root);
    AutoCleanup {
        device: config.mode,
        project: repository.as_deref().and_then(|repository| {
            config
                .projects
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(repository))
                .map(|(_, mode)| *mode)
        }),
        repository_known: repository.is_some(),
        recent: recent_entries(project_root),
    }
}

/// Choose the mode of this project, or let it follow the computer (`None`).
/// The next Issues scan reads it.
pub fn set_project_mode(
    project_root: &Path,
    mode: Option<WorktreeCleanupMode>,
) -> Result<(), String> {
    let repository = repository_name(project_root).ok_or(
        "This project has no repository on origin, so it cannot have a setting of its own.",
    )?;
    gwt_config::Settings::update_at_path(&gwt_core::paths::gwt_config_path(), |settings| {
        let projects = &mut settings.worktree_cleanup.projects;
        projects.retain(|name, _| !name.eq_ignore_ascii_case(&repository));
        if let Some(mode) = mode {
            projects.insert(repository.clone(), mode);
        }
        Ok(())
    })
    .map_err(|error| format!("The setting could not be saved: {error}"))
}

/// Called by the Issues scan on every pass. Costs one comparison while the
/// cleanup is off and one small file read while it is on, unless a task
/// completed.
pub(super) fn maybe_spawn(
    project_root: &Path,
    config: &WorktreeCleanupConfig,
    monitor: &crate::SchedulerState,
) {
    let mode = if config.is_off_everywhere() {
        WorktreeCleanupMode::Off
    } else if config.projects.is_empty() {
        config.mode
    } else {
        config.mode_for(repository_name(project_root).as_deref())
    };
    let due = due_issues(project_root, mode, monitor.closure_facts(), Instant::now());
    if due.is_empty()
        || RUNNING
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
    {
        return;
    }
    let root = project_root.to_path_buf();
    let spawned = std::thread::Builder::new()
        .name("worktree-cleanup".to_string())
        .spawn(move || {
            run(&root, mode, &due);
            RUNNING.store(false, Ordering::Release);
        });
    if let Err(error) = spawned {
        RUNNING.store(false, Ordering::Release);
        tracing::warn!(%error, "worktree cleanup: failed to start the thread");
    }
}

/// The completed Issues whose next attempt has come.
fn due_issues<'a>(
    project_root: &Path,
    mode: WorktreeCleanupMode,
    closures: impl Iterator<Item = &'a IssueClosureRecord>,
    now: Instant,
) -> Vec<u64> {
    let on = mode != WorktreeCleanupMode::Off;
    let was_on = with_observed(project_root, |observed| {
        let was_on = std::mem::replace(&mut observed.on, on);
        if !on {
            observed.waiting.clear();
        }
        was_on
    });
    if !on {
        // Once per process and per switch: what completes while the cleanup
        // is off must not be removed when it is switched on again.
        static FORGOTTEN: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());
        let first = FORGOTTEN
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(project_root.to_path_buf());
        if was_on || first {
            let _ = std::fs::remove_file(project_file(project_root, STATE_FILE_NAME));
        }
        return Vec::new();
    }
    if RUNNING.load(Ordering::Acquire) {
        return Vec::new();
    }
    let mut closed = BTreeSet::new();
    let mut reopened = BTreeSet::new();
    for record in closures {
        match record.state {
            IssueClosureState::Closed => closed.insert(record.issue_number),
            IssueClosureState::Reopened => reopened.insert(record.issue_number),
        };
    }
    let path = project_file(project_root, STATE_FILE_NAME);
    let Some(mut state) = load_state(&path) else {
        // Switched on just now: start from here.
        if let Err(error) = save_state(&path, &State { handled: closed }) {
            tracing::warn!(%error, "worktree cleanup: cannot save the starting point");
        }
        return Vec::new();
    };
    let handled = state.handled.len();
    state.handled.retain(|issue| !reopened.contains(issue));
    if state.handled.len() != handled {
        if let Err(error) = save_state(&path, &state) {
            tracing::warn!(%error, "worktree cleanup: cannot save the reopened tasks");
            return Vec::new();
        }
    }
    with_observed(project_root, |observed| {
        observed
            .waiting
            .retain(|issue, _| closed.contains(issue) && !state.handled.contains(issue));
        closed
            .iter()
            .filter(|issue| !state.handled.contains(issue))
            .filter(|issue| {
                let waiting = observed.waiting.entry(**issue).or_insert(Waiting {
                    since: now,
                    attempts: 0,
                });
                now.duration_since(waiting.since)
                    >= ATTEMPT_AFTER[waiting.attempts.min(ATTEMPT_AFTER.len() - 1)]
            })
            .copied()
            .collect()
    })
}

/// Whether the task is still complete, read from the project's own store: the
/// Issue may have been reopened since the scan. An Issue only missing from the
/// list of open ones counts once its cached copy says it is closed.
pub(super) fn still_completed(project_root: &Path, issue: u64) -> Result<(), String> {
    let prefs =
        crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(project_root))
            .map_err(|error| format!("task state unknown: {error}"))?;
    let record = prefs
        .closure_records
        .iter()
        .find(|record| record.issue_number == issue)
        .ok_or("task state unknown: no record of the close")?;
    if record.state != IssueClosureState::Closed {
        return Err("the task was reopened".to_string());
    }
    if record.evidence != IssueClosureEvidence::ExplicitRevision {
        let cache = gwt_github::Cache::new(
            crate::issue_cache::issue_cache_root_for_repo_path_or_detached(project_root),
        );
        if !cache
            .load_meta(gwt_github::IssueNumber(issue))
            .is_some_and(|meta| meta.state.eq_ignore_ascii_case("closed"))
        {
            return Err("task state unknown: the close is not confirmed".to_string());
        }
    }
    Ok(())
}

/// `work/issue-<N>` and its follow-up branches `work/issue-<N>-…`.
fn is_branch_of(branch: &str, issue: u64) -> bool {
    branch
        .strip_prefix(&format!("work/issue-{issue}"))
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
}

fn run(project_root: &Path, mode: WorktreeCleanupMode, due: &[u64]) {
    use fs2::FileExt as _;

    let lock_path = project_file(project_root, LOCK_FILE_NAME);
    let lock = match std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
    {
        Ok(lock) => lock,
        Err(error) => {
            tracing::warn!(%error, "worktree cleanup: cannot open the lock file");
            return;
        }
    };
    if lock.try_lock_exclusive().is_err() {
        // Another gwt process on this host is already at it.
        return;
    }
    for issue in due {
        let last_attempt = with_observed(project_root, |observed| {
            let waiting = observed.waiting.get_mut(issue)?;
            waiting.attempts += 1;
            Some(waiting.attempts >= ATTEMPT_AFTER.len())
        })
        .unwrap_or(false);
        match clean_issue(project_root, mode, *issue, last_attempt) {
            Ok(true) => {
                let path = project_file(project_root, STATE_FILE_NAME);
                // No state: the cleanup was switched off meanwhile.
                let Some(mut state) = load_state(&path) else {
                    return;
                };
                state.handled.insert(*issue);
                if let Err(error) = save_state(&path, &state) {
                    tracing::warn!(%error, issue, "worktree cleanup: cannot save the state");
                }
            }
            Ok(false) => {}
            Err(error) => tracing::warn!(%error, issue, "worktree cleanup failed"),
        }
    }
}

/// Handle every worktree of one completed task. True when nothing is left to
/// try: none is left, or this was the last attempt.
fn clean_issue(
    project_root: &Path,
    mode: WorktreeCleanupMode,
    issue: u64,
    last_attempt: bool,
) -> Result<bool, String> {
    let repo_path =
        dunce::canonicalize(project_root).unwrap_or_else(|_| project_root.to_path_buf());
    let git_root = worktree_gc::git_root_for(&repo_path);
    let base = gwt_git::integration_base_branch(&git_root);
    let worktrees = gwt_git::WorktreeManager::new(&git_root)
        .list()
        .map_err(|error| format!("git worktree list failed: {error}"))?;
    let mut done = true;
    for (index, info) in worktrees.iter().enumerate() {
        let Some(branch) = info
            .branch
            .as_deref()
            .filter(|branch| !info.prunable && is_branch_of(branch, issue))
        else {
            continue;
        };
        let root = dunce::canonicalize(&info.path).unwrap_or_else(|_| info.path.clone());
        let target = Target {
            project_root,
            git_root: &git_root,
            root: &root,
            listed_path: &info.path,
            branch,
            base: &base,
            force_filesystem_delete: false,
        };
        let protected = (index == 0)
            .then(|| "main worktree".to_string())
            .or_else(|| {
                worktree_gc::protected_roots(&repo_path, std::slice::from_ref(&root))
                    .into_iter()
                    .find(|guard| guard.root == root)
                    .map(|guard| guard.reason)
            });
        let completed = || still_completed(project_root, issue);
        let (outcome, reason, archive) = match (protected, mode) {
            (Some(reason), _) => (CleanupOutcome::Kept, Some(reason), None),
            // Never reached: a switched-off cleanup starts no thread.
            (None, WorktreeCleanupMode::Off) => return Ok(false),
            (None, WorktreeCleanupMode::Propose) => match removal::check(&target, &completed) {
                Ok(_) => (CleanupOutcome::Proposed, None, None),
                Err(reason) => (CleanupOutcome::Kept, Some(reason), None),
            },
            (None, WorktreeCleanupMode::Auto) => match removal::remove(&target, &completed) {
                Outcome::Removed { archive } => (CleanupOutcome::Removed, None, archive),
                Outcome::Kept(reason) => (CleanupOutcome::Kept, Some(reason), None),
                Outcome::Failed(reason) => (CleanupOutcome::Failed, Some(reason), None),
            },
        };
        tracing::info!(
            issue,
            branch,
            ?outcome,
            reason = reason.as_deref().unwrap_or(""),
            "worktree cleanup: judged the worktree of a completed task"
        );
        let settled = matches!(outcome, CleanupOutcome::Removed | CleanupOutcome::Proposed);
        done &= settled;
        if settled || last_attempt {
            append_entry(
                project_root,
                &CleanupEntry {
                    at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds(),
                    issue,
                    worktree: root,
                    branch: branch.to_string(),
                    outcome,
                    reason,
                    archive,
                },
            );
        }
    }
    Ok(done || last_attempt)
}

fn append_entry(project_root: &Path, entry: &CleanupEntry) {
    let appended = serde_json::to_string(entry)
        .map_err(std::io::Error::other)
        .and_then(|line| {
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(project_file(project_root, RECORD_FILE_NAME))?;
            writeln!(file, "{line}")
        });
    if let Err(error) = appended {
        tracing::warn!(%error, "worktree cleanup: cannot append the record");
    }
}

#[cfg(test)]
pub(super) mod tests;
