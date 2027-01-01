use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
};

use gwt_core::operation_deadline::NamedFileLock;

use crate::docker_launch::{
    docker_binary_for_launch, docker_compose_exec_env_args, ensure_docker_shell_service_ready,
    resolve_docker_launch_plan, resolve_docker_shell_command, DOCKER_GWTD_BIN_PATH,
};
use crate::launch_stage::LaunchStage;
use crate::project_runtime::launch_payload::ProcessLaunch;
use crate::worktree_form::{is_ephemeral_worktree_path, EPHEMERAL_WORKTREE_PREFIX};
use crate::{detect_shell_program, ShellLaunchConfig};

mod base_freshness;

fn normalize_child_process_path(path: &Path) -> PathBuf {
    gwt_core::paths::normalize_windows_child_process_path(path)
}

fn normalize_launch_config_working_dir(config: &mut gwt_agent::LaunchConfig) {
    if let Some(dir) = config.working_dir.as_ref() {
        let normalized = normalize_child_process_path(dir);
        config.working_dir = Some(normalized.clone());
        config.env_vars.insert(
            "GWT_PROJECT_ROOT".to_string(),
            normalized.display().to_string(),
        );
    } // Issue #3910: intake and new-branch launches only learn their worktree
      // here, after the argument builders ran without one.
    config.apply_worktree_config_env();
}

fn normalize_shell_launch_config_working_dir(config: &mut ShellLaunchConfig) {
    if let Some(dir) = config.working_dir.as_ref() {
        let normalized = normalize_child_process_path(dir);
        config.working_dir = Some(normalized.clone());
        config.env_vars.insert(
            "GWT_PROJECT_ROOT".to_string(),
            normalized.display().to_string(),
        );
    }
}

fn set_worktree_launch_path(
    working_dir: &mut Option<PathBuf>,
    env_vars: &mut HashMap<String, String>,
    path: &Path,
) {
    let path = normalize_child_process_path(path);
    *working_dir = Some(path.clone());
    env_vars.insert("GWT_PROJECT_ROOT".to_string(), path.display().to_string());
}

fn launch_worktree_materialization_lock_path(main_repo_path: &Path, branch_name: &str) -> PathBuf {
    let repo_hash = gwt_core::repo_hash::compute_path_hash(main_repo_path);
    let branch_digest = format!(
        "{:x}",
        <sha2::Sha256 as sha2::Digest>::digest(branch_name.as_bytes())
    );
    gwt_core::paths::gwt_home()
        .join("locks/launch-worktree-materialization")
        .join(format!("{repo_hash}-{}.lock", &branch_digest[..16]))
}

/// Causal test boundary: reports each lock path a resolver found contended,
/// so a test can wait for "the resolver is blocked on this lock" instead of
/// inferring it from elapsed time (SPEC #4740).
#[cfg(test)]
mod materialization_lock_contention {
    use std::{
        path::{Path, PathBuf},
        sync::{mpsc, Mutex},
    };

    static OBSERVERS: Mutex<Vec<mpsc::Sender<PathBuf>>> = Mutex::new(Vec::new());

    pub(super) fn observe() -> mpsc::Receiver<PathBuf> {
        let (tx, rx) = mpsc::channel();
        OBSERVERS.lock().unwrap_or_else(|e| e.into_inner()).push(tx);
        rx
    }

    pub(super) fn notify(lock_path: &Path) {
        OBSERVERS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|tx| tx.send(lock_path.to_path_buf()).is_ok());
    }
}

pub(crate) fn with_launch_worktree_materialization_lock<T>(
    main_repo_path: &Path,
    branch_name: &str,
    operation: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let lock_path = launch_worktree_materialization_lock_path(main_repo_path, branch_name);
    let lock_dir = lock_path.parent().ok_or_else(|| {
        format!(
            "launch materialization lock has no parent: {}",
            lock_path.display()
        )
    })?;
    std::fs::create_dir_all(lock_dir).map_err(|error| {
        format!(
            "failed to create launch materialization lock directory {}: {error}",
            lock_dir.display()
        )
    })?;
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .map_err(|error| {
            format!(
                "failed to open launch materialization lock {} for branch {branch_name}: {error}",
                lock_path.display()
            )
        })?;
    gwt_core::operation_deadline::lock_exclusive_with_observer(&lock, || {
        #[cfg(test)]
        materialization_lock_contention::notify(&lock_path);
    })
    .map_err(|error| {
        format!(
            "failed to acquire launch materialization lock {} for branch {branch_name}: {error}",
            lock_path.display()
        )
    })?;
    let result = operation();
    let unlock = fs2::FileExt::unlock(&lock).map_err(|error| {
        format!(
            "failed to release launch materialization lock {} for branch {branch_name}: {error}",
            lock_path.display()
        )
    });
    match (result, unlock) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), _) => Err(error),
        (Ok(_), Err(error)) => Err(error),
    }
}

/// Keeps the cleanup of finished worktrees (`worktree::removal`) away from the
/// worktree a launch has chosen. The launch writes into it long before the
/// agent process and the Session exist by which the cleanup recognizes a
/// worktree in use (Issue #9053).
///
/// A shared file lock: any number of launches may hold one worktree, and the
/// hold of a gwt that crashed is gone with its process.
#[derive(Debug, Clone)]
pub struct LaunchWorktreeHold {
    _lock: Arc<NamedFileLock>,
}

fn launch_worktree_hold_path(worktree: &Path) -> std::io::Result<PathBuf> {
    let dir = gwt_core::paths::gwt_home().join("locks/launch-worktree-hold");
    std::fs::create_dir_all(&dir)?;
    Ok(dir.join(format!(
        "{}.lock",
        gwt_core::repo_hash::compute_path_hash(worktree)
    )))
}

/// Waits while a cleanup is removing `worktree`; the caller checks afterwards
/// that it is still there.
pub(crate) fn hold_launch_worktree(worktree: &Path) -> Result<LaunchWorktreeHold, String> {
    #[cfg(test)]
    before_worktree_hold::run();
    launch_worktree_hold_path(worktree)
        .and_then(|path| NamedFileLock::acquire_shared(&path, "launch_worktree_hold"))
        .map(|lock| LaunchWorktreeHold {
            _lock: Arc::new(lock),
        })
        .map_err(|error| format!("failed to hold worktree {}: {error}", worktree.display()))
}

