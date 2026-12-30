//! Closing the Works of a closed Issue (Issue #9045).
//!
//! A merged pull request closes its Work. An Issue that is closed in any other
//! way left its Works in progress until somebody ran `workspace.work_prune`.
//! Like `super::cleanup`, the Issues scan only compares the closes it knows
//! with the Issues already handled, and the work happens on a thread of its
//! own. A Work is closed in the history only: no worktree, branch or file is
//! touched, and a Work that somebody still uses, or that holds changes nobody
//! delivered, stays.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use gwt_core::workspace_projection::{self, WorkItem, WorkspaceExecutionContainerRef};
use serde::{Deserialize, Serialize};

use super::{cleanup, removal};
use crate::cli::{workspace::classify_stale_works, worktree_gc};
use crate::scheduler::{IssueClosureRecord, IssueClosureState};

const STATE_FILE_NAME: &str = "closed-works-state.json";
const LOCK_FILE_NAME: &str = "closed-works.lock";
/// The Issues looked into in one pass; the others wait for the next one.
const ISSUES_PER_PASS: usize = 20;
/// How long to wait before each attempt. The first one lets the agent's pane
/// close and the merge of its pull request arrive. A Work still kept at the
/// last attempt is left to `workspace.work_prune`.
const WAIT_BEFORE: [Duration; 4] = [
    Duration::from_secs(10 * 60),
    Duration::from_secs(30 * 60),
    Duration::from_secs(2 * 60 * 60),
    Duration::from_secs(9 * 60 * 60),
];

/// One pass at a time per process.
static RUNNING: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Copy)]
struct Waiting {
    due: Instant,
    attempts: usize,
}

/// What this process remembers of one project between scans.
#[derive(Debug, Default)]
struct Observed {
    /// `None` until the saved state was read.
    handled: Option<BTreeSet<u64>>,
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
    /// The closed Issues that need nothing more.
    handled: BTreeSet<u64>,
}

fn state_path(project_root: &Path) -> PathBuf {
    gwt_core::paths::gwt_project_dir_for_repo_path(project_root).join(STATE_FILE_NAME)
}

fn load_handled(project_root: &Path) -> BTreeSet<u64> {
    std::fs::read(state_path(project_root))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<State>(&bytes).ok())
        .unwrap_or_default()
        .handled
}

fn save_handled(project_root: &Path, handled: &BTreeSet<u64>) {
    let path = state_path(project_root);
    let state = State {
        handled: handled.clone(),
    };
    let saved = serde_json::to_vec(&state)
        .map_err(std::io::Error::other)
        .and_then(|bytes| {
            std::fs::create_dir_all(path.parent().unwrap_or(project_root))?;
            gwt_core::atomic_file::write_atomic(&path, &bytes)
        });
    if let Err(error) = saved {
        tracing::warn!(%error, "closed Works: cannot save which Issues are handled");
    }
}

/// Called by the Issues scan on every pass. Reads no file after the first
/// one, unless an Issue was closed or reopened.
pub(super) fn maybe_spawn(project_root: &Path, monitor: &crate::SchedulerState) {
    if RUNNING.load(Ordering::Acquire) {
        return;
    }
    let active = || monitor.active_issue_numbers();
    let due = due_issues(
        project_root,
        monitor.closure_facts(),
        active,
        Instant::now(),
    );
    if due.is_empty() || RUNNING.swap(true, Ordering::AcqRel) {
        return;
    }
    let root = project_root.to_path_buf();
    let spawned = std::thread::Builder::new()
        .name("closed-works".to_string())
        .spawn(move || {
            run(&root, &due, Instant::now());
            RUNNING.store(false, Ordering::Release);
        });
    if let Err(error) = spawned {
        RUNNING.store(false, Ordering::Release);
        tracing::warn!(%error, "closed Works: failed to start the thread");
    }
}

