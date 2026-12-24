//! Removing the worktrees a person picked in Issues or on the Branches screen.
//!
//! "Clean Up" on an Issue row, "Clean Up Ready" and the Branches screen send
//! branches. The row was offered from a background scan or a listing, so the
//! click authorizes nothing by itself: every branch is judged here, by the
//! conditions `worktree.remove_merged` and the cleanup of completed tasks share
//! (`worktree::removal`), and stays with the reason when one of them fails.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use super::removal::{self, Outcome, Target};
use crate::branch_cleanup::{emit_result_progress, is_gwt_workspace_branch};
use crate::cli::worktree_gc;
use crate::{
    BranchCleanupOptions, BranchCleanupProgressEntry, BranchCleanupProgressPhase,
    BranchCleanupResultEntry, BranchCleanupResultStatus,
};

/// The base a worktree must have landed in: the settlement base, or the
/// default branch of a repository that has no such branch.
const BASES: [&str; 3] = [gwt_git::pr_status::SETTLEMENT_BASE_BRANCH, "main", "master"];

/// Remove each of `branches` with its worktree, or say why it stays.
/// `active_branches` are the branches of the sessions this gwt runs.
pub fn remove_branches(
    project_root: &Path,
    branches: &[String],
    active_branches: &HashSet<String>,
    options: BranchCleanupOptions,
    mut progress: impl FnMut(BranchCleanupProgressEntry),
) -> Vec<BranchCleanupResultEntry> {
    let total = branches.len();
    branches
        .iter()
        .enumerate()
        .map(|(offset, branch)| {
            let index = offset + 1;
            progress(BranchCleanupProgressEntry {
                branch: branch.clone(),
                execution_branch: Some(branch.clone()),
                index,
                total,
                phase: BranchCleanupProgressPhase::Running,
                message: format!("Cleaning {branch}"),
            });
            let (status, message) =
                match remove_branch(project_root, branch, active_branches, options) {
                    Ok(done) => done,
                    Err(reason) => (BranchCleanupResultStatus::Failed, reason),
                };
            let result = BranchCleanupResultEntry {
                branch: branch.clone(),
                execution_branch: Some(branch.clone()),
                status,
                message,
            };
            emit_result_progress(&mut progress, &result, index, total);
            result
        })
        .collect()
}

/// The base branch on `origin` this repository is compared with, if any.
pub(crate) fn cleanup_base(git_root: &Path) -> Option<&'static str> {
    BASES.into_iter().find(|base| {
        worktree_gc::git_stdout(
            git_root,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/remotes/origin/{base}"),
            ],
        )
        .is_ok()
    })
}

/// Where a picked branch lives.
struct Place {
    git_root: PathBuf,
    base: &'static str,
    /// The canonical root and the listed path of the worktree that holds it.
    held: Option<(PathBuf, PathBuf)>,
}

/// Find `branch`, or say why it stays whatever its content is.
fn locate(project_root: &Path, branch: &str) -> Result<Place, String> {
    if !is_gwt_workspace_branch(branch) {
        return Err("not a gwt work/ branch".to_string());
    }
    let repo_path =
        dunce::canonicalize(project_root).unwrap_or_else(|_| project_root.to_path_buf());
    let git_root = worktree_gc::git_root_for(&repo_path);
    let worktrees = gwt_git::WorktreeManager::new(&git_root)
        .list()
        .map_err(|error| format!("git worktree list failed: {error}"))?;
    let base = cleanup_base(&git_root)
        .ok_or_else(|| "no base branch on origin to compare with".to_string())?;
    let held = worktrees
        .iter()
        .enumerate()
        .find(|(_, info)| info.branch.as_deref() == Some(branch));
    let held = if let Some((index, info)) = held {
        if info.prunable {
            // Moved, or on a disk that is not connected: it cannot be judged.
            return Err(format!("its folder is missing: {}", info.path.display()));
        }
        let root = dunce::canonicalize(&info.path).unwrap_or_else(|_| info.path.clone());
        if index == 0 {
            return Err("main worktree".to_string());
        }
        if let Some(guard) = worktree_gc::protected_roots(&repo_path, std::slice::from_ref(&root))
            .into_iter()
            .find(|guard| guard.root == root)
        {
            return Err(guard.reason);
        }
        Some((root, info.path.clone()))
    } else {
        None
    };
    Ok(Place {
        git_root,
        base,
        held,
    })
}

