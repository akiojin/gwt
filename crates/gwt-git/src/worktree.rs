//! Git worktree management

use std::{
    io::Read,
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    sync::{mpsc, Arc, Mutex, PoisonError},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use gwt_core::{paths::normalize_windows_child_process_path, GwtError, Result};
use serde::{Deserialize, Serialize};

const REMOTE_DELETE_TIMEOUT: Duration = Duration::from_secs(120);
const PROCESS_POLL_INTERVAL: Duration = Duration::from_millis(25);
/// Issue #3941 AC-4: concurrent Start Work launches fetch the same
/// repository at once. Each attempt restarts the fetch from fresh state; the
/// short delay lets the competing fetch finish before the retry re-reads refs.
const REMOTE_TRACKING_FETCH_MAX_ATTEMPTS: usize = 3;
const REMOTE_TRACKING_FETCH_RETRY_DELAY: Duration = Duration::from_millis(150);

/// A background remote-branch publication still in flight (Issue #7670),
/// keyed by the repository and branch that started it (Issue #7723). The
/// thread yields `Err("<branch>: <error>")` when its publication failed.
struct RemoteBranchPublication {
    repo_path: PathBuf,
    branch: String,
    handle: JoinHandle<std::result::Result<(), String>>,
}
static PENDING_REMOTE_BRANCH_PUBLICATIONS: std::sync::Mutex<Vec<RemoteBranchPublication>> =
    std::sync::Mutex::new(Vec::new());

fn track_remote_branch_publication(
    repo_path: &Path,
    branch: &str,
    handle: JoinHandle<std::result::Result<(), String>>,
) {
    let mut pending = PENDING_REMOTE_BRANCH_PUBLICATIONS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    pending.retain(|publication| !publication.handle.is_finished());
    pending.push(RemoteBranchPublication {
        repo_path: repo_path.to_path_buf(),
        branch: branch.to_string(),
        handle,
    });
}

/// Information about a single worktree.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorktreeInfo {
    /// Filesystem path of the worktree.
    pub path: PathBuf,
    /// Branch checked out in this worktree.
    pub branch: Option<String>,
    /// Whether the worktree is locked.
    pub locked: bool,
    /// Whether the worktree is prunable (orphaned).
    pub prunable: bool,
}

/// Manages Git worktrees for a repository.
pub struct WorktreeManager {
    repo_path: PathBuf,
}

/// Safety verdict for repointing an existing worktree without losing local
/// state. Callers can map the reason to their own durable diagnostics before
/// [`WorktreeManager::repoint_detached`] revalidates it at mutation time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DetachedRepointSafety {
    Ready,
    SymbolicHead { branch: String },
    TrackedOrIndexChanges,
    DetachedOnlyCommit,
}

/// Safety verdict for advancing a resident-branch worktree to a target commit
/// without discarding anything the worktree holds (Issue #4448).
///
/// A detached worktree can only be protected by proving its HEAD commit is
/// unreachable from every ref, which stops being true the moment the commit is
/// pushed — so a pushed-but-unmerged commit was silently dropped by the next
/// repoint. A resident branch replaces that reachability guess with plain
/// containment in the advance target, which a push cannot change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResidentBranchAdvanceSafety {
    /// HEAD is the resident branch, the tree is clean, and the target already
    /// contains every commit the branch holds: fast-forwarding loses nothing.
    Ready,
    /// The worktree still runs detached and must be adopted onto the branch
    /// before it can be advanced.
    DetachedHead,
    /// HEAD is some other branch, which this manager does not own or move.
    ForeignBranch {
        branch: String,
    },
    TrackedOrIndexChanges,
    /// The branch holds commits the target does not contain. They are the
    /// resident agent's own work, pushed or not, and must never be rewound.
    LocalCommits {
        head: String,
    },
}

/// Outcome of adopting a detached worktree onto its resident branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResidentBranchAdoption {
    Adopted,
    /// The branch already holds commits the detached HEAD does not contain, so
    /// moving it onto HEAD would discard them.
    RefusedBranchAhead {
        branch_head: String,
    },
}

/// Outcome of materializing a resident-branch worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResidentBranchMaterialization {
    /// The branch was absent, or the base ref already contained it, so the new
    /// worktree starts exactly at the base ref.
    AtBase,
    /// The branch already held commits the base ref does not contain; the
    /// worktree adopted the branch where it stands instead of rewinding it.
    RetainedBranchHead { head: String },
}

pub(crate) struct GitOutput {
    pub(crate) success: bool,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: Vec<u8>,
}

/// Issue #4378 AC-4: told about every `git worktree list` run so the host can
/// count them (gwt's startup telemetry). gwt-git keeps no telemetry itself.
static WORKTREE_LIST_OBSERVER: std::sync::OnceLock<fn(std::time::Instant)> =
    std::sync::OnceLock::new();

/// Install the process-wide observer for `git worktree list` runs. It is
/// called after each run with the instant the run started. Only the first
/// installation takes effect.
pub fn set_worktree_list_observer(observer: fn(std::time::Instant)) {
    let _ = WORKTREE_LIST_OBSERVER.set(observer);
}

pub(crate) fn run_git_observing_operation_deadline(
    args: &[&str],
    current_dir: &Path,
) -> std::io::Result<GitOutput> {
    if let Some(deadline) = gwt_core::operation_deadline::ensure_remaining("git")? {
        let mut options =
            gwt_core::process_console::SpawnOptions::new(format!("git {}", args.join(" ")))
                .current_dir(current_dir);
        for (name, value) in
            gwt_core::github_identity::git_push_environment(args, Some(current_dir))?
        {
            options = options.env(name, value);
        }
        let output = gwt_core::process_console::spawn_logged_blocking_with_deadline(
            &gwt_core::process_console::global(),
            gwt_core::process_console::ProcessKind::Git,
            "git",
            args,
            options,
            deadline,
        )?;
        return Ok(GitOutput {
            success: output.success(),
            stdout: output.stdout.into_bytes(),
            stderr: output.stderr.into_bytes(),
        });
    }
    let output = gwt_core::process::run_git_logged(args, Some(current_dir))?;
    Ok(GitOutput {
        success: output.status.success(),
        stdout: output.stdout,
        stderr: output.stderr,
    })
}

fn remote_tracking_fetch_spawn_options(
    args: &[&str],
    current_dir: &Path,
) -> gwt_core::process_console::SpawnOptions {
    gwt_core::process_console::SpawnOptions::new(format!("git {}", args.join(" ")))
        .current_dir(current_dir)
        .env("LC_ALL", "C")
        .env("LANG", "C")
}

fn run_remote_tracking_fetch_command(
    args: &[&str],
    current_dir: &Path,
) -> std::io::Result<GitOutput> {
    let options = remote_tracking_fetch_spawn_options(args, current_dir);
    let output = if let Some(deadline) = gwt_core::operation_deadline::ensure_remaining("git")? {
        gwt_core::process_console::spawn_logged_blocking_with_deadline(
            &gwt_core::process_console::global(),
            gwt_core::process_console::ProcessKind::Git,
            "git",
            args,
            options,
            deadline,
        )?
    } else {
        gwt_core::process_console::spawn_logged_blocking(
            &gwt_core::process_console::global(),
            gwt_core::process_console::ProcessKind::Git,
            "git",
            args,
            options,
        )?
    };
    Ok(GitOutput {
        success: output.success(),
        stdout: output.stdout.into_bytes(),
        stderr: output.stderr.into_bytes(),
    })
}

fn run_remote_tracking_fetch_with_retry(
    context: &str,
    mut run_fetch: impl FnMut() -> std::io::Result<GitOutput>,
) -> Result<()> {
    for attempt in 0..REMOTE_TRACKING_FETCH_MAX_ATTEMPTS {
        let output = run_fetch().map_err(|error| GwtError::Git(format!("{context}: {error}")))?;
        if output.success {
            return Ok(());
        }

        let stderr = git_output_stderr(&output);
        if attempt + 1 < REMOTE_TRACKING_FETCH_MAX_ATTEMPTS
            && is_remote_tracking_ref_cas_conflict(&stderr)
        {
            thread::sleep(REMOTE_TRACKING_FETCH_RETRY_DELAY * (attempt as u32 + 1));
            continue;
        }
        return Err(GwtError::Git(format!("{context}: {stderr}")));
    }

    unreachable!("remote tracking fetch attempts are non-zero")
}

/// Whether git rejected a remote-tracking ref update because another process
/// moved the same ref between read and commit.
///
/// Two message families exist: the classic per-ref lock line
/// (`cannot lock ref 'refs/remotes/...': is at X but expected Y`) and, since
/// git 2.50 commits fetched refs in one batched transaction, the rejection
/// line `fetching ref refs/remotes/... failed: incorrect old value provided`
/// (Issue #3941 AC-4). Both are transient races, not fetch failures.
pub fn is_remote_tracking_ref_cas_conflict(stderr: &str) -> bool {
    stderr.lines().any(|line| {
        (line.contains("cannot lock ref 'refs/remotes/")
            && line.contains(" is at ")
            && line.contains(" but expected "))
            || (line.contains("fetching ref refs/remotes/")
                && line.contains("incorrect old value provided"))
    })
}

/// Outcome of an optional remote-branch delete.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteDeleteOutcome {
    Deleted,
    SkippedMissing,
}

impl WorktreeManager {
    /// Create a new manager for the repository at `repo_path`.
    pub fn new(repo_path: impl AsRef<Path>) -> Self {
        Self {
            repo_path: repo_path.as_ref().to_path_buf(),
        }
    }

    /// Branch creation can write shared config even inside `git worktree add`.
    /// Keep that write and explicit upstream configuration in one critical
    /// section across branches, processes, and linked worktree entry points.
    fn lock_branch_configuration(&self) -> Result<gwt_core::operation_deadline::NamedFileLock> {
        let root = main_worktree_root(&self.repo_path)?;
        let common_dir = gwt_core::repo_hash::repository_common_dir(&root).ok_or_else(|| {
            GwtError::Git(format!(
                "cannot resolve shared git directory: {}",
                root.display()
            ))
        })?;
        gwt_core::operation_deadline::NamedFileLock::acquire_quiet(
            &common_dir.join("gwt-worktree-materialization.lock"),
            "worktree branch configuration",
        )
        .map_err(|error| GwtError::Git(format!("lock worktree branch configuration: {error}")))
    }

    /// List all worktrees for this repository.
    pub fn list(&self) -> Result<Vec<WorktreeInfo>> {
        crate::worktree_inventory::list(&self.repo_path, || self.list_uncached())
    }

    fn list_uncached(&self) -> Result<Vec<WorktreeInfo>> {
        let started = std::time::Instant::now();
        let output = run_git_observing_operation_deadline(
            &["worktree", "list", "--porcelain"],
            &self.repo_path,
        );
        if let Some(observer) = WORKTREE_LIST_OBSERVER.get() {
            observer(started);
        }
        let output = output.map_err(|e| GwtError::Git(format!("worktree list: {e}")))?;

        if !output.success {
            let stderr = String::from_utf8_lossy(&output.stderr).to_string();
            return Err(GwtError::Git(format!("worktree list: {stderr}")));
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        Ok(parse_porcelain_output(&stdout))
    }

    /// Fetch latest refs from `origin`.
    pub fn fetch_origin(&self) -> Result<()> {
        crate::branch::note_published_branches(&self.repo_path);
        self.fetch_origin_with(run_remote_tracking_fetch_command)
    }

    fn fetch_origin_with(
        &self,
        mut run_fetch: impl FnMut(&[&str], &Path) -> std::io::Result<GitOutput>,
    ) -> Result<()> {
        let args = ["fetch", "origin", "--prune"];
        run_remote_tracking_fetch_with_retry("fetch origin", || run_fetch(&args, &self.repo_path))
    }

    /// Whether this repository has an `origin` remote configured.
    pub fn has_origin_remote(&self) -> Result<bool> {
        let output = gwt_core::process::run_git_logged(
            &["remote", "get-url", "origin"],
            Some(&self.repo_path),
        )
        .map_err(|e| GwtError::Git(format!("remote get-url origin: {e}")))?;
        Ok(output.status.success())
    }

    /// Refresh `origin` and return the remote-tracking branch new work starts
    /// from: the one chosen for this repository, else `origin/develop`, else the
    /// remote default branch.
    ///
    /// workspace-initialization FR-060 / FR-061 / FR-070: this writes nothing to the
    /// remote. In particular it never creates `develop` there. The default
    /// branch it used is recorded as `origin/HEAD`, so later local reads
    /// ([`crate::integration_base_branch`]) give the same answer.
    pub fn prepare_start_work_base(&self) -> Result<String> {
        crate::migration::normalize_fetch_refspec(&self.repo_path)?;
        self.fetch_origin()?;
        if let Some(branch) = crate::chosen_base_branch(&self.repo_path) {
            let base = format!("origin/{branch}");
            return if self.remote_branch_exists(&base)? {
                Ok(base)
            } else {
                Err(GwtError::Git(format!(
                    "the branch chosen for this project, {branch}, is not on GitHub any more. Choose another one in Project settings"
                )))
            };
        }
        if self.remote_branch_exists("origin/develop")? {
            return Ok("origin/develop".to_string());
        }

        let default_branch = self.remote_default_branch()?;
        let base = format!("origin/{default_branch}");
        if !self.remote_branch_exists(&base)? {
            self.fetch_remote_branch_tracking_ref(&default_branch)?;
        }
        if !self.remote_branch_exists(&base)? {
            return Err(GwtError::Git(format!(
                "remote default branch is not available locally after fetch: {base}"
            )));
        }
        self.record_remote_default_branch(&default_branch)?;
        Ok(base)
    }

    fn record_remote_default_branch(&self, branch: &str) -> Result<()> {
        let target = format!("refs/remotes/origin/{branch}");
        let output = gwt_core::process::run_git_logged(
            &["symbolic-ref", "refs/remotes/origin/HEAD", &target],
            Some(&self.repo_path),
        )
        .map_err(|e| GwtError::Git(format!("symbolic-ref origin/HEAD: {e}")))?;
        if output.status.success() {
            Ok(())
        } else {
            Err(GwtError::Git(format!(
                "failed to record the remote default branch {branch}: {}",
                command_stderr(&output)
            )))
        }
    }

    fn remote_default_branch(&self) -> Result<String> {
        let output = gwt_core::process::run_git_logged(
            &["ls-remote", "--symref", "origin", "HEAD"],
            Some(&self.repo_path),
        )
        .map_err(|e| GwtError::Git(format!("ls-remote origin HEAD: {e}")))?;

        if output.status.success() {
            if let Some(branch) = parse_ls_remote_head_symref(&output.stdout) {
                return Ok(branch);
            }
        }

        let local_head = gwt_core::process::run_git_logged(
            &[
                "symbolic-ref",
                "--quiet",
                "--short",
                "refs/remotes/origin/HEAD",
            ],
            Some(&self.repo_path),
        )
        .map_err(|e| GwtError::Git(format!("symbolic-ref origin/HEAD: {e}")))?;
        if local_head.status.success() {
            let branch = String::from_utf8_lossy(&local_head.stdout)
                .trim()
                .strip_prefix("origin/")
                .map(str::to_string)
                .unwrap_or_else(|| {
                    String::from_utf8_lossy(&local_head.stdout)
                        .trim()
                        .to_string()
                });
            if !branch.is_empty() {
                return Ok(branch);
            }
        }

        Err(GwtError::Git(format!(
            "failed to resolve remote default branch: {}",
            command_stderr(&output)
        )))
    }

    /// Bring `branch` of `origin` here, or say that `origin` does not have it.
    pub(crate) fn fetch_base_branch(&self, branch: &str) -> Result<()> {
        let missing = || GwtError::Other(format!("This repository has no branch named {branch}."));
        let known = gwt_core::process::run_git_logged(
            &["check-ref-format", "--branch", branch],
            Some(&self.repo_path),
        )
        .is_ok_and(|output| output.status.success());
        if !known || branch.starts_with('-') {
            return Err(missing());
        }
        crate::migration::normalize_fetch_refspec(&self.repo_path)?;
        self.fetch_origin()?;
        if self.remote_branch_exists(&format!("origin/{branch}"))? {
            Ok(())
        } else {
            Err(missing())
        }
    }

    fn fetch_remote_branch_tracking_ref(&self, branch: &str) -> Result<()> {
        if branch.trim().is_empty() {
            return Err(GwtError::Git("remote branch name is empty".to_string()));
        }
        let refspec = format!("refs/heads/{branch}:refs/remotes/origin/{branch}");
        let context = format!("fetch origin {refspec}");
        run_remote_tracking_fetch_with_retry(&context, || {
            run_remote_tracking_fetch_command(
                &["fetch", "origin", "--prune", &refspec],
                &self.repo_path,
            )
        })
    }

    /// Return whether a remote-tracking branch exists.
    ///
    /// Accepts `origin/<name>` or `refs/remotes/origin/<name>`.
    pub fn remote_branch_exists(&self, remote_ref: &str) -> Result<bool> {
        let tracking_ref = to_tracking_ref(remote_ref)
            .ok_or_else(|| GwtError::Git(format!("invalid remote ref: {remote_ref}")))?;

        // Git reads shared config even for show-ref. Wait for concurrent
        // upstream configuration so Windows cannot observe its replacement.
        let _config_read = crate::repository::lock_repository_config_write(&self.repo_path)?;
        let output = gwt_core::process::run_git_logged(
            &["show-ref", "--verify", "--quiet", &tracking_ref],
            Some(&self.repo_path),
        )
        .map_err(|e| GwtError::Git(format!("show-ref {tracking_ref}: {e}")))?;

        match output.status.code() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => {
                let stderr = String::from_utf8_lossy(&output.stderr).to_string();
                Err(GwtError::Git(format!("show-ref {tracking_ref}: {stderr}")))
            }
        }
    }

