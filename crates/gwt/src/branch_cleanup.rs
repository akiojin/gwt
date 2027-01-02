use std::{
    collections::HashMap,
    path::Path,
    sync::{Mutex, PoisonError},
};

use serde::{Deserialize, Serialize};

use crate::{BranchCleanupAvailability, BranchCleanupBlockedReason, BranchListEntry};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BranchCleanupResultStatus {
    Success,
    Partial,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchCleanupResultEntry {
    pub branch: String,
    pub execution_branch: Option<String>,
    pub status: BranchCleanupResultStatus,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BranchCleanupOptions {
    pub delete_remote: bool,
    pub force_filesystem_delete: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BranchCleanupProgressPhase {
    Running,
    Done,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchCleanupProgressEntry {
    pub branch: String,
    pub execution_branch: Option<String>,
    pub index: usize,
    pub total: usize,
    pub phase: BranchCleanupProgressPhase,
    pub message: String,
}

/// Issue #4433: the latest state of a cleanup operation, as a reconnecting
/// client needs to see it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BranchCleanupOperationSnapshot {
    Progress(BranchCleanupProgressEntry),
    Result(Vec<BranchCleanupResultEntry>),
}

#[derive(Debug, Clone)]
struct TrackedBranchCleanupOperation {
    operation_id: String,
    snapshot: BranchCleanupOperationSnapshot,
}

/// Issue #4433: the latest cleanup status per cleanup surface, keyed by window
/// id and tagged with the frontend-generated operation id.
///
/// Cleanup progress and results are broadcast, so a client that reconnects
/// mid-run still misses everything the worker emitted while it was away. This
/// store lets that client pull the current state back by
/// `(window id, operation id)`.
///
/// Only the most recent operation per window is kept: a cleanup surface runs
/// one cleanup at a time, so the next run evicts the previous snapshot. That
/// bounds the store by the number of cleanup surfaces and makes a stale result
/// unreachable once a new operation id is in flight.
#[derive(Debug, Default)]
pub struct BranchCleanupOperationStore {
    operations: Mutex<HashMap<String, TrackedBranchCleanupOperation>>,
}

impl BranchCleanupOperationStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Remember the latest progress for `operation_id`.
    pub fn record_progress(
        &self,
        id: &str,
        operation_id: &str,
        progress: &BranchCleanupProgressEntry,
    ) {
        self.store(
            id,
            operation_id,
            BranchCleanupOperationSnapshot::Progress(progress.clone()),
        );
    }

    /// Replace any remembered progress with the operation's final result.
    pub fn record_result(
        &self,
        id: &str,
        operation_id: &str,
        results: &[BranchCleanupResultEntry],
    ) {
        self.store(
            id,
            operation_id,
            BranchCleanupOperationSnapshot::Result(results.to_vec()),
        );
    }

    /// The current state of `operation_id`, or `None` when the operation was
    /// cleared or superseded. `None` means "nothing to replay" and must never
    /// be rendered as a cleanup failure.
    pub fn snapshot(&self, id: &str, operation_id: &str) -> Option<BranchCleanupOperationSnapshot> {
        let operations = self
            .operations
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        operations
            .get(id)
            .filter(|tracked| tracked.operation_id == operation_id)
            .map(|tracked| tracked.snapshot.clone())
    }

    /// Every tracked operation as `(id, operation_id, snapshot)`.
    ///
    /// A WebView reload wipes the page's JS state, so the reloaded client
    /// cannot name the operation it was watching. The initial per-client sync
    /// hands it the live operations instead.
    pub fn live_operations(&self) -> Vec<(String, String, BranchCleanupOperationSnapshot)> {
        let operations = self
            .operations
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        operations
            .iter()
            .map(|(id, tracked)| {
                (
                    id.clone(),
                    tracked.operation_id.clone(),
                    tracked.snapshot.clone(),
                )
            })
            .collect()
    }

    /// Drop the operation once the client has consumed its result. A clear for
    /// an operation that has already been superseded is a no-op, so a late
    /// modal close cannot wipe the run that is currently in flight.
    pub fn clear(&self, id: &str, operation_id: &str) {
        let mut operations = self
            .operations
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if operations
            .get(id)
            .is_some_and(|tracked| tracked.operation_id == operation_id)
        {
            operations.remove(id);
        }
    }

    fn store(&self, id: &str, operation_id: &str, snapshot: BranchCleanupOperationSnapshot) {
        let mut operations = self
            .operations
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        operations.insert(
            id.to_string(),
            TrackedBranchCleanupOperation {
                operation_id: operation_id.to_string(),
                snapshot,
            },
        );
    }
}

pub fn cleanup_selected_branches(
    repo_path: &Path,
    entries: &[BranchListEntry],
    selected_branches: &[String],
    delete_remote: bool,
) -> Vec<BranchCleanupResultEntry> {
    cleanup_selected_branches_with_options(
        repo_path,
        entries,
        selected_branches,
        BranchCleanupOptions {
            delete_remote,
            force_filesystem_delete: false,
        },
    )
}

pub fn cleanup_selected_branches_with_options(
    repo_path: &Path,
    entries: &[BranchListEntry],
    selected_branches: &[String],
    options: BranchCleanupOptions,
) -> Vec<BranchCleanupResultEntry> {
    cleanup_selected_branches_with_progress(repo_path, entries, selected_branches, options, |_| {})
}

pub fn cleanup_selected_branches_with_progress(
    repo_path: &Path,
    entries: &[BranchListEntry],
    selected_branches: &[String],
    options: BranchCleanupOptions,
    mut progress: impl FnMut(BranchCleanupProgressEntry),
) -> Vec<BranchCleanupResultEntry> {
    let git_root = git_command_root(repo_path);
    let manager = gwt_git::WorktreeManager::new(&git_root);
    let lookup: HashMap<&str, &BranchListEntry> = entries
        .iter()
        .map(|entry| (entry.name.as_str(), entry))
        .collect();
    let total = selected_branches.len();

    selected_branches
        .iter()
        .enumerate()
        .map(|(offset, branch_name)| {
            let index = offset + 1;
            let Some(entry) = lookup.get(branch_name.as_str()).copied() else {
                let result = BranchCleanupResultEntry {
                    branch: branch_name.clone(),
                    execution_branch: None,
                    status: BranchCleanupResultStatus::Failed,
                    message: "Branch not found".to_string(),
                };
                emit_result_progress(&mut progress, &result, index, total);
                return result;
            };
            let execution_branch = entry.cleanup.execution_branch.clone();
            progress(BranchCleanupProgressEntry {
                branch: entry.name.clone(),
                execution_branch: execution_branch.clone(),
                index,
                total,
                phase: BranchCleanupProgressPhase::Running,
                message: format!("Cleaning {}", entry.name),
            });
            let Some(target_branch) = execution_branch.clone() else {
                let result = BranchCleanupResultEntry {
                    branch: entry.name.clone(),
                    execution_branch,
                    status: BranchCleanupResultStatus::Failed,
                    message: blocked_reason_message(
                        entry
                            .cleanup
                            .blocked_reason
                            .unwrap_or(BranchCleanupBlockedReason::Unknown),
                    ),
                };
                emit_result_progress(&mut progress, &result, index, total);
                return result;
            };
            if entry.cleanup.availability == BranchCleanupAvailability::Blocked {
                let result = BranchCleanupResultEntry {
                    branch: entry.name.clone(),
                    execution_branch: Some(target_branch),
                    status: BranchCleanupResultStatus::Failed,
                    message: blocked_reason_message(
                        entry
                            .cleanup
                            .blocked_reason
                            .unwrap_or(BranchCleanupBlockedReason::Unknown),
                    ),
                };
                emit_result_progress(&mut progress, &result, index, total);
                return result;
            }
            // SPEC-2009 FR-070: protected base branches (main/master/develop)
            // are not `work/*` but are allowed for LOCAL cleanup. Everything
            // else still must be a gwt-managed workspace branch.
            if !is_gwt_workspace_branch(&target_branch)
                && !gwt_git::is_protected_branch(&target_branch)
            {
                let result = BranchCleanupResultEntry {
                    branch: entry.name.clone(),
                    execution_branch: Some(target_branch),
                    status: BranchCleanupResultStatus::Failed,
                    message: blocked_reason_message(BranchCleanupBlockedReason::NonWorkspaceBranch),
                };
                emit_result_progress(&mut progress, &result, index, total);
                return result;
            }

            // The base branches above are a person's own pick, allowed locally.
            if is_gwt_workspace_branch(&target_branch) {
                if let Err(reason) = crate::worktree::settings_let_go_of(&target_branch) {
                    let result = BranchCleanupResultEntry {
                        branch: entry.name.clone(),
                        execution_branch: Some(target_branch),
                        status: BranchCleanupResultStatus::Failed,
                        message: format!("Kept: {reason}"),
                    };
                    emit_result_progress(&mut progress, &result, index, total);
                    return result;
                }
            }

            let worktree_path = if is_gwt_workspace_branch(&target_branch) {
                match manager.list() {
                    Ok(worktrees) => worktrees
                        .into_iter()
                        .find(|worktree| worktree.branch.as_deref() == Some(&target_branch))
                        .map(|worktree| worktree.path),
                    Err(error) => {
                        let result = BranchCleanupResultEntry {
                            branch: entry.name.clone(),
                            execution_branch: Some(target_branch),
                            status: BranchCleanupResultStatus::Failed,
                            message: format!("Cleanup failed: {error}"),
                        };
                        emit_result_progress(&mut progress, &result, index, total);
                        return result;
                    }
                }
            } else {
                None
            };

            let cleanup = || {
                if let Some(worktree_path) = worktree_path.as_deref() {
                    manager.cleanup_branch_at_path_with_force_filesystem_delete(
                        &target_branch,
                        None,
                        worktree_path,
                        options.force_filesystem_delete,
                    )
                } else if options.force_filesystem_delete {
                    manager.cleanup_branch_with_force_filesystem_delete(&target_branch, true)
                } else {
                    manager.cleanup_branch(&target_branch)
                }
                .map_err(|error| std::io::Error::other(error.to_string()))
            };
            let cleanup_result = match worktree_path.as_deref() {
                Some(worktree_path) => {
                    crate::managed_assets::cleanup_worktree_with_codex_project_trust(
                        worktree_path,
                        cleanup,
                    )
                }
                None => cleanup(),
            };
            let rescue_note = match &cleanup_result {
                Ok(Some(rescue_ref)) => format!(
                    "; uncommitted changes saved to {rescue_ref} (restore: git checkout {rescue_ref} -- .)"
                ),
                _ => String::new(),
            };
            let result = match cleanup_result {
                Err(error) => {
                    let result = BranchCleanupResultEntry {
                        branch: entry.name.clone(),
                        execution_branch: Some(target_branch),
                        status: BranchCleanupResultStatus::Failed,
                        message: format!("Cleanup failed: {error}"),
                    };
                    emit_result_progress(&mut progress, &result, index, total);
                    return result;
                }
                Ok(_) => {
                    // SPEC-2009 FR-071: never delete a protected base branch
                    // from the remote, regardless of the delete-remote flag.
                    if options.delete_remote
                        && entry.cleanup.upstream.is_some()
                        && !gwt_git::is_protected_branch(&target_branch)
                    {
                        // The upstream may carry another name than the branch.
                        let upstream = entry.cleanup.upstream.as_deref();
                        let remote = upstream.and_then(|upstream| upstream.split_once('/'));
                        // The record is about the branches of `origin`.
                        let on_origin = remote
                            .filter(|(remote, _)| *remote == "origin")
                            .map(|(_, name)| (name, gwt_core::retained_branch::hold(&git_root)));
                        let deletion = remote
                            .map_or(Ok(()), |(_, name)| crate::worktree::settings_let_go_of(name))
                            .and_then(|()| {
                                manager
                                    .delete_remote_branch(&target_branch, upstream)
                                    .map_err(|error| error.to_string())
                            });
                        match deletion {
                            Ok(gwt_git::RemoteDeleteOutcome::Deleted) => {
                                let (status, message) =
                                    match on_origin.map_or(Ok(()), |(name, held)| {
                                        crate::worktree::no_longer_kept(held, name)
                                    }) {
                                        Ok(()) => (
                                            BranchCleanupResultStatus::Success,
                                            "Deleted local and remote branches".to_string(),
                                        ),
                                        Err(reason) => (
                                            BranchCleanupResultStatus::Partial,
                                            format!("Deleted local and remote branches, but {reason}"),
                                        ),
                                    };
                                BranchCleanupResultEntry {
                                    branch: entry.name.clone(),
                                    execution_branch: Some(target_branch),
                                    status,
                                    message,
                                }
                            }
                            // Only the tracking ref is known to be missing, so
                            // what the user keeps stays on record.
                            Ok(gwt_git::RemoteDeleteOutcome::SkippedMissing) => {
                                BranchCleanupResultEntry {
                                    branch: entry.name.clone(),
                                    execution_branch: Some(target_branch),
                                    status: BranchCleanupResultStatus::Success,
                                    message:
                                        "Deleted local branch; remote branch was already missing"
                                            .to_string(),
                                }
                            }
                            Err(error) => BranchCleanupResultEntry {
                                branch: entry.name.clone(),
                                execution_branch: Some(target_branch),
                                status: BranchCleanupResultStatus::Partial,
                                message: format!(
                                    "Deleted local branch; remote delete failed: {error}"
                                ),
                            },
                        }
                    } else {
                        BranchCleanupResultEntry {
                            branch: entry.name.clone(),
                            execution_branch: Some(target_branch),
                            status: BranchCleanupResultStatus::Success,
                            message: "Deleted local branch".to_string(),
                        }
                    }
                }
            };
            let result = BranchCleanupResultEntry {
                message: format!("{}{rescue_note}", result.message),
                ..result
            };
            emit_result_progress(&mut progress, &result, index, total);
            result
        })
        .collect()
}

pub(crate) fn emit_result_progress(
    progress: &mut impl FnMut(BranchCleanupProgressEntry),
    result: &BranchCleanupResultEntry,
    index: usize,
    total: usize,
) {
    let phase = match result.status {
        BranchCleanupResultStatus::Success | BranchCleanupResultStatus::Partial => {
            BranchCleanupProgressPhase::Done
        }
        BranchCleanupResultStatus::Failed => BranchCleanupProgressPhase::Failed,
    };
    progress(BranchCleanupProgressEntry {
        branch: result.branch.clone(),
        execution_branch: result.execution_branch.clone(),
        index,
        total,
        phase,
        message: result.message.clone(),
    });
}

pub(crate) fn is_gwt_workspace_branch(branch_name: &str) -> bool {
    branch_name.starts_with("work/")
}

fn git_command_root(repo_path: &Path) -> std::path::PathBuf {
    gwt_git::worktree::main_worktree_root(repo_path).unwrap_or_else(|_| repo_path.to_path_buf())
}

fn blocked_reason_message(reason: BranchCleanupBlockedReason) -> String {
    match reason {
        BranchCleanupBlockedReason::ProtectedBranch => {
            "Cannot clean up a protected branch".to_string()
        }
        BranchCleanupBlockedReason::CurrentHead => {
            "Cannot clean up the current HEAD branch".to_string()
        }
        BranchCleanupBlockedReason::ActiveSession => {
            "Cannot clean up a branch with an active session".to_string()
        }
        BranchCleanupBlockedReason::RemoteTrackingWithoutLocal => {
            "Cannot clean up a remote-tracking branch without a local counterpart".to_string()
        }
        BranchCleanupBlockedReason::NonWorkspaceBranch => {
            "Only gwt-managed workspaces can be cleaned up".to_string()
        }
        BranchCleanupBlockedReason::Unknown => "Cannot clean up this branch".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::tempdir;

    use super::*;
    use crate::{BranchCleanupAvailability, BranchCleanupInfo, BranchScope};

    fn sample_entry(name: &str) -> BranchListEntry {
        BranchListEntry {
            name: name.to_string(),
            scope: BranchScope::Local,
            is_head: false,
            upstream: None,
            ahead: 0,
            behind: 0,
            last_commit_date: None,
            cleanup_ready: true,
            cleanup: BranchCleanupInfo::default(),
            resume: crate::BranchResumeInfo::unavailable(),
            start_work_eligibility: None,
        }
    }

    /// A child `git` does not receive the pinned HOME, so keep it away from the
    /// developer's global and system configuration explicitly.
    fn isolated_git_config() -> [gwt_core::test_support::ScopedEnvOverride; 2] {
        [
            gwt_core::test_support::ScopedEnvOverride::set(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            ),
            gwt_core::test_support::ScopedEnvOverride::set("GIT_CONFIG_NOSYSTEM", "1"),
        ]
    }

    fn init_cleanup_repo(repo: &Path) {
        fs::create_dir_all(repo).expect("create repository");
        for args in [
            ["init", "-q"].as_slice(),
            ["config", "user.email", "test@example.com"].as_slice(),
            ["config", "user.name", "Test User"].as_slice(),
            ["commit", "--allow-empty", "-m", "init"].as_slice(),
        ] {
            let output = gwt_core::process::hidden_command("git")
                .args(args)
                .current_dir(repo)
                .output()
                .expect("run git");
            assert!(
                output.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }

    fn project_trust_level(config_path: &Path, project_key: &str) -> Option<String> {
        let root = fs::read_to_string(config_path)
            .ok()
            .and_then(|content| toml::from_str::<toml::Value>(&content).ok())?;
        root.get("projects")?
            .as_table()?
            .get(project_key)?
            .as_table()?
            .get("trust_level")?
            .as_str()
            .map(str::to_string)
    }

    fn local_branch_exists(repo: &Path, branch: &str) -> bool {
        gwt_core::process::hidden_command("git")
            .args([
                "show-ref",
                "--verify",
                "--quiet",
                &format!("refs/heads/{branch}"),
            ])
            .current_dir(repo)
            .status()
            .expect("inspect local branch")
            .success()
    }

    #[test]
    fn cleanup_selected_branches_reports_missing_branch() {
        let repo = tempdir().expect("tempdir");

        let results =
            cleanup_selected_branches(repo.path(), &[], &[String::from("feature/missing")], false);

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].branch, "feature/missing");
        assert_eq!(results[0].status, BranchCleanupResultStatus::Failed);
        assert_eq!(results[0].message, "Branch not found");
    }

    #[test]
    fn cleanup_selected_branches_uses_blocked_reason_when_execution_branch_is_missing() {
        let repo = tempdir().expect("tempdir");
        let mut entry = sample_entry("feature/demo");
        entry.cleanup.blocked_reason = Some(BranchCleanupBlockedReason::ActiveSession);

        let results = cleanup_selected_branches(
            repo.path(),
            &[entry],
            &[String::from("feature/demo")],
            false,
        );

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].execution_branch, None);
        assert_eq!(results[0].status, BranchCleanupResultStatus::Failed);
        assert_eq!(
            results[0].message,
            "Cannot clean up a branch with an active session"
        );
    }

    #[test]
    fn blocked_reason_message_covers_all_variants() {
        assert_eq!(
            blocked_reason_message(BranchCleanupBlockedReason::ProtectedBranch),
            "Cannot clean up a protected branch"
        );
        assert_eq!(
            blocked_reason_message(BranchCleanupBlockedReason::CurrentHead),
            "Cannot clean up the current HEAD branch"
        );
        assert_eq!(
            blocked_reason_message(BranchCleanupBlockedReason::ActiveSession),
            "Cannot clean up a branch with an active session"
        );
        assert_eq!(
            blocked_reason_message(BranchCleanupBlockedReason::RemoteTrackingWithoutLocal),
            "Cannot clean up a remote-tracking branch without a local counterpart"
        );
        assert_eq!(
            blocked_reason_message(BranchCleanupBlockedReason::NonWorkspaceBranch),
            "Only gwt-managed workspaces can be cleaned up"
        );
        assert_eq!(
            blocked_reason_message(BranchCleanupBlockedReason::Unknown),
            "Cannot clean up this branch"
        );
    }

    #[test]
    fn cleanup_selected_branches_preserves_blocked_execution_branch_message() {
        let repo = tempdir().expect("tempdir");
        let mut entry = sample_entry("feature/demo");
        entry.cleanup.availability = BranchCleanupAvailability::Blocked;
        entry.cleanup.execution_branch = Some("feature/demo".to_string());
        entry.cleanup.blocked_reason = Some(BranchCleanupBlockedReason::ProtectedBranch);

        let results = cleanup_selected_branches(
            repo.path(),
            &[entry],
            &[String::from("feature/demo")],
            false,
        );

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].execution_branch.as_deref(), Some("feature/demo"));
        assert_eq!(results[0].status, BranchCleanupResultStatus::Failed);
        assert_eq!(results[0].message, "Cannot clean up a protected branch");
    }

    #[test]
    fn cleanup_selected_branches_preserves_non_workspace_branch() {
        let repo = tempdir().expect("tempdir");
        let mut entry = sample_entry("feature/demo");
        entry.cleanup.availability = BranchCleanupAvailability::Safe;
        entry.cleanup.execution_branch = Some("feature/demo".to_string());

        let results = cleanup_selected_branches(
            repo.path(),
            &[entry],
            &[String::from("feature/demo")],
            false,
        );

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].execution_branch.as_deref(), Some("feature/demo"));
        assert_eq!(results[0].status, BranchCleanupResultStatus::Failed);
        assert_eq!(
            results[0].message,
            "Only gwt-managed workspaces can be cleaned up"
        );
    }

    /// settings-and-profiles FR-045.
    #[test]
    fn cleanup_selected_branch_keeps_a_branch_protected_in_the_settings() {
        let temp = tempdir().expect("tempdir");
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let settings = gwt_core::paths::gwt_config_path();
        fs::create_dir_all(settings.parent().expect("config folder")).expect("config folder");
        fs::write(settings, "protected_branches = [\"work/issue-1\"]\n").expect("settings");
        let mut entry = sample_entry("work/issue-1");
        entry.cleanup.availability = BranchCleanupAvailability::Safe;
        entry.cleanup.execution_branch = Some("work/issue-1".to_string());

        let results =
            cleanup_selected_branches(temp.path(), &[entry], &[String::from("work/issue-1")], true);

        assert_eq!(results[0].status, BranchCleanupResultStatus::Failed);
        assert_eq!(results[0].message, "Kept: protected in the gwt settings");
    }

    /// pm-self-completion-operations FR-019: a branch a person picked is no
    /// longer on record as kept once GitHub does not have it.
    #[test]
    fn cleanup_of_a_picked_remote_branch_takes_it_off_the_record() {
        let temp = tempdir().expect("tempdir");
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let _git_config = isolated_git_config();
        let _codex_home = gwt_core::test_support::ScopedEnvOverride::set(
            "CODEX_HOME",
            temp.path().join(".codex"),
        );
        let (origin, repo) = (temp.path().join("origin.git"), temp.path().join("repo"));
        init_cleanup_repo(&repo);
        let git = |args: &[&str]| {
            let output = gwt_core::process::hidden_command("git")
                .args(args)
                .current_dir(&repo)
                .output()
                .expect("run git");
            assert!(output.status.success(), "git {args:?}: {output:?}");
        };
        let origin_path = origin.to_str().expect("utf8");
        git(&["init", "-q", "--bare", origin_path]);
        git(&["remote", "add", "origin", origin_path]);
        for branch in ["work/issue-1", "work/issue-2", "work/issue-3"] {
            git(&["push", "-q", "origin", &format!("HEAD:refs/heads/{branch}")]);
        }
        git(&["update-ref", "-d", "refs/remotes/origin/work/issue-2"]);
        let record = gwt_core::pm_peer::project_dir(&repo)
            .join("project-state/retained-branches.json");
        fs::create_dir_all(record.parent().expect("record folder")).expect("record folder");
        fs::write(&record, r#"{"work/issue-1":"a","work/issue-2":"b"}"#).expect("record");
        let fork = temp.path().join("fork.git");
        let fork_path = fork.to_str().expect("utf8");
        git(&["init", "-q", "--bare", fork_path]);
        git(&["remote", "add", "fork", fork_path]);
        git(&["push", "-q", "fork", "HEAD:refs/heads/work/issue-1"]);
        let clean_up_on = |remote: &str, branch: &str, delete_remote| {
            git(&["branch", branch]);
            let mut entry = sample_entry(branch);
            entry.cleanup.availability = BranchCleanupAvailability::Safe;
            entry.cleanup.execution_branch = Some(branch.to_string());
            entry.cleanup.upstream = Some(format!("{remote}/{branch}"));
            let selected = [branch.to_string()];
            cleanup_selected_branches(&repo, &[entry], &selected, delete_remote).remove(0)
        };
        let clean_up = |branch: &str, delete_remote| clean_up_on("origin", branch, delete_remote);
        let on_record = || gwt_core::retained_branch::load(&repo).expect("record").len();

        let local_only = clean_up("work/issue-1", false);
        assert_eq!(local_only.status, BranchCleanupResultStatus::Success);
        assert_eq!(on_record(), 2, "GitHub still has the branch");
        let on_fork = clean_up_on("fork", "work/issue-1", true);
        assert_eq!(on_fork.message, "Deleted local and remote branches");
        assert_eq!(on_record(), 2, "origin still has the branch");
        let deleted = clean_up("work/issue-1", true);
        assert_eq!(deleted.message, "Deleted local and remote branches");
        assert_eq!(on_record(), 1);
        let missing = clean_up("work/issue-2", true);
        assert!(missing.message.contains("already missing"), "{missing:?}");
        assert_eq!(on_record(), 1, "GitHub still has the branch");

        fs::write(&record, "{").expect("broken record");
        let unknown = clean_up("work/issue-3", true);
        assert_eq!(unknown.status, BranchCleanupResultStatus::Partial);
        assert!(
            unknown.message.contains("may still be on record as kept"),
            "{unknown:?}"
        );
    }

    #[test]
    fn cleanup_selected_branch_revokes_codex_project_trust_before_removal() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempdir().expect("tempdir");
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let _git_config = isolated_git_config();
        let _codex_home = gwt_core::test_support::ScopedEnvOverride::set(
            "CODEX_HOME",
            temp.path().join(".codex"),
        );
        let repo = temp.path().join("repo");
        init_cleanup_repo(&repo);
        let repo = dunce::canonicalize(&repo).expect("canonical repository");
        let config_path = temp.path().join(".codex/config.toml");
        fs::create_dir_all(config_path.parent().expect("Codex config parent"))
            .expect("create Codex config parent");
        fs::write(
            &config_path,
            r#"[hooks.state."/user-owned/.codex/hooks.json:stop:0:0"]
enabled = false
trusted_hash = "sha256:user-owned"
"#,
        )
        .expect("seed user hook state");
        gwt_skills::generate_codex_hooks(&repo).expect("generate shared root hooks");
        let root_hooks = gwt_skills::register_codex_managed_hook_trust(&repo, &config_path)
            .expect("seed shared root hook trust");
        assert!(!root_hooks.trusted_entries.is_empty());
        let baseline_config: toml::Value =
            toml::from_str(&fs::read_to_string(&config_path).expect("read baseline config"))
                .expect("parse baseline config");
        let baseline_state = baseline_config["hooks"]["state"].as_table().unwrap();
        assert_eq!(baseline_state.len(), root_hooks.trusted_entries.len() + 1);

        // Issue #4230 AC-4: repeated real worktree lifecycles must reclaim local
        // hook rows while retaining shared root and user-owned baseline rows.
        let manager = gwt_git::WorktreeManager::new(&repo);
        for number in 3729..3732 {
            let branch = format!("work/issue-{number}");
            let worktree = repo.join(&branch);
            manager
                .create_from_base("HEAD", &branch, &worktree)
                .expect("create managed worktree");
            gwt_skills::generate_codex_hooks_for_mode(
                &worktree,
                gwt_skills::CodexHookDiscoveryMode::Both,
            )
            .expect("generate local and shared root hooks");
            let hooks = gwt_skills::register_codex_managed_hook_trust_for_mode(
                &worktree,
                &config_path,
                gwt_skills::CodexHookDiscoveryMode::Both,
            )
            .expect("seed worktree hook trust");
            assert_eq!(
                hooks.trusted_entries.len(),
                root_hooks.trusted_entries.len() * 2
            );
            let report = gwt_skills::register_codex_managed_project_trust(&worktree, &config_path)
                .expect("seed Codex project trust");
            let project_key = report.project_path.to_string_lossy().into_owned();
            let mut entry = sample_entry(&branch);
            entry.cleanup.availability = BranchCleanupAvailability::Safe;
            entry.cleanup.execution_branch = Some(branch.clone());

            let results = cleanup_selected_branches(&repo, &[entry], &[branch], false);

            assert_eq!(results[0].status, BranchCleanupResultStatus::Success);
            assert!(!worktree.exists(), "eligible managed worktree is removed");
            assert_eq!(
                project_trust_level(&config_path, &project_key),
                None,
                "worktree cleanup must revoke the exact Codex project trust entry"
            );
            let remaining: toml::Value =
                toml::from_str(&fs::read_to_string(&config_path).expect("read cleaned config"))
                    .expect("parse cleaned config");
            let state = remaining["hooks"]["state"].as_table().unwrap();
            assert_eq!(
                state.len(),
                baseline_state.len(),
                "hook state grew after cycle {number}"
            );
            assert_eq!(
                state, baseline_state,
                "baseline hook state changed after cycle {number}"
            );
        }
    }

    #[test]
    fn cleanup_selected_branch_keeps_worktree_when_codex_config_is_malformed() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempdir().expect("tempdir");
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let _git_config = isolated_git_config();
        let _codex_home = gwt_core::test_support::ScopedEnvOverride::set(
            "CODEX_HOME",
            temp.path().join(".codex"),
        );
        let repo = temp.path().join("repo");
        init_cleanup_repo(&repo);
        let branch = "work/issue-3730";
        let worktree = temp.path().join("issue-3730");
        gwt_git::WorktreeManager::new(&repo)
            .create_from_base("HEAD", branch, &worktree)
            .expect("create managed worktree");
        let config_path = temp.path().join(".codex/config.toml");
        fs::create_dir_all(config_path.parent().expect("Codex config parent"))
            .expect("create Codex config parent");
        fs::write(&config_path, "projects = [\n").expect("write malformed Codex config");
        let mut entry = sample_entry(branch);
        entry.cleanup.availability = BranchCleanupAvailability::Safe;
        entry.cleanup.execution_branch = Some(branch.to_string());

        let results = cleanup_selected_branches(&repo, &[entry], &[branch.to_string()], false);

        assert_eq!(results[0].status, BranchCleanupResultStatus::Failed);
        assert!(
            results[0].message.contains("Codex project trust"),
            "failure must identify the cleanup boundary: {}",
            results[0].message
        );
        assert!(
            worktree.exists(),
            "trust revocation failure must prevent filesystem deletion"
        );
    }

    #[test]
    fn cleanup_selected_branch_revokes_trust_for_missing_prunable_worktree() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempdir().expect("tempdir");
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let _git_config = isolated_git_config();
        let _codex_home = gwt_core::test_support::ScopedEnvOverride::set(
            "CODEX_HOME",
            temp.path().join(".codex"),
        );
        let repo = temp.path().join("repo");
        init_cleanup_repo(&repo);
        let branch = "work/issue-3731";
        let worktree = temp.path().join("issue-3731");
        let manager = gwt_git::WorktreeManager::new(&repo);
        manager
            .create_from_base("HEAD", branch, &worktree)
            .expect("create managed worktree");
        let config_path = temp.path().join(".codex/config.toml");
        let project_key = gwt_skills::register_codex_managed_project_trust(&worktree, &config_path)
            .expect("seed Codex project trust")
            .project_path
            .to_string_lossy()
            .into_owned();
        fs::remove_dir_all(&worktree).expect("simulate externally missing worktree path");
        let inventory = manager.list().expect("list stale worktree inventory");
        assert!(inventory.iter().any(|item| {
            item.branch.as_deref() == Some(branch) && item.prunable && !item.path.exists()
        }));
        let mut entry = sample_entry(branch);
        entry.cleanup.availability = BranchCleanupAvailability::Safe;
        entry.cleanup.execution_branch = Some(branch.to_string());

        let results = cleanup_selected_branches(&repo, &[entry], &[branch.to_string()], false);

        assert_eq!(results[0].status, BranchCleanupResultStatus::Success);
        assert_eq!(project_trust_level(&config_path, &project_key), None);
        assert!(
            !local_branch_exists(&repo, branch),
            "existing prune-and-branch-delete recovery must remain usable"
        );
    }
}