fn idle(branch: &str, active_branches: &HashSet<String>) -> Result<(), String> {
    if active_branches.contains(branch) {
        return Err("an agent is working on it".to_string());
    }
    Ok(())
}

/// Why [`remove_branches`] would keep `branch` right now. Reads only: nothing
/// is copied, deleted or locked, and the answer authorizes nothing. The
/// removal judges everything again.
pub fn check_branch(
    project_root: &Path,
    branch: &str,
    active_branches: &HashSet<String>,
) -> Result<(), String> {
    let place = locate(project_root, branch)?;
    let idle = || idle(branch, active_branches);
    if let Some((root, listed_path)) = &place.held {
        let target = Target {
            project_root,
            git_root: &place.git_root,
            root,
            listed_path,
            branch,
            base: place.base,
            force_filesystem_delete: false,
        };
        return removal::check(&target, &idle).map(|_| ());
    }
    idle()?;
    match worktree_gc::commit_is_merged_into(
        &place.git_root,
        &format!("refs/heads/{branch}"),
        place.base,
    ) {
        Ok(true) => Ok(()),
        Ok(false) => Err(format!("not merged into origin/{}", place.base)),
        Err(error) => Err(format!("merge state unknown: {error}")),
    }
}

fn remove_branch(
    project_root: &Path,
    branch: &str,
    active_branches: &HashSet<String>,
    options: BranchCleanupOptions,
) -> Result<(BranchCleanupResultStatus, String), String> {
    let kept = |reason: String| format!("Kept: {reason}");
    let Place {
        git_root,
        base,
        held,
    } = locate(project_root, branch).map_err(kept)?;
    let manager = gwt_git::WorktreeManager::new(&git_root);
    let idle = || idle(branch, active_branches);

    let deleted = if let Some((root, listed_path)) = &held {
        let target = Target {
            project_root,
            git_root: &git_root,
            root,
            listed_path,
            branch,
            base,
            force_filesystem_delete: options.force_filesystem_delete,
        };
        match removal::remove(&target, &idle) {
            Outcome::Removed { archive: None } => {
                "Deleted the worktree and the local branch".to_string()
            }
            Outcome::Removed {
                archive: Some(archive),
            } => format!(
                "Deleted the worktree and the local branch; its local records are in {}",
                archive.display()
            ),
            Outcome::Kept(reason) => return Err(kept(reason)),
            Outcome::Failed(reason) => return Err(format!("Cleanup failed: {reason}")),
        }
    } else {
        remove_bare_branch(&git_root, branch, base, &idle)?;
        "Deleted the local branch".to_string()
    };

    if !options.delete_remote {
        return Ok((BranchCleanupResultStatus::Success, deleted));
    }
    Ok(
        match remove_origin_branch(&manager, &git_root, branch, base) {
            Ok(remote) => (
                BranchCleanupResultStatus::Success,
                format!("{deleted}. {remote}"),
            ),
            Err(reason) => (
                BranchCleanupResultStatus::Partial,
                format!("{deleted}. The remote branch stays: {reason}"),
            ),
        },
    )
}