    /// Create a new worktree at `path` for `branch`.
    pub fn create(&self, branch: &str, path: &Path) -> Result<()> {
        let path_arg = path_arg_for_git(path);
        let _config_write = crate::repository::lock_repository_config_write(&self.repo_path)?;
        let output = gwt_core::process::run_git_logged(
            &["worktree", "add", path_arg.as_str(), branch],
            Some(&self.repo_path),
        )
        .map_err(|e| GwtError::Git(format!("worktree add: {e}")))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).to_string();
            return Err(GwtError::Git(stderr));
        }

        Ok(())
    }

    /// Create an ephemeral worktree at `path` with a detached HEAD at
    /// `base_ref` (SPEC-3214 T-002).
    ///
    /// Unlike [`create`](Self::create) / [`create_from_base`](Self::create_from_base)
    /// this does not create or check out a branch: the intake worktree exists
    /// only to host a short-lived agent session and is removed when that
    /// session ends, so it must not leave a branch ref behind.
    pub fn create_detached(&self, base_ref: &str, path: &Path) -> Result<()> {
        if path.exists() {
            return Err(GwtError::Git(format!(
                "worktree path already exists: {}",
                path.display()
            )));
        }

        let path_arg = path_arg_for_git(path);
        let _config_write = crate::repository::lock_repository_config_write(&self.repo_path)?;
        let output = gwt_core::process::run_git_logged(
            &["worktree", "add", "--detach", path_arg.as_str(), base_ref],
            Some(&self.repo_path),
        )
        .map_err(|e| GwtError::Git(format!("worktree add --detach: {e}")))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).to_string();
            return Err(GwtError::Git(stderr));
        }

        Ok(())
    }

    /// Repoint an existing detached worktree to `target` without moving any
    /// branch ref.
    ///
    /// The target is resolved to a commit before inspecting or mutating the
    /// worktree. Symbolic HEADs, tracked/index changes, and detached-only
    /// commits are rejected. The mutation uses an ordinary detached checkout,
    /// so Git also rejects an untracked file that would be overwritten while
    /// leaving ignored build output alone.
    ///
    /// Only for worktrees whose commits are disposable, such as ephemeral
    /// intake worktrees. The detached-only guard protects a commit by proving
    /// no ref reaches it, which stops being true the moment it is pushed, so a
    /// worktree whose commits must survive belongs on a resident branch —
    /// see [`Self::resident_branch_advance_safety`] (Issue #4448).
    pub fn repoint_detached(&self, path: &Path, target: &str) -> Result<()> {
        if target.trim().is_empty() || target.starts_with('-') {
            return Err(GwtError::Git(format!(
                "invalid detached worktree target: {target:?}"
            )));
        }

        let target_commit = format!("{target}^{{commit}}");
        let resolve = gwt_core::process::run_git_logged(
            &["rev-parse", "--verify", &target_commit],
            Some(&self.repo_path),
        )
        .map_err(|error| {
            GwtError::Git(format!(
                "resolve detached worktree target {target:?} in {}: {error}",
                self.repo_path.display()
            ))
        })?;
        if !resolve.status.success() {
            return Err(GwtError::Git(format!(
                "resolve detached worktree target {target:?} in {}: {}",
                self.repo_path.display(),
                command_stderr(&resolve)
            )));
        }
        let resolved_commit = String::from_utf8_lossy(&resolve.stdout).trim().to_owned();
        if resolved_commit.is_empty() {
            return Err(GwtError::Git(format!(
                "resolve detached worktree target {target:?} in {}: git returned an empty commit",
                self.repo_path.display()
            )));
        }

        match self.detached_repoint_safety(path)? {
            DetachedRepointSafety::Ready => {}
            DetachedRepointSafety::SymbolicHead { branch } => {
                return Err(GwtError::Git(format!(
                    "refusing to repoint branch worktree at {}: HEAD is symbolic ({branch})",
                    path.display()
                )));
            }
            DetachedRepointSafety::TrackedOrIndexChanges => {
                return Err(GwtError::Git(format!(
                    "refusing to repoint detached worktree at {}: tracked or index changes exist",
                    path.display()
                )));
            }
            DetachedRepointSafety::DetachedOnlyCommit => {
                return Err(GwtError::Git(format!(
                    "refusing to repoint detached worktree at {}: HEAD contains a commit unreachable from branches, tags, or remotes",
                    path.display()
                )));
            }
        }

        let checkout = gwt_core::process::run_git_logged(
            &[
                "checkout",
                "--detach",
                "--no-overwrite-ignore",
                &resolved_commit,
            ],
            Some(path),
        )
        .map_err(|error| {
            GwtError::Git(format!(
                "repoint detached worktree at {} to {resolved_commit}: {error}",
                path.display()
            ))
        })?;
        if !checkout.status.success() {
            return Err(GwtError::Git(format!(
                "repoint detached worktree at {} to {resolved_commit}: {}",
                path.display(),
                command_stderr(&checkout)
            )));
        }

        Ok(())
    }

    /// Inspect whether `path` can be safely repointed as a detached worktree.
    /// Untracked collision safety remains Git's responsibility at checkout,
    /// avoiding a racy duplicate of Git's tree transition rules.
    pub fn detached_repoint_safety(&self, path: &Path) -> Result<DetachedRepointSafety> {
        let symbolic_head =
            gwt_core::process::run_git_logged(&["symbolic-ref", "--quiet", "HEAD"], Some(path))
                .map_err(|error| {
                    GwtError::Git(format!(
                        "inspect worktree HEAD at {}: {error}",
                        path.display()
                    ))
                })?;
        match symbolic_head.status.code() {
            Some(0) => {
                return Ok(DetachedRepointSafety::SymbolicHead {
                    branch: String::from_utf8_lossy(&symbolic_head.stdout)
                        .trim()
                        .to_owned(),
                });
            }
            Some(1) => {}
            _ => {
                return Err(GwtError::Git(format!(
                    "inspect worktree HEAD at {}: {}",
                    path.display(),
                    command_stderr(&symbolic_head)
                )));
            }
        }

        for args in [
            &["diff", "--quiet", "--"] as &[&str],
            &["diff", "--cached", "--quiet", "--"],
        ] {
            let diff = gwt_core::process::run_git_logged(args, Some(path)).map_err(|error| {
                GwtError::Git(format!(
                    "inspect worktree changes at {}: {error}",
                    path.display()
                ))
            })?;
            match diff.status.code() {
                Some(0) => {}
                Some(1) => return Ok(DetachedRepointSafety::TrackedOrIndexChanges),
                _ => {
                    return Err(GwtError::Git(format!(
                        "inspect worktree changes at {}: {}",
                        path.display(),
                        command_stderr(&diff)
                    )));
                }
            }
        }

        let unreachable = gwt_core::process::run_git_logged(
            &[
                "rev-list",
                "--max-count=1",
                "HEAD",
                "--not",
                "--branches",
                "--tags",
                "--remotes",
            ],
            Some(path),
        )
        .map_err(|error| {
            GwtError::Git(format!(
                "inspect detached worktree commits at {}: {error}",
                path.display()
            ))
        })?;
        if !unreachable.status.success() {
            return Err(GwtError::Git(format!(
                "inspect detached worktree commits at {}: {}",
                path.display(),
                command_stderr(&unreachable)
            )));
        }
        if !String::from_utf8_lossy(&unreachable.stdout)
            .trim()
            .is_empty()
        {
            return Ok(DetachedRepointSafety::DetachedOnlyCommit);
        }

        Ok(DetachedRepointSafety::Ready)
    }

    /// Create a worktree at `path` checked out on the resident `branch`
    /// (Issue #4448).
    ///
    /// An existing branch is never rewound: when `base_ref` does not already
    /// contain it, the worktree adopts the branch where it stands and the
    /// caller is told so, because those commits are the resident agent's work.
    pub fn create_on_resident_branch(
        &self,
        branch: &str,
        base_ref: &str,
        path: &Path,
    ) -> Result<ResidentBranchMaterialization> {
        let _configuration_lock = self.lock_branch_configuration()?;
        if path.exists() {
            return Err(GwtError::Git(format!(
                "worktree path already exists: {}",
                path.display()
            )));
        }
        let path_arg = path_arg_for_git(path);
        let branch_ref = format!("refs/heads/{branch}");
        let branch_head = self.resolve_optional_commit(&self.repo_path, &branch_ref)?;
        let (args, materialization) = match &branch_head {
            None => (
                vec!["worktree", "add", "-b", branch, path_arg.as_str(), base_ref],
                ResidentBranchMaterialization::AtBase,
            ),
            Some(head) if self.is_ancestor(&self.repo_path, head, base_ref)? => (
                vec!["worktree", "add", "-B", branch, path_arg.as_str(), base_ref],
                ResidentBranchMaterialization::AtBase,
            ),
            Some(head) => (
                vec!["worktree", "add", path_arg.as_str(), branch],
                ResidentBranchMaterialization::RetainedBranchHead { head: head.clone() },
            ),
        };
        let _config_write = crate::repository::lock_repository_config_write(&self.repo_path)?;
        let output = run_git_observing_operation_deadline(&args, &self.repo_path)
            .map_err(|e| GwtError::Git(format!("worktree add {branch}: {e}")))?;
        if !output.success {
            return Err(GwtError::Git(git_output_stderr(&output)));
        }
        Ok(materialization)
    }

    /// Move a still-detached worktree at `path` onto its resident `branch`
    /// while keeping the commit its HEAD holds (Issue #4448 migration path).
    pub fn adopt_resident_branch(
        &self,
        path: &Path,
        branch: &str,
    ) -> Result<ResidentBranchAdoption> {
        let branch_ref = format!("refs/heads/{branch}");
        if let Some(branch_head) = self.resolve_optional_commit(path, &branch_ref)? {
            // Moving the branch onto HEAD is only safe once HEAD contains it.
            if !self.is_ancestor(path, &branch_head, "HEAD")? {
                return Ok(ResidentBranchAdoption::RefusedBranchAhead { branch_head });
            }
        }
        let output =
            gwt_core::process::run_git_logged(&["checkout", "-B", branch, "HEAD"], Some(path))
                .map_err(|error| {
                    GwtError::Git(format!(
                        "adopt resident branch {branch} at {}: {error}",
                        path.display()
                    ))
                })?;
        if !output.status.success() {
            return Err(GwtError::Git(format!(
                "adopt resident branch {branch} at {}: {}",
                path.display(),
                command_stderr(&output)
            )));
        }
        Ok(ResidentBranchAdoption::Adopted)
    }

    /// Inspect whether the resident-branch worktree at `path` can be
    /// fast-forwarded to `target` without discarding anything (Issue #4448).
    pub fn resident_branch_advance_safety(
        &self,
        path: &Path,
        branch: &str,
        target: &str,
    ) -> Result<ResidentBranchAdvanceSafety> {
        let symbolic_head =
            gwt_core::process::run_git_logged(&["symbolic-ref", "--quiet", "HEAD"], Some(path))
                .map_err(|error| {
                    GwtError::Git(format!(
                        "inspect worktree HEAD at {}: {error}",
                        path.display()
                    ))
                })?;
        match symbolic_head.status.code() {
            Some(0) => {
                let head_ref = String::from_utf8_lossy(&symbolic_head.stdout)
                    .trim()
                    .to_owned();
                if head_ref != format!("refs/heads/{branch}") {
                    return Ok(ResidentBranchAdvanceSafety::ForeignBranch { branch: head_ref });
                }
            }
            Some(1) => return Ok(ResidentBranchAdvanceSafety::DetachedHead),
            _ => {
                return Err(GwtError::Git(format!(
                    "inspect worktree HEAD at {}: {}",
                    path.display(),
                    command_stderr(&symbolic_head)
                )));
            }
        }

        for args in [
            &["diff", "--quiet", "--"] as &[&str],
            &["diff", "--cached", "--quiet", "--"],
        ] {
            let diff = gwt_core::process::run_git_logged(args, Some(path)).map_err(|error| {
                GwtError::Git(format!(
                    "inspect worktree changes at {}: {error}",
                    path.display()
                ))
            })?;
            match diff.status.code() {
                Some(0) => {}
                Some(1) => return Ok(ResidentBranchAdvanceSafety::TrackedOrIndexChanges),
                _ => {
                    return Err(GwtError::Git(format!(
                        "inspect worktree changes at {}: {}",
                        path.display(),
                        command_stderr(&diff)
                    )));
                }
            }
        }

        // Containment in the target, not reachability from some ref: pushing a
        // commit to its own remote branch must not make it discardable.
        if !self.is_ancestor(path, "HEAD", target)? {
            let head = self.resolve_commit(path, "HEAD")?;
            return Ok(ResidentBranchAdvanceSafety::LocalCommits { head });
        }
        Ok(ResidentBranchAdvanceSafety::Ready)
    }

    /// Fast-forward the resident branch checked out at `path` to `target`.
    /// Refuses anything that is not a fast-forward, so the branch can only
    /// gain commits (Issue #4448).
    pub fn fast_forward_resident_branch(&self, path: &Path, target: &str) -> Result<()> {
        if target.trim().is_empty() || target.starts_with('-') {
            return Err(GwtError::Git(format!(
                "refusing to advance worktree at {} to invalid target {target:?}",
                path.display()
            )));
        }
        let resolved = self.resolve_commit(path, target)?;
        let output = gwt_core::process::run_git_logged(
            &["merge", "--ff-only", "--quiet", &resolved],
            Some(path),
        )
        .map_err(|error| {
            GwtError::Git(format!(
                "fast-forward worktree at {} to {resolved}: {error}",
                path.display()
            ))
        })?;
        if !output.status.success() {
            return Err(GwtError::Git(format!(
                "fast-forward worktree at {} to {resolved}: {}",
                path.display(),
                command_stderr(&output)
            )));
        }
        Ok(())
    }

    /// Return the resident branch checked out at `path` to `target`, used to
    /// roll a half-applied refresh back to the commit it started from.
    pub fn reset_resident_branch(&self, path: &Path, target: &str) -> Result<()> {
        let resolved = self.resolve_commit(path, target)?;
        let output = gwt_core::process::run_git_logged(
            &["reset", "--hard", "--quiet", &resolved],
            Some(path),
        )
        .map_err(|error| {
            GwtError::Git(format!(
                "reset worktree at {} to {resolved}: {error}",
                path.display()
            ))
        })?;
        if !output.status.success() {
            return Err(GwtError::Git(format!(
                "reset worktree at {} to {resolved}: {}",
                path.display(),
                command_stderr(&output)
            )));
        }
        Ok(())
    }

    fn resolve_commit(&self, cwd: &Path, revision: &str) -> Result<String> {
        self.resolve_optional_commit(cwd, revision)?.ok_or_else(|| {
            GwtError::Git(format!(
                "resolve {revision:?} in {}: no such commit",
                cwd.display()
            ))
        })
    }

    fn resolve_optional_commit(&self, cwd: &Path, revision: &str) -> Result<Option<String>> {
        let output = gwt_core::process::run_git_logged(
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{revision}^{{commit}}"),
            ],
            Some(cwd),
        )
        .map_err(|error| {
            GwtError::Git(format!(
                "resolve {revision:?} in {}: {error}",
                cwd.display()
            ))
        })?;
        if !output.status.success() {
            return Ok(None);
        }
        let sha = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        Ok((!sha.is_empty()).then_some(sha))
    }

    fn is_ancestor(&self, cwd: &Path, ancestor: &str, descendant: &str) -> Result<bool> {
        let output = gwt_core::process::run_git_logged(
            &["merge-base", "--is-ancestor", ancestor, descendant],
            Some(cwd),
        )
        .map_err(|error| {
            GwtError::Git(format!(
                "compare {ancestor:?} against {descendant:?} in {}: {error}",
                cwd.display()
            ))
        })?;
        match output.status.code() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => Err(GwtError::Git(format!(
                "compare {ancestor:?} against {descendant:?} in {}: {}",
                cwd.display(),
                command_stderr(&output)
            ))),
        }
    }

    /// Whether the worktree at `path` has uncommitted changes (tracked or
    /// untracked, excluding ignored files). SPEC-3214.
    pub fn is_worktree_dirty(&self, path: &Path) -> Result<bool> {
        Ok(!crate::diff::get_status(path)?.is_empty())
    }

    /// Whether an ephemeral intake worktree at `path` holds anything the user
    /// could lose, so it must NOT be force-removed (SPEC-3214, hardened after
    /// adversarial review). Stricter than [`Self::is_worktree_dirty`] — a bare
    /// working-tree check would silently destroy:
    ///
    /// * gitignored files the agent wrote (e.g. `tasks/todo.md`, which
    ///   AGENTS.md mandates, or a scratch `.env`), and
    /// * commits made on the detached HEAD (they dangle and are gc'd once the
    ///   worktree — and its HEAD reflog — is removed).
    ///
    /// Only gwt-materialized managed assets (`.claude` / `.codex`) and OS
    /// cruft (`.DS_Store`) are treated as disposable, so a normal intake
    /// worktree still reaps. Fail-closed callers keep the worktree on `Err`.
    pub fn ephemeral_worktree_has_local_work(&self, path: &Path) -> Result<bool> {
        self.ephemeral_worktree_has_local_work_with(path, |_| false)
    }

    /// [`Self::ephemeral_worktree_has_local_work`] with a caller-supplied
    /// `extra_disposable` predicate over worktree-relative status entries.
    /// Higher layers use it to also discard gwt's MERGED hook configs
    /// (`.claude/settings.local.json`, `.codex/hooks.json`) when they contain
    /// only gwt-generated content — a decision that needs `gwt-skills`, which
    /// this crate cannot depend on (codex #3237).
    pub fn ephemeral_worktree_has_local_work_with<F: Fn(&str) -> bool>(
        &self,
        path: &Path,
        extra_disposable: F,
    ) -> Result<bool> {
        self.ephemeral_local_work(path, extra_disposable)
            .map(|work| work != EphemeralLocalWork::None)
    }

    /// [`Self::ephemeral_worktree_has_local_work_with`], naming a file that
    /// tells later, without Git, that the answer still holds.
    pub fn ephemeral_local_work<F: Fn(&str) -> bool>(
        &self,
        path: &Path,
        extra_disposable: F,
    ) -> Result<EphemeralLocalWork> {
        let head = worktree_head(path);
        // Tracked changes, untracked files, and ignored files in one pass.
        let output = gwt_core::process::run_git_logged(
            &[
                "status",
                "--porcelain=v1",
                "--ignored",
                "--untracked-files=all",
            ],
            Some(path),
        )
        .map_err(|e| GwtError::Git(format!("status --ignored: {e}")))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).to_string();
            return Err(GwtError::Git(format!("status --ignored: {stderr}")));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut work = EphemeralLocalWork::None;
        for line in stdout.lines() {
            if line.len() < 4 {
                continue;
            }
            // Porcelain v1: two status columns, a space, then the path (a rename
            // is `old -> new`; the new path after the arrow is what matters).
            let status = &line[..2];
            let entry = &line[3..];
            let entry = entry.rsplit(" -> ").next().unwrap_or(entry);
            if is_disposable_worktree_entry(status, entry) || extra_disposable(entry) {
                continue;
            }
            work = EphemeralLocalWork::Unnamed;
            // A file Git does not hold is local work for as long as it is
            // there. What a tracked change is depends on more than the file.
            if let (Some(head), "??" | "!!") = (&head, status) {
                let kept = KeptLocalFile {
                    head: head.clone(),
                    status: status.to_string(),
                    entry: entry.to_string(),
                };
                if kept.is_file_in(path) {
                    return Ok(EphemeralLocalWork::File(kept));
                }
            }
        }
        if work != EphemeralLocalWork::None {
            return Ok(work);
        }

        // Commits made on the detached HEAD that no ref reaches would dangle if
        // the worktree were removed. A pristine intake worktree's HEAD equals
        // its base ref (reachable from a branch/remote/tag), so this is empty.
        // NB: `--all` would include this worktree's own detached HEAD (git
        // exposes per-worktree HEADs to `--all`), hiding the very commits we
        // must detect — enumerate real refs explicitly instead.
        let unreachable = gwt_core::process::run_git_logged(
            &[
                "rev-list",
                "--max-count=1",
                "HEAD",
                "--not",
                "--branches",
                "--tags",
                "--remotes",
            ],
            Some(path),
        )
        .map_err(|e| GwtError::Git(format!("rev-list HEAD --not refs: {e}")))?;
        if unreachable.status.success() {
            if !String::from_utf8_lossy(&unreachable.stdout)
                .trim()
                .is_empty()
            {
                return Ok(EphemeralLocalWork::Unnamed);
            }
        } else {
            // Cannot prove the HEAD is reachable — fail closed (keep).
            return Ok(EphemeralLocalWork::Unnamed);
        }

        Ok(EphemeralLocalWork::None)
    }

    /// Create a new worktree at `path`, creating `new_branch` from `base_branch`.
    pub fn create_from_base(&self, base_branch: &str, new_branch: &str, path: &Path) -> Result<()> {
        let _configuration_lock = self.lock_branch_configuration()?;
        if path.exists() {
            return Err(GwtError::Git(format!(
                "worktree path already exists: {}",
                path.display()
            )));
        }

        let path_arg = path_arg_for_git(path);
        let _config_write = crate::repository::lock_repository_config_write(&self.repo_path)?;
        let output = run_git_observing_operation_deadline(
            &[
                "worktree",
                "add",
                "-b",
                new_branch,
                path_arg.as_str(),
                base_branch,
            ],
            &self.repo_path,
        )
        .map_err(|e| GwtError::Git(format!("worktree add -b: {e}")))?;

        if !output.success {
            let stderr = String::from_utf8_lossy(&output.stderr).to_string();
            return Err(GwtError::Git(stderr));
        }

        Ok(())
    }

    /// Create `origin/<new_branch>` from a remote base reference.
    ///
    /// `base_remote_ref` must be `origin/<name>` or `refs/remotes/origin/<name>`.
    /// After a successful push, the corresponding remote-tracking ref is
    /// fetched explicitly so single-branch or freshly-normalized clones can
    /// materialize the branch immediately.
    pub fn create_remote_branch_from_base(
        &self,
        base_remote_ref: &str,
        new_branch: &str,
    ) -> Result<()> {
        self.push_remote_branch_from_base(base_remote_ref, new_branch)?;
        self.fetch_remote_branch_tracking_ref(new_branch)?;
        Ok(())
    }

    fn push_remote_branch_from_base(&self, base_remote_ref: &str, new_branch: &str) -> Result<()> {
        let base_ref = normalize_remote_ref(base_remote_ref);
        let push_refspec = format!("{base_ref}:refs/heads/{new_branch}");
        let args = push_args_with_github_token_helper(&push_refspec);
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let output = gwt_core::process::run_git_logged(&arg_refs, Some(&self.repo_path))
            .map_err(|e| GwtError::Git(format!("push origin {push_refspec}: {e}")))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).to_string();
            return Err(GwtError::Git(stderr));
        }
        Ok(())
    }

    /// Create a worktree for a new branch whose remote counterpart does not
    /// exist yet, without touching the network (Issue #7670).
    ///
    /// `new_branch` starts at `base_remote_ref` and is configured to track
    /// `origin/<new_branch>`, so the first `git push` publishes it under the
    /// same name. Publishing itself is left to
    /// [`publish_remote_branch_in_background`](Self::publish_remote_branch_in_background):
    /// a push that takes minutes must not consume the caller's deadline.
    pub fn create_from_base_tracking_unpublished_remote(
        &self,
        base_remote_ref: &str,
        new_branch: &str,
        path: &Path,
    ) -> Result<()> {
        let _configuration_lock = self.lock_branch_configuration()?;
        let base_ref = normalize_remote_ref(base_remote_ref);
        let path_arg = path_arg_for_git(path);
        let _config_write = crate::repository::lock_repository_config_write(&self.repo_path)?;
        // `--no-track`: the base is a remote-tracking ref, and inheriting it as
        // the upstream would aim the branch's pushes at the base branch.
        let merge_ref = format!("refs/heads/{new_branch}");
        let remote_key = format!("branch.{new_branch}.remote");
        let merge_key = format!("branch.{new_branch}.merge");
        let not_published_key = crate::branch::not_published_key(new_branch);
        let steps: [(&str, Vec<&str>); 4] = [
            (
                "worktree add --no-track -b",
                vec![
                    "worktree",
                    "add",
                    "--no-track",
                    "-b",
                    new_branch,
                    path_arg.as_str(),
                    &base_ref,
                ],
            ),
            // Before the upstream, so that no reader finds it gone.
            (
                "config branch not published",
                vec!["config", &not_published_key, "true"],
            ),
            (
                "config branch remote",
                vec!["config", &remote_key, "origin"],
            ),
            (
                "config branch merge",
                vec!["config", &merge_key, &merge_ref],
            ),
        ];
        for (label, args) in steps {
            let output = run_git_observing_operation_deadline(&args, &self.repo_path)
                .map_err(|e| GwtError::Git(format!("{label}: {e}")))?;
            if !output.success {
                return Err(GwtError::Git(git_output_stderr(&output)));
            }
        }
        Ok(())
    }

    /// Publish `origin/<new_branch>` from `base_remote_ref` on a background
    /// thread, outside any operation deadline of the caller (Issue #7670).
    ///
    /// Best effort: the branch already tracks `origin/<new_branch>`, so a
    /// failed or lost publication is repaired by the branch's first push. A
    /// remote branch that has advanced in the meantime rejects this push as a
    /// non-fast-forward and is left untouched. Each stage's duration is logged
    /// so a slow remote is attributable.
    pub fn publish_remote_branch_in_background(&self, base_remote_ref: &str, new_branch: &str) {
        let manager = Self::new(&self.repo_path);
        let base_remote_ref = base_remote_ref.to_string();
        let branch = new_branch.to_string();
        let spawned = thread::Builder::new()
            .name("gwt-remote-branch-publish".to_string())
            .spawn(move || {
                let push_started = Instant::now();
                let pushed = manager.push_remote_branch_from_base(&base_remote_ref, &branch);
                let push_ms = push_started.elapsed().as_secs_f64() * 1000.0;
                let fetch_started = Instant::now();
                let result =
                    pushed.and_then(|()| manager.fetch_remote_branch_tracking_ref(&branch));
                let fetch_ms = fetch_started.elapsed().as_secs_f64() * 1000.0;
                match result {
                    Ok(()) => {
                        crate::branch::remember_published(
                            &manager.repo_path,
                            std::slice::from_ref(&branch),
                        );
                        tracing::info!(target: "gwt.launch.timing", branch = %branch,
                            base = %base_remote_ref, push_ms, fetch_ms,
                            "remote work branch published after launch");
                        Ok(())
                    }
                    Err(error) => {
                        tracing::warn!(target: "gwt.launch.timing", branch = %branch,
                            base = %base_remote_ref, push_ms, fetch_ms, %error,
                            "remote work branch publication failed; the branch's first push creates it");
                        Err(format!("{branch}: {error}"))
                    }
                }
            });
        match spawned {
            Ok(handle) => track_remote_branch_publication(&self.repo_path, new_branch, handle),
            Err(error) => tracing::warn!(target: "gwt.launch.timing", branch = new_branch, %error,
                "remote work branch publication could not start; the branch's first push creates it"),
        }
    }

    /// Block, with no time limit, until the background publications this
    /// repository started for `branch` have finished, and return their first
    /// failure. Publications of other repositories and branches are neither
    /// waited for nor reported (Issue #7723). Launches never call this; it
    /// lets a caller that needs the remote branch (or a test) observe the
    /// publication instead of guessing its timing. The repository is matched
    /// by the path this manager was created with. A publication that had
    /// already finished when a later one started is no longer tracked, so a
    /// caller still checks the remote branch itself (Issue #7714).
    pub fn wait_for_remote_branch_publication(
        &self,
        branch: &str,
    ) -> std::result::Result<(), String> {
        let own = {
            let mut pending = PENDING_REMOTE_BRANCH_PUBLICATIONS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let (own, others) = std::mem::take(&mut *pending)
                .into_iter()
                .partition::<Vec<_>, _>(|publication| {
                    publication.repo_path == self.repo_path && publication.branch == branch
                });
            *pending = others;
            own
        };
        let mut outcome = Ok(());
        for publication in own {
            let joined = publication
                .handle
                .join()
                .unwrap_or_else(|_| Err(format!("{branch}: remote branch publication panicked")));
            outcome = outcome.and(joined);
        }
        outcome
    }

    /// Delete the remote branch that corresponds to `local_branch`.
    ///
    /// When `upstream` is provided it wins; otherwise the helper falls back to
    /// `origin/<local_branch>`. Missing tracking refs are treated as a
    /// successful no-op so cleanup can continue after local deletion has
    /// already succeeded.
    pub fn delete_remote_branch(
        &self,
        local_branch: &str,
        upstream: Option<&str>,
    ) -> Result<RemoteDeleteOutcome> {
        // SPEC-2009 FR-071: defense in depth — refuse to delete a protected base
        // branch (main/master/develop) from the remote even if a caller asks.
        if crate::is_protected_branch(local_branch) {
            return Err(GwtError::Git(format!(
                "refusing to delete protected remote branch: {local_branch}"
            )));
        }
        let remote_ref = upstream
            .map(normalize_remote_ref)
            .unwrap_or_else(|| format!("origin/{local_branch}"));

        if !self.remote_branch_exists(&remote_ref)? {
            return Ok(RemoteDeleteOutcome::SkippedMissing);
        }

        let normalized = normalize_remote_ref(&remote_ref);
        let (remote, branch) = normalized
            .split_once('/')
            .ok_or_else(|| GwtError::Git(format!("invalid remote ref: {normalized}")))?;
        // The upstream may carry another name than the local branch.
        if crate::is_protected_branch(branch) {
            return Err(GwtError::Git(format!(
                "refusing to delete protected remote branch: {branch}"
            )));
        }

        let mut command = gwt_core::process::hidden_command("git");
        command
            .args(["push", remote, "--delete", branch])
            .envs(push_environment(&self.repo_path)?)
            .current_dir(&self.repo_path);
        let action = format!("git push {remote} --delete {branch}");
        let output = run_command_with_timeout(&mut command, &action, REMOTE_DELETE_TIMEOUT)?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).to_string();
            return Err(GwtError::Git(stderr));
        }

        crate::branch::remember_published(&self.repo_path, &[local_branch.to_string()]);
        Ok(RemoteDeleteOutcome::Deleted)
    }

    /// The commit `branch` points to on `origin` now, or `None` when `origin`
    /// has no such branch. Asks the remote, not the tracking ref, and at the
    /// address a push goes to, which `remote.origin.pushurl` can set apart.
    pub fn origin_branch_tip(&self, branch: &str) -> Result<Option<String>> {
        let refname = format!("refs/heads/{branch}");
        let push_url = run_git_observing_operation_deadline(
            &["remote", "get-url", "--push", "origin"],
            &self.repo_path,
        )
        .map_err(|error| GwtError::Git(format!("remote get-url: {error}")))?;
        if !push_url.success {
            return Err(GwtError::Git(format!(
                "remote get-url: {}",
                String::from_utf8_lossy(&push_url.stderr).trim()
            )));
        }
        let push_url = String::from_utf8_lossy(&push_url.stdout).trim().to_string();
        let action = format!("git ls-remote origin {refname}");
        let mut command = gwt_core::process::hidden_command("git");
        command
            .args(["ls-remote", "--", &push_url, &refname])
            .env("GIT_TERMINAL_PROMPT", "0")
            .envs(push_environment(&self.repo_path)?)
            .current_dir(&self.repo_path);
        let output = run_command_with_timeout(&mut command, &action, REMOTE_DELETE_TIMEOUT)?;
        if !output.status.success() {
            return Err(GwtError::Git(format!(
                "{action}: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        Ok(String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .find(|(_, name)| *name == refname)
            .map(|(tip, _)| tip.to_string()))
    }

    /// Delete `branch` on `origin` only while it still points to `tip`.
    pub fn delete_origin_branch_at(&self, branch: &str, tip: &str) -> Result<()> {
        if crate::is_protected_branch(branch) {
            return Err(GwtError::Git(format!(
                "refusing to delete protected remote branch: {branch}"
            )));
        }
        let refname = format!("refs/heads/{branch}");
        let action = format!("git push origin --delete {branch}");
        let mut command = gwt_core::process::hidden_command("git");
        command
            .args([
                "push",
                &format!("--force-with-lease={refname}:{tip}"),
                "origin",
                &format!(":{refname}"),
            ])
            .env("GIT_TERMINAL_PROMPT", "0")
            .current_dir(&self.repo_path);
        let output = run_command_with_timeout(&mut command, &action, REMOTE_DELETE_TIMEOUT)?;
        if !output.status.success() {
            return Err(GwtError::Git(format!(
                "{action}: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        Ok(())
    }

    /// Create a local worktree branch from a remote-tracking branch.
    ///
    /// `remote_ref` must be `origin/<name>` or `refs/remotes/origin/<name>`.
    pub fn create_from_remote(
        &self,
        remote_ref: &str,
        local_branch: &str,
        path: &Path,
    ) -> Result<()> {
        let _configuration_lock = self.lock_branch_configuration()?;
        let remote_ref = normalize_remote_ref(remote_ref);
        let path_arg = path_arg_for_git(path);
        let _config_write = crate::repository::lock_repository_config_write(&self.repo_path)?;
        let output = run_git_observing_operation_deadline(
            &[
                "worktree",
                "add",
                "-b",
                local_branch,
                path_arg.as_str(),
                &remote_ref,
            ],
            &self.repo_path,
        )
        .map_err(|e| GwtError::Git(format!("worktree add -b from remote: {e}")))?;

        if !output.success {
            let stderr = String::from_utf8_lossy(&output.stderr).to_string();
            return Err(GwtError::Git(stderr));
        }

        let output = run_git_observing_operation_deadline(
            &["branch", "--set-upstream-to", &remote_ref, local_branch],
            path,
        )
        .map_err(|e| GwtError::Git(format!("set-upstream-to {remote_ref}: {e}")))?;
        if !output.success {
            let stderr = String::from_utf8_lossy(&output.stderr).to_string();
            return Err(GwtError::Git(stderr));
        }

        Ok(())
    }

    /// Remove the worktree at `path`.
    pub fn remove(&self, path: &Path) -> Result<()> {
        let path_arg = path_arg_for_git(path);
        let output = gwt_core::process::run_git_logged(
            &["worktree", "remove", path_arg.as_str()],
            Some(&self.repo_path),
        )
        .map_err(|e| GwtError::Git(format!("worktree remove: {e}")))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).to_string();
            return Err(GwtError::Git(stderr));
        }

        Ok(())
    }

    /// Force-remove the worktree at `path` (FR-018f). Equivalent to
    /// `git worktree remove --force` so worktrees with uncommitted or
    /// untracked files can also be deleted by Branch Cleanup.
    pub fn remove_force(&self, path: &Path) -> Result<()> {
        let path_arg = path_arg_for_git(path);
        let output = gwt_core::process::run_git_logged(
            &["worktree", "remove", "--force", path_arg.as_str()],
            Some(&self.repo_path),
        )
        .map_err(|e| GwtError::Git(format!("worktree remove --force: {e}")))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).to_string();
            return Err(GwtError::Git(stderr));
        }

        Ok(())
    }

    /// Force-remove the worktree at `path`, including locked worktrees.
    ///
    /// Git requires `--force` twice for locked worktrees. Keep this behind
    /// the explicit cleanup force mode so normal cleanup still respects that
    /// extra guardrail.
    pub fn remove_force_twice(&self, path: &Path) -> Result<()> {
        let path_arg = path_arg_for_git(path);
        let output = gwt_core::process::hidden_command("git")
            .args([
                "worktree",
                "remove",
                "--force",
                "--force",
                path_arg.as_str(),
            ])
            .current_dir(&self.repo_path)
            .output()
            .map_err(|e| GwtError::Git(format!("worktree remove --force --force: {e}")))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).to_string();
            return Err(GwtError::Git(stderr));
        }

        Ok(())
    }

    /// Run `git worktree prune --expire now` to clear orphaned worktree
    /// metadata immediately. Plain `git worktree prune` honors the
    /// `gc.worktreePruneExpire` grace period (default `3.months.ago`), so a
    /// freshly deleted worktree would stay registered and block the force
    /// branch delete that follows inside [`Self::cleanup_branch`]. `--expire
    /// now` disables that grace period.
    pub fn prune(&self) -> Result<()> {
        let output = gwt_core::process::run_git_logged(
            &["worktree", "prune", "--expire", "now"],
            Some(&self.repo_path),
        )
        .map_err(|e| GwtError::Git(format!("worktree prune: {e}")))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).to_string();
            return Err(GwtError::Git(stderr));
        }

        Ok(())
    }

    /// Take the registration of one worktree whose folder is gone, and no other:
    /// one on a drive that is not connected now would lose its own as well. A
    /// locked one stays.
    pub fn forget_missing(&self, path: &Path) -> Result<()> {
        if path.exists() {
            return Err(GwtError::Git(format!("{} exists", path.display())));
        }
        let output = gwt_core::process::run_git_logged(
            &["worktree", "remove", "--force", &path.to_string_lossy()],
            Some(&self.repo_path),
        )
        .map_err(|e| GwtError::Git(format!("worktree remove: {e}")))?;
        if !output.status.success() {
            return Err(GwtError::Git(
                String::from_utf8_lossy(&output.stderr).trim().to_string(),
            ));
        }
        Ok(())
    }

    /// Force-remove the worktree bound to `branch` (when one exists) and
    /// then delete the local branch (FR-018f, FR-018g). Mirrors the old
    /// the legacy GUI cleanup command implementation.
    ///
    /// The function is idempotent against missing worktrees, missing
    /// branches, and orphaned worktree metadata: a `git worktree prune`
    /// fallback handles entries whose on-disk path has already vanished.
    ///
    /// Returns the rescue ref that preserves uncommitted work when the
    /// removed worktree was dirty (Issue #3649).
    pub fn cleanup_branch(&self, branch: &str) -> Result<Option<String>> {
        self.cleanup_branch_with_force_filesystem_delete(branch, false)
    }

    /// Remove the worktree and local branch for `branch`.
    ///
    /// When `force_filesystem_delete` is true, cleanup may use Git's double
    /// force for locked worktrees and may remove leftover filesystem residue
    /// from the Git-registered worktree path if Git reports a non-empty
    /// directory class failure. Callers must still apply branch-level safety
    /// checks before enabling this mode.
    pub fn cleanup_branch_with_force_filesystem_delete(
        &self,
        branch: &str,
        force_filesystem_delete: bool,
    ) -> Result<Option<String>> {
        let worktree_path = self
            .list()?
            .into_iter()
            .find(|wt| wt.branch.as_deref() == Some(branch))
            .map(|wt| wt.path);

        self.cleanup_branch_with_resolved_worktree_path(
            branch,
            None,
            worktree_path.as_deref(),
            force_filesystem_delete,
        )
    }

    /// Remove `branch` only when it is still bound to `expected_path`.
    ///
    /// Lifecycle callers use this after recording state for one exact
    /// worktree. Revalidating the binding prevents a later inventory lookup
    /// from deleting a rebound worktree whose state was not part of the same
    /// transaction.
    ///
    /// `judged_tip` is the commit the caller found disposable. A branch that
    /// points elsewhere by now is refused; one that moves while the worktree is
    /// being removed stays, with the commits nobody judged (Issue #9053).
    pub fn cleanup_branch_at_path_with_force_filesystem_delete(
        &self,
        branch: &str,
        judged_tip: Option<&str>,
        expected_path: &Path,
        force_filesystem_delete: bool,
    ) -> Result<Option<String>> {
        let current_path = self
            .list()?
            .into_iter()
            .find(|wt| wt.branch.as_deref() == Some(branch))
            .map(|wt| wt.path);
        match current_path.as_deref() {
            Some(current_path)
                if normalize_windows_child_process_path(current_path)
                    != normalize_windows_child_process_path(expected_path) =>
            {
                Err(GwtError::Git(format!(
                    "branch {branch} changed worktree path from {} to {}; refusing cleanup",
                    expected_path.display(),
                    current_path.display()
                )))
            }
            None if expected_path.exists() => {
                Err(GwtError::Git(format!(
                    "branch {branch} changed worktree path from {} to no registered worktree; refusing cleanup",
                    expected_path.display()
                )))
            }
            Some(_) => self.cleanup_branch_with_resolved_worktree_path(
                branch,
                judged_tip,
                Some(expected_path),
                force_filesystem_delete,
            ),
            None => self.cleanup_branch_with_resolved_worktree_path(
                branch,
                judged_tip,
                None,
                force_filesystem_delete,
            ),
        }
    }

    fn cleanup_branch_with_resolved_worktree_path(
        &self,
        branch: &str,
        judged_tip: Option<&str>,
        worktree_path: Option<&Path>,
        force_filesystem_delete: bool,
    ) -> Result<Option<String>> {
        let tip = crate::branch::local_branch_tip(&self.repo_path, branch)?;
        if let (Some(tip), Some(judged)) = (tip.as_deref(), judged_tip) {
            if tip != judged {
                return Err(GwtError::Git(format!(
                    "branch {branch} moved from {judged} to {tip} after it was checked; refusing cleanup"
                )));
            }
        }
        let mut rescue_ref = None;
        if let Some(path) = worktree_path {
            // Issue #3649: fail closed — never force-remove a worktree whose
            // uncommitted work could not be preserved first.
            if path.exists() {
                rescue_ref = self.rescue_uncommitted_work(path, branch)?;
            }
            let remove_result = if force_filesystem_delete {
                self.remove_force_twice(path)
            } else {
                self.remove_force(path)
            };
            match remove_result {
                Ok(()) => {}
                Err(err) if is_missing_worktree_error(&err) => {
                    // Worktree metadata is stale; prune and continue.
                    self.prune()?;
                }
                Err(err) if force_filesystem_delete && is_filesystem_residue_error(&err) => {
                    validate_force_filesystem_residue_path(&self.repo_path, branch, path)?;
                    remove_worktree_filesystem_residue(path)?;
                    self.prune()?;
                }
                Err(err) => return Err(err),
            }
        }

        let Some(tip) = tip else {
            return Ok(rescue_ref);
        };
        match crate::branch::delete_local_branch_at(&self.repo_path, branch, &tip)? {
            crate::BranchDeletion::Deleted => Ok(rescue_ref),
            crate::BranchDeletion::Kept(reason) => Err(GwtError::Git(format!(
                "the branch {branch} stays: {reason}"
            ))),
        }
    }

    /// Snapshot the uncommitted work of the worktree at `path` (tracked
    /// edits, staged files and untracked non-ignored files) into a commit
    /// whose parent is the worktree HEAD, and point
    /// `refs/gwt/rescue/<branch>/<UTC timestamp>-<short sha>` at it
    /// (Issue #3649). The worktree, its index and the branch are untouched.
    /// Returns `None` when the worktree has nothing uncommitted.
    pub fn rescue_uncommitted_work(&self, path: &Path, branch: &str) -> Result<Option<String>> {
        if !self.is_worktree_dirty(path)? {
            return Ok(None);
        }
        let git = |args: &[&str], index: Option<&Path>| -> Result<String> {
            let mut command = gwt_core::process::hidden_command("git");
            command.args(args).current_dir(path);
            if let Some(index) = index {
                command.env("GIT_INDEX_FILE", index);
            }
            let output = command
                .output()
                .map_err(|e| GwtError::Git(format!("rescue git {args:?}: {e}")))?;
            if !output.status.success() {
                return Err(GwtError::Git(format!(
                    "rescue git {args:?} in {}: {}",
                    path.display(),
                    command_stderr(&output)
                )));
            }
            Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
        };

        let head = git(&["rev-parse", "--verify", "--quiet", "HEAD"], None).ok();
        let git_dir = PathBuf::from(git(&["rev-parse", "--absolute-git-dir"], None)?);
        let index = git_dir.join("gwt-rescue-index");
        let _ = std::fs::remove_file(&index);
        let snapshot = (|| {
            if head.is_some() {
                git(&["read-tree", "HEAD"], Some(&index))?;
            }
            git(&["add", "-A", "--", "."], Some(&index))?;
            git(&["write-tree"], Some(&index))
        })();
        let _ = std::fs::remove_file(&index);
        let tree = snapshot?;

        let message = format!("gwt rescue: uncommitted work of {branch}");
        let mut commit_args = vec!["commit-tree", tree.as_str(), "-m", message.as_str()];
        if let Some(head) = head.as_deref() {
            commit_args.extend(["-p", head]);
        }
        let commit = git(&commit_args, None)?;
        let timestamp = time::OffsetDateTime::now_utc()
            .format(time::macros::format_description!(
                "[year][month][day]T[hour][minute][second]Z"
            ))
            .map_err(|e| GwtError::Git(format!("rescue timestamp: {e}")))?;
        let short = commit.get(..12).unwrap_or(commit.as_str());
        let rescue_ref = format!(
            "refs/gwt/rescue/{}/{timestamp}-{short}",
            branch.trim_matches('/')
        );
        git(
            &["update-ref", rescue_ref.as_str(), commit.as_str(), ""],
            None,
        )?;
        tracing::warn!(
            branch,
            worktree = %path.display(),
            rescue_ref,
            "saved uncommitted worktree changes before removal"
        );
        Ok(Some(rescue_ref))
    }
}