/// The closed Issues whose next attempt has come and that no seat works on.
fn due_issues<'a>(
    project_root: &Path,
    closures: impl Iterator<Item = &'a IssueClosureRecord>,
    active: impl FnOnce() -> Vec<u64>,
    now: Instant,
) -> Vec<u64> {
    let mut closed = BTreeSet::new();
    let mut reopened = BTreeSet::new();
    for record in closures {
        match record.state {
            IssueClosureState::Closed => closed.insert(record.issue_number),
            IssueClosureState::Reopened => reopened.insert(record.issue_number),
        };
    }
    let mut due: Vec<u64> = with_observed(project_root, |observed| {
        let handled = observed
            .handled
            .get_or_insert_with(|| load_handled(project_root));
        let before = handled.len();
        handled.retain(|issue| !reopened.contains(issue));
        if handled.len() != before {
            save_handled(project_root, handled);
        }
        observed
            .waiting
            .retain(|issue, _| closed.contains(issue) && !handled.contains(issue));
        closed
            .iter()
            .filter(|issue| !handled.contains(issue))
            .filter(|issue| {
                let waiting = observed.waiting.entry(**issue).or_insert(Waiting {
                    due: now + WAIT_BEFORE[0],
                    attempts: 0,
                });
                now >= waiting.due
            })
            .copied()
            .collect()
    });
    if !due.is_empty() {
        let active = active();
        due.retain(|issue| !active.contains(issue));
    }
    due
}