/// Delete the branch of the same name on `origin`. The upstream setting is not
/// read: a branch created from `origin/develop` names `develop` there. Others
/// may have pushed to the branch, so its own tip is judged.
fn remove_origin_branch(
    manager: &gwt_git::WorktreeManager,
    git_root: &Path,
    branch: &str,
    base: &str,
) -> Result<String, String> {
    let Some(tip) = manager
        .origin_branch_tip(branch)
        .map_err(|error| error.to_string())?
    else {
        return Ok("The remote branch was already gone".to_string());
    };
    match worktree_gc::commit_is_merged_into(git_root, &tip, base) {
        Ok(true) => {}
        Ok(false) => return Err(format!("it has commits that are not in origin/{base}")),
        // Git does not know a commit that was never fetched.
        Err(error) => return Err(format!("merge state unknown: {error}")),
    }
    manager
        .delete_origin_branch_at(branch, &tip)
        .map_err(|error| error.to_string())?;
    Ok("Deleted the remote branch".to_string())
}

/// Delete a merged branch no worktree holds, under the lock a launch takes to
/// create one for it.
fn remove_bare_branch(
    git_root: &Path,
    branch: &str,
    base: &str,
    idle: &dyn Fn() -> Result<(), String>,
) -> Result<(), String> {
    let main_root =
        gwt_git::worktree::main_worktree_root(git_root).unwrap_or_else(|_| git_root.to_path_buf());
    crate::launch_runtime::with_launch_worktree_materialization_lock(&main_root, branch, || {
        idle().map_err(|reason| format!("Kept: {reason}"))?;
        let manager = gwt_git::WorktreeManager::new(git_root);
        let held = manager
            .list()
            .map_err(|error| format!("Kept: git worktree list failed: {error}"))?
            .iter()
            .any(|info| info.branch.as_deref() == Some(branch));
        if held {
            return Err("Kept: a worktree was just created for it".to_string());
        }
        let tip = worktree_gc::git_stdout(
            git_root,
            &["rev-parse", "--verify", &format!("refs/heads/{branch}")],
        )
        .map_err(|_| "Branch not found".to_string())?;
        match worktree_gc::commit_is_merged_into(git_root, tip.trim(), base) {
            Ok(true) => {}
            Ok(false) => return Err(format!("Kept: not merged into origin/{base}")),
            Err(error) => return Err(format!("Kept: merge state unknown: {error}")),
        }
        delete_bare_branch_at(&manager, git_root, branch, tip.trim())?;
        // `git branch -D` drops these settings too; there may be none.
        let _ = worktree_gc::git_stdout(
            git_root,
            &["config", "--remove-section", &format!("branch.{branch}")],
        );
        Ok(())
    })
}

/// Delete `branch` only while it still is `tip`, the commit that was judged,
/// and no worktree has it checked out. Git's own `branch -D` cannot check the
/// tip, and `update-ref` does not look at worktrees. A checkout by another
/// program takes no gwt lock, so it is looked for after the deletion, and the
/// branch is put back.
fn delete_bare_branch_at(
    manager: &gwt_git::WorktreeManager,
    git_root: &Path,
    branch: &str,
    tip: &str,
) -> Result<(), String> {
    let refname = format!("refs/heads/{branch}");
    // Not the branch a symbolic one points to.
    worktree_gc::git_stdout(git_root, &["update-ref", "--no-deref", "-d", &refname, tip])
        .map_err(|error| format!("Cleanup failed: {error}"))?;
    let reason = match manager.list() {
        Ok(worktrees) => {
            let Some(held) = worktrees
                .iter()
                .find(|info| info.branch.as_deref() == Some(branch))
            else {
                return Ok(());
            };
            format!("it was just checked out in {}", held.path.display())
        }
        Err(error) => format!("git worktree list failed: {error}"),
    };
    // The empty old value: only if nobody made the branch again meanwhile.
    worktree_gc::git_stdout(git_root, &["update-ref", &refname, tip, ""]).map_err(|error| {
        format!("Cleanup failed: {reason}, and {tip} was not put back: {error}")
    })?;
    Err(format!("Kept: {reason}"))
}

#[cfg(test)]
mod tests;