/// Who a push that is built by hand is made as.
fn push_environment(repo_path: &Path) -> Result<Vec<(String, String)>> {
    gwt_core::github_identity::git_push_environment(&["push"], Some(repo_path))
        .map_err(|error| GwtError::Git(error.to_string()))
}

fn push_args_with_github_token_helper(push_refspec: &str) -> Vec<String> {
    let token_env = if gwt_core::env::var_os("GH_TOKEN").is_some() {
        Some("GH_TOKEN")
    } else if gwt_core::env::var_os("GITHUB_TOKEN").is_some() {
        Some("GITHUB_TOKEN")
    } else {
        None
    };
    push_args_with_optional_github_token_helper(push_refspec, token_env)
}

fn push_args_with_optional_github_token_helper(
    push_refspec: &str,
    token_env: Option<&str>,
) -> Vec<String> {
    let mut args = Vec::new();
    if let Some(token_env) = token_env {
        args.push("-c".to_string());
        args.push(format!(
            "credential.helper=!f() {{ echo username=x-access-token; echo password=\"${token_env}\"; }}; f"
        ));
    }
    args.extend([
        "push".to_string(),
        "origin".to_string(),
        push_refspec.to_string(),
    ]);
    args
}

/// Returns true when `err` looks like a `git worktree remove` failure that
/// stems from the on-disk worktree path having already disappeared.
fn is_missing_worktree_error(err: &GwtError) -> bool {
    let message = err.to_string().to_lowercase();
    message.contains("not a working tree")
        || message.contains("not a worktree")
        || message.contains("not a work tree")
        || message.contains("no such file or directory")
        || message.contains("does not exist")
}

fn is_filesystem_residue_error(err: &GwtError) -> bool {
    let message = err.to_string().to_lowercase();
    message.contains("directory not empty")
        || message.contains("failed to delete")
        || message.contains("failed to remove")
}

fn remove_worktree_filesystem_residue(path: &Path) -> Result<()> {
    match std::fs::metadata(path) {
        Ok(metadata) if metadata.is_dir() => std::fs::remove_dir_all(path)
            .map_err(|e| GwtError::Git(format!("remove worktree residue: {e}"))),
        Ok(_) => std::fs::remove_file(path)
            .map_err(|e| GwtError::Git(format!("remove worktree residue: {e}"))),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(GwtError::Git(format!("inspect worktree residue: {err}"))),
    }
}