/// Shut launches out of `worktree` while it is removed, or `None` when one is
/// being prepared in it.
pub(crate) fn exclude_launches_from_worktree(
    worktree: &Path,
) -> Result<Option<NamedFileLock>, String> {
    match launch_worktree_hold_path(worktree)
        .and_then(|path| NamedFileLock::try_acquire(&path, "worktree_removal"))
    {
        Ok(lock) => Ok(Some(lock)),
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

/// Causal test boundary: a cleanup that finishes between the moment a launch
/// chose a worktree and the moment it holds it.
#[cfg(test)]
pub(crate) mod before_worktree_hold {
    use std::cell::RefCell;

    type Action = Box<dyn FnOnce()>;
    thread_local! {
        static ACTION: RefCell<Option<Action>> = const { RefCell::new(None) };
    }

    pub(crate) fn once(action: impl FnOnce() + 'static) {
        ACTION.with(|slot| *slot.borrow_mut() = Some(Box::new(action)));
    }

    pub(super) fn run() {
        if let Some(action) = ACTION.with(|slot| slot.borrow_mut().take()) {
            action();
        }
    }
}

/// Resolve a worktree with `resolve` and hold it. When a cleanup removed it
/// between the two, `resolve` runs again and creates it anew. A directory the
/// caller had `chosen` itself is not replaced.
fn resolve_and_hold<C: Clone>(
    config: &mut C,
    chosen: bool,
    resolve: impl Fn(&mut C) -> Result<(), String>,
    working_dir: impl Fn(&C) -> Option<&Path>,
) -> Result<Option<LaunchWorktreeHold>, String> {
    const ATTEMPTS: usize = 3;
    for _ in 0..ATTEMPTS {
        let mut resolved = config.clone();
        resolve(&mut resolved)?;
        let hold = working_dir(&resolved)
            .map(hold_launch_worktree)
            .transpose()?;
        if chosen || working_dir(&resolved).is_none_or(Path::is_dir) {
            *config = resolved;
            return Ok(hold);
        }
    }
    Err("the worktree was removed each time this launch chose it".to_string())
}

pub fn resolve_launch_worktree_request(
    repo_path: &Path,
    branch_name: Option<&str>,
    base_branch: &mut Option<String>,
    working_dir: &mut Option<PathBuf>,
    env_vars: &mut HashMap<String, String>,
) -> Result<(), String> {
    let Some(branch_name) = branch_name.map(str::to_string) else {
        return Ok(());
    };
    let inspect_base = branch_name.starts_with("work/issue-");
    if working_dir.is_some() && !inspect_base {
        return Ok(());
    }

    let main_repo_path = match gwt_git::worktree::main_worktree_root(repo_path) {
        Ok(path) => path,
        Err(error) => {
            if base_branch.is_none()
                && matches!(
                    gwt_git::detect_repo_type(repo_path),
                    gwt_git::RepoType::NonRepo
                )
            {
                return Ok(());
            }
            return Err(error.to_string());
        }
    };
    with_launch_worktree_materialization_lock(&main_repo_path, &branch_name, || {
        if working_dir.is_none() {
            resolve_launch_worktree_request_locked(
                &main_repo_path,
                &branch_name,
                base_branch,
                working_dir,
                env_vars,
            )?;
        }
        // Without `origin` there is no newer base to look for (launch-wizard FR-194).
        let inspect_base = inspect_base
            && gwt_git::WorktreeManager::new(&main_repo_path)
                .has_origin_remote()
                .unwrap_or(true);
        if inspect_base {
            if let Some(worktree) = working_dir.as_deref() {
                base_freshness::refresh_and_record(&main_repo_path, &branch_name, worktree);
            }
        }
        Ok(())
    })
}

fn resolve_launch_worktree_request_locked(
    main_repo_path: &Path,
    branch_name: &str,
    base_branch: &mut Option<String>,
    working_dir: &mut Option<PathBuf>,
    env_vars: &mut HashMap<String, String>,
) -> Result<(), String> {
    let manager = gwt_git::WorktreeManager::new(main_repo_path);
    let start_work_branch = is_start_work_branch_name(branch_name);
    let fresh_start_work_launch = start_work_branch && base_branch.is_some();
    let mut worktrees = manager.list().map_err(|err| err.to_string())?;
    let mut usable_worktree = usable_worktree_path_for_branch(&worktrees, branch_name);
    if let Some(existing_worktree) = usable_worktree
        .as_ref()
        .filter(|_| !fresh_start_work_launch)
    {
        set_worktree_launch_path(working_dir, env_vars, existing_worktree);
        return Ok(());
    }
    let observed_worktree_path = worktrees
        .iter()
        .find(|worktree| worktree.branch.as_deref() == Some(branch_name))
        .map(|worktree| worktree.path.clone());
    if worktrees_have_stale_branch_entry(&worktrees, branch_name) {
        // A worktree on a drive that is not connected now looks the same, so
        // only this branch's own entry goes.
        for stale in worktrees.iter().filter(|worktree| {
            worktree.branch.as_deref() == Some(branch_name) && !usable_worktree_entry(worktree)
        }) {
            if stale.path.exists() {
                manager.prune()
            } else {
                manager.forget_missing(&stale.path)
            }
            .map_err(|err| format!("failed to prune stale worktrees: {err}"))?;
        }
        worktrees = manager.list().map_err(|err| err.to_string())?;
        usable_worktree = usable_worktree_path_for_branch(&worktrees, branch_name);
        if let Some(existing_worktree) = usable_worktree
            .as_ref()
            .filter(|_| !fresh_start_work_launch)
        {
            set_worktree_launch_path(working_dir, env_vars, existing_worktree);
            return Ok(());
        }
    }

    let mut effective_base_branch = base_branch
        .clone()
        .unwrap_or_else(|| gwt_git::integration_base_branch(main_repo_path));
    let mut remote_base_ref = origin_remote_ref(&effective_base_branch);
    let remote_branch_ref = origin_remote_ref(branch_name);
    let has_local_branch = local_branch_exists(main_repo_path, branch_name)?;
    let mut was_on_github = false;

    // launch-wizard FR-194: a project that is only on this computer has no
    // `origin` to start from or to publish to, so new work starts from what
    // the repository stands on, and stays here.
    if (start_work_branch || base_branch.is_some())
        && !manager
            .has_origin_remote()
            .map_err(|err| format!("failed to inspect origin remote: {err}"))?
    {
        let worktree_path = match usable_worktree {
            Some(existing) => existing,
            None => {
                let path = first_available_worktree_path(
                    &gwt_git::worktree::sibling_worktree_path(main_repo_path, branch_name),
                    &worktrees,
                )
                .ok_or_else(|| {
                    format!("failed to resolve available worktree path for branch {branch_name}")
                })?;
                if has_local_branch {
                    manager.create(branch_name, &path)
                } else {
                    manager.create_from_base("HEAD", branch_name, &path)
                }
                .map_err(|err| err.to_string())?;
                path
            }
        };
        *base_branch = gwt_git::Repository::open(main_repo_path)
            .and_then(|repository| repository.current_branch())
            .unwrap_or_default();
        set_worktree_launch_path(working_dir, env_vars, &worktree_path);
        return Ok(());
    }

    if start_work_branch && (fresh_start_work_launch || !has_local_branch) {
        effective_base_branch = manager
            .prepare_start_work_base()
            .map_err(|err| format!("failed to prepare the base branch for Start Work: {err}"))?;
        remote_base_ref = origin_remote_ref(&effective_base_branch);
        *base_branch = Some(effective_base_branch.clone());
    } else if !has_local_branch {
        was_on_github = base_branch.is_none()
            && manager
                .remote_branch_exists(&remote_branch_ref)
                .map_err(|err| {
                    format!("failed to verify remote branch {remote_branch_ref}: {err}")
                })?;
        manager
            .fetch_origin()
            .map_err(|err| format!("failed to fetch origin: {err}"))?;
    }

    let mut has_remote_branch = false;
    if !has_local_branch || fresh_start_work_launch {
        if !manager
            .remote_branch_exists(&remote_base_ref)
            .map_err(|err| {
                format!("failed to verify remote base branch {remote_base_ref}: {err}")
            })?
        {
            return Err(format!(
                "remote base branch does not exist: {remote_base_ref}"
            ));
        }

        has_remote_branch = manager
            .remote_branch_exists(&remote_branch_ref)
            .map_err(|err| format!("failed to verify remote branch {remote_branch_ref}: {err}"))?;
    }
    // repository-browser-window FR-097: the branch to carry on with was on
    // GitHub until this fetch. It is not made anew under its name.
    if was_on_github && !has_remote_branch {
        return Err(crate::repository_screen::branch_is_gone(branch_name));
    }

    let preferred_worktree_path =
        gwt_git::worktree::sibling_worktree_path(main_repo_path, branch_name);
    if fresh_start_work_launch {
        let mut recovery_refs = Vec::with_capacity(2);
        if has_local_branch {
            recovery_refs.push(branch_name);
        }
        if has_remote_branch {
            recovery_refs.push(remote_branch_ref.as_str());
        }
        let mut unique_commits = false;
        for recovery_ref in recovery_refs {
            let divergence = gwt_git::git_divergence(
                main_repo_path,
                recovery_ref,
                &remote_base_ref,
            )
            .map_err(|error| {
                format!(
                    "failed to verify whether existing launch branch {branch_name} has unique commits against {remote_base_ref}: {error}"
                )
            })?;
            if divergence.ahead > 0 {
                unique_commits = true;
                break;
            }
        }
        // Issue #4074 AC-2: unique commits are a reason to *inherit* the
        // existing launch ref, not to park the owner Issue. A Session still
        // working there does not refuse the launch either: who shares a
        // worktree is the PM's assignment, never a start condition
        // (same-worktree-cohabitation FR-002, FR-003).
        if unique_commits {
            let holder = usable_worktree
                .as_deref()
                .or(observed_worktree_path.as_deref())
                .and_then(|worktree| {
                    live_session_holding_worktree(&gwt_core::paths::gwt_sessions_dir(), worktree)
                });
            if let Some(holder) = holder {
                tracing::info!(
                    branch = %branch_name,
                    %holder,
                    "launch shares a worktree with a live Session"
                );
            } else if has_local_branch && has_remote_branch {
                // A stale local ref would otherwise materialize the worktree
                // behind the pushed work, which is how #3551 spent ten days
                // off `develop`. A shared worktree stays as its agent has it.
                // Where the branch is checked out, its files have to move with
                // the ref: left behind, they would read as a change that undoes
                // the pushed work.
                match usable_worktree.as_deref() {
                    Some(worktree) => {
                        base_freshness::fast_forward_clean_checkout(worktree, &remote_branch_ref)
                    }
                    None => fast_forward_stale_launch_ref(
                        main_repo_path,
                        branch_name,
                        &remote_branch_ref,
                    )?,
                }
            }
        }
    }

    if let Some(existing_worktree) = usable_worktree {
        set_worktree_launch_path(working_dir, env_vars, &existing_worktree);
        return Ok(());
    }

    let worktree_path = first_available_worktree_path(&preferred_worktree_path, &worktrees)
        .ok_or_else(|| {
            format!("failed to resolve available worktree path for branch {branch_name}")
        })?;
    if has_local_branch {
        manager
            .create(branch_name, &worktree_path)
            .map_err(|err| err.to_string())?;
    } else if !has_remote_branch {
        // Issue #7670: creating the remote branch first cost 106 seconds of a
        // 120-second launch deadline. The worktree needs only the fetched base;
        // a task's branch is published after the launch, outside its deadline.
        manager
            .create_from_base_tracking_unpublished_remote(
                &remote_base_ref,
                branch_name,
                &worktree_path,
            )
            .map_err(|err| err.to_string())?;
        // launch-wizard FR-195: work started by hand may never come to a
        // commit, so GitHub gets its branch with the first push.
        if branch_name.starts_with("work/issue-") {
            manager.publish_remote_branch_in_background(&remote_base_ref, branch_name);
        }
    } else {
        manager
            .create_from_remote(&remote_branch_ref, branch_name, &worktree_path)
            .map_err(|err| err.to_string())?;
    }

    set_worktree_launch_path(working_dir, env_vars, &worktree_path);
    Ok(())
}

/// Resolve a working directory for a generic ephemeral launch: materialize a
/// detached worktree at `base_ref` and set `working_dir`. The `.intake-*`
/// filesystem prefix is retained as a compatibility contract even though the
/// former Intake product route is gone. Unlike [`resolve_launch_worktree_request`]
/// this never creates a branch; the short-lived worktree is removed when the
/// session ends. `working_dir` already set is a no-op (idempotent / reuse).
/// Collisions with existing worktrees are avoided by suffixing.
pub fn resolve_ephemeral_launch_worktree(
    repo_path: &Path,
    base_ref: Option<&str>,
    working_dir: &mut Option<PathBuf>,
    env_vars: &mut HashMap<String, String>,
) -> Result<(), String> {
    if working_dir.is_some() {
        return Ok(());
    }

    let main_repo_path =
        gwt_git::worktree::main_worktree_root(repo_path).map_err(|err| err.to_string())?;
    let manager = gwt_git::WorktreeManager::new(&main_repo_path);
    let worktrees = manager.list().map_err(|err| err.to_string())?;

    let layout_root = main_repo_path.parent().unwrap_or(main_repo_path.as_path());
    let preferred_path = layout_root.join(EPHEMERAL_WORKTREE_PREFIX);
    let worktree_path = first_available_worktree_path(&preferred_path, &worktrees)
        .ok_or_else(|| "failed to resolve available intake worktree path".to_string())?;

    // Default to HEAD: `git worktree add --detach <path> HEAD` always resolves
    // in a repo with commits. Generic ephemeral callers may pass an explicit
    // base ref such as `origin/develop` when they need a specific base.
    // #3374: a remote base must reflect the FRESH origin state — fetch before
    // materializing so the remote-tracking ref is not months stale. Unlike
    // Start Work's prepare step, an ephemeral launch never creates remote
    // branches: a repo without an origin remote, or whose origin lacks the
    // base branch, falls back to HEAD (the local checkout is the only truth
    // there).
    let base_ref = base_ref.unwrap_or("HEAD");
    let base_ref = if base_ref.starts_with("origin/") {
        let has_origin = manager
            .has_origin_remote()
            .map_err(|err| format!("failed to inspect origin remote: {err}"))?;
        if has_origin {
            manager
                .fetch_origin()
                .map_err(|err| format!("failed to fetch origin for intake base: {err}"))?;
        }
        if has_origin
            && manager
                .remote_branch_exists(base_ref)
                .map_err(|err| format!("failed to verify intake base {base_ref}: {err}"))?
        {
            base_ref
        } else {
            "HEAD"
        }
    } else {
        base_ref
    };
    manager
        .create_detached(base_ref, &worktree_path)
        .map_err(|err| err.to_string())?;

    set_worktree_launch_path(working_dir, env_vars, &worktree_path);
    Ok(())
}

/// Fast-forward a local launch ref that is strictly behind its remote
/// counterpart (Issue #4074 AC-2).
///
/// Only a fast-forward is performed: a genuinely diverged local ref keeps its
/// own commits and is materialized as-is, because rewriting it would be the
/// commit loss the guard exists to prevent.
fn fast_forward_stale_launch_ref(
    main_repo_path: &Path,
    branch_name: &str,
    remote_branch_ref: &str,
) -> Result<(), String> {
    let divergence = gwt_git::git_divergence(main_repo_path, branch_name, remote_branch_ref)
        .map_err(|error| {
            format!(
                "failed to compare local launch ref {branch_name} with {remote_branch_ref}: {error}"
            )
        })?;
    if divergence.ahead > 0 || divergence.behind == 0 {
        return Ok(());
    }
    let output = gwt_core::process::run_git_logged(
        &[
            "update-ref",
            &format!("refs/heads/{branch_name}"),
            remote_branch_ref,
        ],
        Some(main_repo_path),
    )
    .map_err(|error| {
        format!("failed to fast-forward {branch_name} to {remote_branch_ref}: {error}")
    })?;
    if !output.status.success() {
        return Err(format!(
            "failed to fast-forward {branch_name} to {remote_branch_ref}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(())
}

/// The id of a live Session whose worktree is `worktree`, when one exists
/// (Issue #4074 AC-2).
///
/// Exact child process evidence decides whether a runtime still holds the
/// worktree. Legacy sidecars without it retain the conservative Host check.
/// A surviving GUI Host alone must not keep an exited agent's worktree held.
fn live_session_holding_worktree(sessions_dir: &Path, worktree: &Path) -> Option<String> {
    let target = dunce::canonicalize(worktree).unwrap_or_else(|_| worktree.to_path_buf());
    for session in gwt_agent::session_ledger::load_sessions(sessions_dir).ok()? {
        let session_worktree = dunce::canonicalize(&session.worktree_path)
            .unwrap_or_else(|_| session.worktree_path.clone());
        if session_worktree != target {
            continue;
        }
        if session_runtime_host_is_alive(sessions_dir, &session.id) {
            return Some(session.id);
        }
    }
    None
}

fn session_runtime_host_is_alive(sessions_dir: &Path, session_id: &str) -> bool {
    let (sidecars, all) = gwt_agent::runtime_sidecars::sidecars_found(sessions_dir, session_id);
    for sidecar in sidecars {
        let Some(host_pid) = sidecar.host_pid else {
            continue;
        };
        let Ok(runtime) = gwt_agent::SessionRuntimeState::load(&sidecar.path) else {
            continue;
        };
        let alive = match runtime.child_pid.zip(runtime.child_started_at) {
            Some((child_pid, child_started_at)) if child_pid > 0 && child_started_at > 0 => {
                crate::process::exact_pty_process_tree_is_alive(child_pid, child_started_at)
            }
            _ => {
                !matches!(
                    runtime.status,
                    gwt_agent::AgentStatus::Stopped | gwt_agent::AgentStatus::Interrupted
                ) && crate::process::is_host_process_alive(host_pid)
            }
        };
        if alive {
            return true;
        }
    }
    // A sidecar that could not be looked for may be the one of a live agent.
    !all
}

fn is_start_work_branch_name(branch_name: &str) -> bool {
    branch_name
        .strip_prefix("work/")
        .is_some_and(|name| !name.is_empty())
}

/// Reap orphaned legacy-prefixed ephemeral worktrees at startup.
///
/// A crash between an ephemeral launch and its session-end cleanup can leave
/// a detached `.intake-*` worktree behind. The prefix remains for filesystem
/// compatibility. At startup every worktree in the fixed snapshot is an
/// orphan: remove the clean ones and keep the dirty ones (uncommitted work is
/// never destroyed). Bounded by `max_removals` so a pathological pile-up
/// cannot stall startup. Returns the number removed. Never errors — best-effort
/// recovery.
#[cfg(any(test, feature = "test-gh-guard"))]
pub fn prune_orphan_intake_worktrees(repo_path: &Path, max_removals: usize) -> usize {
    let Some(plan) = plan_orphan_intake_worktree_prune(repo_path) else {
        return 0;
    };
    execute_orphan_intake_worktree_prune(plan, max_removals)
}

/// Fixed startup snapshot of detached `.intake-*` worktrees that existed
/// before the GUI became interactive. Keeping discovery separate from safety
/// inspection lets startup dispatch the expensive per-worktree checks to a
/// worker without ever considering an ephemeral worktree created after startup.
#[derive(Debug)]
pub struct OrphanIntakePrunePlan {
    main_repo_path: PathBuf,
    worktree_paths: Vec<PathBuf>,
}

impl OrphanIntakePrunePlan {
    pub fn detached_worktree_paths(&self) -> &[PathBuf] {
        &self.worktree_paths
    }
}

pub fn plan_orphan_intake_worktree_prune(repo_path: &Path) -> Option<OrphanIntakePrunePlan> {
    let main_repo_path = gwt_git::worktree::main_worktree_root(repo_path).ok()?;
    let worktrees = gwt_git::WorktreeManager::new(&main_repo_path).list().ok()?;
    Some(orphan_intake_prune_plan(
        main_repo_path,
        worktrees
            .into_iter()
            .map(|worktree| (worktree.path, worktree.branch)),
    ))
}

/// Issue #4378 AC-1: the same plan from a worktree listing the caller holds,
/// so startup does not list the worktrees a second time. The listing omits
/// prunable entries; their directory is gone, so the prune always kept them.
pub fn plan_orphan_intake_worktree_prune_from_inventory(
    repo_path: &Path,
    inventory: &[crate::worktree_inventory::WorktreeEntry],
) -> Option<OrphanIntakePrunePlan> {
    let main_repo_path = inventory
        .iter()
        .find(|entry| entry.kind == crate::worktree_inventory::WorktreeEntryKind::BareMain)
        .map(|entry| entry.path.clone())
        .or_else(|| gwt_git::worktree::main_worktree_root(repo_path).ok())?;
    Some(orphan_intake_prune_plan(
        main_repo_path,
        inventory
            .iter()
            .map(|entry| (entry.path.clone(), entry.branch.clone())),
    ))
}

fn orphan_intake_prune_plan(
    main_repo_path: PathBuf,
    worktrees: impl Iterator<Item = (PathBuf, Option<String>)>,
) -> OrphanIntakePrunePlan {
    let worktree_paths = worktrees
        .filter(|(path, branch)| is_ephemeral_worktree_path(path) && branch.is_none())
        .map(|(path, _)| path)
        .collect();
    OrphanIntakePrunePlan {
        main_repo_path,
        worktree_paths,
    }
}

type KeptIntakeWorktrees = std::collections::BTreeMap<PathBuf, gwt_git::worktree::KeptLocalFile>;

pub fn execute_orphan_intake_worktree_prune(
    plan: OrphanIntakePrunePlan,
    max_removals: usize,
) -> usize {
    let manager = gwt_git::WorktreeManager::new(&plan.main_repo_path);
    // Why a worktree was kept at an earlier start. It only ever keeps one
    // without asking Git again; a removal always asks.
    let remembered_path = gwt_core::paths::gwt_project_dir_for_repo_path(&plan.main_repo_path)
        .join("kept-intake-worktrees.json");
    let remembered = std::fs::read(&remembered_path)
        .ok()
        .and_then(|content| serde_json::from_slice::<KeptIntakeWorktrees>(&content).ok())
        .unwrap_or_default();
    let mut kept = KeptIntakeWorktrees::new();
    let mut unchanged = 0_usize;
    let mut removed = 0;
    for worktree_path in plan.worktree_paths {
        let disposable = |entry: &str| intake_hook_config_is_disposable(&worktree_path, entry);
        if let Some(file) = remembered.get(&worktree_path) {
            if file.still_keeps(&worktree_path, disposable) {
                kept.insert(worktree_path, file.clone());
                unchanged += 1;
                continue;
            }
        }
        if removed >= max_removals {
            continue;
        }
        let work = manager.ephemeral_local_work(&worktree_path, disposable);
        if let Ok(gwt_git::worktree::EphemeralLocalWork::File(file)) = &work {
            kept.insert(worktree_path.clone(), file.clone());
        }
        match work {
            Ok(gwt_git::worktree::EphemeralLocalWork::None) => {
                let cleanup = crate::managed_assets::cleanup_worktree_with_codex_project_trust(
                    &worktree_path,
                    || {
                        manager
                            .remove_force(&worktree_path)
                            .map_err(|error| std::io::Error::other(error.to_string()))
                    },
                );
                if let Err(error) = cleanup {
                    tracing::warn!(
                        worktree_path = %worktree_path.display(),
                        %error,
                        "keeping orphaned intake worktree because locked trust cleanup failed"
                    );
                    continue;
                }
                removed += 1;
            }
            // Has local work or unknown → keep it (fail closed).
            _ => {
                tracing::warn!(
                    worktree_path = %worktree_path.display(),
                    "keeping orphaned intake worktree with local work (changes, ignored files, or commits)"
                );
            }
        }
    }
    if unchanged > 0 {
        tracing::info!(
            main_repo_path = %plan.main_repo_path.display(),
            unchanged,
            "keeping orphaned intake worktrees whose local work is still there"
        );
    }
    if kept != remembered {
        let saved = serde_json::to_vec(&kept)
            .map_err(std::io::Error::other)
            .and_then(|content| {
                std::fs::create_dir_all(remembered_path.parent().unwrap_or(Path::new("")))?;
                gwt_core::atomic_file::write_atomic(&remembered_path, &content)
            });
        if let Err(error) = saved {
            tracing::warn!(%error, "kept intake worktrees are looked at again at the next start");
        }
    }
    removed
}

pub fn resolve_launch_worktree(
    repo_path: &Path,
    config: &mut gwt_agent::LaunchConfig,
) -> Result<(), String> {
    // A generic ephemeral launch resolves a detached throwaway worktree
    // instead of creating/reusing a branch worktree.
    if config.is_ephemeral {
        resolve_ephemeral_launch_worktree(
            repo_path,
            config.ephemeral_base_ref.as_deref(),
            &mut config.working_dir,
            &mut config.env_vars,
        )?;
        normalize_launch_config_working_dir(config);
        return Ok(());
    }
    let mut base_branch = config.base_branch.clone();
    resolve_launch_worktree_request(
        repo_path,
        config.branch.as_deref(),
        &mut base_branch,
        &mut config.working_dir,
        &mut config.env_vars,
    )?;
    config.base_branch = base_branch;
    normalize_launch_config_working_dir(config);
    Ok(())
}

/// [`resolve_launch_worktree`], and keep the cleanup away from the worktree
/// for as long as the returned hold lives.
pub(crate) fn resolve_and_hold_launch_worktree(
    repo_path: &Path,
    config: &mut gwt_agent::LaunchConfig,
) -> Result<Option<LaunchWorktreeHold>, String> {
    let chosen = config.working_dir.is_some();
    resolve_and_hold(
        config,
        chosen,
        |config| resolve_launch_worktree(repo_path, config),
        |config| config.working_dir.as_deref(),
    )
}

/// [`resolve_and_hold_launch_worktree`] for a shell window.
pub(crate) fn resolve_and_hold_shell_launch_worktree(
    repo_path: &Path,
    config: &mut ShellLaunchConfig,
) -> Result<Option<LaunchWorktreeHold>, String> {
    let chosen = config.working_dir.is_some();
    resolve_and_hold(
        config,
        chosen,
        |config| resolve_shell_launch_worktree(repo_path, config),
        |config| config.working_dir.as_deref(),
    )
}

pub fn resolve_shell_launch_worktree(
    repo_path: &Path,
    config: &mut ShellLaunchConfig,
) -> Result<(), String> {
    let mut base_branch = config.base_branch.clone();
    resolve_launch_worktree_request(
        repo_path,
        config.branch.as_deref(),
        &mut base_branch,
        &mut config.working_dir,
        &mut config.env_vars,
    )?;
    config.base_branch = base_branch;
    normalize_shell_launch_config_working_dir(config);
    Ok(())
}

pub fn build_shell_process_launch(
    repo_path: &Path,
    config: &mut crate::launch_wizard::ShellLaunchConfig,
) -> Result<ProcessLaunch, String> {
    build_shell_process_launch_with_stages(repo_path, config, &mut |_| {})
}

/// The same launch, reporting the Docker steps that take time.
pub fn build_shell_process_launch_with_stages(
    repo_path: &Path,
    config: &mut ShellLaunchConfig,
    on_stage: &mut dyn FnMut(LaunchStage),
) -> Result<ProcessLaunch, String> {
    let worktree = normalize_child_process_path(
        &config
            .working_dir
            .clone()
            .unwrap_or_else(|| repo_path.to_path_buf()),
    );
    if config.working_dir.is_some() {
        config.working_dir = Some(worktree.clone());
    }
    let base_env = if config.runtime_target == gwt_agent::LaunchRuntimeTarget::Docker {
        gwt_agent::LaunchEnvironment::from_base_env(std::iter::empty::<(String, String)>())
    } else {
        gwt_agent::LaunchEnvironment::from_base_env(gwt_agent::environment::host_process_env())
    };
    let mut env = config.env_vars.clone();
    let mut remove_env = config.remove_env.clone();
    base_env.apply_to_parts(&mut env, &mut remove_env);

    if config.runtime_target != gwt_agent::LaunchRuntimeTarget::Docker {
        // SPEC-3151 FR-010: an explicit command override (e.g. the OpenCode
        // setup launcher `bunx opencode-ai@latest auth login`) replaces the
        // detected interactive shell. `detect_shell_program()` is only called
        // when there is no override.
        let shell = if let Some(command) = config.command_override.clone() {
            crate::ShellProgram {
                command,
                args: config.command_args_override.clone().unwrap_or_default(),
            }
        } else {
            let windows_shell = if cfg!(windows) {
                config.windows_shell
            } else {
                None
            };
            match windows_shell {
                Some(windows_shell) => crate::ShellProgram {
                    command: windows_shell_process_command(windows_shell).to_string(),
                    args: interactive_windows_shell_args(windows_shell),
                },
                None => detect_shell_program().map_err(|error| error.to_string())?,
            }
        };
        env.insert(
            "GWT_PROJECT_ROOT".to_string(),
            worktree.display().to_string(),
        );
        install_launch_gwt_bin_env(&mut env, gwt_agent::LaunchRuntimeTarget::Host)?;
        config.env_vars = env.clone();
        return Ok(ProcessLaunch {
            initial_prompt_file: None,
            command: shell.command,
            args: shell.args,
            env,
            remove_env,
            cwd: Some(worktree),
            // Shell panes keep the direct spawn route (SPEC #1921 FR-237).
            resource_policy: None,
            worktree_hold: None,
        });
    }

    on_stage(LaunchStage::DockerCheck);
    let launch = resolve_docker_launch_plan(&worktree, config.docker_service.as_deref())?;
    let runtime =
        gwt_docker::detect::ResolvedContainerRuntime::resolve(&docker_binary_for_launch())?;
    ensure_docker_launch_runtime_ready_for_runtime(&runtime)?;
    ensure_docker_shell_service_ready(
        &launch,
        runtime.kind(),
        config.docker_lifecycle_intent,
        on_stage,
    )?;
    let shell_command = resolve_docker_shell_command(&launch)?;
    env.insert("GWT_PROJECT_ROOT".to_string(), launch.container_cwd.clone());
    install_launch_gwt_bin_env(&mut env, gwt_agent::LaunchRuntimeTarget::Docker)?;
    config.docker_service = Some(launch.service.clone());
    config.env_vars = env.clone();

    let mut args = vec!["compose".to_string()];
    for compose_file in launch.compose_files_for_runtime() {
        args.push("-f".to_string());
        args.push(compose_file.display().to_string());
    }
    args.extend([
        "exec".to_string(),
        "-w".to_string(),
        launch.container_cwd.clone(),
    ]);
    args.extend(docker_compose_exec_env_args(&env));
    args.push(launch.service);
    args.push(shell_command);

    Ok(ProcessLaunch {
        initial_prompt_file: None,
        command: runtime.binary().to_string(),
        args,
        env,
        remove_env: Vec::new(),
        cwd: Some(worktree),
        resource_policy: None,
        worktree_hold: None,
    })
}

pub const WINDOWS_HOST_SHELL_EXPRESSION_ENV: &str = "GWT_WINDOWS_HOST_SHELL_EXPRESSION";

pub fn windows_shell_process_command(shell: gwt_agent::WindowsShellKind) -> &'static str {
    match shell {
        gwt_agent::WindowsShellKind::CommandPrompt => "cmd.exe",
        gwt_agent::WindowsShellKind::WindowsPowerShell => "powershell",
        gwt_agent::WindowsShellKind::PowerShell7 => "pwsh",
    }
}

fn interactive_windows_shell_args(shell: gwt_agent::WindowsShellKind) -> Vec<String> {
    match shell {
        gwt_agent::WindowsShellKind::CommandPrompt => Vec::new(),
        gwt_agent::WindowsShellKind::WindowsPowerShell
        | gwt_agent::WindowsShellKind::PowerShell7 => vec!["-NoLogo".to_string()],
    }
}

pub fn apply_windows_host_shell_wrapper(
    config: &mut gwt_agent::LaunchConfig,
) -> Result<(), String> {
    if config.runtime_target != gwt_agent::LaunchRuntimeTarget::Host {
        return Ok(());
    }
    let Some(shell) = config.windows_shell else {
        return Ok(());
    };

    let normalized = gwt_terminal::pty::normalize_command_for_windows_host_shell(
        &config.command,
        &config.args,
        &config.env_vars,
        &config.remove_env,
    )?;
    config.env_vars = normalized.env;
    // Share the PTY path's pre-spawn backstop: if resolution still landed on a
    // non-PE placeholder stub (no cli-wrapper/native to redirect to), refuse here
    // rather than embed it into the shell expression and surface the Windows
    // 16-bit dialog from inside cmd/PowerShell.
    if let Some(reason) = gwt_terminal::pty::reject_non_pe_executable(&normalized.command) {
        return Err(reason);
    }
    let (command, args) = wrap_windows_host_shell_command(
        shell,
        &normalized.command,
        &normalized.args,
        &mut config.env_vars,
    );
    config.command = command;
    config.args = args;
    Ok(())
}

/// How gwt's own first words to an agent start when its task is in a file.
pub const TASK_IN_A_FILE: &str = "Read the complete initial task from the UTF-8 file";

/// Move the long task out of argv only after the actual worktree is known.
/// The returned guard follows the launch into its runtime, including failures.
pub fn prepare_initial_prompt(
    config: &mut gwt_agent::LaunchConfig,
    worktree: &Path,
) -> Result<Option<std::sync::Arc<tempfile::TempPath>>, String> {
    use std::io::Write as _;

    let Some(prompt) = config.pending_initial_prompt.as_deref() else {
        return Ok(None);
    };
    let directory = worktree.join(".gwt").join("tmp");
    std::fs::create_dir_all(&directory)
        .map_err(|error| format!("create initial prompt directory: {error}"))?;
    let mut file = tempfile::Builder::new()
        .prefix("initial-prompt-")
        .suffix(".txt")
        .tempfile_in(&directory)
        .map_err(|error| format!("create initial prompt file: {error}"))?;
    file.write_all(gwt_core::hidden_text::without_hidden(prompt).as_bytes())
        .map_err(|error| format!("write initial prompt file: {error}"))?;
    let file = std::sync::Arc::new(file.into_temp_path());
    let path = if config.runtime_target == gwt_agent::LaunchRuntimeTarget::Docker {
        // The resolved worktree is mounted at the container's working directory.
        format!(".gwt/tmp/{}", file.file_name().unwrap().to_string_lossy())
    } else {
        file.display().to_string()
    };
    config.append_initial_prompt(format!(
        "{TASK_IN_A_FILE} `{path}`, then follow its instructions."
    ));
    Ok(Some(file))
}

fn wrap_windows_host_shell_command(
    shell: gwt_agent::WindowsShellKind,
    command: &str,
    args: &[String],
    env: &mut HashMap<String, String>,
) -> (String, Vec<String>) {
    let cwd = env.get("GWT_PROJECT_ROOT").map(String::as_str);
    match shell {
        gwt_agent::WindowsShellKind::CommandPrompt => {
            let expression = build_cmd_wrapped_command_expression(command, args, cwd);
            env.insert(WINDOWS_HOST_SHELL_EXPRESSION_ENV.to_string(), expression);
            (
                windows_shell_process_command(shell).to_string(),
                vec![
                    "/d".to_string(),
                    "/v:on".to_string(),
                    "/k".to_string(),
                    format!("%{WINDOWS_HOST_SHELL_EXPRESSION_ENV}%"),
                ],
            )
        }
        gwt_agent::WindowsShellKind::WindowsPowerShell
        | gwt_agent::WindowsShellKind::PowerShell7 => (
            windows_shell_process_command(shell).to_string(),
            vec![
                "-NoLogo".to_string(),
                "-NoProfile".to_string(),
                "-Command".to_string(),
                build_powershell_command_script(command, args, cwd),
            ],
        ),
    }
}

fn sensitive_launch_key(value: &str) -> bool {
    let normalized = value
        .trim_start_matches('-')
        .replace(['-', '_'], "")
        .to_ascii_lowercase();
    normalized == "apikey"
        || normalized == "token"
        || normalized == "authtoken"
        || normalized == "hooktoken"
        || normalized.ends_with("apikey")
        || normalized.ends_with("token")
        || normalized.contains("secret")
}

fn sanitize_launch_display_tokens(command: &str, args: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len() + 1);
    out.push(command.to_string());
    let mut redact_next = false;
    for arg in args {
        if redact_next {
            out.push("[REDACTED]".to_string());
            redact_next = false;
            continue;
        }
        if let Some((key, _value)) = arg.split_once('=') {
            if sensitive_launch_key(key) {
                out.push(format!("{key}=[REDACTED]"));
                continue;
            }
        }
        if sensitive_launch_key(arg) {
            out.push(arg.clone());
            redact_next = true;
            continue;
        }
        out.push(arg.clone());
    }
    out
}

fn quote_display_token_if_needed(value: &str) -> String {
    if value.is_empty() || value.chars().any(char::is_whitespace) {
        format!("\"{}\"", value.replace('"', "\\\""))
    } else {
        value.to_string()
    }
}

fn launch_display_command(command: &str, args: &[String]) -> String {
    let tokens = sanitize_launch_display_tokens(command, args);
    tokens
        .iter()
        .map(|token| {
            let token = gwt_core::process_console::redact_line(token);
            let chars = token.chars().count();
            let token = if chars > 200 {
                format!(
                    "{}...({chars} chars)",
                    token.chars().take(200).collect::<String>()
                )
            } else {
                token
            };
            quote_display_token_if_needed(&token)
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn launch_banner_lines(command: &str, args: &[String], cwd: Option<&str>) -> Vec<String> {
    let mut lines = vec![
        "[gwt] launching agent".to_string(),
        "[gwt] runtime: host".to_string(),
    ];
    if let Some(cwd) = cwd.filter(|value| !value.is_empty()) {
        lines.push(format!("[gwt] cwd: {cwd}"));
    }
    lines.push(format!(
        "[gwt] command: {}",
        launch_display_command(command, args)
    ));
    lines
}

fn escape_cmd_echo_text(value: &str) -> String {
    value
        .replace('^', "^^")
        .replace('!', "^!")
        .replace('&', "^&")
        .replace('|', "^|")
        .replace('<', "^<")
        .replace('>', "^>")
        .replace('%', "^%")
}

fn build_cmd_wrapped_command_expression(
    command: &str,
    args: &[String],
    cwd: Option<&str>,
) -> String {
    let mut parts = launch_banner_lines(command, args, cwd)
        .into_iter()
        .map(|line| format!("echo {}", escape_cmd_echo_text(&line)))
        .collect::<Vec<_>>();
    parts.push(build_cmd_command_expression(command, args));
    parts.push("set GWT_AGENT_EXIT=!ERRORLEVEL!".to_string());
    parts.push("echo.".to_string());
    parts.push("echo [gwt] process exited with status !GWT_AGENT_EXIT!".to_string());
    parts.push("exit !GWT_AGENT_EXIT!".to_string());
    parts.join(" & ")
}

fn escape_cmd_double_quoted(value: &str) -> String {
    value.replace('!', "^!").replace('"', "\"\"")
}

fn quote_cmd_token_if_needed(value: &str) -> String {
    let needs_quotes = value.is_empty()
        || value.chars().any(|c| {
            c.is_whitespace()
                || matches!(c, '&' | '|' | '<' | '>' | '(' | ')' | '^' | '%' | '!' | '"')
        });

    if needs_quotes {
        format!("\"{}\"", escape_cmd_double_quoted(value))
    } else {
        value.to_string()
    }
}

fn build_cmd_command_expression(command: &str, args: &[String]) -> String {
    let requires_call = Path::new(command)
        .extension()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|extension| {
            extension.eq_ignore_ascii_case("cmd") || extension.eq_ignore_ascii_case("bat")
        });
    let mut parts = Vec::with_capacity(args.len() + 1 + usize::from(requires_call));
    if requires_call {
        parts.push("call".to_string());
    }
    parts.push(quote_cmd_token_if_needed(command));
    parts.extend(args.iter().map(|arg| quote_cmd_token_if_needed(arg)));
    parts.join(" ")
}

fn quote_powershell_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// Escape an argument for PowerShell's Legacy native command argument
/// passing so the child's MSVCRT command-line parser reconstructs the
/// original string (SPEC-2014 FR-105).
///
/// Legacy passing places the argument on the raw command line, wrapping it
/// in double quotes only when it contains whitespace and never escaping
/// embedded quotes. Unescaped `"` then toggle quoting in the child parser
/// and disappear: `{"fastMode":true}` arrives as `{fastMode:true}` and
/// Claude Code exits with `Error: Invalid JSON provided to --settings`.
/// Batch targets (`.cmd`/`.bat` such as npx.cmd) always use Legacy passing,
/// even under pwsh 7.3+'s `Windows` mode.
///
/// Only embedded quotes need help: a backslash run before each `"` is
/// doubled and the quote emitted as `\"`. Trailing backslashes are left
/// alone — Legacy passing already doubles a trailing run itself when it
/// wraps whitespace arguments (probe-verified on pwsh 7 and PS 5.1).
fn escape_native_arg_for_legacy_passing(value: &str) -> String {
    if !value.contains('"') {
        return value.to_string();
    }
    let mut out = String::with_capacity(value.len() + 8);
    let mut pending_backslashes = 0usize;
    for ch in value.chars() {
        match ch {
            '\\' => pending_backslashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', pending_backslashes * 2 + 1));
                out.push('"');
                pending_backslashes = 0;
            }
            other => {
                out.extend(std::iter::repeat_n('\\', pending_backslashes));
                pending_backslashes = 0;
                out.push(other);
            }
        }
    }
    out.extend(std::iter::repeat_n('\\', pending_backslashes));
    out
}

fn build_powershell_command_script(command: &str, args: &[String], cwd: Option<&str>) -> String {
    let mut parts = Vec::with_capacity(args.len() + 1);
    parts.push(quote_powershell_literal(command));
    parts.extend(
        args.iter()
            .map(|arg| quote_powershell_literal(&escape_native_arg_for_legacy_passing(arg))),
    );
    // Pin Legacy passing so the escaping above is deterministic across
    // PowerShell versions and target kinds (.exe vs .cmd). Windows
    // PowerShell 5.1 ignores the assignment and is Legacy-only anyway.
    let mut script = vec!["$PSNativeCommandArgumentPassing = 'Legacy'".to_string()];
    script.extend(
        launch_banner_lines(command, args, cwd)
            .into_iter()
            .map(|line| format!("Write-Host {}", quote_powershell_literal(&line))),
    );
    script.push(format!("& {}", parts.join(" ")));
    script.push(
        "$gwtExitCode = if ($null -ne $LASTEXITCODE) { $LASTEXITCODE } elseif ($?) { 0 } else { 1 }"
            .to_string(),
    );
    script.push("Write-Host ''".to_string());
    script.push("Write-Host \"[gwt] process exited with status $gwtExitCode\"".to_string());
    script.push("exit $gwtExitCode".to_string());
    script.join("; ")
}

#[cfg(any(test, feature = "test-gh-guard"))]
pub fn command_matches_runner(command: &str, runner: &str) -> bool {
    let path = Path::new(command);
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .or_else(|| path.file_name().and_then(|name| name.to_str()))
        .is_some_and(|name| name.eq_ignore_ascii_case(runner))
}

pub fn ensure_docker_launch_runtime_ready_for_runtime(
    runtime: &gwt_docker::detect::ResolvedContainerRuntime,
) -> Result<(), String> {
    ensure_docker_launch_runtime_ready_with(runtime.binary(), || {
        gwt_docker::launch_preflight_for_resolved_runtime(runtime)
    })
}

fn ensure_docker_launch_runtime_ready_with(
    attempted_binary: &str,
    preflight: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let path = std::env::var("PATH").unwrap_or_default();
    tracing::info!(
        target: "gwt::launch::preflight",
        runtime_target = "docker",
        attempted_binary,
        path = %path,
        "docker preflight started"
    );
    let result = preflight();
    match &result {
        Ok(()) => {
            tracing::info!(
                target: "gwt::launch::preflight",
                runtime_target = "docker",
                outcome = "ready",
                attempted_binary,
                "docker preflight completed"
            );
        }
        Err(error) => {
            tracing::error!(
                target: "gwt::launch::preflight",
                runtime_target = "docker",
                outcome = "failed",
                attempted_binary,
                path = %path,
                error = %error,
                "docker preflight failed"
            );
        }
    }
    result
}

pub fn install_launch_gwt_bin_env(
    env_vars: &mut HashMap<String, String>,
    runtime_target: gwt_agent::LaunchRuntimeTarget,
) -> Result<(), String> {
    let current_exe = std::env::current_exe().map_err(|error| format!("current_exe: {error}"))?;
    // First, so that the directory of gwtd stays in front of it.
    if runtime_target == gwt_agent::LaunchRuntimeTarget::Host {
        crate::gwtctl::offer(env_vars);
    }
    install_launch_gwt_bin_env_with_lookup(env_vars, runtime_target, &current_exe, |command| {
        which::which(command).ok()
    })
}

pub fn install_launch_gwt_bin_env_with_lookup(
    env_vars: &mut HashMap<String, String>,
    runtime_target: gwt_agent::LaunchRuntimeTarget,
    current_exe: &Path,
    lookup: impl FnOnce(&str) -> Option<PathBuf>,
) -> Result<(), String> {
    let gwt_bin = match runtime_target {
        gwt_agent::LaunchRuntimeTarget::Docker => DOCKER_GWTD_BIN_PATH.to_string(),
        gwt_agent::LaunchRuntimeTarget::Host => {
            gwt_agent::resolve_public_gwt_bin_with_lookup(current_exe, lookup)
                .to_string_lossy()
                .into_owned()
        }
    };
    match runtime_target {
        gwt_agent::LaunchRuntimeTarget::Docker => {
            env_vars.insert(gwt_agent::session::GWT_BIN_PATH_ENV.to_string(), gwt_bin);
        }
        gwt_agent::LaunchRuntimeTarget::Host => {
            env_vars
                .entry(gwt_agent::session::GWT_BIN_PATH_ENV.to_string())
                .or_insert(gwt_bin);
        }
    }
    if let Some(resolved) = env_vars.get(gwt_agent::session::GWT_BIN_PATH_ENV).cloned() {
        if let Some(parent) = Path::new(&resolved).parent() {
            match runtime_target {
                gwt_agent::LaunchRuntimeTarget::Docker => {
                    gwt_agent::prepare::prepend_posix_dir_to_path(env_vars, parent);
                }
                gwt_agent::LaunchRuntimeTarget::Host => {
                    gwt_agent::prepare::prepend_dir_to_path(env_vars, parent);
                }
            }
        }
    }
    Ok(())
}

pub fn usable_worktree_path_for_branch(
    worktrees: &[gwt_git::WorktreeInfo],
    branch_name: &str,
) -> Option<PathBuf> {
    worktrees
        .iter()
        .find(|worktree| {
            worktree.branch.as_deref() == Some(branch_name) && usable_worktree_entry(worktree)
        })
        .map(|worktree| worktree.path.clone())
}

pub fn worktrees_have_stale_branch_entry(
    worktrees: &[gwt_git::WorktreeInfo],
    branch_name: &str,
) -> bool {
    worktrees.iter().any(|worktree| {
        worktree.branch.as_deref() == Some(branch_name) && !usable_worktree_entry(worktree)
    })
}

pub fn usable_worktree_entry(worktree: &gwt_git::WorktreeInfo) -> bool {
    !worktree.prunable && worktree.path.exists()
}

/// SPEC-3214 (codex #3237): whether a worktree-relative status `entry` is a
/// gwt MERGED hook config (`.claude/settings.local.json` / `.codex/hooks.json`)
/// that currently holds ONLY gwt-generated content, and so is safe to reap
/// along with an ephemeral intake worktree. A user edit (an extra key or a
/// non-managed hook) makes it non-disposable. Bridges `gwt-git`'s teardown
/// probe (which cannot depend on `gwt-skills`) to the managed-hook semantics.
pub fn intake_hook_config_is_disposable(worktree: &Path, entry: &str) -> bool {
    crate::managed_assets::managed_hook_config_is_disposable(worktree, entry)
}

pub fn first_available_worktree_path(
    preferred_path: &Path,
    worktrees: &[gwt_git::WorktreeInfo],
) -> Option<PathBuf> {
    if !worktree_path_is_occupied(preferred_path, worktrees) && !preferred_path.exists() {
        return Some(preferred_path.to_path_buf());
    }

    for suffix in 2usize.. {
        let candidate = suffixed_worktree_path(preferred_path, suffix)?;
        if !worktree_path_is_occupied(&candidate, worktrees) && !candidate.exists() {
            return Some(candidate);
        }
    }

    None
}

pub fn suffixed_worktree_path(path: &Path, suffix: usize) -> Option<PathBuf> {
    let file_name = path.file_name()?.to_str()?;
    let mut candidate = path.to_path_buf();
    candidate.set_file_name(format!("{file_name}-{suffix}"));
    Some(candidate)
}

pub fn worktree_path_is_occupied(path: &Path, worktrees: &[gwt_git::WorktreeInfo]) -> bool {
    worktrees
        .iter()
        .any(|worktree| same_worktree_path(&worktree.path, path))
}

pub fn same_worktree_path(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }

    match (std::fs::canonicalize(left), std::fs::canonicalize(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

pub fn origin_remote_ref(branch_name: &str) -> String {
    if let Some(ref_name) = branch_name.strip_prefix("refs/remotes/") {
        ref_name.to_string()
    } else if branch_name.starts_with("origin/") {
        branch_name.to_string()
    } else {
        format!("origin/{branch_name}")
    }
}

pub fn local_branch_exists(repo_path: &Path, branch_name: &str) -> Result<bool, String> {
    let output = gwt_core::process::hidden_command("git")
        .args([
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch_name}"),
        ])
        .current_dir(repo_path)
        .output()
        .map_err(|err| format!("git show-ref --verify refs/heads/{branch_name}: {err}"))?;
    match output.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(format!(
            "git show-ref --verify refs/heads/{branch_name} in {} failed with status {}: {}",
            repo_path.display(),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )),
    }
}

pub fn normalize_recent_project_path(path: &Path) -> PathBuf {
    let Ok(layout_root) = gwt_git::worktree::main_worktree_root(path) else {
        return path.to_path_buf();
    };
    if is_bare_repo_dir(&layout_root) {
        layout_root
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| path.to_path_buf())
    } else {
        layout_root
    }
}

fn is_bare_repo_dir(path: &Path) -> bool {
    path.join("HEAD").exists() && path.join("objects").exists() && path.join("refs").exists()
}

pub fn normalize_branch_name(branch_name: &str) -> String {
    if let Some(name) = branch_name.strip_prefix("refs/remotes/") {
        return name.strip_prefix("origin/").unwrap_or(name).to_string();
    }
    if let Some(name) = branch_name.strip_prefix("origin/") {
        return name.to_string();
    }
    branch_name.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, time::Duration};
    use tempfile::tempdir;

    fn test_path(entries: &[&str]) -> String {
        std::env::join_paths(entries.iter().map(Path::new))
            .expect("join test PATH entries")
            .to_string_lossy()
            .into_owned()
    }

    fn posix_path_entries(path: &str) -> Vec<&str> {
        path.split(':').collect()
    }

    #[cfg(windows)]
    fn sample_windows_shell_launch_config() -> gwt_agent::LaunchConfig {
        let mut config = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::ClaudeCode)
            .working_dir("E:/gwt/develop")
            .build();
        config.command = "bunx".to_string();
        config.args = vec![
            "@anthropic-ai/claude-code@latest".to_string(),
            "--print".to_string(),
        ];
        config.env_vars = HashMap::from([("TERM".to_string(), "xterm-256color".to_string())]);
        config.working_dir = Some(PathBuf::from("E:/gwt/develop"));
        config.runtime_target = gwt_agent::LaunchRuntimeTarget::Host;
        config.docker_lifecycle_intent = gwt_agent::DockerLifecycleIntent::Connect;
        config
    }

    #[cfg_attr(windows, allow(dead_code))]
    fn probe_success() -> gwt_agent::HostRunnerProbeOutcome {
        gwt_agent::HostRunnerProbeOutcome {
            success: true,
            exit_code: Some(0),
            stdout: String::new(),
            stderr: String::new(),
            timed_out: false,
            error: None,
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn checked_host_runner_uses_descriptor_version_argv_for_copilot() {
        let mut config = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Copilot).build();
        config.command = "/usr/local/bin/gh".to_string();
        let original_args = config.args.clone();
        let mut probes = Vec::new();

        let report = gwt_agent::resolve_host_runner_health_checked_with_probe(
            &mut config,
            |_kind, command, args, _env, _remove_env, _cwd| {
                probes.push((command.to_string(), args));
                probe_success()
            },
        )
        .expect("healthy Copilot direct runner");

        assert_eq!(report.version_output, None);
        assert_eq!(probes.len(), 1);
        assert_eq!(probes[0].0, "/usr/local/bin/gh");
        assert_eq!(
            probes[0].1,
            vec!["copilot".to_string(), "--version".to_string()]
        );
        assert_eq!(config.args, original_args);
    }

    pub(super) fn run_git(repo: &Path, args: &[&str]) {
        let output = gwt_core::process::hidden_command("git")
            .args(args)
            .current_dir(repo)
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {args:?} failed\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
    }

    fn git_status(repo: &Path, args: &[&str]) -> bool {
        gwt_core::process::hidden_command("git")
            .args(args)
            .current_dir(repo)
            .status()
            .expect("git status")
            .success()
    }

    pub(super) fn init_launch_test_repo(root: &Path) -> PathBuf {
        let origin = root.join("origin.git");
        let repo = root.join("repo");
        run_git(root, &["init", "--bare", origin.to_str().unwrap()]);
        run_git(
            root,
            &[
                "clone",
                "--config",
                "core.autocrlf=false",
                origin.to_str().unwrap(),
                repo.to_str().unwrap(),
            ],
        );
        run_git(&repo, &["config", "user.email", "gwt@example.invalid"]);
        run_git(&repo, &["config", "user.name", "gwt"]);
        run_git(&repo, &["checkout", "-qb", "develop"]);
        fs::write(repo.join("README.md"), "develop\n").expect("write readme");
        run_git(&repo, &["add", "README.md"]);
        run_git(&repo, &["commit", "-m", "seed develop"]);
        run_git(&repo, &["push", "-u", "origin", "develop"]);
        run_git(&origin, &["symbolic-ref", "HEAD", "refs/heads/develop"]);
        run_git(&repo, &["remote", "set-head", "origin", "-a"]);
        repo
    }

    #[test]
    fn monitor_review_isolated_during_wait_and_merge_idle() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = init_launch_test_repo(temp.path());
        let head_sha = |path: &Path| {
            let head = gwt_core::process::hidden_command("git")
                .args(["rev-parse", "HEAD"])
                .current_dir(path)
                .output()
                .unwrap();
            assert!(head.status.success());
            String::from_utf8(head.stdout).unwrap().trim().to_string()
        };
        let reviewed_sha = head_sha(&repo);
        // The owner moves on while the review remains bound to the PR head.
        run_git(
            &repo,
            &[
                "commit",
                "--allow-empty",
                "-m",
                "owner delivery bookkeeping",
            ],
        );
        let owner_event = repo.join(".gwt/work/events/owner.jsonl");
        fs::create_dir_all(owner_event.parent().unwrap()).unwrap();
        fs::write(&owner_event, "owner event\n").unwrap();
        let before = fs::read(&owner_event).unwrap();
        for phase in [
            crate::AutonomousPhase::Delivering,
            crate::AutonomousPhase::Merged,
        ] {
            let mut record = crate::AutonomousIssueRecord::new(42);
            record.phase = phase;
            let mut monitor = crate::SchedulerState::with_prefs(
                crate::SchedulerConfig::default(),
                crate::SchedulerPrefs {
                    autonomous_records: vec![record],
                    launched_issues: vec![crate::SchedulerLaunchedIssue {
                        issue_number: 42,
                        window_id: "owner".to_string(),
                    }],
                    ..Default::default()
                },
            );
            if phase == crate::AutonomousPhase::Delivering {
                let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
                assert!(matches!(
                    monitor.declare_autonomous_wait(42, "CI", "PR merged", &now),
                    crate::AutonomousWaitOutcome::Declared { .. }
                ));
            }
            let prefs_path = crate::scheduler_prefs_path_for_repo_path(&repo);
            crate::save_scheduler_prefs(&prefs_path, &monitor.prefs()).unwrap();
            let prefs_before = fs::read(&prefs_path).unwrap();
            let config = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex)
                .working_dir(&repo)
                .branch("work/issue-42")
                .build();
            let mut request = crate::LaunchWizardLaunchRequest::Agent(Box::new(config));
            request.set_review_dispatch_context(&reviewed_sha);
            let crate::LaunchWizardLaunchRequest::Agent(mut config) = request else {
                unreachable!()
            };
            resolve_launch_worktree(&repo, &mut config).expect("review never waits on the owner");
            let review_path = config.working_dir.as_ref().unwrap();
            assert!(!same_worktree_path(review_path, &repo));
            let review_repo = gwt_git::Repository::discover(review_path).unwrap();
            assert_eq!(review_repo.current_branch().unwrap(), None);
            assert_eq!(head_sha(review_path), reviewed_sha);
            assert!(git_status(review_path, &["diff", "--quiet"]));
            assert_eq!(fs::read(&owner_event).unwrap(), before);
            assert_eq!(fs::read(&prefs_path).unwrap(), prefs_before);
            assert!(!review_path.join(".gwt/work/events/owner.jsonl").exists());
        }
    }

    /// Issue #3910: the worktree-local provider config env for a resolved
    /// worktree, keyed by env name.
    fn worktree_config_env(config: &gwt_agent::LaunchConfig) -> Vec<(String, String)> {
        let mut env: Vec<(String, String)> = config
            .env_vars
            .iter()
            .filter(|(key, _)| {
                matches!(
                    key.as_str(),
                    "OPENCLAW_CONFIG_PATH"
                        | "OPENCLAW_INCLUDE_ROOTS"
                        | "OPENCODE_CONFIG_DIR"
                        | "OPENCODE_CONFIG"
                        | "HERMES_HOME"
                )
            })
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        env.sort();
        env
    }

    fn expected_worktree_config_env(
        agent_id: &gwt_agent::AgentId,
        worktree: &Path,
    ) -> Vec<(String, String)> {
        let at = |rel: &str| worktree.join(rel).to_string_lossy().into_owned();
        let mut env = match agent_id {
            gwt_agent::AgentId::OpenClaw => vec![
                (
                    "OPENCLAW_CONFIG_PATH".to_string(),
                    at(".gwt/openclaw/openclaw.json"),
                ),
                ("OPENCLAW_INCLUDE_ROOTS".to_string(), at(".gwt/openclaw")),
            ],
            gwt_agent::AgentId::OpenCode => vec![
                ("OPENCODE_CONFIG_DIR".to_string(), at(".gwt/opencode")),
                (
                    "OPENCODE_CONFIG".to_string(),
                    at(".gwt/opencode/skip-permissions.json"),
                ),
            ],
            gwt_agent::AgentId::Hermes => vec![("HERMES_HOME".to_string(), at(".gwt/hermes"))],
            other => panic!("no worktree config env for {other:?}"),
        };
        env.sort();
        env
    }

    fn worktree_config_agents() -> [gwt_agent::AgentId; 3] {
        [
            gwt_agent::AgentId::OpenClaw,
            gwt_agent::AgentId::OpenCode,
            gwt_agent::AgentId::Hermes,
        ]
    }

    #[test]
    fn ephemeral_launch_applies_worktree_config_env_after_resolution() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = init_launch_test_repo(temp.path());
        for agent_id in worktree_config_agents() {
            let mut config = gwt_agent::AgentLaunchBuilder::new(agent_id.clone())
                .skip_permissions(true)
                .ephemeral(None)
                .build();
            assert!(worktree_config_env(&config).is_empty());
            resolve_launch_worktree(&repo, &mut config).expect("resolve ephemeral worktree");
            let worktree = config.working_dir.clone().expect("ephemeral worktree");
            assert_eq!(
                worktree_config_env(&config),
                expected_worktree_config_env(&agent_id, &worktree),
                "{agent_id:?}"
            );
        }
    }

    #[test]
    fn new_branch_launch_applies_worktree_config_env_after_resolution() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = init_launch_test_repo(temp.path());
        for (index, agent_id) in worktree_config_agents().into_iter().enumerate() {
            let mut config = gwt_agent::AgentLaunchBuilder::new(agent_id.clone())
                .skip_permissions(true)
                .branch(format!("feature/config-env-{index}"))
                .base_branch("develop")
                .build();
            assert!(worktree_config_env(&config).is_empty());
            resolve_launch_worktree(&repo, &mut config).expect("resolve new branch worktree");
            let worktree = config.working_dir.clone().expect("new branch worktree");
            assert!(!same_worktree_path(&worktree, &repo));
            assert_eq!(
                worktree_config_env(&config),
                expected_worktree_config_env(&agent_id, &worktree),
                "{agent_id:?}"
            );
        }
    }

    /// repository-browser-window FR-097, AC-051: a list can be older than
    /// GitHub, and the branch it offers can be gone when it is started.
    #[test]
    fn a_chosen_branch_that_is_gone_is_not_made_anew() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = init_launch_test_repo(temp.path());
        let git = |args: &[&str]| {
            gwt_core::process::hidden_command("git")
                .args(args)
                .current_dir(&repo)
                .status()
                .expect("run git")
                .success()
        };
        // As an earlier fetch left it; `origin` does not have it anymore.
        assert!(git(&[
            "update-ref",
            "refs/remotes/origin/topic/gone",
            "origin/develop"
        ]));
        let mut working_dir = None;

        let refused = resolve_launch_worktree_request(
            &repo,
            Some("topic/gone"),
            &mut None,
            &mut working_dir,
            &mut HashMap::new(),
        )
        .expect_err("the branch is gone");

        assert!(refused.contains("no longer on GitHub"));
        assert_eq!(working_dir, None);
        assert!(!git(&[
            "rev-parse",
            "--verify",
            "--quiet",
            "refs/heads/topic/gone"
        ]));
    }

    /// Issue #7670: creating the remote work branch took 106 seconds on a
    /// loaded host and spent the whole launch deadline. The launch must
    /// materialize its worktree without waiting for that push.
    #[test]
    fn new_work_branch_launch_does_not_wait_for_slow_remote_branch_push() {
        // Issue #7714: the background push spawns `git` (and its hook `sh`)
        // through the process-wide PATH. Parallel tests swap PATH under the
        // env lock (e.g. to an empty value or a fake git), so the push must
        // run while this test holds that lock or it can fail to publish.
        let _env = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = init_launch_test_repo(temp.path());
        let origin = temp.path().join("origin.git");
        let markers = temp.path().join("push-markers");
        fs::create_dir_all(&markers).expect("marker dir");
        // The fake slow push: git runs pre-push before contacting the remote.
        // It holds the push until the test releases it. `finished` is written
        // only after the release, and the release happens only after the
        // launch returned, so the verdict is the order of events, never a
        // wall-clock limit (Issue #7710). The ~300s self-exit writes a
        // separate `abandoned` marker and only cleans up a hook the test
        // could not release; the guard below releases it if the test panics.
        let hook = repo.join(".git").join("hooks").join("pre-push");
        fs::create_dir_all(hook.parent().unwrap()).expect("hooks dir");
        struct ReleaseOnDrop(PathBuf);
        impl Drop for ReleaseOnDrop {
            fn drop(&mut self) {
                let _ = fs::write(&self.0, "");
            }
        }
        let _release_guard = ReleaseOnDrop(markers.join("release"));
        fs::write(
            &hook,
            format!(
                "#!/bin/sh\ndir='{}'\n: > \"$dir/started\"\ni=0\nwhile [ ! -f \"$dir/release\" ]; do\n  i=$((i+1))\n  if [ $i -gt 3000 ]; then : > \"$dir/abandoned\"; exit 1; fi\n  sleep 0.1\ndone\n: > \"$dir/finished\"\nexit 0\n",
                markers.display().to_string().replace('\\', "/")
            ),
        )
        .expect("write pre-push hook");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).expect("chmod hook");
        }
        let branch = "work/issue-7670";
        let remote_branch_exists = || {
            gwt_core::process::hidden_command("git")
                .args([
                    "show-ref",
                    "--verify",
                    "--quiet",
                    "refs/heads/work/issue-7670",
                ])
                .current_dir(&origin)
                .status()
                .expect("show-ref on origin")
                .success()
        };
        let git_stdout = |cwd: &Path, args: &[&str]| {
            let output = gwt_core::process::hidden_command("git")
                .args(args)
                .current_dir(cwd)
                .output()
                .expect("run git");
            assert!(output.status.success(), "git {args:?} failed");
            String::from_utf8_lossy(&output.stdout).trim().to_string()
        };

        let mut base_branch = Some("origin/develop".to_string());
        let mut working_dir = None;
        let mut env_vars = HashMap::new();
        resolve_launch_worktree_request(
            &repo,
            Some(branch),
            &mut base_branch,
            &mut working_dir,
            &mut env_vars,
        )
        .expect("launch must not depend on the remote branch push");

        let worktree = working_dir.expect("materialized worktree");
        assert!(
            !markers.join("finished").exists() && !markers.join("abandoned").exists(),
            "the launch returned only after the remote branch push ended"
        );
        assert!(
            !remote_branch_exists(),
            "the push is still held by the fake"
        );
        assert_eq!(git_stdout(&worktree, &["branch", "--show-current"]), branch);
        assert_eq!(
            git_stdout(&worktree, &["rev-parse", "HEAD"]),
            git_stdout(&repo, &["rev-parse", "origin/develop"])
        );
        // The branch already targets its own remote name, so the agent's first
        // push publishes it even if the background publication is lost.
        assert_eq!(
            git_stdout(&repo, &["config", "--get", "branch.work/issue-7670.remote"]),
            "origin"
        );
        assert_eq!(
            git_stdout(&repo, &["config", "--get", "branch.work/issue-7670.merge"]),
            "refs/heads/work/issue-7670"
        );

        fs::write(markers.join("release"), "").expect("release the push");
        // Issue #7723: wait for this launch's own publication only. The launch
        // registers it under the main worktree root it resolved.
        let main_repo = gwt_git::worktree::main_worktree_root(&repo).expect("main worktree root");
        let publication =
            gwt_git::WorktreeManager::new(main_repo).wait_for_remote_branch_publication(branch);
        assert!(
            publication.is_ok(),
            "the background publication failed: {publication:?}"
        );
        assert!(
            markers.join("started").exists(),
            "the push ran after launch"
        );
        assert!(
            remote_branch_exists(),
            "the remote branch is published later"
        );
        assert_eq!(
            git_stdout(
                &worktree,
                &[
                    "rev-parse",
                    "--abbrev-ref",
                    "--symbolic-full-name",
                    "@{upstream}"
                ]
            ),
            "origin/work/issue-7670"
        );
    }

    /// launch-wizard AC-131: work started by hand puts nothing on GitHub until
    /// there is something to push, and that push needs no extra words.
    #[test]
    fn work_started_by_hand_gets_its_github_branch_with_its_first_push() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = init_launch_test_repo(temp.path());
        let on_github = |branch: &str| {
            let name = format!("refs/heads/{branch}");
            gwt_core::process::hidden_command("git")
                .args(["show-ref", "--verify", "--quiet", &name])
                .current_dir(temp.path().join("origin.git"))
                .status()
                .unwrap()
                .success()
        };
        let main_repo = gwt_git::worktree::main_worktree_root(&repo).unwrap();
        for branch in ["work/20261227-1127", "feature/by-hand"] {
            let mut base_branch = Some("origin/develop".to_string());
            let mut working_dir = None;
            resolve_launch_worktree_request(
                &repo,
                Some(branch),
                &mut base_branch,
                &mut working_dir,
                &mut HashMap::new(),
            )
            .unwrap();
            gwt_git::WorktreeManager::new(&main_repo)
                .wait_for_remote_branch_publication(branch)
                .unwrap();
            assert!(!on_github(branch), "{branch}");

            let worktree = working_dir.unwrap();
            run_git(
                &worktree,
                &["commit", "--allow-empty", "-m", "first of its own"],
            );
            run_git(&worktree, &["push"]);
            assert!(on_github(branch), "{branch}");
        }
    }

    #[test]
    fn existing_branch_launch_keeps_worktree_config_env() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = init_launch_test_repo(temp.path());
        for agent_id in worktree_config_agents() {
            let mut config = gwt_agent::AgentLaunchBuilder::new(agent_id.clone())
                .skip_permissions(true)
                .working_dir(&repo)
                .branch("develop")
                .build();
            let built = worktree_config_env(&config);
            assert_eq!(
                built,
                expected_worktree_config_env(&agent_id, config.working_dir.as_ref().unwrap()),
                "{agent_id:?}"
            );
            resolve_launch_worktree(&repo, &mut config).expect("resolve existing worktree");
            assert_eq!(worktree_config_env(&config), built, "{agent_id:?}");
        }
    }

    #[test]
    fn launch_worktree_materialization_waits_for_same_branch_lock() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = init_launch_test_repo(temp.path());
        let branch = "work/issue-serial";
        run_git(&repo, &["branch", branch, "origin/develop"]);
        let existing_worktree = temp.path().join("existing-worktree");
        run_git(
            &repo,
            &[
                "worktree",
                "add",
                existing_worktree.to_str().unwrap(),
                branch,
            ],
        );

        let main_repo = gwt_git::worktree::main_worktree_root(&repo).expect("main repo");
        let repo_hash = gwt_core::repo_hash::compute_path_hash(&main_repo);
        let lock_dir = gwt_core::paths::gwt_home().join("locks/launch-worktree-materialization");
        fs::create_dir_all(&lock_dir).expect("lock dir");
        let branch_digest = format!(
            "{:x}",
            <sha2::Sha256 as sha2::Digest>::digest(branch.as_bytes())
        );
        let lock_path = lock_dir.join(format!("{repo_hash}-{}.lock", &branch_digest[..16]));
        assert_eq!(
            launch_worktree_materialization_lock_path(&main_repo, branch),
            lock_path
        );
        assert_ne!(
            launch_worktree_materialization_lock_path(&main_repo, "work/issue-other"),
            lock_path,
            "different branches must not share the materialization lock"
        );
        let lock = fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
            .expect("lock file");
        gwt_core::operation_deadline::lock_exclusive(&lock).expect("hold materialization lock");
        let contention = materialization_lock_contention::observe();

        let (tx, rx) = std::sync::mpsc::channel();
        let repo_for_thread = repo.clone();
        let branch_for_thread = branch.to_string();
        let gwt_home_for_thread = temp.path().to_path_buf();
        let handle = std::thread::spawn(move || {
            let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(&gwt_home_for_thread);
            let mut base_branch = Some("origin/develop".to_string());
            let mut working_dir = None;
            let mut env_vars = HashMap::new();
            let result = resolve_launch_worktree_request(
                &repo_for_thread,
                Some(&branch_for_thread),
                &mut base_branch,
                &mut working_dir,
                &mut env_vars,
            );
            tx.send((result, working_dir)).expect("send result");
        });

        // Wait for the causal event "the resolver found our lock contended",
        // not for an elapsed time (SPEC #4740). A resolver that finishes
        // first ignored the lock. Only the runner's per-test timeout bounds a
        // wedged resolver.
        loop {
            if contention.try_iter().any(|path| path == lock_path) {
                break;
            }
            if let Ok(outcome) = rx.try_recv() {
                panic!("resolver ignored the same branch materialization lock: {outcome:?}");
            }
            // test-hygiene: allow-short-duration polling interval; ordering comes from the contention event
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            rx.try_recv().is_err(),
            "resolver must stay blocked while the lock is held"
        );
        fs2::FileExt::unlock(&lock).expect("release materialization lock");
        // The resolver's post-lock work (origin fetch, base freshness) is real
        // git I/O, so the wait has no elapsed-time bound of its own.
        let (result, working_dir) = rx.recv().expect("resolver completes after lock release");
        result.expect("existing worktree is reusable");
        assert!(working_dir
            .as_deref()
            .is_some_and(|path| { same_worktree_path(path, &existing_worktree) }));
        handle.join().expect("resolver thread");
    }

    #[test]
    fn fresh_launch_inherits_issue_branch_with_unique_commits() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = init_launch_test_repo(temp.path());
        let branch = "work/issue-unique";
        let scratch = temp.path().join("scratch");
        run_git(
            &repo,
            &[
                "worktree",
                "add",
                "-b",
                branch,
                scratch.to_str().unwrap(),
                "origin/develop",
            ],
        );
        fs::write(scratch.join("unique.txt"), "preserve me\n").expect("write unique file");
        run_git(&scratch, &["add", "unique.txt"]);
        run_git(&scratch, &["commit", "-m", "unique work"]);
        run_git(&scratch, &["push", "-u", "origin", branch]);
        let remote_head = gwt_core::process::hidden_command("git")
            .args(["rev-parse", branch])
            .current_dir(&repo)
            .output()
            .expect("remote unique head");
        assert!(remote_head.status.success());
        let remote_head = String::from_utf8_lossy(&remote_head.stdout)
            .trim()
            .to_string();
        run_git(&repo, &["worktree", "remove", scratch.to_str().unwrap()]);
        run_git(&repo, &["branch", "-f", branch, "origin/develop"]);
        let local_head = gwt_core::process::hidden_command("git")
            .args(["rev-parse", branch])
            .current_dir(&repo)
            .output()
            .expect("local commitless head");
        assert!(local_head.status.success());
        let local_head = String::from_utf8_lossy(&local_head.stdout)
            .trim()
            .to_string();
        assert_ne!(local_head, remote_head, "fixture requires divergent refs");

        let main_repo = gwt_git::worktree::main_worktree_root(&repo).expect("main repo");
        let residual_path = gwt_git::worktree::sibling_worktree_path(&main_repo, branch);
        fs::create_dir_all(&residual_path).expect("residual directory");
        fs::write(residual_path.join("sentinel.txt"), "keep\n").expect("residual sentinel");

        let mut base_branch = Some("origin/develop".to_string());
        let mut working_dir = None;
        let mut env_vars = HashMap::new();
        resolve_launch_worktree_request(
            &repo,
            Some(branch),
            &mut base_branch,
            &mut working_dir,
            &mut env_vars,
        )
        .expect("unique commits must be inherited, not refused (Issue #4074 AC-2)");

        let working_dir = working_dir.expect("inherited worktree");
        assert_eq!(
            env_vars.get("GWT_PROJECT_ROOT").map(String::as_str),
            Some(working_dir.display().to_string().as_str())
        );
        assert_eq!(
            fs::read_to_string(residual_path.join("sentinel.txt")).expect("preserved sentinel"),
            "keep\n"
        );
        // The launch lands on the ref that carries the unique commits, so the
        // relaunched agent sees its own pushed work instead of redoing it.
        let inherited_head = gwt_core::process::hidden_command("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&working_dir)
            .output()
            .expect("inherited head");
        assert!(inherited_head.status.success());
        assert_eq!(
            String::from_utf8_lossy(&inherited_head.stdout).trim(),
            remote_head,
            "inherited launch must fast-forward the stale local ref (was {local_head})"
        );
        assert_eq!(
            fs::read_to_string(working_dir.join("unique.txt")).expect("inherited unique file"),
            "preserve me\n"
        );
        let preserved_remote_head = gwt_core::process::hidden_command("git")
            .args(["rev-parse", "origin/work/issue-unique"])
            .current_dir(&repo)
            .output()
            .expect("preserved remote branch head");
        assert!(preserved_remote_head.status.success());
        assert_eq!(
            String::from_utf8_lossy(&preserved_remote_head.stdout).trim(),
            remote_head
        );
    }

    #[test]
    fn fresh_launch_inherits_usable_issue_worktree_with_unique_commits() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = init_launch_test_repo(temp.path());
        let branch = "work/issue-usable-unique";
        let worktree = temp.path().join("existing-worktree");
        run_git(
            &repo,
            &[
                "worktree",
                "add",
                "-b",
                branch,
                worktree.to_str().unwrap(),
                "origin/develop",
            ],
        );
        fs::write(worktree.join("unique.txt"), "preserve me\n").expect("write unique file");
        run_git(&worktree, &["add", "unique.txt"]);
        run_git(&worktree, &["commit", "-m", "unique work"]);

        let mut base_branch = Some("origin/develop".to_string());
        let mut working_dir = None;
        let mut env_vars = HashMap::new();
        resolve_launch_worktree_request(
            &repo,
            Some(branch),
            &mut base_branch,
            &mut working_dir,
            &mut env_vars,
        )
        .expect("an unheld worktree with unique commits is inherited (Issue #4074 AC-2)");

        assert!(working_dir
            .as_deref()
            .is_some_and(|path| same_worktree_path(path, &worktree)));
        assert_eq!(
            fs::read_to_string(worktree.join("unique.txt")).expect("preserved worktree"),
            "preserve me\n"
        );
    }

    /// The pushed work reaches the files as well as the branch. A ref that moved
    /// alone would leave a staged change that undoes it.
    #[test]
    fn fresh_launch_brings_a_checkout_that_is_behind_up_with_its_files() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = init_launch_test_repo(temp.path());
        let branch = "work/issue-behind";
        let worktree = temp.path().join("existing-worktree");
        run_git(
            &repo,
            &[
                "worktree",
                "add",
                "-b",
                branch,
                worktree.to_str().unwrap(),
                "origin/develop",
            ],
        );
        fs::write(worktree.join("pushed.txt"), "pushed\n").expect("write");
        run_git(&worktree, &["add", "pushed.txt"]);
        run_git(&worktree, &["commit", "-m", "pushed work"]);
        run_git(&worktree, &["push", "origin", branch]);
        run_git(&worktree, &["reset", "--hard", "HEAD~1"]);
        let resolve = || {
            resolve_launch_worktree_request(
                &repo,
                Some(branch),
                &mut Some("origin/develop".to_string()),
                &mut None,
                &mut HashMap::new(),
            )
            .expect("the existing worktree is used")
        };
        let staged = || {
            let output = gwt_core::process::run_git_logged(
                &["status", "--porcelain", "--untracked-files=no"],
                Some(&worktree),
            )
            .expect("status");
            String::from_utf8_lossy(&output.stdout).into_owned()
        };

        // Work in progress stays exactly as it is, on the commit it is on.
        let tracked = worktree.join("README.md");
        let original = fs::read_to_string(&tracked).expect("a tracked file");
        fs::write(&tracked, "in progress\n").expect("edit");
        resolve();
        assert_eq!(staged(), " M README.md\n");
        assert!(!worktree.join("pushed.txt").exists());

        // Neither the person's merge options nor a slow hook may get in the way.
        run_git(
            &repo,
            &[
                "config",
                &format!("branch.{branch}.mergeOptions"),
                "--squash",
            ],
        );
        let hook_ran = temp.path().join("hook-ran");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let hook = repo.join(".git/hooks/post-merge");
            fs::create_dir_all(hook.parent().unwrap()).expect("hooks");
            fs::write(&hook, format!("#!/bin/sh\n: > '{}'\n", hook_ran.display())).expect("hook");
            fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).expect("mode");
        }
        fs::write(&tracked, original).expect("restore");
        resolve();
        assert_eq!(staged(), "");
        assert!(worktree.join("pushed.txt").is_file());
        assert!(!hook_ran.exists(), "the launch does not wait for hooks");
    }

    #[test]
    fn worktree_holder_with_dead_child_is_not_kept_alive_by_gui_host() {
        let temp = tempdir().unwrap();
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let runtime_path =
            gwt_agent::runtime_state_path_for_pid(temp.path(), std::process::id(), "dead-child");
        let mut runtime = gwt_agent::SessionRuntimeState::new(gwt_agent::AgentStatus::Running);
        runtime.host_started_at = crate::process::host_process_start_time(std::process::id());
        runtime.child_pid = Some(i32::MAX as u32);
        runtime.child_started_at = Some(1);
        runtime.save(&runtime_path).unwrap();

        assert!(!session_runtime_host_is_alive(temp.path(), "dead-child"));
    }

    #[test]
    fn worktree_holder_with_live_child_is_kept_despite_stopped_sidecar() {
        let temp = tempdir().unwrap();
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let process_id = std::process::id();
        let process_started_at = crate::process::host_process_start_time(process_id).unwrap();
        let runtime_path =
            gwt_agent::runtime_state_path_for_pid(temp.path(), process_id, "live-child");
        let mut runtime = gwt_agent::SessionRuntimeState::new(gwt_agent::AgentStatus::Stopped);
        runtime.host_started_at = Some(process_started_at);
        runtime.child_pid = Some(process_id);
        runtime.child_started_at = Some(process_started_at);
        runtime.save(&runtime_path).unwrap();

        assert!(session_runtime_host_is_alive(temp.path(), "live-child"));
    }

    #[cfg(unix)]
    #[test]
    fn worktree_holder_is_not_ended_by_a_runtime_directory_that_cannot_be_read() {
        let temp = tempdir().unwrap();
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let runtime = temp.path().join("runtime");
        fs::create_dir_all(&runtime).unwrap();
        assert!(!session_runtime_host_is_alive(temp.path(), "unknown"));
        std::os::unix::fs::symlink(runtime.join("1"), runtime.join("1")).unwrap();
        assert!(session_runtime_host_is_alive(temp.path(), "unknown"));
    }

    /// same-worktree-cohabitation AC-001: a second agent starts in the worktree
    /// a live Session works in, and that Session's files stay as they are.
    #[test]
    fn fresh_launch_shares_an_issue_worktree_held_by_live_session() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = init_launch_test_repo(temp.path());
        let branch = "work/issue-held";
        let worktree = temp.path().join("held-worktree");
        run_git(
            &repo,
            &[
                "worktree",
                "add",
                "-b",
                branch,
                worktree.to_str().unwrap(),
                "origin/develop",
            ],
        );
        fs::write(worktree.join("unique.txt"), "in progress\n").expect("write unique file");
        run_git(&worktree, &["add", "unique.txt"]);
        run_git(&worktree, &["commit", "-m", "unique work"]);

        let sessions_dir = gwt_core::paths::gwt_sessions_dir();
        fs::create_dir_all(&sessions_dir).expect("sessions dir");
        let session = gwt_agent::Session::new(&worktree, branch, gwt_agent::AgentId::ClaudeCode);
        session.save(&sessions_dir).expect("persist session");
        let runtime_path =
            gwt_agent::runtime_state_path_for_pid(&sessions_dir, std::process::id(), &session.id);
        fs::create_dir_all(runtime_path.parent().expect("runtime dir")).expect("runtime dir");
        gwt_agent::SessionRuntimeState::new(gwt_agent::AgentStatus::Running)
            .save(&runtime_path)
            .expect("persist runtime sidecar");

        let mut base_branch = Some("origin/develop".to_string());
        let mut working_dir = None;
        let mut env_vars = HashMap::new();
        fs::write(worktree.join("draft.txt"), "uncommitted\n").expect("uncommitted file");
        assert_eq!(
            live_session_holding_worktree(&sessions_dir, &worktree).as_deref(),
            Some(session.id.as_str())
        );
        resolve_launch_worktree_request(
            &repo,
            Some(branch),
            &mut base_branch,
            &mut working_dir,
            &mut env_vars,
        )
        .expect("a second agent may join the worktree of a live Session");

        assert!(same_worktree_path(
            working_dir.as_deref().expect("launch worktree"),
            &worktree
        ));
        for (file, text) in [
            ("unique.txt", "in progress\n"),
            ("draft.txt", "uncommitted\n"),
        ] {
            assert_eq!(fs::read_to_string(worktree.join(file)).unwrap(), text);
        }
    }

    /// A Session record whose Host process is gone holds nothing: the launch
    /// inherits the worktree instead of parking the owner Issue for a human.
    #[test]
    fn fresh_launch_inherits_issue_worktree_left_by_dead_session() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = init_launch_test_repo(temp.path());
        let branch = "work/issue-dead-holder";
        let worktree = temp.path().join("dead-holder-worktree");
        run_git(
            &repo,
            &[
                "worktree",
                "add",
                "-b",
                branch,
                worktree.to_str().unwrap(),
                "origin/develop",
            ],
        );
        fs::write(worktree.join("unique.txt"), "orphaned\n").expect("write unique file");
        run_git(&worktree, &["add", "unique.txt"]);
        run_git(&worktree, &["commit", "-m", "unique work"]);

        let sessions_dir = gwt_core::paths::gwt_sessions_dir();
        fs::create_dir_all(&sessions_dir).expect("sessions dir");
        let session = gwt_agent::Session::new(&worktree, branch, gwt_agent::AgentId::ClaudeCode);
        session.save(&sessions_dir).expect("persist session");
        let runtime_path =
            gwt_agent::runtime_state_path_for_pid(&sessions_dir, u32::MAX - 7, &session.id);
        fs::create_dir_all(runtime_path.parent().expect("runtime dir")).expect("runtime dir");
        gwt_agent::SessionRuntimeState::new(gwt_agent::AgentStatus::Running)
            .save(&runtime_path)
            .expect("persist runtime sidecar");

        let mut base_branch = Some("origin/develop".to_string());
        let mut working_dir = None;
        let mut env_vars = HashMap::new();
        resolve_launch_worktree_request(
            &repo,
            Some(branch),
            &mut base_branch,
            &mut working_dir,
            &mut env_vars,
        )
        .expect("a dead holder must not park the owner Issue");

        assert!(working_dir
            .as_deref()
            .is_some_and(|path| same_worktree_path(path, &worktree)));
        assert_eq!(
            fs::read_to_string(worktree.join("unique.txt")).expect("preserved worktree"),
            "orphaned\n"
        );
    }

    #[test]
    fn fresh_launch_materializes_commitless_issue_branch_beside_residual_directory() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = init_launch_test_repo(temp.path());
        let branch = "work/issue-reusable";
        run_git(&repo, &["branch", branch, "origin/develop"]);
        let main_repo = gwt_git::worktree::main_worktree_root(&repo).expect("main repo");
        let residual_path = gwt_git::worktree::sibling_worktree_path(&main_repo, branch);
        fs::create_dir_all(&residual_path).expect("residual directory");
        fs::write(residual_path.join("sentinel.txt"), "keep\n").expect("residual sentinel");

        let mut base_branch = Some("origin/develop".to_string());
        let mut working_dir = None;
        let mut env_vars = HashMap::new();
        resolve_launch_worktree_request(
            &repo,
            Some(branch),
            &mut base_branch,
            &mut working_dir,
            &mut env_vars,
        )
        .expect("commitless residual branch is reusable");

        let working_dir = working_dir.expect("materialized worktree");
        assert_ne!(working_dir, residual_path);
        assert!(working_dir.exists());
        assert_eq!(
            fs::read_to_string(residual_path.join("sentinel.txt")).expect("preserved sentinel"),
            "keep\n"
        );
        let current = gwt_core::process::hidden_command("git")
            .args(["branch", "--show-current"])
            .current_dir(&working_dir)
            .output()
            .expect("materialized branch");
        assert!(current.status.success());
        assert_eq!(String::from_utf8_lossy(&current.stdout).trim(), branch);
    }

    #[test]
    fn start_work_launch_without_develop_starts_from_the_default_branch() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let origin = temp.path().join("origin.git");
        let repo = temp.path().join("repo");
        run_git(temp.path(), &["init", "--bare", origin.to_str().unwrap()]);
        run_git(
            temp.path(),
            &["clone", origin.to_str().unwrap(), repo.to_str().unwrap()],
        );
        run_git(&repo, &["config", "user.email", "gwt@example.invalid"]);
        run_git(&repo, &["config", "user.name", "gwt"]);
        run_git(&repo, &["checkout", "-qb", "develop"]);
        fs::write(repo.join("README.md"), "develop\n").expect("write readme");
        run_git(&repo, &["add", "README.md"]);
        run_git(&repo, &["commit", "-m", "seed develop"]);
        run_git(&repo, &["push", "-u", "origin", "develop"]);
        run_git(&origin, &["symbolic-ref", "HEAD", "refs/heads/develop"]);
        run_git(&repo, &["remote", "set-head", "origin", "-a"]);
        run_git(&repo, &["checkout", "-qb", "main"]);
        fs::write(repo.join("README.md"), "main\n").expect("write readme");
        run_git(&repo, &["commit", "-am", "seed main"]);
        run_git(&repo, &["push", "-u", "origin", "main"]);
        run_git(&origin, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        run_git(&repo, &["remote", "set-head", "origin", "-a"]);
        run_git(&repo, &["checkout", "develop"]);
        run_git(&origin, &["branch", "-D", "develop"]);
        run_git(&repo, &["update-ref", "-d", "refs/remotes/origin/develop"]);
        assert!(
            !git_status(
                &repo,
                &[
                    "show-ref",
                    "--verify",
                    "--quiet",
                    "refs/remotes/origin/develop"
                ],
            ),
            "fixture should start without local origin/develop"
        );

        let mut base_branch = Some("origin/develop".to_string());
        let mut working_dir = None;
        let mut env_vars = HashMap::new();

        resolve_launch_worktree_request(
            &repo,
            Some("work/20260607-1200"),
            &mut base_branch,
            &mut working_dir,
            &mut env_vars,
        )
        .expect("resolve Start Work launch worktree");

        assert_eq!(base_branch.as_deref(), Some("origin/main"));
        assert!(
            !git_status(
                &origin,
                &["show-ref", "--verify", "--quiet", "refs/heads/develop"]
            ),
            "a launch never creates develop on the remote"
        );
        let worktree = working_dir.expect("launch worktree path");
        assert!(
            worktree.exists(),
            "final Start Work launch must materialize a worktree"
        );
        assert_eq!(
            env_vars.get("GWT_PROJECT_ROOT").map(String::as_str),
            Some(worktree.to_str().expect("utf8 worktree")),
        );
    }

    #[test]
    fn interactive_windows_shell_args_returns_expected_flags() {
        assert!(
            interactive_windows_shell_args(gwt_agent::WindowsShellKind::CommandPrompt).is_empty()
        );
        assert_eq!(
            interactive_windows_shell_args(gwt_agent::WindowsShellKind::WindowsPowerShell),
            vec!["-NoLogo"]
        );
        assert_eq!(
            interactive_windows_shell_args(gwt_agent::WindowsShellKind::PowerShell7),
            vec!["-NoLogo"]
        );
    }

    #[test]
    fn long_initial_prompt_file_preserves_bytes_and_lives_until_last_owner_drops() {
        let worktree = tempdir().unwrap();
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(worktree.path());
        let prompt = "a\"'\\é".repeat(8_000);
        let mut config = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex).build();
        config.pending_initial_prompt = Some(prompt.clone());
        let file = prepare_initial_prompt(&mut config, worktree.path())
            .unwrap()
            .expect("long prompt file");
        let path = file.to_path_buf();
        assert!(path.starts_with(worktree.path().join(".gwt/tmp")));
        assert_eq!(fs::read(&path).unwrap(), prompt.as_bytes());
        assert!(config.args.iter().all(|arg| arg.chars().count() <= 4_096));
        assert!(config.args.last().unwrap().contains(path.to_str().unwrap()));
        let runtime_owner = file.clone();
        drop(file);
        assert!(path.exists());
        drop(runtime_owner);
        assert!(!path.exists(), "session end must remove its prompt file");
    }

    #[cfg(windows)]
    #[test]
    fn long_initial_prompt_roundtrips_through_powershell() {
        let root = tempdir().unwrap();
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        let worktree = root.path().join("space ' worktree");
        fs::create_dir(&worktree).unwrap();
        let prompt = "a\"'\\é".repeat(8_000);
        assert_eq!(prompt.chars().count(), 40_000);
        let mut config = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex).build();
        config.pending_initial_prompt = Some(prompt.clone());
        let file = prepare_initial_prompt(&mut config, &worktree)
            .unwrap()
            .unwrap();
        let probe = worktree.join("read-prompt.ps1");
        fs::write(
            &probe,
            r#"param([string]$Prompt)
$ErrorActionPreference = 'Stop'
$path = $Prompt.Split('`')[1]
[System.IO.File]::WriteAllBytes((Join-Path $PWD 'received.txt'), [System.IO.File]::ReadAllBytes($path))
"#,
        )
        .unwrap();
        let args = vec![
            "-NoLogo".into(),
            "-NoProfile".into(),
            "-File".into(),
            probe.to_string_lossy().into_owned(),
            config.args.last().unwrap().clone(),
        ];
        let (command, args) = wrap_windows_host_shell_command(
            gwt_agent::WindowsShellKind::PowerShell7,
            "pwsh",
            &args,
            &mut HashMap::new(),
        );
        assert!(args.iter().all(|arg| arg.chars().count() <= 4_096));
        let output = gwt_core::process::hidden_command(command)
            .args(args)
            .current_dir(&worktree)
            .output()
            .expect("run real pwsh wrapper");
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            fs::read(worktree.join("received.txt")).unwrap(),
            prompt.as_bytes()
        );
        drop(file);
    }

    #[test]
    fn long_prompt_banner_is_bounded() {
        let prompt = "a".repeat(40_000);
        let lines = launch_banner_lines("codex", &[prompt], None);
        let banner = lines.last().unwrap();
        assert!(banner.len() < 1_000, "banner length: {}", banner.len());
        assert!(banner.contains("...(40000 chars)"));
    }

    #[test]
    fn powershell_agent_wrapper_prints_terminal_launch_banner_and_exit_status() {
        let mut env = HashMap::from([(
            "GWT_PROJECT_ROOT".to_string(),
            r"E:\gwt\work\demo".to_string(),
        )]);
        let args = vec![
            "--yes".to_string(),
            "@anthropic-ai/claude-code@latest".to_string(),
            "--api-key".to_string(),
            "raw-secret-value".to_string(),
        ];

        let (command, shell_args) = wrap_windows_host_shell_command(
            gwt_agent::WindowsShellKind::PowerShell7,
            r"C:\Program Files\nodejs\npx.cmd",
            &args,
            &mut env,
        );

        assert_eq!(command, "pwsh");
        let script = shell_args.last().expect("PowerShell command script");
        assert!(script.contains("[gwt] launching agent"));
        assert!(script.contains("[gwt] runtime: host"));
        assert!(script.contains(r"[gwt] cwd: E:\gwt\work\demo"));
        assert!(script.contains("[gwt] command:"));
        assert!(script.contains("[REDACTED]"));
        let display_line = script
            .split(';')
            .find(|line| line.contains("[gwt] command:"))
            .expect("display command banner line");
        assert!(!display_line.contains("raw-secret-value"));
        assert!(script.contains("[gwt] process exited with status"));
        assert!(script.contains("exit $gwtExitCode"));
    }

    #[test]
    fn command_prompt_agent_wrapper_prints_terminal_launch_banner_and_exit_status() {
        let mut env = HashMap::from([(
            "GWT_PROJECT_ROOT".to_string(),
            r"E:\gwt\work\demo".to_string(),
        )]);
        let args = vec![
            "--yes".to_string(),
            "@anthropic-ai/claude-code@latest".to_string(),
        ];

        let (command, shell_args) = wrap_windows_host_shell_command(
            gwt_agent::WindowsShellKind::CommandPrompt,
            "npx.cmd",
            &args,
            &mut env,
        );

        assert_eq!(command, "cmd.exe");
        assert_eq!(
            shell_args,
            vec![
                "/d".to_string(),
                "/v:on".to_string(),
                "/k".to_string(),
                format!("%{WINDOWS_HOST_SHELL_EXPRESSION_ENV}%")
            ],
        );
        let expression = env
            .get(WINDOWS_HOST_SHELL_EXPRESSION_ENV)
            .expect("cmd shell expression");
        assert!(expression.contains("[gwt] launching agent"));
        assert!(expression.contains("[gwt] runtime: host"));
        assert!(expression.contains(r"[gwt] cwd: E:\gwt\work\demo"));
        assert!(expression.contains("[gwt] command:"));
        assert!(expression.contains("[gwt] process exited with status !GWT_AGENT_EXIT!"));
        assert!(expression.contains("exit !GWT_AGENT_EXIT!"));
    }

    // SPEC-2014 FR-105 / SC-063: PowerShell wrappers must deliver arguments
    // containing embedded quotes intact. Legacy native passing places the
    // argument raw on the child command line, so embedded `"` must be
    // MSVCRT-escaped or the child argv loses them
    // (`{"fastMode":true}` arrives as `{fastMode:true}`).
    #[test]
    fn powershell_agent_wrapper_forces_legacy_passing_and_escapes_quoted_args() {
        let mut env = HashMap::from([(
            "GWT_PROJECT_ROOT".to_string(),
            r"E:\gwt\work\demo".to_string(),
        )]);
        let args = vec![
            "--yes".to_string(),
            "@anthropic-ai/claude-code@latest".to_string(),
            "--settings".to_string(),
            r#"{"fastMode":true}"#.to_string(),
        ];

        let (command, shell_args) = wrap_windows_host_shell_command(
            gwt_agent::WindowsShellKind::PowerShell7,
            r"C:\Program Files\nodejs\npx.cmd",
            &args,
            &mut env,
        );

        assert_eq!(command, "pwsh");
        let script = shell_args.last().expect("PowerShell command script");
        assert!(
            script.starts_with("$PSNativeCommandArgumentPassing = 'Legacy'"),
            "script must pin Legacy native argument passing first: {script}"
        );
        assert!(
            script.contains(r#"'{\"fastMode\":true}'"#),
            "native invocation must carry MSVCRT-escaped JSON: {script}"
        );
        let native_invocation = script
            .split("; ")
            .find(|stmt| stmt.trim_start().starts_with("& "))
            .expect("native invocation statement");
        assert!(
            !native_invocation.contains(r#"{"fastMode":true}"#),
            "unescaped JSON must not reach the native invocation: {native_invocation}"
        );
    }

    #[test]
    fn escape_native_arg_for_legacy_passing_rules() {
        // Arguments without embedded quotes (and without a wrapped trailing
        // backslash) pass through unchanged.
        assert_eq!(escape_native_arg_for_legacy_passing("--yes"), "--yes");
        assert_eq!(
            escape_native_arg_for_legacy_passing(r"E:\gwt\work\demo"),
            r"E:\gwt\work\demo"
        );
        // Embedded quotes are MSVCRT-escaped.
        assert_eq!(
            escape_native_arg_for_legacy_passing(r#"{"fastMode":true}"#),
            r#"{\"fastMode\":true}"#
        );
        // Backslashes immediately before a quote are doubled.
        assert_eq!(escape_native_arg_for_legacy_passing(r#"a\"b"#), r#"a\\\"b"#);
        // Trailing backslashes stay untouched: Legacy passing doubles a
        // trailing run itself when it wraps whitespace arguments.
        assert_eq!(
            escape_native_arg_for_legacy_passing("E:\\path with space\\"),
            "E:\\path with space\\"
        );
        // Whitespace and embedded quotes combined.
        assert_eq!(
            escape_native_arg_for_legacy_passing(r#"{"a":"hello world"}"#),
            r#"{\"a\":\"hello world\"}"#
        );
    }

    #[cfg(windows)]
    #[test]
    fn command_prompt_agent_wrapper_normalizes_bun_claude_stub_before_shell_expression() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let bun_bin_dir = temp.path().join(".bun").join("bin");
        fs::create_dir_all(&bun_bin_dir).expect("bun bin");
        let global_shim = bun_bin_dir.join("claude.exe");
        fs::write(&global_shim, b"MZ\x00\x00bun-global-shim").expect("global shim");

        let package_root = temp
            .path()
            .join(".bun")
            .join("install")
            .join("global")
            .join("node_modules")
            .join("@anthropic-ai")
            .join("claude-code");
        let package_bin_dir = package_root.join("bin");
        fs::create_dir_all(&package_bin_dir).expect("package bin");
        let placeholder_stub = package_bin_dir.join("claude.exe");
        fs::write(
            &placeholder_stub,
            "echo \"Error: claude native binary not installed.\" >&2\nexit 1\n",
        )
        .expect("placeholder stub");
        let cli_wrapper = package_root.join("cli-wrapper.cjs");
        fs::write(&cli_wrapper, "console.log('wrapper');\n").expect("cli wrapper");
        fs::write(
            package_root.join("package.json"),
            r#"{"bin":{"claude":"bin/claude.exe"}}"#,
        )
        .expect("package.json");

        let nodejs_dir = temp.path().join("nodejs");
        fs::create_dir_all(&nodejs_dir).expect("nodejs dir");
        let node_exe = nodejs_dir.join("node.exe");
        fs::copy(
            std::env::current_exe().expect("current test executable"),
            &node_exe,
        )
        .expect("copy real node PE fixture");

        let mut config = sample_windows_shell_launch_config();
        config.command = "claude".to_string();
        config.args = vec!["--print".to_string()];
        config.windows_shell = Some(gwt_agent::WindowsShellKind::CommandPrompt);
        config.env_vars.insert(
            "PATH".to_string(),
            std::env::join_paths([bun_bin_dir.as_path(), nodejs_dir.as_path()])
                .expect("join PATH")
                .to_string_lossy()
                .into_owned(),
        );
        config
            .env_vars
            .insert("PATHEXT".to_string(), ".COM;.EXE;.BAT;.CMD".to_string());
        config.env_vars.insert(
            "USERPROFILE".to_string(),
            temp.path().join("no_bun").display().to_string(),
        );

        apply_windows_host_shell_wrapper(&mut config).expect("wrap command prompt");

        assert_eq!(config.command, "cmd.exe");
        let expression = config
            .env_vars
            .get(WINDOWS_HOST_SHELL_EXPRESSION_ENV)
            .expect("cmd wrapper expression");
        assert!(
            expression.contains(&node_exe.display().to_string()),
            "expected resolved node.exe in wrapper expression, got: {expression}"
        );
        assert!(
            expression.contains(&cli_wrapper.display().to_string()),
            "expected cli-wrapper.cjs in wrapper expression, got: {expression}"
        );
        assert!(
            !expression.contains("call claude --print"),
            "wrapper must not direct-launch claude from PATH: {expression}"
        );
        assert!(
            !expression.contains(&placeholder_stub.display().to_string()),
            "wrapper must not direct-launch the placeholder stub: {expression}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn command_prompt_agent_wrapper_preserves_inner_cmd_expression_env() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let bin = temp.path().join("Program Files").join("npm bin");
        fs::create_dir_all(&bin).expect("cmd shim directory");
        let shim = bin.join("npx.cmd");
        fs::write(&shim, "@echo off\r\n").expect("cmd shim");

        let mut config = sample_windows_shell_launch_config();
        config.command = "npx".to_string();
        config.args = vec!["a&b".to_string()];
        config.windows_shell = Some(gwt_agent::WindowsShellKind::CommandPrompt);
        config
            .env_vars
            .insert("PATH".to_string(), bin.display().to_string());
        config
            .env_vars
            .insert("PATHEXT".to_string(), ".CMD".to_string());

        apply_windows_host_shell_wrapper(&mut config).expect("wrap command prompt");

        let inner = config
            .env_vars
            .get(gwt_core::process::WINDOWS_CMD_WRAPPER_EXPRESSION_ENV)
            .expect("resolver-owned inner cmd expression");
        assert_eq!(inner, &format!("\"{}\" \"a&b\"", shim.display()));
        let outer = config
            .env_vars
            .get(WINDOWS_HOST_SHELL_EXPRESSION_ENV)
            .expect("outer host-shell expression");
        assert!(
            outer.contains(gwt_core::process::WINDOWS_CMD_WRAPPER_EXPRESSION_ENV),
            "{outer}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn command_prompt_agent_wrapper_rejects_unredirectable_placeholder_stub() {
        // A placeholder bin with NO cli-wrapper.cjs and NO *-win32-x64 native:
        // resolution cannot redirect, so the host-shell wrapper must refuse with
        // an actionable error rather than embed the non-PE stub into the shell
        // expression (which would raise the Windows 16-bit dialog from cmd).
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let package_root = temp
            .path()
            .join("node_modules")
            .join("@anthropic-ai")
            .join("claude-code");
        let bin_dir = package_root.join("bin");
        fs::create_dir_all(&bin_dir).expect("bin dir");
        let placeholder_stub = bin_dir.join("claude.exe");
        fs::write(&placeholder_stub, "Error: native binary not installed\n").expect("stub");
        fs::write(
            package_root.join("package.json"),
            r#"{"bin":{"claude":"bin/claude.exe"}}"#,
        )
        .expect("package.json");

        let mut config = sample_windows_shell_launch_config();
        config.command = placeholder_stub.display().to_string();
        config.windows_shell = Some(gwt_agent::WindowsShellKind::CommandPrompt);
        config
            .env_vars
            .insert("PATHEXT".to_string(), ".COM;.EXE;.BAT;.CMD".to_string());
        config.env_vars.insert(
            "USERPROFILE".to_string(),
            temp.path().join("no_bun").display().to_string(),
        );

        let err = match apply_windows_host_shell_wrapper(&mut config) {
            Ok(()) => panic!("host-shell wrapper must reject a non-PE placeholder stub"),
            Err(e) => e,
        };
        assert!(
            err.contains("native-binary placeholder without a safe wrapper"),
            "expected actionable non-PE error, got: {err}"
        );
    }

    // Issue #2948 reconciliation — non-Windows host launches execute only the
    // package runner's own bounded `--version` probe. They must never execute
    // `<runner> <pkg> --version`, which can trigger a cold package download.

    // SPEC-2077 Phase I1 (US-7 / FR-020 / FR-021 / FR-022 / SC-010):
    // launch_runtime mirror of install_launch_gwt_bin_env_with_lookup must
    // prepend dirname(GWT_BIN_PATH) to env_vars["PATH"] with dedup + empty
    // guard. Mirrors crates/gwt-agent/src/prepare.rs::tests::install_launch_gwt_bin_env_*.

    #[cfg(not(windows))]
    #[test]
    fn install_launch_gwt_bin_env_host_prepends_gwtd_dir_to_path() {
        let mut env_vars = HashMap::from([("PATH".to_string(), test_path(&["/usr/bin", "/bin"]))]);
        let current_exe = PathBuf::from("/Applications/GWT.app/Contents/MacOS/gwt");
        install_launch_gwt_bin_env_with_lookup(
            &mut env_vars,
            gwt_agent::LaunchRuntimeTarget::Host,
            &current_exe,
            |_command| Some(PathBuf::from("/Applications/GWT.app/Contents/MacOS/gwtd")),
        )
        .expect("install");

        assert_eq!(
            env_vars
                .get(gwt_agent::session::GWT_BIN_PATH_ENV)
                .map(String::as_str),
            Some("/Applications/GWT.app/Contents/MacOS/gwtd"),
        );
        let entries: Vec<PathBuf> =
            std::env::split_paths(env_vars.get("PATH").expect("PATH")).collect();
        assert_eq!(
            entries.first().map(|p| p.as_path()),
            Some(Path::new("/Applications/GWT.app/Contents/MacOS")),
        );
        assert!(entries.contains(&PathBuf::from("/usr/bin")));
        assert!(entries.contains(&PathBuf::from("/bin")));
    }

    #[test]
    fn install_launch_gwt_bin_env_host_uses_checkout_sibling_before_foreign_path_install() {
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let executable_name = if cfg!(windows) { "gwt.exe" } else { "gwt" };
        let daemon_name = if cfg!(windows) { "gwtd.exe" } else { "gwtd" };
        let current_exe = temp.path().join("checkout").join(executable_name);
        let checkout_daemon = current_exe.with_file_name(daemon_name);
        let foreign_daemon = temp.path().join("foreign").join(daemon_name);
        fs::create_dir_all(current_exe.parent().expect("checkout executable parent"))
            .expect("create checkout executable parent");
        fs::create_dir_all(foreign_daemon.parent().expect("foreign daemon parent"))
            .expect("create foreign daemon parent");
        fs::write(&current_exe, b"gwt").expect("write checkout executable");
        fs::write(&checkout_daemon, b"gwtd").expect("write checkout daemon");
        fs::write(&foreign_daemon, b"foreign gwtd").expect("write foreign daemon");
        let mut env_vars = HashMap::from([(
            "PATH".to_string(),
            std::env::join_paths([
                foreign_daemon.parent().expect("foreign daemon directory"),
                Path::new("/usr/bin"),
            ])
            .expect("join test PATH entries")
            .to_string_lossy()
            .into_owned(),
        )]);

        install_launch_gwt_bin_env_with_lookup(
            &mut env_vars,
            gwt_agent::LaunchRuntimeTarget::Host,
            &current_exe,
            |_command| Some(foreign_daemon),
        )
        .expect("install checkout gwtd");

        assert_eq!(
            env_vars
                .get(gwt_agent::session::GWT_BIN_PATH_ENV)
                .map(String::as_str),
            checkout_daemon.to_str(),
        );
        let entries: Vec<PathBuf> =
            std::env::split_paths(env_vars.get("PATH").expect("PATH")).collect();
        assert_eq!(
            entries.first().map(PathBuf::as_path),
            checkout_daemon.parent(),
        );
    }

    #[test]
    fn install_launch_gwt_bin_env_host_dedups_existing_path_entry() {
        let mut env_vars = HashMap::from([(
            "PATH".to_string(),
            test_path(&["/Applications/GWT.app/Contents/MacOS", "/usr/bin"]),
        )]);
        let current_exe = PathBuf::from("/Applications/GWT.app/Contents/MacOS/gwt");
        install_launch_gwt_bin_env_with_lookup(
            &mut env_vars,
            gwt_agent::LaunchRuntimeTarget::Host,
            &current_exe,
            |_command| Some(PathBuf::from("/Applications/GWT.app/Contents/MacOS/gwtd")),
        )
        .expect("install");

        let entries: Vec<PathBuf> =
            std::env::split_paths(env_vars.get("PATH").expect("PATH")).collect();
        assert_eq!(
            entries,
            vec![
                PathBuf::from("/Applications/GWT.app/Contents/MacOS"),
                PathBuf::from("/usr/bin"),
            ],
        );
    }

    #[test]
    fn install_launch_gwt_bin_env_host_skips_path_update_when_parent_is_empty() {
        let original_path = test_path(&["/usr/bin", "/bin"]);
        let mut env_vars = HashMap::from([("PATH".to_string(), original_path.clone())]);
        let current_exe = PathBuf::from("/tmp/bunx-123-gwt/bin/gwt");
        install_launch_gwt_bin_env_with_lookup(
            &mut env_vars,
            gwt_agent::LaunchRuntimeTarget::Host,
            &current_exe,
            |_command| Some(PathBuf::from("gwtd")),
        )
        .expect("install");

        // GWT_BIN_PATH may end up as a sibling/managed_assets resolution; we
        // assert only that PATH is untouched when the resolved binary has no
        // meaningful parent dir.
        assert_eq!(
            env_vars.get("PATH").map(String::as_str),
            Some(original_path.as_str()),
        );
    }

    #[test]
    fn install_launch_gwt_bin_env_host_creates_path_when_absent() {
        let mut env_vars: HashMap<String, String> = HashMap::new();
        let current_exe = PathBuf::from("/Applications/GWT.app/Contents/MacOS/gwt");
        install_launch_gwt_bin_env_with_lookup(
            &mut env_vars,
            gwt_agent::LaunchRuntimeTarget::Host,
            &current_exe,
            |_command| Some(PathBuf::from("/Applications/GWT.app/Contents/MacOS/gwtd")),
        )
        .expect("install");

        let path = env_vars.get("PATH").expect("PATH should be created");
        let entries: Vec<PathBuf> = std::env::split_paths(path).collect();
        assert_eq!(
            entries,
            vec![PathBuf::from("/Applications/GWT.app/Contents/MacOS")],
        );
    }

    #[test]
    fn build_shell_process_launch_normalizes_windows_host_cwd() {
        let mut config = ShellLaunchConfig {
            working_dir: Some(PathBuf::from(
                r"Microsoft.PowerShell.Core\FileSystem::\\?\E:\gwt\work\20260525-0919",
            )),
            branch: None,
            base_branch: None,
            display_name: "Shell".to_string(),
            runtime_target: gwt_agent::LaunchRuntimeTarget::Host,
            docker_service: None,
            docker_lifecycle_intent: gwt_agent::DockerLifecycleIntent::Connect,
            windows_shell: Some(gwt_agent::WindowsShellKind::CommandPrompt),
            env_vars: HashMap::new(),
            remove_env: Vec::new(),
            command_override: None,
            command_args_override: None,
        };

        let launch = build_shell_process_launch(Path::new("/tmp/fallback"), &mut config)
            .expect("shell launch");

        let expected = PathBuf::from(r"E:\gwt\work\20260525-0919");
        assert_eq!(config.working_dir, Some(expected.clone()));
        assert_eq!(launch.cwd, Some(expected));
        assert_eq!(
            launch.env.get("GWT_PROJECT_ROOT").map(String::as_str),
            Some(r"E:\gwt\work\20260525-0919")
        );
    }

    /// A Compose project behind a fake Docker CLI that logs its calls and
    /// reports the service state a test sets.
    #[cfg(unix)]
    struct DockerShellFixture {
        project: PathBuf,
        wrapper: PathBuf,
        _docker_bin: gwt_core::test_support::ScopedEnvOverride,
        _home: gwt_core::test_support::ScopedGwtHome,
        _temp: tempfile::TempDir,
    }

    #[cfg(unix)]
    impl DockerShellFixture {
        fn new(state: &str) -> Self {
            use std::os::unix::fs::PermissionsExt;

            let temp = tempdir().expect("tempdir");
            let project = temp.path().join("project");
            let home = temp.path().join("home");
            fs::create_dir_all(&project).expect("project dir");
            fs::create_dir_all(&home).expect("home dir");
            fs::write(
                project.join("docker-compose.yml"),
                "services:\n  app:\n    image: alpine:3.19\n    working_dir: /workspace/app\n",
            )
            .expect("write compose");

            let wrapper = temp.path().join("stateful-container-wrapper");
            fs::write(
                &wrapper,
                r#"#!/bin/sh
printf '%s\n' "$*" >> "${0}.calls"
if [ "$1" = "--version" ]; then
  count=0
  if [ -f "${0}.version-count" ]; then
    read count < "${0}.version-count"
  fi
  count=$((count + 1))
  printf '%s\n' "$count" > "${0}.version-count"
  if [ "$count" -eq 1 ]; then
    printf 'Docker version 28.3.0, build test\n'
  else
    printf 'podman version 5.4.2\n'
  fi
  exit 0
fi
for arg in "$@"; do
  if [ "$arg" = "ps" ]; then
    read state < "${0}.state"
    printf 'app\t%s\n' "$state"
    exit 0
  fi
done
exit 0
"#,
            )
            .expect("write stateful wrapper");
            let mut permissions = fs::metadata(&wrapper)
                .expect("wrapper metadata")
                .permissions();
            permissions.set_mode(0o755);
            fs::set_permissions(&wrapper, permissions).expect("chmod stateful wrapper");
            fs::write(wrapper.with_extension("state"), format!("{state}\n"))
                .expect("write service state");

            let docker_bin = gwt_core::test_support::ScopedEnvOverride::set(
                "GWT_DOCKER_BIN",
                wrapper.as_os_str(),
            );
            let gwt_home = gwt_core::test_support::ScopedGwtHome::set(&home);
            // The launch downloads the Linux binaries only when they are missing.
            let bundle_dir = crate::docker_launch::resolve_user_home_dir()
                .unwrap()
                .join(".gwt/bin");
            fs::create_dir_all(&bundle_dir).unwrap();
            for name in ["gwt-linux", "gwtd-linux"] {
                fs::write(bundle_dir.join(name), "elf").unwrap();
            }
            Self {
                project,
                wrapper,
                _docker_bin: docker_bin,
                _home: gwt_home,
                _temp: temp,
            }
        }

        fn open_shell(&self) -> ProcessLaunch {
            let mut config = ShellLaunchConfig {
                working_dir: Some(self.project.clone()),
                branch: None,
                base_branch: None,
                display_name: "Docker shell".to_string(),
                runtime_target: gwt_agent::LaunchRuntimeTarget::Docker,
                docker_service: Some("app".to_string()),
                docker_lifecycle_intent: gwt_agent::DockerLifecycleIntent::Connect,
                windows_shell: None,
                env_vars: HashMap::new(),
                remove_env: Vec::new(),
                command_override: None,
                command_args_override: None,
            };
            build_shell_process_launch(&self.project, &mut config).expect("Docker shell launch")
        }

        fn override_file(&self) -> PathBuf {
            self.project.join("docker-compose.gwt.override.yml")
        }

        /// The logged calls that contain `needle`.
        fn calls_with(&self, needle: &str) -> usize {
            fs::read_to_string(self.wrapper.with_extension("calls"))
                .expect("read runtime wrapper calls")
                .lines()
                .filter(|call| call.contains(needle))
                .count()
        }
    }

    #[cfg(unix)]
    #[test]
    fn docker_shell_launch_pins_one_stateful_runtime_resolution() {
        let _env_lock = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = DockerShellFixture::new("exited");

        let launch = fixture.open_shell();

        assert_eq!(launch.command, fixture.wrapper.display().to_string());
        assert!(
            launch
                .args
                .ends_with(&["app".to_string(), "bash".to_string()]),
            "unexpected Docker shell argv: {:?}",
            launch.args
        );
        assert_eq!(
            fixture.calls_with("--version"),
            1,
            "the shell launch must resolve its stateful runtime exactly once"
        );
        let managed_override =
            fs::read_to_string(fixture.override_file()).expect("read managed override");
        assert!(
            managed_override.contains(gwt_docker::DOCKER_HOST_GATEWAY_EXTRA_HOST),
            "the first resolved Docker kind must stay pinned through setup"
        );
        assert_eq!(
            fixture.calls_with(" up -d "),
            1,
            "the stopped service starts"
        );
        assert_eq!(
            launch.args[..5],
            [
                "compose".to_string(),
                "-f".to_string(),
                fixture
                    .project
                    .join("docker-compose.yml")
                    .display()
                    .to_string(),
                "-f".to_string(),
                fixture.override_file().display().to_string(),
            ],
            "the shell must see the services of every Compose file"
        );
    }

    /// Opening a shell first must neither stop the work in a running container
    /// nor hide from the next agent launch that the container lacks gwtd.
    #[cfg(unix)]
    #[test]
    fn docker_shell_leaves_the_override_of_a_running_container_to_the_agent_launch() {
        let _env_lock = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = DockerShellFixture::new("running");

        fixture.open_shell();
        assert!(!fixture.override_file().exists());
        assert_eq!(fixture.calls_with(" up "), 0);

        let mut agent = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex)
            .working_dir(&fixture.project)
            .build();
        agent.runtime_target = gwt_agent::LaunchRuntimeTarget::Docker;
        agent.docker_service = Some("app".to_string());
        agent.docker_lifecycle_intent = gwt_agent::DockerLifecycleIntent::Connect;
        crate::docker_launch::prepare_docker_runtime_for_launch(
            &fixture.project,
            &mut agent,
            &mut |_| {},
        )
        .expect("agent launch");
        assert!(fixture.override_file().exists());
        assert_eq!(fixture.calls_with("--force-recreate"), 1);

        let launch = fixture.open_shell();
        assert!(launch
            .args
            .contains(&fixture.override_file().display().to_string()));
        assert_eq!(
            fixture.calls_with(" up "),
            1,
            "a later shell connects to the recreated container"
        );
    }

    #[test]
    fn install_launch_gwt_bin_env_docker_prepends_when_dir_missing_from_path() {
        let mut env_vars = HashMap::from([("PATH".to_string(), "/usr/bin:/bin".to_string())]);
        install_launch_gwt_bin_env_with_lookup(
            &mut env_vars,
            gwt_agent::LaunchRuntimeTarget::Docker,
            Path::new("/never/used/in/docker"),
            |_command| None,
        )
        .expect("install");

        assert_eq!(
            env_vars
                .get(gwt_agent::session::GWT_BIN_PATH_ENV)
                .map(String::as_str),
            Some("/usr/local/bin/gwtd"),
        );
        let entries = posix_path_entries(env_vars.get("PATH").expect("PATH"));
        assert_eq!(entries.first().copied(), Some("/usr/local/bin"),);
    }

    #[test]
    fn install_launch_gwt_bin_env_docker_dedups_when_dir_already_on_path() {
        let mut env_vars =
            HashMap::from([("PATH".to_string(), "/usr/local/bin:/usr/bin".to_string())]);
        install_launch_gwt_bin_env_with_lookup(
            &mut env_vars,
            gwt_agent::LaunchRuntimeTarget::Docker,
            Path::new("/never/used/in/docker"),
            |_command| None,
        )
        .expect("install");

        let entries = posix_path_entries(env_vars.get("PATH").expect("PATH"));
        assert_eq!(entries, vec!["/usr/local/bin", "/usr/bin"],);
    }
}

pub fn current_git_branch(repo_path: &Path) -> Result<String, String> {
    let output = gwt_core::process::hidden_command("git")
        .args(["branch", "--show-current"])
        .current_dir(repo_path)
        .output()
        .map_err(|err| format!("git branch --show-current: {err}"))?;
    if !output.status.success() {
        return Err(format!(
            "git branch --show-current: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }

    let branch = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if branch.is_empty() {
        Err("git branch --show-current returned an empty branch name".to_string())
    } else {
        Ok(branch)
    }
}