fn run(project_root: &Path, due: &[u64], now: Instant) {
    use fs2::FileExt as _;

    let project_dir = gwt_core::paths::gwt_project_dir_for_repo_path(project_root);
    let opened = std::fs::create_dir_all(&project_dir).and_then(|()| {
        std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(project_dir.join(LOCK_FILE_NAME))
    });
    let lock = match opened {
        Ok(lock) => lock,
        Err(error) => {
            tracing::warn!(%error, "closed Works: cannot open the lock file");
            return;
        }
    };
    if lock.try_lock_exclusive().is_err() {
        // Another gwt process on this host is already at it.
        return;
    }
    let settled = settle(project_root, due);
    with_observed(project_root, |observed| {
        let handled = observed.handled.get_or_insert_default();
        let before = handled.len();
        for (issue, result) in settled {
            let Some(waiting) = observed.waiting.get_mut(&issue) else {
                continue;
            };
            let last = waiting.attempts + 1 >= WAIT_BEFORE.len();
            match result {
                Settled::Done => {
                    handled.insert(issue);
                }
                Settled::Kept if last => {
                    handled.insert(issue);
                }
                Settled::Kept | Settled::Unknown => {
                    waiting.attempts = (waiting.attempts + 1).min(WAIT_BEFORE.len() - 1);
                    waiting.due = now + WAIT_BEFORE[waiting.attempts];
                }
            }
        }
        if handled.len() != before {
            save_handled(project_root, handled);
        }
    });
    // Closing the file alone does not let go of the lock while a program that
    // another thread is just starting still holds a copy of it.
    let _ = fs2::FileExt::unlock(&lock);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Settled {
    /// None of its Works is in progress.
    Done,
    /// One is still used, or holds changes that were not delivered.
    Kept,
    /// Nobody could tell. Never the last word.
    Unknown,
}

/// Close what can be closed of `due`. An Issue that is not in the answer was
/// not looked into.
fn settle(project_root: &Path, due: &[u64]) -> BTreeMap<u64, Settled> {
    let unknown = |error: String| {
        tracing::warn!(error, "closed Works: cannot read the Works of this project");
        due.iter().map(|issue| (*issue, Settled::Unknown)).collect()
    };
    let path = gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(project_root);
    let works = match workspace_projection::load_workspace_work_items_from_path(&path) {
        Ok(projection) => projection.map(|found| found.work_items).unwrap_or_default(),
        Err(error) => return unknown(error.to_string()),
    };
    // The conditions of `workspace.work_prune`; the Issue is confirmed below.
    let mut open: BTreeMap<u64, Vec<&WorkItem>> = BTreeMap::new();
    for candidate in
        classify_stale_works(&works, |number| due.contains(&number).then_some(false)).candidates
    {
        open.entry(candidate.owner_number)
            .or_default()
            .extend(works.iter().find(|work| work.id == candidate.work_id));
    }
    let mut settled: BTreeMap<u64, Settled> = due
        .iter()
        .filter(|issue| !open.contains_key(issue))
        .map(|issue| (*issue, Settled::Done))
        .collect();
    if open.is_empty() {
        return settled;
    }
    let windows = match open_windows(project_root) {
        Ok(windows) => windows,
        Err(error) => return unknown(error),
    };
    let git_root = worktree_gc::git_root_for(project_root);
    let base = gwt_git::integration_base_branch(&git_root);
    for (issue, works) in open.into_iter().take(ISSUES_PER_PASS) {
        if let Err(reason) = cleanup::still_completed(project_root, issue) {
            tracing::info!(issue, reason, "closed Works: left in progress");
            settled.insert(issue, Settled::Unknown);
            continue;
        }
        let mut result = Settled::Done;
        for work in works {
            if let Some(reason) = keep_reason(&git_root, &base, &windows, work) {
                tracing::info!(
                    issue,
                    work = work.id,
                    reason,
                    "closed Works: left in progress"
                );
                result = Settled::Kept;
                continue;
            }
            let closed = workspace_projection::emit_workspace_done_event_if_absent(
                project_root,
                &work.id,
                gwt_core::timestamp::UtcTimestamp::now(),
            );
            match closed {
                Ok(_) => tracing::info!(issue, work = work.id, "closed Works: closed"),
                Err(error) => {
                    tracing::warn!(%error, issue, work = work.id, "closed Works: cannot close");
                    result = Settled::Kept;
                }
            }
        }
        settled.insert(issue, result);
    }
    settled
}

/// The Sessions of the saved windows. A restarted gwt restores them one by
/// one, so a window counts whether or not it has a process now.
fn open_windows(project_root: &Path) -> Result<BTreeSet<String>, String> {
    let saved = crate::load_workspace_state(&crate::workspace_state_path(project_root))
        .map_err(|error| format!("open windows unknown: {error}"))?;
    Ok(saved
        .windows
        .into_iter()
        .filter_map(|window| window.session_id)
        .collect())
}

fn keep_reason(
    git_root: &Path,
    base: &str,
    windows: &BTreeSet<String>,
    work: &WorkItem,
) -> Option<String> {
    if let Some(agent) = work
        .agents
        .iter()
        .find(|agent| windows.contains(&agent.session_id))
    {
        return Some(format!(
            "a window is still open for it: {}",
            agent.session_id
        ));
    }
    work.execution_containers.iter().find_map(|container| {
        undelivered(git_root, base, container)
            .unwrap_or_else(|error| Some(format!("its changes are unknown: {error}")))
    })
}

/// What `container` holds that is not in `origin/<base>`, or who uses it.
fn undelivered(
    git_root: &Path,
    base: &str,
    container: &WorkspaceExecutionContainerRef,
) -> Result<Option<String>, String> {
    let branch = container.branch.as_deref();
    if let Some(root) = container
        .worktree_path
        .as_deref()
        .filter(|path| path.is_dir())
        .and_then(|path| dunce::canonicalize(path).ok())
    {
        let on = worktree_gc::git_stdout(&root, &["rev-parse", "--abbrev-ref", "HEAD"])?;
        // A worktree that went on to another branch is not this Work's.
        if branch.is_none_or(|branch| branch == on.trim()) {
            if let Some(changed) = removal::undelivered_files(&root)? {
                return Ok(Some(changed));
            }
            if !worktree_gc::head_is_merged_into(git_root, &root, base)? {
                return Ok(Some(format!("commits outside {base}: {}", root.display())));
            }
            if let Some(user) = worktree_gc::live_use(&root)? {
                return Ok(Some(user));
            }
        }
    }
    let Some(branch) = branch else {
        return Ok(None);
    };
    for refname in [
        format!("refs/heads/{branch}"),
        format!("refs/remotes/origin/{branch}"),
    ] {
        let tip = worktree_gc::git_stdout(
            git_root,
            &["for-each-ref", "--format=%(objectname)", &refname],
        )?;
        let tip = tip.trim();
        if !tip.is_empty() && !worktree_gc::commit_is_merged_into(git_root, tip, base)? {
            return Ok(Some(format!("commits outside {base}: {branch}")));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests;