fn validate_force_filesystem_residue_path(
    repo_path: &Path,
    branch: &str,
    path: &Path,
) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }

    let expected_path = sibling_worktree_path(repo_path, branch);
    let actual = std::fs::canonicalize(path)
        .map_err(|e| GwtError::Git(format!("inspect worktree residue path: {e}")))?;
    let expected = std::fs::canonicalize(&expected_path).map_err(|_| {
        GwtError::Git(format!(
            "refusing to force-delete worktree residue outside managed workspace: {} (expected {})",
            path.display(),
            expected_path.display()
        ))
    })?;

    if actual != expected {
        return Err(GwtError::Git(format!(
            "refusing to force-delete worktree residue outside managed workspace: {} (expected {})",
            path.display(),
            expected_path.display()
        )));
    }

    Ok(())
}

fn run_command_with_timeout(
    command: &mut Command,
    action: &str,
    timeout: Duration,
) -> Result<Output> {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut tree = TimeoutProcessTree::prepare(command);
    let mut child = command
        .spawn()
        .map_err(|error| GwtError::Git(format!("{action}: {error}")))?;
    if let Err(error) = tree.after_spawn(&child) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(GwtError::Git(format!("{action}: {error}")));
    }
    let mut stdout = child.stdout.take().map(spawn_pipe_reader);
    let mut stderr = child.stderr.take().map(spawn_pipe_reader);
    let started = Instant::now();

    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                let status = child
                    .wait()
                    .map_err(|error| GwtError::Git(format!("{action}: {error}")))?;
                tree.release();
                let read = |reader: Option<PipeReader>, stream| {
                    reader.map_or(Ok(Vec::new()), |reader| {
                        reader.finish().map_err(|error| {
                            GwtError::Git(format!("{action} read {stream}: {error}"))
                        })
                    })
                };
                return Ok(Output {
                    status,
                    stdout: read(stdout.take(), "stdout")?,
                    stderr: read(stderr.take(), "stderr")?,
                });
            }
            Ok(None) if started.elapsed() >= timeout => {
                tree.terminate(&mut child);
                let _ = child.wait();
                return Err(GwtError::Git(format!(
                    "{action} timed out after {}ms",
                    timeout.as_millis()
                )));
            }
            Ok(None) => std::thread::sleep(PROCESS_POLL_INTERVAL),
            Err(error) => {
                tree.terminate(&mut child);
                let _ = child.wait();
                return Err(GwtError::Git(format!("{action}: {error}")));
            }
        }
    }
}

/// Owns the descendants of a deadline-bounded command so the timeout path can
/// terminate the whole tree, including processes the child creates after the
/// deadline fires.
#[cfg(unix)]
struct TimeoutProcessTree;

#[cfg(unix)]
impl TimeoutProcessTree {
    fn prepare(command: &mut Command) -> Self {
        use std::os::unix::process::CommandExt;

        command.process_group(0);
        Self
    }

    fn after_spawn(&mut self, _child: &Child) -> std::io::Result<()> {
        Ok(())
    }

    fn release(self) {}

    fn terminate(&mut self, child: &mut Child) {
        let process_group = -(child.id() as libc::pid_t);
        // Kill the dedicated process group so descendants that inherited pipes close them too.
        unsafe {
            libc::kill(process_group, libc::SIGKILL);
        }
        let _ = child.kill();
    }
}

/// Windows has no process group a late-spawned descendant is guaranteed to
/// join, and `taskkill /T` both spawns a helper process (hundreds of ms to
/// seconds under load) and snapshots the tree, so a grandchild created after
/// the snapshot escapes and keeps the inherited pipe handles open. The child
/// is instead spawned suspended into a kill-on-close Job: every descendant
/// joins the Job, and closing it terminates them all in-process. When no Job
/// can be created the command spawns normally and the timeout path falls back
/// to a `taskkill /T` snapshot kill, which still reaps every descendant that
/// exists at the deadline.
#[cfg(windows)]
struct TimeoutProcessTree {
    job: Option<gwt_core::process_tree::WindowsJobObject>,
}

#[cfg(all(windows, test))]
thread_local! {
    /// Test-only seam that makes `TimeoutProcessTree::prepare` behave as if
    /// Job creation failed, so the fallback tree kill can be exercised.
    static FORCE_TIMEOUT_JOB_FALLBACK: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

#[cfg(windows)]
impl TimeoutProcessTree {
    fn prepare(command: &mut Command) -> Self {
        let job = Self::new_job();
        if job.is_some() {
            gwt_core::process_tree::WindowsJobObject::configure_suspended(command);
        }
        Self { job }
    }

    fn new_job() -> Option<gwt_core::process_tree::WindowsJobObject> {
        #[cfg(test)]
        if FORCE_TIMEOUT_JOB_FALLBACK.with(std::cell::Cell::get) {
            return None;
        }
        gwt_core::process_tree::WindowsJobObject::new().ok()
    }

    fn after_spawn(&mut self, child: &Child) -> std::io::Result<()> {
        match self.job.as_mut() {
            Some(job) => job
                .assign_and_resume(child.id())
                .map_err(std::io::Error::other),
            None => Ok(()),
        }
    }

    /// The command completed on its own; keep the pre-existing behavior of
    /// not killing anything it left behind.
    fn release(mut self) {
        if let Some(job) = self.job.take() {
            let _ = job.release_without_termination();
        }
    }

    fn terminate(&mut self, child: &mut Child) {
        match self.job.take() {
            Some(mut job) => {
                job.terminate();
            }
            // No Job owns the tree: kill it by snapshot while the child is
            // still alive to anchor it. Reader threads are abandoned by the
            // caller, so a descendant that escapes the snapshot cannot block
            // the timeout path.
            None => {
                let _ = gwt_core::process::hidden_command("taskkill")
                    .args(["/PID", &child.id().to_string(), "/T", "/F"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }
        let _ = child.kill();
    }
}

#[cfg(not(any(unix, windows)))]
struct TimeoutProcessTree;

#[cfg(not(any(unix, windows)))]
impl TimeoutProcessTree {
    fn prepare(_command: &mut Command) -> Self {
        Self
    }

    fn after_spawn(&mut self, _child: &Child) -> std::io::Result<()> {
        Ok(())
    }

    fn release(self) {}

    fn terminate(&mut self, child: &mut Child) {
        let _ = child.kill();
    }
}

/// How long an exited command's output may stay silent before it counts as
/// complete, and how long it may go on in all.
const PIPE_QUIET_AFTER_EXIT: Duration = Duration::from_millis(500);
const PIPE_LIMIT_AFTER_EXIT: Duration = Duration::from_secs(10);

/// Reads one output pipe on its own thread. Dropping it detaches the thread,
/// which finishes once the last write end closes: a descendant outside the
/// terminated tree may still hold one, so nothing here waits for that.
struct PipeReader {
    bytes: Arc<Mutex<Vec<u8>>>,
    done: mpsc::Receiver<std::io::Result<()>>,
}

fn spawn_pipe_reader<T>(mut pipe: T) -> PipeReader
where
    T: Read + Send + 'static,
{
    let bytes = Arc::new(Mutex::new(Vec::new()));
    let (sender, done) = mpsc::channel();
    let shared = Arc::clone(&bytes);
    thread::spawn(move || {
        let mut chunk = [0_u8; 8192];
        let result = loop {
            match pipe.read(&mut chunk) {
                Ok(0) => break Ok(()),
                Ok(read) => shared
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .extend_from_slice(&chunk[..read]),
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(error) => break Err(error),
            }
        };
        let _ = sender.send(result);
    });
    PipeReader { bytes, done }
}

impl PipeReader {
    /// The output of a command that has exited. A helper it left behind, such
    /// as a credential daemon, can keep the pipe open for good, so a pipe that
    /// has gone quiet is taken as read to the end.
    fn finish(self) -> std::io::Result<Vec<u8>> {
        let started = Instant::now();
        let mut seen = self.len();
        loop {
            match self.done.recv_timeout(PIPE_QUIET_AFTER_EXIT) {
                Ok(result) => {
                    result?;
                    break;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(std::io::Error::other("reader thread panicked"));
                }
                Err(mpsc::RecvTimeoutError::Timeout) if self.len() == seen => break,
                Err(mpsc::RecvTimeoutError::Timeout)
                    if started.elapsed() >= PIPE_LIMIT_AFTER_EXIT =>
                {
                    return Err(std::io::Error::other(
                        "output did not end after the command exited",
                    ));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => seen = self.len(),
            }
        }
        Ok(std::mem::take(
            &mut *self.bytes.lock().unwrap_or_else(PoisonError::into_inner),
        ))
    }

    fn len(&self) -> usize {
        self.bytes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }
}

fn parse_ls_remote_head_symref(stdout: &[u8]) -> Option<String> {
    String::from_utf8_lossy(stdout).lines().find_map(|line| {
        let (symref, target) = line.split_once('\t')?;
        if target != "HEAD" {
            return None;
        }
        symref
            .strip_prefix("ref: refs/heads/")
            .filter(|branch| !branch.is_empty())
            .map(str::to_string)
    })
}

fn command_stderr(output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if stderr.is_empty() {
        "git command failed without stderr".to_string()
    } else {
        stderr
    }
}

fn git_output_stderr(output: &GitOutput) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if stderr.is_empty() {
        "git command failed without stderr".to_string()
    } else {
        stderr
    }
}

fn normalize_remote_ref(remote_ref: &str) -> String {
    if let Some(stripped) = remote_ref.strip_prefix("refs/remotes/") {
        stripped.to_string()
    } else {
        remote_ref.to_string()
    }
}

fn to_tracking_ref(remote_ref: &str) -> Option<String> {
    if remote_ref.starts_with("refs/remotes/") {
        Some(remote_ref.to_string())
    } else if remote_ref.contains('/') {
        Some(format!("refs/remotes/{remote_ref}"))
    } else {
        None
    }
}

/// Resolve the main worktree root for a repository or linked worktree path.
pub fn main_worktree_root(repo_path: &Path) -> Result<PathBuf> {
    // Startup and launch callers already know a repository/worktree root.
    // Its gitdir/commondir files carry the same identity without a subprocess.
    // Keep Git discovery below for nested cwd values and unresolved layouts.
    if let Some(common_dir) =
        gwt_core::repo_hash::repository_common_dir(repo_path).filter(|dir| dir.is_dir())
    {
        let root = if common_dir.file_name().is_some_and(|name| name == ".git") {
            common_dir.parent().unwrap_or(&common_dir)
        } else {
            &common_dir
        };
        return Ok(normalize_windows_child_process_path(root));
    }
    // Issue #3629 AC-1/AC-2: the workspace-home layout root has no `.git`
    // anywhere up its ancestry, so asking git first is a guaranteed exit-128
    // subprocess — and this resolver runs behind most periodic scans.
    // Resolve the layout by filesystem inspection when git discovery cannot
    // possibly succeed.
    if !gwt_core::paths::git_repository_discovery_possible(repo_path) {
        if let Some(bare_child) = first_child_bare_repository(repo_path) {
            let bare_child = std::fs::canonicalize(&bare_child).unwrap_or(bare_child);
            return Ok(normalize_windows_child_process_path(&bare_child));
        }
        return Err(GwtError::Git(format!(
            "not a git repository (no .git ancestor, no child bare repository): {}",
            repo_path.display()
        )));
    }
    let output = run_git_observing_operation_deadline(
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        repo_path,
    )
    .map_err(|e| GwtError::Git(format!("rev-parse --git-common-dir: {e}")))?;

    if !output.success {
        if let Some(bare_child) = first_child_bare_repository(repo_path) {
            let bare_child = std::fs::canonicalize(&bare_child).unwrap_or(bare_child);
            return Ok(normalize_windows_child_process_path(&bare_child));
        }
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        return Err(GwtError::Git(format!(
            "rev-parse --git-common-dir: {stderr}"
        )));
    }

    let common_dir = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
    if common_dir.as_os_str().is_empty() {
        return Err(GwtError::Git(
            "rev-parse --git-common-dir returned an empty path".to_string(),
        ));
    }

    if common_dir.file_name().and_then(|name| name.to_str()) == Some(".git") {
        let repo_root = common_dir.parent().map(Path::to_path_buf).ok_or_else(|| {
            GwtError::Git(format!(
                "git common dir has no parent repository: {}",
                common_dir.display()
            ))
        })?;
        return Ok(normalize_windows_child_process_path(&repo_root));
    }

    Ok(normalize_windows_child_process_path(&common_dir))
}

fn first_child_bare_repository(repo_path: &Path) -> Option<PathBuf> {
    let entries = std::fs::read_dir(repo_path).ok()?;
    entries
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

/// The directory git commands for `repo_path`'s repository should run in.
///
/// A repository or worktree path is returned unchanged; a workspace-home
/// layout root resolves to its nested bare repository — without spawning git
/// (Issue #3629 AC-4). Falls back to the input when nothing resolves so the
/// caller's subsequent git call reports the real failure.
pub fn effective_repo_root(repo_path: &Path) -> PathBuf {
    if gwt_core::paths::git_repository_discovery_possible(repo_path) {
        // An ancestor .git is only a discovery hint. In a Workspace Home it
        // can send ref and blob reads to the parent instead of the repository
        // whose worktrees we enumerated. Keep explicit and direct roots intact.
        if gwt_core::env::var_os("GIT_DIR").is_none()
            && matches!(repo_path.join(".git").try_exists(), Ok(false))
            && gwt_core::repo_hash::resolve_git_dir(repo_path).is_none()
        {
            if let Some(child) = gwt_core::repo_hash::repository_common_dir(repo_path) {
                return normalize_windows_child_process_path(&child);
            }
        }
        return repo_path.to_path_buf();
    }
    main_worktree_root(repo_path).unwrap_or_else(|_| repo_path.to_path_buf())
}

/// Derive a sibling worktree path from the repo root and branch name.
///
/// The layout root stays at the same directory level as the repository or
/// bare common-dir, while the branch name itself becomes the relative
/// directory hierarchy (for example `feature/aaa` -> `../feature/aaa`).
pub fn sibling_worktree_path(repo_path: &Path, branch: &str) -> PathBuf {
    let layout_root = repo_path.parent().unwrap_or(repo_path);
    let mut path = layout_root.to_path_buf();

    for segment in branch.trim_matches('/').split('/') {
        if segment.is_empty() {
            continue;
        }
        path.push(segment);
    }

    path
}

fn path_arg_for_git(path: &Path) -> String {
    normalize_windows_child_process_path(path)
        .to_string_lossy()
        .into_owned()
}

/// What an ephemeral worktree holds that its removal would lose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EphemeralLocalWork {
    None,
    /// Something only Git can look at again.
    Unnamed,
    File(KeptLocalFile),
}

/// An untracked or ignored file that keeps its worktree from being removed.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct KeptLocalFile {
    head: String,
    status: String,
    entry: String,
}

impl KeptLocalFile {
    /// Whether the file is still local work of `worktree`. `false` says only
    /// that Git has to be asked: with another `HEAD` it can be a tracked file,
    /// and what is disposable is decided anew each time.
    pub fn still_keeps(&self, worktree: &Path, extra_disposable: impl Fn(&str) -> bool) -> bool {
        self.is_file_in(worktree)
            && worktree_head(worktree).as_ref() == Some(&self.head)
            && !is_disposable_worktree_entry(&self.status, &self.entry)
            && !extra_disposable(&self.entry)
    }

    fn is_file_in(&self, worktree: &Path) -> bool {
        std::fs::symlink_metadata(worktree.join(&self.entry)).is_ok_and(|found| !found.is_dir())
    }
}

/// What the `HEAD` file of the worktree holds: a commit when detached.
fn worktree_head(worktree: &Path) -> Option<String> {
    let git_dir = gwt_core::repo_hash::resolve_git_dir(worktree)?;
    std::fs::read_to_string(git_dir.join("HEAD")).ok()
}

/// Parse `git worktree list --porcelain` output into `WorktreeInfo` entries.
/// SPEC-3214: paths that a `git status --ignored` line may report which are
/// safe to destroy when reaping an ephemeral intake worktree. These are ONLY
/// gwt's own PURE materialized managed assets — the regenerated, user-free
/// skill/command dirs gwt writes into every worktree (`.claude/skills/gwt-*`,
/// `.claude/commands/gwt-*`, `.codex/skills/gwt-*`), ignored entries in gwt's
/// `.gwt/` namespace, and OS cruft.
///
/// Deliberately NOT disposable: `.claude/settings.local.json` and
/// `.codex/hooks.json` are MERGED files — gwt preserves user hooks and unrelated
/// top-level settings in them (see `gwt-skills` `settings_local.rs`), so a user
/// edit could live there and must never be destroyed (codex #3236). A tracked
/// `.gwt/` change is also durable Work evidence rather than disposable output.
/// Everything else is the user's local work and keeps the worktree: a
/// gitignored `tasks/todo.md` / `.env`, a user-authored
/// `.claude/skills/<custom>` or `.claude/settings.json`, and any tracked change.
///
/// NB: because launched intake worktrees legitimately receive these merged
/// files (the intake agent needs gwt's managed hooks), such worktrees are kept
/// rather than reaped. Reaping launched intakes precisely (regenerate-and-diff
/// the managed portion) is handled with the Phase 3 intake-launch lifecycle;
/// keeping is the data-safe interim.
fn is_disposable_worktree_entry(status: &str, entry: &str) -> bool {
    let entry = entry.trim().trim_matches('"');
    let entry = entry.strip_prefix("./").unwrap_or(entry);

    // Fail closed for the tracked Work history contract even when a stale or
    // user-authored exclude file reports a durable path as ignored. New event
    // shards use a deterministic two-hex bucket; W-33 flat shards remain
    // durable read compatibility. Writer temp residue is hidden and has a
    // `.create-*` suffix, so it deliberately does not match either form.
    if is_durable_gwt_work_entry(entry) {
        return false;
    }

    // `.gwt/` is a gwt-owned namespace and is excluded by managed worktrees.
    // Only ignored non-durable entries are disposable.
    if status == "!!" && (entry == ".gwt" || entry.starts_with(".gwt/")) {
        return true;
    }

    if is_gwt_materialized_asset_entry(entry) {
        return true;
    }

    entry == ".DS_Store" || entry.ends_with("/.DS_Store")
}

/// gwt-managed skill / command dirs are prefixed `gwt-`; git may report the
/// collapsed dir (`.claude/skills/gwt-coordination/`) or individual files.
fn is_gwt_materialized_asset_entry(entry: &str) -> bool {
    entry.starts_with(".claude/skills/gwt-")
        || entry.starts_with(".claude/commands/gwt-")
        || entry.starts_with(".codex/skills/gwt-")
}

/// Whether a `git status --porcelain` entry names something gwt itself wrote
/// into the worktree: its own `.gwt/` namespace, or a materialized managed
/// asset. Issue #4009.
///
/// Deliberately broader than `is_disposable_worktree_entry`, which fails
/// closed on durable Work shards because the ephemeral-intake reaper
/// force-removes a worktree the moment it decides and a just-written shard may
/// not be ingested yet. This predicate serves the Workspace cleanup-readiness
/// scan, which only ever looks at branches already merged or change-free; by
/// then the 30-second Work events ingest has long folded those appends into
/// the home projection. Counting them as user work is what made
/// `CLEAN UP READY` report 0 on a host where 92 of 129 worktrees differed from
/// HEAD only by gwt's own writes.
///
/// The merged hook configs (`.codex/hooks.json`,
/// `.claude/settings.local.json`) are *not* covered here: whether they hold
/// user content needs `gwt-skills`, which this crate cannot depend on
/// (codex #3237), so callers layer that check on top.
pub fn status_entry_is_gwt_runtime_write(entry: &str) -> bool {
    let entry = entry.trim().trim_matches('"');
    let entry = entry.strip_prefix("./").unwrap_or(entry);

    entry == ".gwt" || entry.starts_with(".gwt/") || is_gwt_materialized_asset_entry(entry)
}

fn is_durable_gwt_work_entry(entry: &str) -> bool {
    if matches!(
        entry,
        ".gwt/work/events.jsonl" | ".gwt/work/board-remote-roots.jsonl"
    ) {
        return true;
    }

    let Some(relative) = entry.strip_prefix(".gwt/work/events/") else {
        return false;
    };
    if !relative.contains('/') {
        return is_lowercase_sha256_jsonl(relative);
    }
    let Some((bucket, file_name)) = relative.split_once('/') else {
        return false;
    };
    if file_name.contains('/')
        || bucket.len() != 2
        || !bucket
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
    {
        return false;
    }
    let Some(digest) = file_name.strip_suffix(".jsonl") else {
        return false;
    };
    is_lowercase_sha256_hex(digest) && digest.starts_with(bucket)
}

fn is_lowercase_sha256_jsonl(file_name: &str) -> bool {
    file_name
        .strip_suffix(".jsonl")
        .is_some_and(is_lowercase_sha256_hex)
}

fn is_lowercase_sha256_hex(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

fn parse_porcelain_output(output: &str) -> Vec<WorktreeInfo> {
    let mut worktrees = Vec::new();
    let mut path: Option<PathBuf> = None;
    let mut branch: Option<String> = None;
    let mut locked = false;
    let mut prunable = false;

    for line in output.lines() {
        if let Some(p) = line.strip_prefix("worktree ") {
            // Flush previous entry
            if let Some(prev_path) = path.take() {
                worktrees.push(WorktreeInfo {
                    path: prev_path,
                    branch: branch.take(),
                    locked,
                    prunable,
                });
                locked = false;
                prunable = false;
            }
            path = Some(normalize_windows_child_process_path(Path::new(p)));
        } else if let Some(b) = line.strip_prefix("branch ") {
            // Strip refs/heads/ prefix
            branch = Some(b.strip_prefix("refs/heads/").unwrap_or(b).to_string());
        } else if matches_annotation(line, "locked") {
            locked = true;
        } else if matches_annotation(line, "prunable") {
            prunable = true;
        }
    }

    // Flush last entry
    if let Some(p) = path {
        worktrees.push(WorktreeInfo {
            path: p,
            branch,
            locked,
            prunable,
        });
    }

    worktrees
}

fn matches_annotation(line: &str, key: &str) -> bool {
    line == key
        || line
            .strip_prefix(key)
            .is_some_and(|rest| rest.starts_with(char::is_whitespace))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git_output(success: bool, stderr: impl Into<Vec<u8>>) -> GitOutput {
        GitOutput {
            success,
            stdout: Vec::new(),
            stderr: stderr.into(),
        }
    }

    /// Issue #7723: a wait observes only the publications registered for its
    /// own repository and branch. The failing publications of another branch
    /// and another repository are still in flight when the wait returns, so
    /// they were neither waited for nor reported.
    #[test]
    fn remote_branch_publication_wait_ignores_other_repositories_and_branches() {
        let own_repo = Path::new("/issue-7723/own-repo");
        let other_repo = Path::new("/issue-7723/other-repo");
        let held_failure = |message: &str| {
            let message = message.to_string();
            let (release, released) = std::sync::mpsc::channel::<()>();
            let handle = thread::spawn(move || {
                let _ = released.recv();
                Err(message)
            });
            (release, handle)
        };
        let (release_other_branch, other_branch) = held_failure("feature/config-env-2: failed");
        let (release_other_repo, other_repo_publication) = held_failure("work/issue-7723: failed");
        track_remote_branch_publication(own_repo, "feature/config-env-2", other_branch);
        track_remote_branch_publication(other_repo, "work/issue-7723", other_repo_publication);
        track_remote_branch_publication(own_repo, "work/issue-7723", thread::spawn(|| Ok(())));

        assert_eq!(
            WorktreeManager::new(own_repo).wait_for_remote_branch_publication("work/issue-7723"),
            Ok(()),
            "another repository's or branch's failure leaked into this wait"
        );

        drop((release_other_branch, release_other_repo));
        let _ = WorktreeManager::new(own_repo)
            .wait_for_remote_branch_publication("feature/config-env-2");
        let _ =
            WorktreeManager::new(other_repo).wait_for_remote_branch_publication("work/issue-7723");
    }

    #[test]
    fn remote_tracking_fetch_retries_with_fresh_state_after_cas_conflict() {
        let old_oid = "a11455208099e2197289ba600c21092dcccbdd07";
        let new_oid = "7dd235625c479c3308e13c5e12bacde1487fd840";
        let mut local_ref = old_oid;
        let mut attempts = 0;

        run_remote_tracking_fetch_with_retry("fetch origin", || {
            attempts += 1;
            if attempts == 1 {
                local_ref = new_oid;
                return Ok(git_output(
                    false,
                    format!(
                        "error: cannot lock ref 'refs/remotes/origin/develop': is at {new_oid} but expected {old_oid}\n\
                         ! [rejected] develop -> origin/develop (unable to update local ref)\n"
                    ),
                ));
            }

            assert_eq!(local_ref, new_oid, "retry must observe the advanced ref");
            Ok(git_output(true, Vec::new()))
        })
        .expect("a fresh fetch attempt should recover the ref CAS race");

        assert_eq!(attempts, 2, "the failed fetch must be restarted once");
    }

    #[test]
    fn remote_tracking_fetch_retries_git_batched_update_rejection() {
        // Issue #3941 AC-4: git >= 2.50 commits fetched refs in one batched
        // transaction and reports a concurrent update of the same tracking
        // ref as "incorrect old value provided" instead of the classic
        // "cannot lock ref ... is at ... but expected" line. Two Start Work
        // launches fetching the same repository at once must recover from it.
        let mut attempts = 0;

        run_remote_tracking_fetch_with_retry("fetch origin", || {
            attempts += 1;
            if attempts == 1 {
                return Ok(git_output(
                    false,
                    b"error: fetching ref refs/remotes/origin/develop failed: incorrect old value provided\n\
                      ! [rejected]   develop -> origin/develop (unable to update local ref)\n"
                        .to_vec(),
                ));
            }
            Ok(git_output(true, Vec::new()))
        })
        .expect("a batched-update rejection is a transient ref race");

        assert_eq!(attempts, 2, "the rejected fetch must be restarted once");
    }

    #[test]
    fn remote_tracking_ref_cas_conflict_detects_both_git_message_families() {
        assert!(is_remote_tracking_ref_cas_conflict(
            "error: cannot lock ref 'refs/remotes/origin/develop': is at abc but expected def"
        ));
        assert!(is_remote_tracking_ref_cas_conflict(
            "error: fetching ref refs/remotes/origin/develop failed: incorrect old value provided"
        ));
        assert!(!is_remote_tracking_ref_cas_conflict(
            "fatal: could not read Username for 'https://github.com'"
        ));
        assert!(!is_remote_tracking_ref_cas_conflict(
            "error: fetching ref refs/remotes/origin/develop failed: reference already exists"
        ));
    }

    #[test]
    fn remote_tracking_fetch_does_not_retry_non_cas_failure() {
        let mut attempts = 0;

        let error = run_remote_tracking_fetch_with_retry("fetch origin", || {
            attempts += 1;
            Ok(git_output(
                false,
                b"fatal: could not read Username for 'https://github.com'\n".to_vec(),
            ))
        })
        .expect_err("authentication failures are not transient ref races");

        assert_eq!(attempts, 1);
        assert!(
            error.to_string().contains("could not read Username"),
            "{error}"
        );
    }

    #[test]
    fn remote_tracking_fetch_bounds_repeated_cas_failures() {
        let mut attempts = 0;

        let error = run_remote_tracking_fetch_with_retry("fetch origin", || {
            attempts += 1;
            Ok(git_output(
                false,
                format!(
                    "error: cannot lock ref 'refs/remotes/origin/develop': is at new-{attempts} but expected old-{attempts}\n"
                ),
            ))
        })
        .expect_err("a persistent race must remain a bounded failure");

        assert_eq!(attempts, REMOTE_TRACKING_FETCH_MAX_ATTEMPTS);
        assert_eq!(REMOTE_TRACKING_FETCH_MAX_ATTEMPTS, 3);
        assert!(error.to_string().contains("new-3"), "{error}");
        assert!(error.to_string().contains("old-3"), "{error}");
    }

    #[test]
    fn fetch_origin_restarts_after_the_tracking_ref_advances() {
        let repository = tempfile::tempdir().expect("repository");
        init_git_repo(repository.path());
        git_commit_allow_empty(repository.path(), "old develop");
        let old_oid = git_rev_parse(repository.path(), "HEAD");
        git_commit_allow_empty(repository.path(), "new develop");
        let new_oid = git_rev_parse(repository.path(), "HEAD");
        git_update_ref(repository.path(), "refs/remotes/origin/develop", &old_oid);

        let manager = WorktreeManager::new(repository.path());
        let mut attempts = 0;
        manager
            .fetch_origin_with(|args, current_dir| {
                attempts += 1;
                assert_eq!(args, ["fetch", "origin", "--prune"]);
                assert_eq!(current_dir, repository.path());

                if attempts == 1 {
                    git_update_ref(
                        repository.path(),
                        "refs/remotes/origin/develop",
                        &new_oid,
                    );
                    return Ok(git_output(
                        false,
                        format!(
                            "error: cannot lock ref 'refs/remotes/origin/develop': is at {new_oid} but expected {old_oid}\n"
                        ),
                    ));
                }

                assert_eq!(
                    git_rev_parse(repository.path(), "refs/remotes/origin/develop"),
                    new_oid,
                    "the restarted fetch must observe the externally advanced ref"
                );
                Ok(git_output(true, Vec::new()))
            })
            .expect("fetch_origin should restart after a remote-tracking ref CAS race");

        assert_eq!(attempts, 2, "fetch_origin must launch a fresh attempt");
    }

    #[test]
    fn remote_tracking_fetch_forces_stable_git_diagnostics() {
        let options = remote_tracking_fetch_spawn_options(
            &["fetch", "origin", "--prune"],
            Path::new("repository"),
        );
        let envs: std::collections::HashMap<_, _> = options.envs.into_iter().collect();

        assert_eq!(envs.get(std::ffi::OsStr::new("LC_ALL")).unwrap(), "C");
        assert_eq!(envs.get(std::ffi::OsStr::new("LANG")).unwrap(), "C");
    }

    #[test]
    fn worktree_listing_honors_the_active_operation_deadline() {
        let repository = tempfile::tempdir().expect("repository");
        init_git_repo(repository.path());
        let now = Instant::now();
        let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(now);
        let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(now);

        let error = WorktreeManager::new(repository.path())
            .list()
            .expect_err("expired operation deadline");

        assert!(error.to_string().contains("deadline"), "{error}");
    }

    fn comparable_path(path: &Path) -> String {
        path.to_string_lossy()
            .trim_start_matches(r"\\?\")
            .replace('\\', "/")
    }

    #[cfg(windows)]
    #[test]
    fn path_arg_for_git_strips_windows_verbatim_prefixes() {
        assert_eq!(
            path_arg_for_git(Path::new(r"\\?\C:\tmp\repo\work")),
            r"C:\tmp\repo\work"
        );
        assert_eq!(
            path_arg_for_git(Path::new(r"\\?\UNC\server\share\work")),
            r"\\server\share\work"
        );
    }

    #[test]
    fn push_args_use_github_token_helper_without_exposing_token_value() {
        let args = push_args_with_optional_github_token_helper(
            "origin/develop:refs/heads/feature/spec-3165",
            Some("GH_TOKEN"),
        );

        assert_eq!(args[0], "-c");
        assert!(args[1].contains("credential.helper=!"));
        assert!(args[1].contains("password=\"$GH_TOKEN\""));
        assert!(!args[1].contains("secret-token"));
        let tail: Vec<&str> = args[2..].iter().map(String::as_str).collect();
        assert_eq!(
            tail,
            vec![
                "push",
                "origin",
                "origin/develop:refs/heads/feature/spec-3165"
            ]
        );
    }

    #[test]
    fn push_args_omit_credential_helper_without_github_token_env() {
        let args = push_args_with_optional_github_token_helper(
            "origin/develop:refs/heads/feature/spec-3165",
            None,
        );
        let args: Vec<&str> = args.iter().map(String::as_str).collect();

        assert_eq!(
            args,
            vec![
                "push",
                "origin",
                "origin/develop:refs/heads/feature/spec-3165"
            ]
        );
    }

    fn init_git_repo(path: &Path) {
        let output = gwt_core::process::hidden_command("git")
            .args(["init", path.to_str().unwrap()])
            .output()
            .expect("git init");
        assert!(output.status.success(), "git init failed");

        let email = gwt_core::process::run_git_logged(
            &["config", "user.email", "test@example.com"],
            Some(path),
        )
        .expect("git config user.email");
        assert!(email.status.success(), "git config user.email failed");

        let name =
            gwt_core::process::run_git_logged(&["config", "user.name", "Test User"], Some(path))
                .expect("git config user.name");
        assert!(name.status.success(), "git config user.name failed");
    }

    fn init_bare_git_repo(path: &Path) {
        let output = gwt_core::process::hidden_command("git")
            .args(["init", "--bare", path.to_str().unwrap()])
            .output()
            .expect("git init --bare");
        assert!(output.status.success(), "git init --bare failed");
    }

    fn git_rev_parse(path: &Path, revision: &str) -> String {
        let output = gwt_core::process::run_git_logged(&["rev-parse", revision], Some(path))
            .expect("git rev-parse");
        assert!(
            output.status.success(),
            "git rev-parse failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    fn git_update_ref(path: &Path, reference: &str, oid: &str) {
        let output = gwt_core::process::run_git_logged(&["update-ref", reference, oid], Some(path))
            .expect("git update-ref");
        assert!(
            output.status.success(),
            "git update-ref failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// Outlives any timeout a test hands it, so the timeout — never the
    /// command's own exit — ends the run however late the caller is scheduled.
    fn slow_command() -> std::process::Command {
        if cfg!(windows) {
            let mut command = gwt_core::process::hidden_command("powershell");
            command.args(["-NoProfile", "-Command", "Start-Sleep -Seconds 30"]);
            command
        } else {
            let mut command = gwt_core::process::hidden_command("sh");
            command.args(["-c", "sleep 30"]);
            command
        }
    }

    fn verbose_command() -> std::process::Command {
        if cfg!(windows) {
            let mut command = gwt_core::process::hidden_command("powershell");
            command.args([
                "-NoProfile",
                "-Command",
                "[Console]::Out.Write(('x' * 200000))",
            ]);
            command
        } else {
            let mut command = gwt_core::process::hidden_command("sh");
            command.args(["-c", "yes x | head -c 200000"]);
            command
        }
    }

    /// How long the lingering descendant holds the inherited pipe handles.
    /// A timeout path that waits for those handles cannot return before this
    /// much time has passed since spawn, so it is the discriminator for
    /// `run_command_with_timeout_does_not_wait_for_lingering_descendant_pipes`
    /// rather than a latency budget.
    const LINGERING_DESCENDANT_SECS: u64 = 60;

    fn lingering_pipe_command() -> std::process::Command {
        let secs = LINGERING_DESCENDANT_SECS;
        if cfg!(windows) {
            let mut command = gwt_core::process::hidden_command("powershell");
            command.args([
                "-NoProfile".to_string(),
                "-Command".to_string(),
                format!(
                    "$psi = [Diagnostics.ProcessStartInfo]::new('powershell'); $psi.Arguments = '-NoProfile -Command Start-Sleep -Seconds {secs}'; $psi.UseShellExecute = $false; [Diagnostics.Process]::Start($psi) | Out-Null; Start-Sleep -Seconds {secs}"
                ),
            ]);
            command
        } else {
            let mut command = gwt_core::process::hidden_command("sh");
            command.args(["-c".to_string(), format!("(sleep {secs}) & sleep {secs}")]);
            command
        }
    }

    fn git_clone_repo(src: &Path, dst: &Path) {
        let output = gwt_core::process::hidden_command("git")
            .args(["clone", src.to_str().unwrap(), dst.to_str().unwrap()])
            .output()
            .expect("git clone");
        assert!(
            output.status.success(),
            "git clone failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn git_push_branch(path: &Path, branch: &str) {
        let output =
            gwt_core::process::run_git_logged(&["push", "-u", "origin", branch], Some(path))
                .expect("git push -u origin");
        assert!(
            output.status.success(),
            "git push -u origin failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn git_commit_allow_empty(path: &Path, message: &str) {
        let output = gwt_core::process::run_git_logged(
            &["commit", "--allow-empty", "-m", message],
            Some(path),
        )
        .expect("git commit");
        assert!(
            output.status.success(),
            "git commit failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn git_commit_file(path: &Path, relative_path: &str, content: &str, message: &str) -> String {
        std::fs::write(path.join(relative_path), content).expect("write committed file");
        let add = gwt_core::process::run_git_logged(&["add", relative_path], Some(path))
            .expect("git add");
        assert!(
            add.status.success(),
            "git add failed: {}",
            String::from_utf8_lossy(&add.stderr)
        );
        let commit = gwt_core::process::run_git_logged(&["commit", "-m", message], Some(path))
            .expect("git commit");
        assert!(
            commit.status.success(),
            "git commit failed: {}",
            String::from_utf8_lossy(&commit.stderr)
        );
        git_head(path)
    }

    fn git_head(path: &Path) -> String {
        let output = gwt_core::process::run_git_logged(&["rev-parse", "HEAD"], Some(path))
            .expect("git rev-parse HEAD");
        assert!(
            output.status.success(),
            "git rev-parse HEAD failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    fn git_local_heads_snapshot(path: &Path) -> String {
        let output = gwt_core::process::run_git_logged(
            &[
                "for-each-ref",
                "--sort=refname",
                "--format=%(refname) %(objectname)",
                "refs/heads/",
            ],
            Some(path),
        )
        .expect("git for-each-ref refs/heads");
        assert!(
            output.status.success(),
            "git for-each-ref refs/heads failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    fn git_index_tree(path: &Path) -> String {
        let output =
            gwt_core::process::run_git_logged(&["write-tree"], Some(path)).expect("git write-tree");
        assert!(
            output.status.success(),
            "git write-tree failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    fn assert_git_worktree_clean(path: &Path) {
        let cached = gwt_core::process::run_git_logged(
            &["diff", "--cached", "--quiet", "--exit-code"],
            Some(path),
        )
        .expect("git diff --cached");
        assert!(
            cached.status.success(),
            "repointed index differs from HEAD: {}",
            String::from_utf8_lossy(&cached.stderr)
        );

        let worktree =
            gwt_core::process::run_git_logged(&["diff", "--quiet", "--exit-code"], Some(path))
                .expect("git diff");
        assert!(
            worktree.status.success(),
            "repointed working tree differs from the index: {}",
            String::from_utf8_lossy(&worktree.stderr)
        );

        let status = gwt_core::process::run_git_logged(
            &["status", "--porcelain=v1", "--untracked-files=all"],
            Some(path),
        )
        .expect("git status --porcelain");
        assert!(status.status.success(), "git status --porcelain failed");
        assert!(
            status.stdout.is_empty(),
            "repointed worktree is not clean: {}",
            String::from_utf8_lossy(&status.stdout)
        );
    }

    fn git_checkout_new_branch(path: &Path, branch: &str) {
        let output = gwt_core::process::run_git_logged(&["checkout", "-b", branch], Some(path))
            .expect("git checkout -b");
        assert!(
            output.status.success(),
            "git checkout -b failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn parse_porcelain_single_entry() {
        let output = "worktree /home/user/repo\nbranch refs/heads/main\nHEAD abc1234\n\n";
        let entries = parse_porcelain_output(output);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, PathBuf::from("/home/user/repo"));
        assert_eq!(entries[0].branch.as_deref(), Some("main"));
        assert!(!entries[0].locked);
        assert!(!entries[0].prunable);
    }

    #[test]
    fn parse_porcelain_strips_windows_verbatim_prefixes() {
        let output = "\
worktree \\\\?\\E:\\gwt\\work\\20260525-0919
branch refs/heads/work/20260525-0919

worktree \\\\?\\UNC\\server\\share\\work
branch refs/heads/work/unc
";
        let entries = parse_porcelain_output(output);

        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].path, PathBuf::from(r"E:\gwt\work\20260525-0919"));
        assert_eq!(entries[0].branch.as_deref(), Some("work/20260525-0919"));
        assert_eq!(entries[1].path, PathBuf::from(r"\\server\share\work"));
        assert_eq!(entries[1].branch.as_deref(), Some("work/unc"));
    }

    #[test]
    fn parse_porcelain_multiple_entries() {
        let output = "\
worktree /repo
branch refs/heads/main

worktree /repo/wt-1
branch refs/heads/feature
locked

worktree /repo/wt-2
branch refs/heads/fix
prunable
";
        let entries = parse_porcelain_output(output);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].branch.as_deref(), Some("main"));
        assert!(!entries[0].locked);
        assert_eq!(entries[1].branch.as_deref(), Some("feature"));
        assert!(entries[1].locked);
        assert_eq!(entries[2].branch.as_deref(), Some("fix"));
        assert!(entries[2].prunable);
    }

    #[test]
    fn parse_porcelain_reasoned_annotations() {
        let output = "\
worktree /repo
branch refs/heads/main
locked because maintenance is running

worktree /repo/wt-1
branch refs/heads/feature
prunable gitdir file points to non-existent location
";
        let entries = parse_porcelain_output(output);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].branch.as_deref(), Some("main"));
        assert!(entries[0].locked);
        assert!(!entries[0].prunable);
        assert_eq!(entries[1].branch.as_deref(), Some("feature"));
        assert!(!entries[1].locked);
        assert!(entries[1].prunable);
    }

    #[test]
    fn parse_porcelain_empty() {
        let entries = parse_porcelain_output("");
        assert!(entries.is_empty());
    }

    #[test]
    fn parse_porcelain_detached_head() {
        let output = "worktree /repo\nHEAD abc1234\ndetached\n\n";
        let entries = parse_porcelain_output(output);
        assert_eq!(entries.len(), 1);
        assert!(entries[0].branch.is_none());
    }

    #[test]
    fn sibling_worktree_path_preserves_branch_hierarchy() {
        let repo_path = Path::new("/tmp/my-repo");
        let worktree = sibling_worktree_path(repo_path, "feature/banner");
        assert_eq!(worktree, PathBuf::from("/tmp/feature/banner"));
    }

    #[test]
    fn main_worktree_root_returns_primary_repo_for_linked_worktree() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_path = tmp.path().join("gwt");
        std::fs::create_dir_all(&repo_path).unwrap();
        init_git_repo(&repo_path);
        git_commit_allow_empty(&repo_path, "initial commit");

        let linked_worktree = tmp.path().join("develop");
        let output = gwt_core::process::run_git_logged(
            &[
                "worktree",
                "add",
                "-b",
                "develop",
                linked_worktree.to_str().unwrap(),
            ],
            Some(&repo_path),
        )
        .expect("git worktree add -b");
        assert!(
            output.status.success(),
            "git worktree add -b failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let before = gwt_core::process::thread_git_spawn_count();
        assert_eq!(
            comparable_path(&main_worktree_root(&linked_worktree).unwrap()),
            comparable_path(&std::fs::canonicalize(&repo_path).unwrap())
        );
        assert_eq!(
            gwt_core::process::thread_git_spawn_count(),
            before,
            "linked-worktree root resolution must not spawn Git (Issue #4803)"
        );
    }

    #[test]
    fn main_worktree_root_uses_bare_common_dir_for_linked_workspace_layout() {
        let tmp = tempfile::tempdir().unwrap();
        let bare_repo_path = tmp.path().join("gwt.git");
        init_bare_git_repo(&bare_repo_path);

        let bootstrap_path = tmp.path().join("bootstrap");
        git_clone_repo(&bare_repo_path, &bootstrap_path);
        let email = gwt_core::process::run_git_logged(
            &["config", "user.email", "test@example.com"],
            Some(&bootstrap_path),
        )
        .expect("git config user.email");
        assert!(email.status.success(), "git config user.email failed");
        let name = gwt_core::process::run_git_logged(
            &["config", "user.name", "Test User"],
            Some(&bootstrap_path),
        )
        .expect("git config user.name");
        assert!(name.status.success(), "git config user.name failed");
        git_checkout_new_branch(&bootstrap_path, "develop");
        git_commit_allow_empty(&bootstrap_path, "initial commit");
        git_push_branch(&bootstrap_path, "develop");

        let linked_worktree = tmp.path().join("develop");
        let output = gwt_core::process::run_git_logged(
            &[
                "worktree",
                "add",
                linked_worktree.to_str().unwrap(),
                "develop",
            ],
            Some(&bare_repo_path),
        )
        .expect("git worktree add");
        assert!(
            output.status.success(),
            "git worktree add failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let layout_root = main_worktree_root(&linked_worktree).unwrap();
        assert_eq!(
            comparable_path(&layout_root),
            comparable_path(&std::fs::canonicalize(&bare_repo_path).unwrap())
        );
        let expected_parent = std::fs::canonicalize(tmp.path()).unwrap();
        assert_eq!(
            comparable_path(&sibling_worktree_path(&layout_root, "feature/banner")),
            comparable_path(&expected_parent.join("feature").join("banner"))
        );
    }

    #[test]
    fn main_worktree_root_accepts_workspace_home_with_child_bare_repo() {
        let tmp = tempfile::tempdir().unwrap();
        let bare_repo_path = tmp.path().join("gwt.git");
        init_bare_git_repo(&bare_repo_path);

        let layout_root = main_worktree_root(tmp.path()).unwrap();

        assert_eq!(
            comparable_path(&layout_root),
            comparable_path(&std::fs::canonicalize(&bare_repo_path).unwrap())
        );
    }

    /// Issue #3629 AC-1/AC-2: the workspace-home layout has no `.git` anywhere
    /// up its ancestry, so asking git first is a guaranteed exit-128 spawn.
    /// The layout must resolve by filesystem inspection alone.
    #[test]
    fn main_worktree_root_resolves_workspace_home_without_git_spawn() {
        let tmp = tempfile::tempdir().unwrap();
        let bare_repo_path = tmp.path().join("gwt.git");
        init_bare_git_repo(&bare_repo_path);

        let before = gwt_core::process::thread_git_spawn_count();
        let layout_root = main_worktree_root(tmp.path()).unwrap();

        assert_eq!(
            comparable_path(&layout_root),
            comparable_path(&std::fs::canonicalize(&bare_repo_path).unwrap())
        );
        assert_eq!(
            gwt_core::process::thread_git_spawn_count(),
            before,
            "workspace-home resolution must not spawn git (Issue #3629)"
        );
    }

    #[test]
    fn effective_repo_root_uses_the_workspace_bare_repo_despite_an_ancestor_gitfile() {
        let tmp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(tmp.path());
        let workspace = tmp.path().join("project");
        let bare = workspace.join("project.git");
        std::fs::write(tmp.path().join(".git"), "not a gitdir file").unwrap();
        init_bare_git_repo(&bare);

        let before = gwt_core::process::thread_git_spawn_count();
        let resolved = effective_repo_root(&workspace);
        assert_eq!(gwt_core::process::thread_git_spawn_count(), before);
        assert_eq!(
            comparable_path(&resolved),
            comparable_path(&std::fs::canonicalize(&bare).unwrap())
        );
        assert!(crate::refs::list_origin_refs_with_commit(&workspace)
            .unwrap()
            .is_empty());

        let marker = workspace.join(".git");
        std::fs::create_dir(&marker).unwrap();
        assert_eq!(effective_repo_root(&workspace), workspace);
        std::fs::remove_dir(marker).unwrap();
        // A second repository must not cause an arbitrary child selection.
        init_bare_git_repo(&workspace.join("second.git"));
        assert_eq!(effective_repo_root(&workspace), workspace);
    }

    #[test]
    fn create_from_base_creates_new_branch_worktree() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_path = tmp.path().join("repo");
        std::fs::create_dir_all(&repo_path).unwrap();
        init_git_repo(&repo_path);
        git_commit_allow_empty(&repo_path, "initial commit");
        git_checkout_new_branch(&repo_path, "develop");

        let manager = WorktreeManager::new(&repo_path);
        let worktree_path = sibling_worktree_path(&repo_path, "feature/materialized");

        manager
            .create_from_base("develop", "feature/materialized", &worktree_path)
            .unwrap();

        assert!(worktree_path.exists());
        let branch_output =
            gwt_core::process::run_git_logged(&["branch", "--show-current"], Some(&worktree_path))
                .expect("git branch --show-current");
        assert!(branch_output.status.success());
        assert_eq!(
            String::from_utf8_lossy(&branch_output.stdout).trim(),
            "feature/materialized"
        );
    }

    #[test]
    fn create_detached_makes_branchless_worktree_without_new_branch() {
        // SPEC-3214 T-001: an intake worktree checks out a base ref at a
        // detached HEAD — no new branch is created (so `git branch` is
        // unchanged) and `list()` reports the entry with `branch: None`.
        let tmp = tempfile::tempdir().unwrap();
        let repo_path = tmp.path().join("repo");
        std::fs::create_dir_all(&repo_path).unwrap();
        init_git_repo(&repo_path);
        git_commit_allow_empty(&repo_path, "initial commit");
        git_checkout_new_branch(&repo_path, "develop");

        let manager = WorktreeManager::new(&repo_path);
        let branches_before = gwt_core::process::run_git_logged(
            &["branch", "--format=%(refname:short)"],
            Some(&repo_path),
        )
        .expect("git branch");
        let before = String::from_utf8_lossy(&branches_before.stdout).to_string();

        let worktree_path = tmp.path().join(".intake-abc123");
        manager.create_detached("develop", &worktree_path).unwrap();

        assert!(worktree_path.exists(), "intake worktree materialized");
        // HEAD is detached: `git branch --show-current` prints nothing.
        let current =
            gwt_core::process::run_git_logged(&["branch", "--show-current"], Some(&worktree_path))
                .expect("git branch --show-current");
        assert!(
            String::from_utf8_lossy(&current.stdout).trim().is_empty(),
            "detached worktree has no current branch"
        );
        // No new branch ref was created in the repo.
        let branches_after = gwt_core::process::run_git_logged(
            &["branch", "--format=%(refname:short)"],
            Some(&repo_path),
        )
        .expect("git branch");
        assert_eq!(
            String::from_utf8_lossy(&branches_after.stdout),
            before,
            "no new branch is created by an intake worktree"
        );
        // list() reports the entry as branchless.
        let listed = manager.list().expect("worktree list");
        let entry = listed
            .iter()
            .find(|w| w.path.ends_with(".intake-abc123"))
            .expect("intake worktree present in list");
        assert!(entry.branch.is_none(), "intake worktree is branchless");
    }

    #[test]
    fn repoint_detached_updates_head_and_content_to_the_target_commit() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_path = tmp.path().join("repo");
        std::fs::create_dir_all(&repo_path).unwrap();
        init_git_repo(&repo_path);
        let old_head = git_commit_file(&repo_path, "state.txt", "old", "old state");

        let manager = WorktreeManager::new(&repo_path);
        let worktree_path = tmp.path().join("pm-worktree");
        manager.create_detached(&old_head, &worktree_path).unwrap();
        let target_head = git_commit_file(&repo_path, "state.txt", "new", "new state");
        let local_heads_before = git_local_heads_snapshot(&repo_path);

        manager
            .repoint_detached(&worktree_path, &target_head)
            .unwrap();

        assert_eq!(git_head(&worktree_path), target_head);
        assert_eq!(git_local_heads_snapshot(&repo_path), local_heads_before);
        assert_eq!(
            std::fs::read_to_string(worktree_path.join("state.txt")).unwrap(),
            "new"
        );
        let branch =
            gwt_core::process::run_git_logged(&["branch", "--show-current"], Some(&worktree_path))
                .expect("git branch --show-current");
        assert!(branch.status.success());
        assert!(
            String::from_utf8_lossy(&branch.stdout).trim().is_empty(),
            "repointed worktree must remain detached"
        );
        assert_git_worktree_clean(&worktree_path);
    }

    #[test]
    fn repoint_detached_rejects_a_branch_worktree_without_moving_its_ref() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_path = tmp.path().join("repo");
        std::fs::create_dir_all(&repo_path).unwrap();
        init_git_repo(&repo_path);
        git_commit_file(&repo_path, "state.txt", "old", "old state");
        git_checkout_new_branch(&repo_path, "develop");

        let manager = WorktreeManager::new(&repo_path);
        let worktree_path = tmp.path().join("branch-worktree");
        manager
            .create_from_base("develop", "feature/repoint-guard", &worktree_path)
            .unwrap();
        let old_branch_head = git_head(&worktree_path);
        let target_head = git_commit_file(&repo_path, "state.txt", "new", "new state");
        let old_index_tree = git_index_tree(&worktree_path);

        manager
            .repoint_detached(&worktree_path, &target_head)
            .expect_err("a branch worktree must not be repointed");

        assert_eq!(git_head(&worktree_path), old_branch_head);
        let branch_ref = gwt_core::process::run_git_logged(
            &["rev-parse", "refs/heads/feature/repoint-guard"],
            Some(&repo_path),
        )
        .expect("git rev-parse branch ref");
        assert!(branch_ref.status.success());
        assert_eq!(
            String::from_utf8_lossy(&branch_ref.stdout).trim(),
            old_branch_head
        );
        assert_eq!(
            std::fs::read_to_string(worktree_path.join("state.txt")).unwrap(),
            "old"
        );
        assert_eq!(git_index_tree(&worktree_path), old_index_tree);
    }

    #[test]
    fn repoint_detached_rejects_an_invalid_target_without_changing_the_worktree() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_path = tmp.path().join("repo");
        std::fs::create_dir_all(&repo_path).unwrap();
        init_git_repo(&repo_path);
        let old_head = git_commit_file(&repo_path, "state.txt", "old", "old state");

        let manager = WorktreeManager::new(&repo_path);
        let worktree_path = tmp.path().join("pm-worktree");
        manager.create_detached(&old_head, &worktree_path).unwrap();
        let old_index_tree = git_index_tree(&worktree_path);

        manager
            .repoint_detached(&worktree_path, "refs/heads/does-not-exist")
            .expect_err("an invalid target must be rejected");

        assert_eq!(git_head(&worktree_path), old_head);
        assert_eq!(
            std::fs::read_to_string(worktree_path.join("state.txt")).unwrap(),
            "old"
        );
        assert_eq!(git_index_tree(&worktree_path), old_index_tree);
    }

    #[test]
    fn repoint_detached_rejects_an_option_like_target_without_changing_any_state() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_path = tmp.path().join("repo");
        std::fs::create_dir_all(&repo_path).unwrap();
        init_git_repo(&repo_path);
        let old_head = git_commit_file(&repo_path, "state.txt", "old", "old state");

        let manager = WorktreeManager::new(&repo_path);
        let worktree_path = tmp.path().join("pm-worktree");
        manager.create_detached(&old_head, &worktree_path).unwrap();
        let old_index_tree = git_index_tree(&worktree_path);
        let local_heads_before = git_local_heads_snapshot(&repo_path);

        manager
            .repoint_detached(&worktree_path, "--help")
            .expect_err("an option-like target must be rejected");

        assert_eq!(git_head(&worktree_path), old_head);
        assert_eq!(git_index_tree(&worktree_path), old_index_tree);
        assert_eq!(
            std::fs::read_to_string(worktree_path.join("state.txt")).unwrap(),
            "old"
        );
        assert_eq!(git_local_heads_snapshot(&repo_path), local_heads_before);
    }

    #[test]
    fn repoint_detached_rejects_tracked_and_index_changes_without_mutating_them() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_path = tmp.path().join("repo");
        std::fs::create_dir_all(&repo_path).unwrap();
        init_git_repo(&repo_path);
        let old_head = git_commit_file(&repo_path, "state.txt", "commit A", "commit A");

        let manager = WorktreeManager::new(&repo_path);
        let worktree_path = tmp.path().join("pm-worktree");
        manager.create_detached(&old_head, &worktree_path).unwrap();
        let target_head = git_commit_file(&repo_path, "state.txt", "commit B", "commit B");

        std::fs::write(worktree_path.join("state.txt"), "staged local bytes")
            .expect("write staged tracked change");
        let add = gwt_core::process::run_git_logged(&["add", "state.txt"], Some(&worktree_path))
            .expect("stage tracked change");
        assert!(add.status.success(), "git add failed");
        let index_before = git_index_tree(&worktree_path);
        std::fs::write(worktree_path.join("state.txt"), "unstaged local bytes")
            .expect("write unstaged tracked change");
        let bytes_before =
            std::fs::read(worktree_path.join("state.txt")).expect("read local bytes");

        let result = manager.repoint_detached(&worktree_path, &target_head);

        assert_eq!(
            (
                result.is_err(),
                git_head(&worktree_path),
                git_index_tree(&worktree_path),
                std::fs::read(worktree_path.join("state.txt")).expect("read retained local bytes"),
            ),
            (true, old_head, index_before, bytes_before),
            "tracked/index local work must be rejected without mutating HEAD, index, or bytes"
        );
    }

    #[test]
    fn repoint_detached_rejects_detached_only_commits_without_losing_them() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_path = tmp.path().join("repo");
        std::fs::create_dir_all(&repo_path).unwrap();
        init_git_repo(&repo_path);
        let old_head = git_commit_file(&repo_path, "state.txt", "commit A", "commit A");

        let manager = WorktreeManager::new(&repo_path);
        let worktree_path = tmp.path().join("pm-worktree");
        manager.create_detached(&old_head, &worktree_path).unwrap();
        let detached_commit = git_commit_file(
            &worktree_path,
            "state.txt",
            "detached-only bytes",
            "detached-only commit",
        );
        let detached_bytes =
            std::fs::read(worktree_path.join("state.txt")).expect("read detached commit bytes");
        let target_head = git_commit_file(&repo_path, "state.txt", "commit B", "commit B");

        let result = manager.repoint_detached(&worktree_path, &target_head);

        assert_eq!(
            (
                result.is_err(),
                git_head(&worktree_path),
                std::fs::read(worktree_path.join("state.txt"))
                    .expect("read retained detached commit bytes"),
            ),
            (true, detached_commit, detached_bytes),
            "a detached-only commit must remain checked out with its bytes intact"
        );
    }

    #[test]
    fn repoint_detached_preserves_ignored_build_output_while_advancing_to_target() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_path = tmp.path().join("repo");
        std::fs::create_dir_all(&repo_path).unwrap();
        init_git_repo(&repo_path);
        git_commit_file(&repo_path, ".gitignore", "target/\n", "ignore build output");
        let old_head = git_commit_file(&repo_path, "state.txt", "commit A", "commit A");

        let manager = WorktreeManager::new(&repo_path);
        let worktree_path = tmp.path().join("pm-worktree");
        manager.create_detached(&old_head, &worktree_path).unwrap();
        let output_path = worktree_path.join("target/debug/gwtd");
        std::fs::create_dir_all(output_path.parent().expect("build output parent"))
            .expect("create build output directory");
        let output_bytes = b"ignored local gwtd output";
        std::fs::write(&output_path, output_bytes).expect("write ignored build output");
        let target_head = git_commit_file(&repo_path, "state.txt", "commit B", "commit B");

        manager
            .repoint_detached(&worktree_path, &target_head)
            .expect("ignored non-conflicting build output must not block repoint");

        assert_eq!(git_head(&worktree_path), target_head);
        assert_eq!(
            std::fs::read(&output_path).expect("read preserved build output"),
            output_bytes,
            "ignored target/debug/gwtd must survive a successful repoint"
        );
    }

    #[test]
    fn repoint_detached_rejects_untracked_files_that_conflict_with_target_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_path = tmp.path().join("repo");
        std::fs::create_dir_all(&repo_path).unwrap();
        init_git_repo(&repo_path);
        let old_head = git_commit_file(&repo_path, "state.txt", "commit A", "commit A");

        let manager = WorktreeManager::new(&repo_path);
        let worktree_path = tmp.path().join("pm-worktree");
        manager.create_detached(&old_head, &worktree_path).unwrap();
        let target_head = git_commit_file(
            &repo_path,
            "collision.txt",
            "tracked bytes from commit B",
            "commit B adds collision",
        );
        let local_bytes = b"untracked local bytes";
        std::fs::write(worktree_path.join("collision.txt"), local_bytes)
            .expect("write conflicting untracked file");

        let result = manager.repoint_detached(&worktree_path, &target_head);

        assert_eq!(
            (
                result.is_err(),
                git_head(&worktree_path),
                std::fs::read(worktree_path.join("collision.txt"))
                    .expect("read retained untracked bytes"),
            ),
            (true, old_head, local_bytes.to_vec()),
            "a target-path collision must be rejected without replacing untracked user bytes"
        );
    }

    #[test]
    fn repoint_detached_rejects_ignored_files_that_conflict_with_target_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_path = tmp.path().join("repo");
        std::fs::create_dir_all(&repo_path).unwrap();
        init_git_repo(&repo_path);
        git_commit_file(
            &repo_path,
            ".gitignore",
            "collision.txt\n",
            "ignore generated collision",
        );
        let old_head = git_commit_file(&repo_path, "state.txt", "commit A", "commit A");

        let manager = WorktreeManager::new(&repo_path);
        let worktree_path = tmp.path().join("pm-worktree");
        manager.create_detached(&old_head, &worktree_path).unwrap();

        std::fs::write(
            repo_path.join("collision.txt"),
            "tracked bytes from commit B",
        )
        .expect("write target collision");
        let add = gwt_core::process::run_git_logged(
            &["add", "--force", "--", "collision.txt"],
            Some(&repo_path),
        )
        .expect("force-add target collision");
        assert!(add.status.success(), "git add --force failed");
        git_commit_allow_empty(&repo_path, "commit B adds ignored collision");
        let target_head = git_head(&repo_path);

        let local_bytes = b"ignored local bytes";
        std::fs::write(worktree_path.join("collision.txt"), local_bytes)
            .expect("write conflicting ignored file");

        let result = manager.repoint_detached(&worktree_path, &target_head);

        assert_eq!(
            (
                result.is_err(),
                git_head(&worktree_path),
                std::fs::read(worktree_path.join("collision.txt"))
                    .expect("read retained ignored bytes"),
            ),
            (true, old_head, local_bytes.to_vec()),
            "an ignored target-path collision must be rejected without replacing local bytes"
        );
    }

    #[test]
    fn ephemeral_worktree_ignores_only_gwt_generated_footprint() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_path = tmp.path().join("repo");
        std::fs::create_dir_all(&repo_path).unwrap();
        init_git_repo(&repo_path);
        std::fs::write(repo_path.join(".gitignore"), ".gwt/\n").unwrap();
        gwt_core::process::run_git_logged(&["add", ".gitignore"], Some(&repo_path)).unwrap();
        std::fs::create_dir_all(repo_path.join(".gwt/work")).unwrap();
        std::fs::write(
            repo_path.join(".gwt/work/events.jsonl"),
            "{\"id\":\"base\"}\n",
        )
        .unwrap();
        gwt_core::process::run_git_logged(
            &["add", "-f", ".gwt/work/events.jsonl"],
            Some(&repo_path),
        )
        .unwrap();
        git_commit_allow_empty(&repo_path, "seed with gwt exclude");
        git_checkout_new_branch(&repo_path, "develop");

        let manager = WorktreeManager::new(&repo_path);
        let generated = tmp.path().join(".intake-gwt-generated");
        manager.create_detached("develop", &generated).unwrap();
        for (relative, body) in [
            (".gwt/session-kind.json", "{}"),
            (".gwt/skill-state/intake-outcome.json", "{}"),
            (".gwt/work/state.json", "{}"),
            (".gwt/drop-files/payload.txt", "generated"),
        ] {
            let path = generated.join(relative);
            std::fs::create_dir_all(path.parent().expect("generated parent")).unwrap();
            std::fs::write(path, body).unwrap();
        }

        assert!(
            !manager
                .ephemeral_worktree_has_local_work(&generated)
                .unwrap(),
            "an ignored .gwt-only managed footprint is disposable"
        );
        manager.remove_force(&generated).unwrap();
        assert!(
            !generated.exists(),
            "the startup reaper can remove an intake containing only ignored .gwt output"
        );

        let ignored_shard = tmp.path().join(".intake-gwt-ignored-shard");
        manager.create_detached("develop", &ignored_shard).unwrap();
        let shard = ignored_shard
            .join(".gwt/work/events")
            .join("aa")
            .join(format!("{}.jsonl", "a".repeat(64)));
        std::fs::create_dir_all(shard.parent().expect("shard parent")).unwrap();
        std::fs::write(&shard, "{\"id\":\"durable-shard\"}\n").unwrap();
        assert!(
            manager
                .ephemeral_worktree_has_local_work(&ignored_shard)
                .unwrap(),
            "a canonical Work event shard remains durable even under a stale broad ignore"
        );

        let tracked = tmp.path().join(".intake-gwt-tracked");
        manager.create_detached("develop", &tracked).unwrap();
        std::fs::write(
            tracked.join(".gwt/work/events.jsonl"),
            "{\"id\":\"durable-change\"}\n",
        )
        .unwrap();
        assert!(
            manager.ephemeral_worktree_has_local_work(&tracked).unwrap(),
            "a tracked .gwt Work event change is durable local work"
        );
    }

    #[test]
    fn cleanup_keeps_canonical_work_event_shards_but_discards_writer_temp_residue() {
        let bucketed_shard = format!(".gwt/work/events/aa/{}.jsonl", "a".repeat(64));
        let flat_compat_shard = format!(".gwt/work/events/{}.jsonl", "b".repeat(64));
        let bucketed_writer_temp = format!(
            ".gwt/work/events/cc/.{}.jsonl.create-123-test",
            "c".repeat(64)
        );
        let flat_writer_temp =
            format!(".gwt/work/events/.{}.jsonl.create-123-test", "d".repeat(64));

        for durable in [&bucketed_shard, &flat_compat_shard] {
            assert!(
                !is_disposable_worktree_entry("!!", durable),
                "canonical bucketed and compatible flat shards remain durable even under a stale broad ignore: {durable}"
            );
        }
        for disposable in [&bucketed_writer_temp, &flat_writer_temp] {
            assert!(
                is_disposable_worktree_entry("!!", disposable),
                "an uncommitted writer temp file is disposable residue: {disposable}"
            );
        }
        for non_canonical in [
            ".gwt/work/events/not-a-hash.jsonl".to_string(),
            format!(".gwt/work/events/{}.jsonl", "A".repeat(64)),
            format!(".gwt/work/events/ff/{}.jsonl", "e".repeat(64)),
            format!(".gwt/work/events/nested/{}.jsonl", "f".repeat(64)),
        ] {
            assert!(
                is_disposable_worktree_entry("!!", &non_canonical),
                "only exact lowercase sha256 shard names are durable: {non_canonical}"
            );
        }
        assert!(is_disposable_worktree_entry("!!", ".gwt/state.json"));
    }

    #[test]
    fn ephemeral_worktree_has_local_work_guards_ignored_files_and_detached_commits() {
        // SPEC-3214 (adversarial review): the teardown safety probe must keep a
        // worktree that holds ANYTHING the user could lose — not just tracked
        // working-tree changes. Specifically: gitignored files the agent wrote
        // (e.g. tasks/todo.md, which AGENTS.md mandates) and commits made on the
        // detached HEAD. Only gwt-materialized managed assets (.claude/.codex)
        // are treated as disposable.
        let tmp = tempfile::tempdir().unwrap();
        let repo_path = tmp.path().join("repo");
        std::fs::create_dir_all(&repo_path).unwrap();
        init_git_repo(&repo_path);
        // Mirror gwt's managed-asset exclude patterns (git_exclude.rs).
        std::fs::write(
            repo_path.join(".gitignore"),
            "tasks/\n.env\n.claude/skills/gwt-*\n.claude/commands/gwt-*\n.claude/settings.local.json\n.codex/skills/gwt-*\n",
        )
        .unwrap();
        gwt_core::process::run_git_logged(&["add", "-A"], Some(&repo_path)).unwrap();
        git_commit_allow_empty(&repo_path, "seed with gitignore");
        git_checkout_new_branch(&repo_path, "develop");

        let manager = WorktreeManager::new(&repo_path);

        // 1. Fresh detached intake worktree: nothing to lose → discardable.
        let fresh = tmp.path().join(".intake-fresh");
        manager.create_detached("develop", &fresh).unwrap();
        assert!(
            !manager.ephemeral_worktree_has_local_work(&fresh).unwrap(),
            "a pristine intake worktree has no local work"
        );

        // 2. Only gwt-materialized PURE managed skill/command dirs present →
        //    still discardable (these hold no user content).
        std::fs::create_dir_all(fresh.join(".claude/skills/gwt-coordination")).unwrap();
        std::fs::write(
            fresh.join(".claude/skills/gwt-coordination/SKILL.md"),
            "managed",
        )
        .unwrap();
        std::fs::create_dir_all(fresh.join(".claude/commands")).unwrap();
        std::fs::write(fresh.join(".claude/commands/gwt-x.md"), "managed").unwrap();
        std::fs::create_dir_all(fresh.join(".codex/skills/gwt-coordination")).unwrap();
        std::fs::write(
            fresh.join(".codex/skills/gwt-coordination/SKILL.md"),
            "managed",
        )
        .unwrap();
        assert!(
            !manager.ephemeral_worktree_has_local_work(&fresh).unwrap(),
            "gwt-materialized pure managed skill/command dirs are not user work"
        );

        // 2a. `.claude/settings.local.json` is a MERGED file (gwt preserves user
        // hooks and unrelated settings), so it must be kept — a user edit there
        // must never be destroyed (codex #3236 P1).
        let merged_settings = tmp.path().join(".intake-settings");
        manager
            .create_detached("develop", &merged_settings)
            .unwrap();
        std::fs::create_dir_all(merged_settings.join(".claude")).unwrap();
        std::fs::write(merged_settings.join(".claude/settings.local.json"), "{}").unwrap();
        assert!(
            manager
                .ephemeral_worktree_has_local_work(&merged_settings)
                .unwrap(),
            ".claude/settings.local.json is a merged file that may hold user hooks; keep it"
        );

        // 2b. USER content under .claude/.codex (codex #3235 P1) → keep.
        let user_claude = tmp.path().join(".intake-userclaude");
        manager.create_detached("develop", &user_claude).unwrap();
        std::fs::create_dir_all(user_claude.join(".claude/skills/my-custom")).unwrap();
        std::fs::write(
            user_claude.join(".claude/skills/my-custom/SKILL.md"),
            "the user's own skill",
        )
        .unwrap();
        assert!(
            manager
                .ephemeral_worktree_has_local_work(&user_claude)
                .unwrap(),
            "a user-authored skill under .claude is local work, not a gwt-managed asset"
        );
        let user_settings = tmp.path().join(".intake-usersettings");
        manager.create_detached("develop", &user_settings).unwrap();
        std::fs::create_dir_all(user_settings.join(".claude")).unwrap();
        std::fs::write(
            user_settings.join(".claude/settings.json"),
            "{\"edited\":true}",
        )
        .unwrap();
        assert!(
            manager
                .ephemeral_worktree_has_local_work(&user_settings)
                .unwrap(),
            "a user .claude/settings.json edit must not be treated as disposable"
        );

        // 3. A gitignored agent-authored file (tasks/todo.md) → keep.
        let ignored = tmp.path().join(".intake-ignored");
        manager.create_detached("develop", &ignored).unwrap();
        std::fs::create_dir_all(ignored.join("tasks")).unwrap();
        std::fs::write(ignored.join("tasks/todo.md"), "the agent's working log").unwrap();
        assert!(
            manager.ephemeral_worktree_has_local_work(&ignored).unwrap(),
            "a gitignored agent working log is local work that must not be destroyed"
        );

        // 4. A commit on the detached HEAD → keep (dangling-commit data loss).
        let committed = tmp.path().join(".intake-committed");
        manager.create_detached("develop", &committed).unwrap();
        std::fs::write(committed.join("finding.txt"), "investigation result").unwrap();
        gwt_core::process::run_git_logged(&["add", "-A"], Some(&committed)).unwrap();
        gwt_core::process::run_git_logged(&["commit", "-m", "save"], Some(&committed)).unwrap();
        assert!(
            manager
                .ephemeral_worktree_has_local_work(&committed)
                .unwrap(),
            "a commit on the detached intake HEAD must not become a dangling loss"
        );
    }

    #[test]
    fn is_worktree_dirty_reports_uncommitted_changes() {
        // SPEC-3214 T-005: session-end cleanup keeps a dirty intake worktree
        // and removes a clean one, so it needs an accurate dirty probe.
        let tmp = tempfile::tempdir().unwrap();
        let repo_path = tmp.path().join("repo");
        std::fs::create_dir_all(&repo_path).unwrap();
        init_git_repo(&repo_path);
        git_commit_allow_empty(&repo_path, "initial commit");
        git_checkout_new_branch(&repo_path, "develop");

        let manager = WorktreeManager::new(&repo_path);
        let worktree_path = tmp.path().join(".intake-dirty");
        manager.create_detached("develop", &worktree_path).unwrap();

        assert!(
            !manager.is_worktree_dirty(&worktree_path).unwrap(),
            "a freshly created intake worktree is clean"
        );
        std::fs::write(worktree_path.join("scratch.txt"), "wip").unwrap();
        assert!(
            manager.is_worktree_dirty(&worktree_path).unwrap(),
            "an untracked file makes the worktree dirty"
        );
    }

    #[test]
    fn remove_force_deletes_worktree_with_uncommitted_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_path = tmp.path().join("repo");
        std::fs::create_dir_all(&repo_path).unwrap();
        init_git_repo(&repo_path);
        git_commit_allow_empty(&repo_path, "initial commit");

        let manager = WorktreeManager::new(&repo_path);
        let worktree_path = sibling_worktree_path(&repo_path, "feature/dirty");
        manager
            .create_from_base("main", "feature/dirty", &worktree_path)
            .or_else(|_| {
                // Default branch may be `master` on older git installations.
                manager.create_from_base("master", "feature/dirty", &worktree_path)
            })
            .unwrap();

        // Dirty the worktree (uncommitted + untracked).
        std::fs::write(worktree_path.join("dirty.txt"), "dirty\n").unwrap();
        std::fs::write(worktree_path.join("staged.txt"), "staged\n").unwrap();
        gwt_core::process::run_git_logged(&["add", "staged.txt"], Some(&worktree_path)).unwrap();

        // Plain remove() refuses; remove_force() succeeds.
        assert!(manager.remove(&worktree_path).is_err());
        manager.remove_force(&worktree_path).unwrap();
        assert!(!worktree_path.exists());
    }

    fn git_stdout(path: &Path, args: &[&str]) -> String {
        let output = gwt_core::process::run_git_logged(args, Some(path)).unwrap();
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    #[test]
    fn cleanup_branch_rescues_uncommitted_work_before_removing_worktree() {
        // Issue #3649: Branch Cleanup force-removes the worktree and deletes
        // the branch, so a dirty worktree must be snapshotted to a rescue ref
        // first (tracked edits, staged files, untracked files, branch commits).
        let tmp = tempfile::tempdir().unwrap();
        let repo_path = tmp.path().join("repo");
        std::fs::create_dir_all(&repo_path).unwrap();
        init_git_repo(&repo_path);
        std::fs::write(repo_path.join("tracked.txt"), "base\n").unwrap();
        gwt_core::process::run_git_logged(&["add", "tracked.txt"], Some(&repo_path)).unwrap();
        git_commit_allow_empty(&repo_path, "initial commit");

        let manager = WorktreeManager::new(&repo_path);
        let worktree_path = sibling_worktree_path(&repo_path, "work/rescue");
        manager
            .create_from_base("main", "work/rescue", &worktree_path)
            .or_else(|_| manager.create_from_base("master", "work/rescue", &worktree_path))
            .unwrap();
        git_commit_allow_empty(&worktree_path, "unpushed branch commit");
        let branch_head = git_stdout(&worktree_path, &["rev-parse", "HEAD"]);

        std::fs::write(worktree_path.join("tracked.txt"), "edited\n").unwrap();
        std::fs::write(worktree_path.join("staged.txt"), "staged\n").unwrap();
        gwt_core::process::run_git_logged(&["add", "staged.txt"], Some(&worktree_path)).unwrap();
        std::fs::write(worktree_path.join("untracked.txt"), "untracked\n").unwrap();

        let rescue_ref = manager
            .cleanup_branch("work/rescue")
            .unwrap()
            .expect("a dirty worktree must produce a rescue ref");

        assert!(!worktree_path.exists());
        assert!(
            rescue_ref.starts_with("refs/gwt/rescue/work/rescue/"),
            "unexpected rescue ref: {rescue_ref}"
        );
        assert_eq!(
            git_stdout(&repo_path, &["rev-parse", &format!("{rescue_ref}^")]),
            branch_head,
            "the rescue commit must keep the deleted branch's commits reachable"
        );
        for (file, content) in [
            ("tracked.txt", "edited"),
            ("staged.txt", "staged"),
            ("untracked.txt", "untracked"),
        ] {
            assert_eq!(
                git_stdout(&repo_path, &["show", &format!("{rescue_ref}:{file}")]),
                content
            );
        }
    }

    #[test]
    fn cleanup_branch_does_not_create_rescue_ref_for_clean_worktree() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_path = tmp.path().join("repo");
        std::fs::create_dir_all(&repo_path).unwrap();
        init_git_repo(&repo_path);
        git_commit_allow_empty(&repo_path, "initial commit");

        let manager = WorktreeManager::new(&repo_path);
        let worktree_path = sibling_worktree_path(&repo_path, "work/clean");
        manager
            .create_from_base("main", "work/clean", &worktree_path)
            .or_else(|_| manager.create_from_base("master", "work/clean", &worktree_path))
            .unwrap();

        assert_eq!(manager.cleanup_branch("work/clean").unwrap(), None);
        assert!(!worktree_path.exists());
        assert_eq!(
            git_stdout(&repo_path, &["for-each-ref", "refs/gwt/rescue/"]),
            ""
        );
    }

    #[test]
    fn cleanup_branch_force_filesystem_mode_removes_locked_worktree() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_path = tmp.path().join("repo");
        std::fs::create_dir_all(&repo_path).unwrap();
        init_git_repo(&repo_path);
        git_commit_allow_empty(&repo_path, "initial commit");

        let manager = WorktreeManager::new(&repo_path);
        let worktree_path = sibling_worktree_path(&repo_path, "work/locked");
        manager
            .create_from_base("main", "work/locked", &worktree_path)
            .or_else(|_| manager.create_from_base("master", "work/locked", &worktree_path))
            .unwrap();

        let lock = gwt_core::process::hidden_command("git")
            .args(["worktree", "lock", worktree_path.to_str().unwrap()])
            .current_dir(&repo_path)
            .output()
            .expect("git worktree lock");
        assert!(
            lock.status.success(),
            "git worktree lock failed: {}",
            String::from_utf8_lossy(&lock.stderr)
        );

        assert!(
            manager.cleanup_branch("work/locked").is_err(),
            "single-force cleanup should not remove a locked worktree"
        );
        manager
            .cleanup_branch_with_force_filesystem_delete("work/locked", true)
            .unwrap();

        assert!(!worktree_path.exists());
        let branches = crate::branch::list_branches(&repo_path).unwrap();
        assert!(!branches
            .iter()
            .any(|b| b.is_local && b.name == "work/locked"));
    }

    #[test]
    fn filesystem_residue_helper_removes_non_empty_worktree_path() {
        let tmp = tempfile::tempdir().unwrap();
        let residue_path = tmp.path().join("work").join("residue");
        std::fs::create_dir_all(residue_path.join("nested")).unwrap();
        std::fs::write(
            residue_path.join("nested").join("leftover.txt"),
            "leftover\n",
        )
        .unwrap();

        remove_worktree_filesystem_residue(&residue_path).unwrap();

        assert!(!residue_path.exists());
    }

    #[test]
    fn force_filesystem_residue_path_validation_rejects_path_outside_expected_worktree() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_path = tmp.path().join("repo");
        let unrelated_path = tmp.path().join("unrelated").join("work").join("residue");
        std::fs::create_dir_all(&repo_path).unwrap();
        std::fs::create_dir_all(&unrelated_path).unwrap();

        let err =
            validate_force_filesystem_residue_path(&repo_path, "work/residue", &unrelated_path)
                .expect_err("force residue cleanup must reject unrelated paths");

        assert!(err
            .to_string()
            .contains("refusing to force-delete worktree residue outside managed workspace"));
        assert!(
            unrelated_path.exists(),
            "validation must not remove unrelated paths"
        );
    }

    #[test]
    fn force_filesystem_residue_path_validation_accepts_expected_worktree() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_path = tmp.path().join("repo");
        let expected_path = sibling_worktree_path(&repo_path, "work/residue");
        std::fs::create_dir_all(&repo_path).unwrap();
        std::fs::create_dir_all(&expected_path).unwrap();

        validate_force_filesystem_residue_path(&repo_path, "work/residue", &expected_path)
            .expect("expected sibling worktree path should be force-deletable");
    }

    #[test]
    fn filesystem_residue_error_matches_git_directory_not_empty_failures() {
        assert!(is_filesystem_residue_error(&GwtError::Git(
            "error: failed to delete '/repo/work/old': Directory not empty".to_string(),
        )));
        assert!(!is_filesystem_residue_error(&GwtError::Git(
            "fatal: invalid reference: work/old".to_string(),
        )));
    }

    #[test]
    fn cleanup_branch_removes_worktree_and_branch() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_path = tmp.path().join("repo");
        std::fs::create_dir_all(&repo_path).unwrap();
        init_git_repo(&repo_path);
        git_commit_allow_empty(&repo_path, "initial commit");

        let manager = WorktreeManager::new(&repo_path);
        let worktree_path = sibling_worktree_path(&repo_path, "feature/cleanup-me");
        manager
            .create_from_base("main", "feature/cleanup-me", &worktree_path)
            .or_else(|_| manager.create_from_base("master", "feature/cleanup-me", &worktree_path))
            .unwrap();
        // Make it dirty so a non-force remove would fail.
        std::fs::write(worktree_path.join("scratch.txt"), "scratch\n").unwrap();

        manager.cleanup_branch("feature/cleanup-me").unwrap();

        assert!(!worktree_path.exists());
        let branches = crate::branch::list_branches(&repo_path).unwrap();
        assert!(
            !branches
                .iter()
                .any(|b| b.is_local && b.name == "feature/cleanup-me"),
            "branch should be deleted: {branches:?}"
        );
    }

    #[test]
    fn cleanup_branch_at_path_rejects_a_rebound_worktree() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_path = tmp.path().join("repo");
        std::fs::create_dir_all(&repo_path).unwrap();
        init_git_repo(&repo_path);
        git_commit_allow_empty(&repo_path, "initial commit");

        let manager = WorktreeManager::new(&repo_path);
        let actual_path = sibling_worktree_path(&repo_path, "feature/rebound-current");
        manager
            .create_from_base("main", "feature/rebound", &actual_path)
            .or_else(|_| manager.create_from_base("master", "feature/rebound", &actual_path))
            .unwrap();
        let stale_path = sibling_worktree_path(&repo_path, "feature/rebound-stale");

        let error = manager
            .cleanup_branch_at_path_with_force_filesystem_delete(
                "feature/rebound",
                None,
                &stale_path,
                false,
            )
            .expect_err("a changed branch-to-worktree binding must fail closed");

        assert!(
            error.to_string().contains("changed worktree path"),
            "{error}"
        );
        assert!(
            actual_path.exists(),
            "the rebound worktree must be retained"
        );
        let branches = crate::branch::list_branches(&repo_path).unwrap();
        assert!(branches
            .iter()
            .any(|branch| branch.is_local && branch.name == "feature/rebound"));
    }

    /// Issue #9053: the branch was judged at one commit and has another now.
    #[test]
    fn cleanup_branch_at_path_refuses_a_branch_that_moved_since_it_was_judged() {
        let tmp = tempfile::tempdir().unwrap();
        // git answers with the long form of a Windows short name.
        let repo_path = dunce::canonicalize(tmp.path()).unwrap().join("repo");
        std::fs::create_dir_all(&repo_path).unwrap();
        init_git_repo(&repo_path);
        git_commit_allow_empty(&repo_path, "initial commit");
        let manager = WorktreeManager::new(&repo_path);
        let path = sibling_worktree_path(&repo_path, "work/moved");
        manager
            .create_from_base("main", "work/moved", &path)
            .or_else(|_| manager.create_from_base("master", "work/moved", &path))
            .unwrap();
        let tip = || {
            crate::branch::local_branch_tip(&repo_path, "work/moved")
                .unwrap()
                .unwrap()
        };
        let judged = tip();
        git_commit_allow_empty(&path, "after the check");

        let error = manager
            .cleanup_branch_at_path_with_force_filesystem_delete(
                "work/moved",
                Some(&judged),
                &path,
                false,
            )
            .expect_err("nobody judged the new commit");
        assert!(error.to_string().contains("refusing cleanup"), "{error}");
        assert!(path.exists());

        let judged = tip();
        manager
            .cleanup_branch_at_path_with_force_filesystem_delete(
                "work/moved",
                Some(&judged),
                &path,
                false,
            )
            .unwrap();
        assert!(!path.exists());
        assert!(crate::branch::local_branch_tip(&repo_path, "work/moved")
            .unwrap()
            .is_none());
    }

    #[test]
    fn cleanup_branch_is_idempotent_for_missing_branch() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_path = tmp.path().join("repo");
        std::fs::create_dir_all(&repo_path).unwrap();
        init_git_repo(&repo_path);
        git_commit_allow_empty(&repo_path, "initial commit");

        let manager = WorktreeManager::new(&repo_path);
        // Branch was never created — cleanup must still succeed.
        manager.cleanup_branch("feature/never-existed").unwrap();
    }

    #[test]
    fn cleanup_branch_succeeds_after_worktree_dir_was_manually_removed() {
        // Regression guard for the `prune()` grace-period bug: if the
        // worktree directory is wiped from disk behind git's back,
        // `cleanup_branch` must still be able to deregister it and delete
        // the branch. Without `--expire now` on `git worktree prune`, the
        // stale metadata would linger for ~3 months and `git branch -D`
        // would refuse to delete the branch because it still looks
        // checked out.
        let tmp = tempfile::tempdir().unwrap();
        let repo_path = tmp.path().join("repo");
        std::fs::create_dir_all(&repo_path).unwrap();
        init_git_repo(&repo_path);
        git_commit_allow_empty(&repo_path, "initial commit");

        let manager = WorktreeManager::new(&repo_path);
        let worktree_path = sibling_worktree_path(&repo_path, "feature/orphaned");
        manager
            .create_from_base("main", "feature/orphaned", &worktree_path)
            .or_else(|_| manager.create_from_base("master", "feature/orphaned", &worktree_path))
            .unwrap();

        // Simulate an external tool (rm -rf, macOS finder, ...) wiping the
        // worktree directory without telling git.
        std::fs::remove_dir_all(&worktree_path).unwrap();

        manager.cleanup_branch("feature/orphaned").unwrap();

        let branches = crate::branch::list_branches(&repo_path).unwrap();
        assert!(
            !branches
                .iter()
                .any(|b| b.is_local && b.name == "feature/orphaned"),
            "orphaned branch should be deleted: {branches:?}"
        );
    }

    #[test]
    fn cleanup_branch_without_worktree_deletes_branch_only() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_path = tmp.path().join("repo");
        std::fs::create_dir_all(&repo_path).unwrap();
        init_git_repo(&repo_path);
        git_commit_allow_empty(&repo_path, "initial commit");

        // Create a branch but no worktree.
        gwt_core::process::run_git_logged(&["branch", "feature/no-worktree"], Some(&repo_path))
            .unwrap();

        let manager = WorktreeManager::new(&repo_path);
        manager.cleanup_branch("feature/no-worktree").unwrap();

        let branches = crate::branch::list_branches(&repo_path).unwrap();
        assert!(!branches
            .iter()
            .any(|b| b.is_local && b.name == "feature/no-worktree"));
    }

    #[test]
    fn remote_branch_exists_checks_origin_tracking_refs() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_path = tmp.path().join("repo");
        let remote_path = tmp.path().join("origin.git");
        std::fs::create_dir_all(&repo_path).unwrap();
        init_git_repo(&repo_path);
        init_bare_git_repo(&remote_path);
        git_add_remote(&repo_path, "origin", &remote_path);
        git_commit_allow_empty(&repo_path, "initial commit");
        git_checkout_new_branch(&repo_path, "develop");
        git_push_branch(&repo_path, "develop");

        let manager = WorktreeManager::new(&repo_path);
        manager.fetch_origin().unwrap();

        assert!(manager.remote_branch_exists("origin/develop").unwrap());
        assert!(!manager
            .remote_branch_exists("origin/feature/missing")
            .unwrap());

        let holder = crate::repository::lock_repository_config_write(&repo_path).unwrap();
        let (notice_tx, notice_rx) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            crate::repository::CONFIG_WRITE_CONTENTION.with(|slot| {
                *slot.borrow_mut() = Some(notice_tx.clone());
            });
            let result = manager.remote_branch_exists("origin/develop");
            notice_tx.send("completed").unwrap();
            result
        });
        // Observe contention rather than guessing when a parallel config
        // writer has replaced the file. Release and reap even on RED.
        // test-hygiene: allow-wall-clock-deadline hang guard for the causal lock-contention notification
        let first_notice = notice_rx.recv_timeout(Duration::from_secs(60));
        drop(holder);
        let exists = reader.join().expect("config reader thread").unwrap();
        assert_eq!(
            first_notice.expect("reader contention or completion"),
            "contended",
            "Issue #5694: ref reads must wait for shared Git config writers"
        );
        assert!(exists);
    }

    /// local-git-backend-domain AC-028: a branch gwt started that never got to
    /// GitHub is not a finished one, and it is again like any other as soon
    /// as it has been there, whoever pushed it.
    #[test]
    fn a_branch_that_never_got_to_github_is_not_a_finished_one() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_path = tmp.path().join("repo");
        let remote_path = tmp.path().join("origin.git");
        std::fs::create_dir_all(&repo_path).unwrap();
        init_git_repo(&repo_path);
        init_bare_git_repo(&remote_path);
        git_add_remote(&repo_path, "origin", &remote_path);
        git_commit_allow_empty(&repo_path, "initial commit");
        git_checkout_new_branch(&repo_path, "develop");
        git_push_branch(&repo_path, "develop");
        let manager = WorktreeManager::new(&repo_path);
        let start = |branch: &str| {
            let path = tmp.path().join(branch.replace('/', "-"));
            manager
                .create_from_base_tracking_unpublished_remote("origin/develop", branch, &path)
                .unwrap();
            git_commit_file(&path, "work.txt", branch, "only here");
            path
        };
        let target = |branch: &str| {
            let gone = crate::list_gone_branches(&repo_path).unwrap();
            let upstream = format!("origin/{branch}");
            crate::branch::detect_cleanable_target(&repo_path, branch, Some(&upstream), &gone)
                .unwrap()
                .map(|target| target.kind)
        };
        let delete_on_github = |branch: &str| {
            let name = format!("refs/heads/{branch}");
            let deleted =
                gwt_core::process::run_git_logged(&["update-ref", "-d", &name], Some(&remote_path))
                    .unwrap();
            assert!(deleted.status.success());
            manager.fetch_origin().unwrap();
        };

        for branch in ["work/one", "work/dotted.name", "work/日本語"] {
            let path = start(branch);
            for _ in 0..2 {
                let missing = crate::missing_upstreams(&repo_path).unwrap();
                assert!(missing.unpublished.contains(branch), "{missing:?}");
                assert!(!missing.gone.contains(branch), "{missing:?}");
                assert_eq!(target(branch), None);
                manager.fetch_origin().unwrap();
            }

            // The agent pushes it itself, and GitHub deletes it after a merge
            // with nobody looking at the list in between.
            git_push_branch(&path, branch);
            delete_on_github(branch);
            let missing = crate::missing_upstreams(&repo_path).unwrap();
            assert!(missing.gone.contains(branch), "{missing:?}");
            assert_eq!(target(branch), Some(crate::MergeTarget::Gone));
        }

        // The same when gwt published it.
        start("work/published");
        manager.publish_remote_branch_in_background("origin/develop", "work/published");
        manager
            .wait_for_remote_branch_publication("work/published")
            .unwrap();
        delete_on_github("work/published");
        assert_eq!(target("work/published"), Some(crate::MergeTarget::Gone));
    }

    #[test]
    fn delete_remote_branch_removes_existing_upstream_branch() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_path = tmp.path().join("repo");
        let remote_path = tmp.path().join("origin.git");
        std::fs::create_dir_all(&repo_path).unwrap();
        init_git_repo(&repo_path);
        init_bare_git_repo(&remote_path);
        git_add_remote(&repo_path, "origin", &remote_path);
        git_commit_allow_empty(&repo_path, "initial commit");
        git_checkout_new_branch(&repo_path, "feature/prune-me");
        git_push_branch(&repo_path, "feature/prune-me");

        let manager = WorktreeManager::new(&repo_path);
        manager.fetch_origin().unwrap();

        assert_eq!(
            manager
                .delete_remote_branch("feature/prune-me", Some("origin/feature/prune-me"))
                .unwrap(),
            RemoteDeleteOutcome::Deleted
        );
        assert!(!manager
            .remote_branch_exists("origin/feature/prune-me")
            .unwrap());
    }

    #[test]
    fn delete_remote_branch_refuses_protected_branch() {
        // SPEC-2009 FR-071: deleting a protected base branch from the remote is
        // refused even when the remote ref exists.
        let tmp = tempfile::tempdir().unwrap();
        let repo_path = tmp.path().join("repo");
        let remote_path = tmp.path().join("origin.git");
        std::fs::create_dir_all(&repo_path).unwrap();
        init_git_repo(&repo_path);
        init_bare_git_repo(&remote_path);
        git_add_remote(&repo_path, "origin", &remote_path);
        git_commit_allow_empty(&repo_path, "initial commit");
        git_checkout_new_branch(&repo_path, "develop");
        git_push_branch(&repo_path, "develop");

        let manager = WorktreeManager::new(&repo_path);
        manager.fetch_origin().unwrap();

        assert!(manager
            .delete_remote_branch("develop", Some("origin/develop"))
            .is_err());
        // The protected remote branch must still exist.
        assert!(manager.remote_branch_exists("origin/develop").unwrap());
    }

    /// `git worktree add -b work/x origin/develop` makes `origin/develop` the
    /// upstream of `work/x`.
    #[test]
    fn delete_remote_branch_refuses_a_protected_upstream() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_path = tmp.path().join("repo");
        let remote_path = tmp.path().join("origin.git");
        std::fs::create_dir_all(&repo_path).unwrap();
        init_git_repo(&repo_path);
        init_bare_git_repo(&remote_path);
        git_add_remote(&repo_path, "origin", &remote_path);
        git_commit_allow_empty(&repo_path, "initial commit");
        git_checkout_new_branch(&repo_path, "develop");
        git_push_branch(&repo_path, "develop");

        let manager = WorktreeManager::new(&repo_path);
        manager.fetch_origin().unwrap();

        assert!(manager
            .delete_remote_branch("work/issue-1", Some("origin/develop"))
            .is_err());
        assert!(manager.origin_branch_tip("develop").unwrap().is_some());
        assert_eq!(manager.origin_branch_tip("work/issue-1").unwrap(), None);

        // The branch is deleted by a push, so the push address is asked.
        let push_path = tmp.path().join("push.git");
        init_bare_git_repo(&push_path);
        let set_push_url = gwt_core::process::hidden_command("git")
            .args(["config", "remote.origin.pushurl"])
            .arg(&push_path)
            .current_dir(&repo_path)
            .status()
            .unwrap();
        assert!(set_push_url.success());
        assert_eq!(manager.origin_branch_tip("develop").unwrap(), None);
    }

    #[test]
    fn delete_remote_branch_skips_when_tracking_ref_is_missing() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_path = tmp.path().join("repo");
        let remote_path = tmp.path().join("origin.git");
        std::fs::create_dir_all(&repo_path).unwrap();
        init_git_repo(&repo_path);
        init_bare_git_repo(&remote_path);
        git_add_remote(&repo_path, "origin", &remote_path);
        git_commit_allow_empty(&repo_path, "initial commit");

        let manager = WorktreeManager::new(&repo_path);
        manager.fetch_origin().unwrap();

        assert_eq!(
            manager
                .delete_remote_branch("feature/missing", None)
                .unwrap(),
            RemoteDeleteOutcome::SkippedMissing
        );
    }

    #[test]
    fn run_command_with_timeout_reports_timeout() {
        let mut command = slow_command();
        let err = run_command_with_timeout(
            &mut command,
            "git push origin --delete feature/slow",
            std::time::Duration::from_millis(100),
        )
        .unwrap_err();

        assert!(
            err.to_string()
                .contains("git push origin --delete feature/slow timed out"),
            "unexpected timeout error: {err}"
        );
    }

    #[test]
    fn run_command_with_timeout_drains_verbose_child_output() {
        let mut command = verbose_command();
        let output =
            run_command_with_timeout(&mut command, "verbose child", Duration::from_secs(5))
                .expect("verbose child should exit without filling pipe buffers");

        assert!(output.status.success());
        assert!(
            output.stdout.len() >= 200_000,
            "expected captured stdout, got {} bytes",
            output.stdout.len()
        );
    }

    #[test]
    fn run_command_with_timeout_does_not_wait_for_lingering_descendant_pipes() {
        let mut command = lingering_pipe_command();
        let started = Instant::now();
        let err = run_command_with_timeout(
            &mut command,
            "lingering descendant",
            Duration::from_millis(500),
        )
        .unwrap_err();
        let elapsed = started.elapsed();

        assert!(
            err.to_string().contains("lingering descendant timed out"),
            "unexpected timeout error: {err}"
        );
        // Spawn and tree-termination latency vary widely with load and
        // coverage instrumentation, so no tight budget is asserted. Returning
        // before the descendant could have released its pipe handles proves
        // the timeout path did not wait for them.
        assert!(
            // test-hygiene: allow-wall-clock-deadline Discriminator, not latency: a path that waits for the pipe handles cannot return before the descendant's 60s; no event exposes which happened.
            elapsed < Duration::from_secs(LINGERING_DESCENDANT_SECS),
            "timeout path waited for descendant pipe handles for {elapsed:?}"
        );
    }

    /// A command can exit and leave a helper that keeps its output open. Its
    /// own result has to come back, not wait for that helper.
    #[test]
    fn run_command_with_timeout_returns_what_an_exited_command_printed() {
        let secs = LINGERING_DESCENDANT_SECS;
        let mut command = if cfg!(windows) {
            let mut command = gwt_core::process::hidden_command("powershell");
            command.args([
                "-NoProfile".to_string(),
                "-Command".to_string(),
                format!(
                    "$psi = [Diagnostics.ProcessStartInfo]::new('powershell'); $psi.Arguments = '-NoProfile -Command Start-Sleep -Seconds {secs}'; $psi.UseShellExecute = $false; [Diagnostics.Process]::Start($psi) | Out-Null; [Console]::Out.Write('printed')"
                ),
            ]);
            command
        } else {
            let mut command = gwt_core::process::hidden_command("sh");
            command.args(["-c".to_string(), format!("sleep {secs} & printf printed")]);
            command
        };
        let started = Instant::now();
        let output =
            run_command_with_timeout(&mut command, "exited parent", Duration::from_secs(secs))
                .expect("the command itself succeeded");

        assert!(output.status.success());
        assert_eq!(output.stdout, b"printed");
        assert!(
            // test-hygiene: allow-wall-clock-deadline Discriminator, not latency: a path that waits for the pipe handles cannot return before the descendant's 60s; no event exposes which happened.
            started.elapsed() < Duration::from_secs(secs),
            "the result waited for the descendant"
        );
    }

    #[cfg(windows)]
    fn windows_process_alive(pid: u32) -> bool {
        let output = gwt_core::process::hidden_command("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
            .output()
            .expect("tasklist");
        String::from_utf8_lossy(&output.stdout).contains(&format!(",\"{pid}\","))
    }

    #[cfg(windows)]
    #[test]
    fn run_command_with_timeout_kills_descendants_when_job_is_unavailable() {
        struct ForceJobFallback;
        impl Drop for ForceJobFallback {
            fn drop(&mut self) {
                FORCE_TIMEOUT_JOB_FALLBACK.with(|flag| flag.set(false));
            }
        }
        FORCE_TIMEOUT_JOB_FALLBACK.with(|flag| flag.set(true));
        let _fallback = ForceJobFallback;

        let tmp = tempfile::tempdir().unwrap();
        let pid_file = tmp.path().join("descendant.pid");
        let pid_path = pid_file.display().to_string().replace('\'', "''");
        let secs = LINGERING_DESCENDANT_SECS;
        let mut command = gwt_core::process::hidden_command("powershell");
        command.args([
            "-NoProfile".to_string(),
            "-Command".to_string(),
            format!(
                "$psi = [Diagnostics.ProcessStartInfo]::new('powershell'); $psi.Arguments = '-NoProfile -Command Start-Sleep -Seconds {secs}'; $psi.UseShellExecute = $false; $p = [Diagnostics.Process]::Start($psi); [IO.File]::WriteAllText('{pid_path}', [string]$p.Id); Start-Sleep -Seconds {secs}"
            ),
        ]);

        // The deadline only has to outlast powershell startup so the
        // descendant exists and its pid is recorded before the timeout fires.
        let err = run_command_with_timeout(&mut command, "job fallback", Duration::from_secs(10))
            .unwrap_err();
        assert!(
            err.to_string().contains("job fallback timed out"),
            "unexpected timeout error: {err}"
        );

        let pid: u32 = std::fs::read_to_string(&pid_file)
            .expect("descendant pid must be recorded before the deadline")
            .trim()
            .parse()
            .expect("descendant pid");
        gwt_core::test_support::wait_until("the fallback tree kill ends the descendant", || {
            !windows_process_alive(pid)
        });
    }

    #[test]
    fn concurrent_materialization_serializes_shared_branch_configuration() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("source");
        let bare = tmp.path().join("repo.git");
        std::fs::create_dir_all(&source).unwrap();
        init_git_repo(&source);
        git_commit_allow_empty(&source, "initial");
        git_checkout_new_branch(&source, "develop");
        init_bare_git_repo(&bare);
        git_add_remote(&source, "origin", &bare);
        git_push_branch(&source, "develop");
        git_add_remote(&bare, "origin", &source);
        git_update_ref(&bare, "refs/remotes/origin/develop", &git_head(&source));
        let linked = tmp.path().join("linked");
        WorktreeManager::new(&bare)
            .create_from_base("refs/heads/develop", "fixture", &linked)
            .unwrap();

        let barrier = std::sync::Barrier::new(12);
        let results = thread::scope(|scope| {
            let workers: Vec<_> = (0..12)
                .map(|index| {
                    let repo = if index % 2 == 0 { &bare } else { &linked };
                    let path = tmp.path().join(format!("work-{index}"));
                    let barrier = &barrier;
                    scope.spawn(move || {
                        let manager = WorktreeManager::new(repo);
                        let branch = format!("work/concurrent-{index}");
                        let _deadline =
                            gwt_core::operation_deadline::ScopedOperationDeadline::enter(
                                // test-hygiene: allow-wall-clock-deadline Exercise the actual 120s launch budget (Issue #5651 AC-2).
                                Instant::now() + Duration::from_secs(120),
                            );
                        barrier.wait();
                        match index % 3 {
                            0 => manager.create_from_remote("origin/develop", &branch, &path),
                            1 => manager.create_from_base("origin/develop", &branch, &path),
                            _ => manager
                                .create_on_resident_branch(&branch, "origin/develop", &path)
                                .map(|_| ()),
                        }
                    })
                })
                .collect();
            workers
                .into_iter()
                .map(|worker| worker.join().unwrap())
                .collect::<Vec<_>>()
        });
        assert!(results.iter().all(Result::is_ok), "{results:?}");
        let head = git_head(&source);
        for index in 0..12 {
            let path = tmp.path().join(format!("work-{index}"));
            let refs = gwt_core::process::run_git_logged(
                &[
                    "rev-parse",
                    "HEAD",
                    "@{upstream}",
                    "--symbolic-full-name",
                    "@{upstream}",
                ],
                Some(&path),
            )
            .unwrap();
            assert!(refs.status.success(), "{refs:?}");
            assert_eq!(
                String::from_utf8_lossy(&refs.stdout).trim(),
                format!("{head}\n{head}\nrefs/remotes/origin/develop")
            );
        }
    }

    #[test]
    fn materialization_rejects_expired_deadline_before_mutation() {
        let tmp = tempfile::tempdir().unwrap();
        init_git_repo(tmp.path());
        git_commit_allow_empty(tmp.path(), "initial");
        let manager = WorktreeManager::new(tmp.path());
        let path = tmp.path().join("work");
        let _deadline =
            gwt_core::operation_deadline::ScopedOperationDeadline::enter(Instant::now());
        let error = manager
            .create_from_base("HEAD", "work/expired", &path)
            .unwrap_err();
        assert!(error.to_string().contains("deadline expired"), "{error}");
        assert!(!path.exists());
        drop(_deadline);
        assert!(manager
            .resolve_optional_commit(tmp.path(), "refs/heads/work/expired")
            .unwrap()
            .is_none());
    }

    #[test]
    fn create_remote_branch_from_base_then_create_from_remote_materializes_tracking_worktree() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_path = tmp.path().join("repo");
        let remote_path = tmp.path().join("origin.git");
        std::fs::create_dir_all(&repo_path).unwrap();
        init_git_repo(&repo_path);
        init_bare_git_repo(&remote_path);
        git_add_remote(&repo_path, "origin", &remote_path);
        git_commit_allow_empty(&repo_path, "initial commit");
        git_checkout_new_branch(&repo_path, "develop");
        git_push_branch(&repo_path, "develop");

        let manager = WorktreeManager::new(&repo_path);
        manager.fetch_origin().unwrap();
        manager
            .create_remote_branch_from_base("origin/develop", "feature/materialized")
            .unwrap();
        manager.fetch_origin().unwrap();
        assert!(manager
            .remote_branch_exists("origin/feature/materialized")
            .unwrap());

        let worktree_path = sibling_worktree_path(&repo_path, "feature/materialized");
        let common = std::fs::canonicalize(
            gwt_core::repo_hash::resolve_repository_common_dir(&repo_path).unwrap(),
        )
        .unwrap();
        let holder = gwt_core::operation_deadline::NamedFileLock::acquire(
            &common.join("gwt-config-write.lock"),
            "test held config writer",
        )
        .unwrap();
        let (notice_tx, notice_rx) = std::sync::mpsc::channel();
        let worker_path = worktree_path.clone();
        let worker = std::thread::spawn(move || {
            crate::repository::CONFIG_WRITE_CONTENTION.with(|slot| {
                *slot.borrow_mut() = Some(notice_tx.clone());
            });
            let result = manager.create_from_remote(
                "origin/feature/materialized",
                "feature/materialized",
                &worker_path,
            );
            notice_tx.send("completed").unwrap();
            result.map_err(|error| error.to_string())
        });
        // Observe the writer's actual lock contention or its completion, not
        // an elapsed-time guess. Always release and reap before asserting RED.
        // test-hygiene: allow-wall-clock-deadline hang guard for the causal lock-contention notification
        let first_notice = notice_rx.recv_timeout(Duration::from_secs(60));
        drop(holder);
        worker.join().expect("config writer thread").unwrap();
        assert_eq!(
            first_notice.expect("writer contention or completion"),
            "contended",
            "tracking worktree creation must observe the shared config writer lock"
        );
        assert!(worktree_path.exists());

        let branch_output =
            gwt_core::process::run_git_logged(&["branch", "--show-current"], Some(&worktree_path))
                .expect("git branch --show-current");
        assert!(branch_output.status.success());
        assert_eq!(
            String::from_utf8_lossy(&branch_output.stdout).trim(),
            "feature/materialized"
        );

        let upstream_output = gwt_core::process::run_git_logged(
            &[
                "rev-parse",
                "--abbrev-ref",
                "--symbolic-full-name",
                "@{upstream}",
            ],
            Some(&worktree_path),
        )
        .expect("git rev-parse @{upstream}");
        assert!(upstream_output.status.success());
        assert_eq!(
            String::from_utf8_lossy(&upstream_output.stdout).trim(),
            "origin/feature/materialized"
        );
    }

    #[test]
    fn list_worktrees_in_test_repo() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path();
        gwt_core::process::hidden_command("git")
            .args(["init", path.to_str().unwrap()])
            .output()
            .unwrap();
        gwt_core::process::run_git_logged(&["commit", "--allow-empty", "-m", "init"], Some(path))
            .unwrap();

        let mgr = WorktreeManager::new(path);
        let wts = mgr.list().unwrap();
        // At minimum the main worktree
        assert!(!wts.is_empty());
    }

    fn git_add_remote(path: &Path, name: &str, remote: &Path) {
        let output = gwt_core::process::run_git_logged(
            &["remote", "add", name, remote.to_str().unwrap()],
            Some(path),
        )
        .expect("git remote add");
        assert!(
            output.status.success(),
            "git remote add failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
